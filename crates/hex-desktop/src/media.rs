//! One immutable bounded source per upload. The authenticated Peer owns the token book.
use crate::{Result, denied, files, invalid, wire::Peer, workspace};
use hex_protocol::{AttachmentKind as Kind, AttachmentPurpose as Purpose, *};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Read,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};
pub mod batch;
pub mod cancel;
pub mod picker;
use batch::Reason;

#[derive(Serialize)]
pub struct Picked {
    attachment_token: AttachmentToken,
    asset_kind: Kind,
    display_name: String,
    mime_type: String,
    byte_len: SafeU64,
}

pub struct Source {
    name: String,
    mime: &'static str,
    kind: Kind,
    data: Vec<u8>,
}
const IMAGE_BYTES: usize = 20 * 1024 * 1024;
pub(crate) const COMPOSER_TEXT_DOCUMENT_BYTES: u64 = 128 * 1024;
const DOCUMENT_BYTES: u64 = 10 * 1024 * 1024;
pub(crate) const DRAFT_RESEND_TOKEN_TTL: Duration = Duration::from_secs(1800);

fn limit(purpose: Purpose, kind: Kind, mime: &str) -> u64 {
    match (purpose, kind) {
        (Purpose::AvatarUpload, Kind::Image) => MAX_AVATAR_TOTAL_BYTES,
        (Purpose::AvatarUpload, _) => 0,
        (Purpose::VoiceAudio, Kind::Document) => MAX_VOICE_AUDIO_BYTES,
        (Purpose::VoiceAudio, _) => 0,
        (_, Kind::Image) => IMAGE_BYTES as u64,
        (Purpose::ComposerAttachment, Kind::Document) if mime != "application/pdf" => {
            COMPOSER_TEXT_DOCUMENT_BYTES
        }
        (_, Kind::Document) => DOCUMENT_BYTES,
        (_, Kind::Folder) => MAX_MEDIA_CHUNK_BYTES,
    }
}
fn image(data: &[u8]) -> Option<&'static str> {
    match data {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => Some("image/png"),
        [255, 216, 255, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

impl Source {
    pub fn clipboard(data: Vec<u8>) -> std::result::Result<Self, Reason> {
        if data.len() > IMAGE_BYTES {
            return Err(Reason::TooLarge);
        }
        let mime = image(&data).ok_or(Reason::Unsupported)?;
        Ok(Self {
            name: format!("Clipboard.{}", &mime[6..]),
            mime,
            kind: Kind::Image,
            data,
        })
    }
    pub fn file(path: &Path, purpose: Purpose) -> std::result::Result<Self, Reason> {
        use Reason::*;
        if purpose == Purpose::VoiceAudio {
            return Err(Unsupported);
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| files::safe(s) && workspace::display_name(s))
            .ok_or(Unsupported)?
            .to_owned();
        #[cfg(target_os = "macos")]
        if path.is_dir() && purpose == Purpose::ComposerAttachment {
            return Ok(Self {
                name,
                mime: "application/json",
                kind: Kind::Folder,
                data: files::snapshot(path).map_err(|_| Unsupported)?,
            });
        }
        let mut file = files::open(path, false).map_err(|_| Unsupported)?;
        let len = file.metadata().map_err(|_| Unsupported)?.len();
        if len == 0 {
            return Err(Unsupported);
        }
        let mut head = [0; 12];
        let n = len.min(12) as usize;
        file.read_exact(&mut head[..n]).map_err(|_| Unsupported)?;
        let (kind, mime) = if let Some(m) = image(&head[..n]) {
            (Kind::Image, m)
        } else {
            if purpose == Purpose::AvatarUpload {
                return Err(Unsupported);
            }
            let mime = match name
                .rsplit('.')
                .next()
                .unwrap_or("")
                .to_lowercase()
                .as_str()
            {
                "png" | "jpg" | "jpeg" | "webp" | "gif" => return Err(Unsupported),
                "pdf" if head.starts_with(b"%PDF-") => "application/pdf",
                "md" | "markdown" => "text/markdown",
                "json" => "application/json",
                "csv" => "text/csv",
                _ => "text/plain",
            };
            (Kind::Document, mime)
        };
        if len > limit(purpose, kind, mime) {
            return Err(TooLarge);
        }
        let mut data = Vec::with_capacity(len as usize);
        data.extend_from_slice(&head[..n]);
        file.take(len + 1 - n as u64)
            .read_to_end(&mut data)
            .map_err(|_| Unsupported)?;
        if data.len() as u64 != len
            || kind == Kind::Document
                && mime != "application/pdf"
                && (data.contains(&0) || std::str::from_utf8(&data).is_err())
        {
            return Err(Unsupported);
        }
        Ok(Self {
            name,
            mime,
            kind,
            data,
        })
    }
}

#[derive(Serialize)]
enum Request<'a> {
    #[serde(rename = "BeginMedia")]
    Begin {
        purpose: Purpose,
        session_id: Option<&'a SessionId>,
        asset_kind: Kind,
        display_name: &'a str,
        mime_type: &'a str,
        byte_len: SafeU64,
        sha256: &'a Sha256Hex,
    },
    #[serde(rename = "AppendMedia")]
    Append {
        upload_id: &'a str,
        offset: SafeU64,
        data_base64: String,
    },
    #[serde(rename = "FinishMedia")]
    Finish { upload_id: &'a str },
    #[serde(rename = "AbortMedia")]
    Abort { upload_id: &'a str },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum Reply {
    MediaStarted {
        upload_id: String,
    },
    MediaProgress {
        upload_id: String,
        next_offset: SafeU64,
    },
    MediaStaged {
        attachment_token: AttachmentToken,
        purpose: Purpose,
        asset_kind: Kind,
        sha256: Sha256Hex,
        byte_len: SafeU64,
        ttl_secs: u32,
    },
    Ok,
    Rejected,
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let mut b = [0; 4];
        b[1..=part.len()].copy_from_slice(part);
        let v = u32::from_be_bytes(b);
        for i in 0..4 {
            out.push(if i > part.len() {
                '='
            } else {
                DIGITS[((v >> (18 - i * 6)) & 63) as usize] as char
            });
        }
    }
    out
}

pub const MAX_ITEMS: usize = 20;
pub const MAX_IMAGES: usize = 10;
pub fn valid_attachments(legacy: &[MessageAttachment], keys: &[AttachmentToken]) -> bool {
    legacy.len() + keys.len() <= MAX_ITEMS
        && !legacy
            .iter()
            .any(|v| matches!(v, MessageAttachment::StagedAsset { .. }))
}

fn stale_attachment() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::ValidationFailed,
        "Attachment unavailable. Please attach it again.",
    )
}
struct Grant {
    page: u64,
    sid: Option<SessionId>,
    kind: Kind,
    until: Instant,
    used: bool,
}
fn valid_token_str(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 256
        && token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}

#[derive(Default)]
pub struct Tokens(Mutex<HashMap<AttachmentToken, Grant>>);
impl Tokens {
    fn insert(&self, token: &AttachmentToken, grant: Grant) -> Result<()> {
        let mut book = self.0.lock().map_err(|_| denied())?;
        book.retain(|_, g| g.until > Instant::now());
        if book.len() >= 256 || book.contains_key(token) || !valid_token_str(token.as_str()) {
            return Err(denied());
        }
        book.insert(token.clone(), grant);
        Ok(())
    }

    pub(crate) fn register_draft_token(
        &self,
        page: u64,
        session_id: &SessionId,
        kind: Kind,
        token: &AttachmentToken,
        ttl: Duration,
    ) -> Result<()> {
        if !valid_token_str(token.as_str()) {
            return Err(denied());
        }
        let now = Instant::now();
        let until = now
            .checked_add(ttl.min(DRAFT_RESEND_TOKEN_TTL))
            .ok_or_else(denied)?;
        let mut book = self.0.lock().map_err(|_| denied())?;
        book.retain(|_, g| g.until > now);
        if let Some(existing) = book.get_mut(token) {
            if existing.used {
                return Err(stale_attachment());
            }
            if existing.page == page
                && existing.sid.as_ref() == Some(session_id)
                && existing.kind == kind
            {
                existing.until = until;
                return Ok(());
            }
            return Err(denied());
        }
        if book.len() >= 256 {
            return Err(denied());
        }
        book.insert(
            token.clone(),
            Grant {
                page,
                sid: Some(session_id.clone()),
                kind,
                until,
                used: false,
            },
        );
        Ok(())
    }
    pub fn claim(&self, page: u64, c: &CommandRequest) -> Result<Option<Instant>> {
        let (sid, keys) = match c {
            CommandRequest::SendMessage {
                session_id,
                attachment_tokens,
                attachments,
                ..
            } => {
                if !valid_attachments(attachments, attachment_tokens) {
                    return Err(denied());
                }
                (Some(session_id), attachment_tokens.as_slice())
            }
            CommandRequest::UploadAvatar {
                attachment_token, ..
            } => (None, std::slice::from_ref(attachment_token)),
            _ => return Ok(None),
        };
        let mut book = self.0.lock().map_err(|_| denied())?;
        let mut images = 0;
        let mut deadline = None;
        for (i, key) in keys.iter().enumerate() {
            let g = book.get(key).ok_or_else(stale_attachment)?;
            if g.used || g.until <= Instant::now() {
                return Err(stale_attachment());
            }
            images += usize::from(g.kind == Kind::Image);
            if keys[..i].contains(key)
                || images > MAX_IMAGES
                || g.page != page
                || g.sid.as_ref() != sid
            {
                return Err(denied());
            }
            deadline = Some(g.until.min(deadline.unwrap_or(g.until)));
        }
        for key in keys {
            book.get_mut(key).ok_or_else(denied)?.used = true;
        }
        Ok(deadline)
    }
    // Lane::authorized marks ambiguous writes UnknownSideEffectInFlight. Only a
    // definite rejection can release a reservation. Ack and dropped futures keep it spent.
    pub fn rejected(&self, page: u64, c: &CommandRequest, e: &ProtocolError) {
        if e.code == ErrorCode::UnknownSideEffectInFlight {
            return;
        }
        let (sid, keys) = match c {
            CommandRequest::SendMessage {
                session_id,
                attachment_tokens,
                ..
            } => (Some(session_id), attachment_tokens.as_slice()),
            CommandRequest::UploadAvatar {
                attachment_token, ..
            } => (None, std::slice::from_ref(attachment_token)),
            _ => return,
        };
        if let Ok(mut book) = self.0.lock() {
            for key in keys {
                if let Some(g) = book.get_mut(key)
                    && g.page == page
                    && g.sid.as_ref() == sid
                {
                    g.used = false;
                }
            }
        }
    }
}

pub async fn stage(
    peer: &Peer,
    page: u64,
    sid: Option<&SessionId>,
    source: Source,
    valid: &(dyn Fn() -> bool + Sync),
) -> Result<Picked> {
    let purpose = if sid.is_some() {
        Purpose::ComposerAttachment
    } else {
        Purpose::AvatarUpload
    };
    let Source {
        name,
        mime,
        kind,
        data,
    } = source;
    let byte_len = SafeU64::new(data.len() as u64).map_err(|_| invalid())?;
    if data.is_empty() || byte_len.get() > limit(purpose, kind, mime) || !valid() {
        return Err(denied());
    }
    let hash = Sha256Hex::new(crate::approval::hex(&Sha256::digest(&data)));
    let mut link = peer.private_link().await?;
    let Reply::MediaStarted { upload_id: id } = link
        .private(
            &Request::Begin {
                purpose,
                session_id: sid,
                asset_kind: kind,
                display_name: &name,
                mime_type: mime,
                byte_len,
                sha256: &hash,
            },
            valid,
        )
        .await?
    else {
        return Err(denied());
    };
    if !uuid::Uuid::parse_str(&id).is_ok_and(|v| !v.is_nil() && v.to_string() == id) {
        return Err(denied());
    }
    let transfer = async {
        let mut offset = SafeU64::ZERO;
        for chunk in data.chunks(MAX_MEDIA_CHUNK_BYTES as usize) {
            if !valid() {
                return Err(denied());
            }
            let request = Request::Append {
                upload_id: &id,
                offset,
                data_base64: base64(chunk),
            };
            let Reply::MediaProgress {
                upload_id,
                next_offset,
            } = link.private(&request, valid).await?
            else {
                return Err(denied());
            };
            if upload_id != id || next_offset.get() != offset.get() + chunk.len() as u64 {
                return Err(denied());
            }
            offset = next_offset;
        }
        if !valid() {
            return Err(denied());
        }
        let issued = Instant::now();
        let Reply::MediaStaged {
            attachment_token,
            purpose: p,
            asset_kind,
            sha256,
            byte_len: n,
            ttl_secs,
        } = link
            .private(&Request::Finish { upload_id: &id }, valid)
            .await?
        else {
            return Err(denied());
        };
        let until = issued + Duration::from_secs(ttl_secs.into());
        if p != purpose
            || kind != asset_kind
            || hash != sha256
            || byte_len != n
            || !(1..=300).contains(&ttl_secs)
            || until <= Instant::now()
            || !valid()
            || !peer.live()
        {
            return Err(denied());
        }
        peer.tokens.insert(
            &attachment_token,
            Grant {
                page,
                sid: sid.cloned(),
                kind,
                until,
                used: false,
            },
        )?;
        Ok(Picked {
            attachment_token,
            asset_kind,
            byte_len,
            display_name: name,
            mime_type: mime.into(),
        })
    }
    .await;
    if transfer.is_err() {
        let _: Result<Reply> = link
            .private(&Request::Abort { upload_id: &id }, &|| peer.live())
            .await;
    } else {
        link.park();
    }
    transfer
}

/// Streams a native WAV capture directly to `hex-daemon` over the authenticated private UDS
/// media channel (`AttachmentPurpose::VoiceAudio`, `<= 32 KiB` chunks, `<= 10 MiB` total)
/// without ever exposing raw audio bytes to WebView JS. Returns the single-use `audio_token`.
pub async fn stage_voice_audio(
    peer: &Peer,
    sid: Option<&SessionId>,
    wav: zeroize::Zeroizing<Vec<u8>>,
    valid: &(dyn Fn() -> bool + Sync),
) -> Result<String> {
    let data = wav.as_slice();
    if data.len() < 44
        || !data.starts_with(b"RIFF")
        || data.get(8..12) != Some(b"WAVE")
        || !valid()
        || !peer.live()
    {
        return Err(denied());
    }
    let byte_len = SafeU64::new(data.len() as u64).map_err(|_| invalid())?;
    if byte_len.get() > MAX_VOICE_AUDIO_BYTES {
        return Err(denied());
    }
    let hash = Sha256Hex::new(crate::approval::hex(&Sha256::digest(data)));
    let mut link = peer.private_link().await?;
    let Reply::MediaStarted { upload_id: id } = link
        .private(
            &Request::Begin {
                purpose: Purpose::VoiceAudio,
                session_id: sid,
                asset_kind: Kind::Document,
                display_name: "voice-capture.wav",
                mime_type: "audio/wav",
                byte_len,
                sha256: &hash,
            },
            valid,
        )
        .await?
    else {
        return Err(denied());
    };
    if !uuid::Uuid::parse_str(&id).is_ok_and(|v| !v.is_nil() && v.to_string() == id) {
        return Err(denied());
    }
    let transfer = async {
        let mut offset = SafeU64::ZERO;
        for chunk in data.chunks(MAX_MEDIA_CHUNK_BYTES as usize) {
            if !valid() {
                return Err(denied());
            }
            let request = Request::Append {
                upload_id: &id,
                offset,
                data_base64: base64(chunk),
            };
            let Reply::MediaProgress {
                upload_id,
                next_offset,
            } = link.private(&request, valid).await?
            else {
                return Err(denied());
            };
            if upload_id != id || next_offset.get() != offset.get() + chunk.len() as u64 {
                return Err(denied());
            }
            offset = next_offset;
        }
        if !valid() {
            return Err(denied());
        }
        let Reply::MediaStaged {
            attachment_token,
            purpose: p,
            asset_kind,
            sha256,
            byte_len: n,
            ttl_secs,
        } = link
            .private(&Request::Finish { upload_id: &id }, valid)
            .await?
        else {
            return Err(denied());
        };
        let token = attachment_token.as_str();
        let token_ok = !token.is_empty()
            && token.len() <= 256
            && token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c));
        if p != Purpose::VoiceAudio
            || asset_kind != Kind::Document
            || hash != sha256
            || byte_len != n
            || !(1..=300).contains(&ttl_secs)
            || !token_ok
            || !valid()
            || !peer.live()
        {
            return Err(denied());
        }
        Ok(attachment_token.into_inner())
    }
    .await;
    if transfer.is_err() {
        let _: Result<Reply> = link
            .private(&Request::Abort { upload_id: &id }, &|| peer.live())
            .await;
    } else {
        link.park();
    }
    transfer
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_document_limit_and_canonical_padding() -> std::io::Result<()> {
        let t = tempfile::tempdir()?;
        let root = t.path().canonicalize()?;
        let path = root.join("file.txt");
        std::fs::write(&path, vec![b'x'; COMPOSER_TEXT_DOCUMENT_BYTES as usize])?;
        assert!(Source::file(&path, Purpose::ComposerAttachment).is_ok());
        std::fs::File::options()
            .write(true)
            .open(&path)?
            .set_len(COMPOSER_TEXT_DOCUMENT_BYTES + 1)?;
        assert!(matches!(
            Source::file(&path, Purpose::ComposerAttachment),
            Err(Reason::TooLarge)
        ));
        let pdf = root.join("doc.pdf");
        let mut pdf_bytes = vec![b'x'; DOCUMENT_BYTES as usize];
        pdf_bytes[..5].copy_from_slice(b"%PDF-");
        std::fs::write(&pdf, pdf_bytes)?;
        assert!(Source::file(&pdf, Purpose::ComposerAttachment).is_ok());
        std::fs::File::options()
            .write(true)
            .open(&pdf)?
            .set_len(DOCUMENT_BYTES + 1)?;
        assert!(matches!(
            Source::file(&pdf, Purpose::ComposerAttachment),
            Err(Reason::TooLarge)
        ));
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(&[0; 32768]).len(), 43692);
        Ok(())
    }

    #[test]
    fn clipboard_requires_an_image_within_the_exact_composer_limit() {
        let mut data = vec![0; IMAGE_BYTES + 1];
        data[..6].copy_from_slice(b"GIF89a");
        assert!(matches!(Source::clipboard(data), Err(Reason::TooLarge)));
        let mut data = vec![0; IMAGE_BYTES];
        data[..6].copy_from_slice(b"GIF89a");
        assert!(Source::clipboard(data).is_ok());
        assert!(matches!(
            Source::clipboard(b"file://".to_vec()),
            Err(Reason::Unsupported)
        ));
    }

    #[test]
    fn rejected_send_can_retry_but_ack_and_ambiguous_write_are_spent()
    -> std::result::Result<(), String> {
        let book = Tokens::default();
        let sid = SessionId::new("s");
        let token = AttachmentToken::new("image");
        book.register_draft_token(7, &sid, Kind::Image, &token, Duration::from_secs(30))
            .map_err(|e| format!("{e:?}"))?;
        let cmd:CommandRequest=serde_json::from_value(serde_json::json!({"op":"send_message","session_id":sid,"text":"image","mentions":[],"attachments":[],"attachment_tokens":[token]})).map_err(|e|e.to_string())?;
        assert!(book.claim(7, &cmd).is_ok());
        let error = ProtocolError::new(ErrorCode::Unsupported, "Unsupported");
        book.rejected(8, &cmd, &error);
        assert!(book.claim(7, &cmd).is_err());
        book.rejected(7, &cmd, &error);
        assert!(book.claim(7, &cmd).is_ok());
        assert!(matches!(book.claim(7,&cmd),Err(e) if e.code==ErrorCode::ValidationFailed));
        Ok(())
    }
    #[test]
    fn expired_and_duplicate_token_cannot_be_redeemed() {
        let book = Tokens::default();
        let key = AttachmentToken::new("avatar");
        let cmd = CommandRequest::UploadAvatar {
            target: AvatarTarget::Bot {
                bot_id: "bot".into(),
            },
            attachment_token: key.clone(),
            crop: None,
        };
        let grant = |until| Grant {
            page: 1,
            sid: None,
            kind: Kind::Image,
            until,
            used: false,
        };
        assert!(book.insert(&key, grant(Instant::now())).is_ok());
        assert!(matches!(book.claim(1, &cmd),Err(e) if e.code==ErrorCode::ValidationFailed));
        let until = Instant::now() + Duration::from_secs(1);
        assert!(book.insert(&key, grant(until)).is_ok());
        assert!(book.insert(&key, grant(until)).is_err());
        assert!(book.claim(1, &cmd).is_ok());
        assert!(book.claim(1, &cmd).is_err());
        book.rejected(1, &cmd, &crate::bridge::unconfirmed());
        assert!(matches!(book.claim(1,&cmd),Err(e) if e.code==ErrorCode::ValidationFailed));
    }
}
