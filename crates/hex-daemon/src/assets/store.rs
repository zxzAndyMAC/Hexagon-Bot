use super::files::{self, Part};
use crate::{Error, Result};
use hex_protocol::*;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::HashMap,
    fs::File,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use uuid::Uuid;

const LIFETIME: Duration = Duration::from_secs(300);
const IDLE: Duration = Duration::from_secs(60);
const DOCUMENT_LIMIT: u64 = 10 * 1024 * 1024;

/// Authenticated application and current daemon_instance_epoch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Owner {
    pub app: Uuid,
    pub epoch: SafeU64,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Connection {
    pub owner: Owner,
    pub conn_id: Uuid,
}
#[derive(Clone)]
pub struct BeginMedia {
    pub purpose: AttachmentPurpose,
    pub session_id: Option<SessionId>,
    pub asset_kind: AttachmentKind,
    pub display_name: String,
    pub mime_type: String,
    pub byte_len: SafeU64,
    pub sha256: Sha256Hex,
}
impl BeginMedia {
    fn validate(&self) -> Result<()> {
        use AttachmentKind::*;
        let max = match (self.purpose, self.asset_kind, &self.session_id) {
            (AttachmentPurpose::AvatarUpload, Image, None) => MAX_AVATAR_TOTAL_BYTES,
            (AttachmentPurpose::VoiceAudio, Document, session)
                if session.as_ref().is_none_or(|id| {
                    !id.as_str().trim().is_empty() && id.as_str().len() <= 128
                }) =>
            {
                MAX_VOICE_AUDIO_BYTES
            }
            (AttachmentPurpose::ComposerAttachment, kind, Some(id))
                if !id.as_str().trim().is_empty() && id.as_str().len() <= 128 =>
            {
                match kind {
                    Image => 20 * 1024 * 1024,
                    Document => DOCUMENT_LIMIT,
                    Folder => super::folder_index::FOLDER_BYTES as u64,
                }
            }
            _ => return Err(Error::Invalid),
        };
        let name = &self.display_name;
        let mime = &self.mime_type;
        if name.trim().is_empty()
            || !super::folder_index::safe(name)
            || self.byte_len == SafeU64::ZERO
            || self.byte_len.get() > max
            || !files::valid_hash(self.sha256.as_str())
            || mime.len() > 128
            || !mime
                .split_once('/')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('/'))
            || !mime
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/.+-".contains(&b))
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}
/// Source identity before normalization, bound to the token in memory.
pub struct Staged {
    pub token: AttachmentToken,
    pub purpose: AttachmentPurpose,
    pub asset_kind: AttachmentKind,
    pub sha256: Sha256Hex,
    pub byte_len: SafeU64,
    pub ttl_secs: u32,
}
struct Upload {
    finishing: bool,
    connection: Connection,
    source: BeginMedia,
    part: Arc<Part>,
    written: SafeU64,
    expires: Instant,
}
pub(super) enum TicketSource {
    Staged {
        part: Arc<Part>,
        manifest: Option<super::FolderContextManifest>,
    },
    Persisted {
        asset: MessageAttachment,
    },
}
struct Ticket {
    owner: Owner,
    source: BeginMedia,
    backing: TicketSource,
    expires: Instant,
}
#[derive(Default)]
struct StageBook {
    uploads: HashMap<Uuid, Upload>,
    tickets: HashMap<AttachmentToken, Ticket>,
}
impl StageBook {
    fn sweep(&mut self, now: Instant) {
        self.uploads.retain(|_, u| u.expires > now);
        self.tickets.retain(|_, t| t.expires > now);
    }
    fn remove(&mut self, c: Connection, id: Uuid) -> Result<Upload> {
        if self.uploads.get(&id).is_none_or(|u| u.connection != c) {
            return Err(Error::Denied);
        }
        self.uploads.remove(&id).ok_or(Error::Denied)
    }
}
pub struct AssetStore {
    pub(super) normalizer: Box<dyn super::ImageNormalizer + Send + Sync>,
    staging: Arc<File>,
    pub(super) avatars: Arc<File>,
    pub(super) attachments: Arc<File>,
    pub(super) previews: Arc<File>,
    book: Mutex<StageBook>,
}
impl AssetStore {
    /// Existing absolute daemon data root (normally ~/.hexagon/v2).
    pub fn open(root: &Path) -> Result<Self> {
        let dir = files::directory(root)?;
        let staging = files::private(&dir, "staging")?;
        files::sweep(&staging, Duration::ZERO)?;
        Ok(Self {
            normalizer: Box::new(super::Sips),
            staging,
            avatars: files::private(&dir, "avatars")?,
            attachments: files::private(&dir, "attachments")?,
            previews: files::private(&dir, "previews")?,
            book: Mutex::default(),
        })
    }
    fn book(&self) -> Result<MutexGuard<'_, StageBook>> {
        let mut book = self.book.lock().map_err(|_| Error::Stopped)?;
        book.sweep(Instant::now());
        Ok(book)
    }
    pub fn begin_media(&self, c: Connection, source: BeginMedia) -> Result<Uuid> {
        source.validate()?;
        let mut b = self.book()?;
        if b.uploads
            .values()
            .filter(|u| u.connection.owner.app == c.owner.app)
            .count()
            >= 8
        {
            return Err(Error::Denied);
        }
        let id = Uuid::now_v7();
        b.uploads.insert(
            id,
            Upload {
                connection: c,
                source,
                part: Arc::new(Part::new(&self.staging, &[])?),
                finishing: false,
                written: SafeU64::ZERO,
                expires: Instant::now() + IDLE,
            },
        );
        Ok(id)
    }
    /// Raw chunks for trusted in-process callers.
    pub fn append_media(
        &self,
        c: Connection,
        id: Uuid,
        offset: SafeU64,
        data: &[u8],
    ) -> Result<SafeU64> {
        let mut b = self.book()?;
        let u = b
            .uploads
            .get_mut(&id)
            .filter(|u| u.connection == c)
            .ok_or(Error::Denied)?;
        let next = offset
            .checked_add(data.len() as u64)
            .ok_or(Error::Invalid)?;
        if u.finishing
            || offset != u.written
            || data.is_empty()
            || data.len() as u64 > MAX_MEDIA_CHUNK_BYTES
            || next > u.source.byte_len
        {
            return Err(Error::Invalid);
        }
        if let Err(e) = u.part.append(data) {
            b.uploads.remove(&id);
            return Err(e);
        }
        u.expires = Instant::now() + IDLE;
        u.written = next;
        Ok(next)
    }
    pub fn abort_media(&self, c: Connection, id: Uuid) -> Result<()> {
        self.book()?.remove(c, id)?.part.unlink()
    }
    pub fn disconnect(&self, c: Connection) -> Result<()> {
        let mut result = Ok(());
        self.book()?.uploads.retain(|_, u| {
            if u.connection != c {
                return true;
            }
            if let Err(e) = u.part.unlink() {
                result = Err(e);
            }
            false
        });
        result
    }
    pub fn finish_media(&self, c: Connection, id: Uuid) -> Result<Staged> {
        self.finish(c, id, LIFETIME)
    }
    fn finish(&self, c: Connection, id: Uuid, ttl: Duration) -> Result<Staged> {
        // Keep the slot revocable and charged while the decoder runs outside the lock.
        let (src, part) = {
            let mut b = self.book()?;
            let u = b
                .uploads
                .get_mut(&id)
                .filter(|u| u.connection == c && !u.finishing)
                .ok_or(Error::Denied)?;
            if u.written != u.source.byte_len {
                b.uploads.remove(&id);
                return Err(Error::Invalid);
            }
            u.finishing = true;
            (u.source.clone(), u.part.clone())
        };
        let checked = self.validate_source(&src, &part);
        let mut b = self.book()?;
        b.remove(c, id)?;
        let manifest = checked?;
        let mut nonce = [0; 32];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| Error::Denied)?;
        let token = AttachmentToken::new(files::digest(&nonce));
        let staged = Staged {
            token: token.clone(),
            purpose: src.purpose,
            asset_kind: src.asset_kind,
            byte_len: src.byte_len,
            sha256: src.sha256.clone(),
            ttl_secs: ttl.as_secs() as u32,
        };

        if b.tickets
            .values()
            .filter(|t| t.owner.app == c.owner.app)
            .count()
            >= 64
        {
            return Err(Error::Denied);
        }
        b.tickets.insert(
            token,
            Ticket {
                owner: c.owner,
                source: src,
                backing: TicketSource::Staged { part, manifest },
                expires: Instant::now() + ttl,
            },
        );
        Ok(staged)
    }
    fn validate_source(
        &self,
        src: &BeginMedia,
        part: &Part,
    ) -> Result<Option<super::FolderContextManifest>> {
        let bytes = part.verified(src.byte_len.get(), src.sha256.as_str())?;
        match src.asset_kind {
            AttachmentKind::Folder if src.mime_type == "application/json" => {
                return super::FolderContextManifest::from_snapshot(&bytes).map(Some);
            }
            AttachmentKind::Image => self.normalizer.validate(&bytes, src.purpose)?,
            AttachmentKind::Document
                if super::image::format(&bytes).is_none()
                    && !src.mime_type.to_ascii_lowercase().starts_with("image/") => {}
            _ => return Err(Error::Invalid),
        }
        Ok(None)
    }
    pub(super) fn stage(
        &self,
        owner: Owner,
        source: BeginMedia,
        data: &[u8],
        ttl: Duration,
    ) -> Result<Staged> {
        if ttl.is_zero() || ttl > LIFETIME {
            return Err(Error::Invalid);
        }
        let c = Connection {
            owner,
            conn_id: Uuid::now_v7(),
        };
        let id = self.begin_media(c, source)?;
        let mut offset = SafeU64::ZERO;
        for chunk in data.chunks(MAX_MEDIA_CHUNK_BYTES as usize) {
            offset = self.append_media(c, id, offset, chunk)?;
        }
        self.finish(c, id, ttl)
    }
    fn take(&self, owner: Owner, token: &AttachmentToken) -> Result<Ticket> {
        self.book()?
            .tickets
            .remove(token)
            .filter(|t| t.owner == owner)
            .ok_or(Error::Denied)
    }
    pub(crate) fn peek_attachment_kind(
        &self,
        owner: Owner,
        session: &SessionId,
        token: &AttachmentToken,
    ) -> Result<AttachmentKind> {
        let book = self.book()?;
        let t = book
            .tickets
            .get(token)
            .filter(|t| {
                t.owner == owner
                    && t.source.purpose == AttachmentPurpose::ComposerAttachment
                    && t.source.session_id.as_ref() == Some(session)
            })
            .ok_or(Error::Denied)?;
        Ok(t.source.asset_kind)
    }
    pub fn cancel(&self, owner: Owner, token: &AttachmentToken) -> Result<()> {
        match self.take(owner, token)?.backing {
            TicketSource::Staged { part, .. } => part.unlink(),
            TicketSource::Persisted { .. } => Ok(()),
        }
    }
    /// Mints an ephemeral session-bound `resend_token` backed by an already-persisted blob
    /// (zero disk copy). Replaces any prior persisted ticket for `(owner, session, attachment_id)`.
    pub fn mint_persisted_ticket(
        &self,
        owner: Owner,
        session: &SessionId,
        asset: &MessageAttachment,
    ) -> Result<AttachmentToken> {
        let MessageAttachment::StagedAsset {
            attachment_id,
            asset_kind,
            display_name,
            mime_type,
            byte_len,
            ..
        } = asset
        else {
            return Err(Error::Invalid);
        };
        if !files::valid_hash(attachment_id) || *byte_len == SafeU64::ZERO {
            return Err(Error::Invalid);
        }
        let mut b = self.book()?;
        b.tickets.retain(|_, t| {
            !(t.owner == owner
                && t.source.session_id.as_ref() == Some(session)
                && matches!(
                    &t.backing,
                    TicketSource::Persisted {
                        asset: MessageAttachment::StagedAsset { attachment_id: id, .. }
                    } if id == attachment_id
                ))
        });
        if b.tickets
            .values()
            .filter(|t| t.owner.app == owner.app)
            .count()
            >= 64
        {
            return Err(Error::Denied);
        }
        let mut nonce = [0; 32];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| Error::Denied)?;
        let token = AttachmentToken::new(files::digest(&nonce));
        let source = BeginMedia {
            purpose: AttachmentPurpose::ComposerAttachment,
            session_id: Some(session.clone()),
            asset_kind: *asset_kind,
            display_name: display_name.clone(),
            mime_type: mime_type.clone(),
            byte_len: *byte_len,
            sha256: Sha256Hex::new(attachment_id.clone()),
        };
        b.tickets.insert(
            token.clone(),
            Ticket {
                owner,
                source,
                backing: TicketSource::Persisted {
                    asset: asset.clone(),
                },
                expires: Instant::now() + LIFETIME,
            },
        );
        Ok(token)
    }
    /// Returns `true` if any active staged or persisted ticket references `sha256`.
    pub fn has_active_ticket_for_hash(&self, sha256: &str) -> Result<bool> {
        if !files::valid_hash(sha256) {
            return Ok(false);
        }
        let b = self.book()?;
        Ok(book_references_hash(&b, sha256))
    }
    /// Atomically verifies zero active tickets reference `hash` and unlinks the persisted
    /// attachment blob while holding `self.book()` (eliminates GC TOCTOU races).
    /// Returns `Ok(None)` when retained in use, or `Ok(Some(unlinked))` otherwise.
    pub fn unlink_persisted_attachment_if_unused(&self, hash: &str) -> Result<Option<bool>> {
        if !files::valid_hash(hash) {
            return Err(Error::Invalid);
        }
        let b = self.book()?;
        if book_references_hash(&b, hash) {
            return Ok(None);
        }
        super::attachments::unlink_checked(self.attachments.as_ref(), hash).map(Some)
    }
    /// Atomically verifies zero active tickets reference `hash` and unlinks the persisted
    /// preview blob while holding `self.book()` (eliminates GC TOCTOU races).
    pub fn unlink_persisted_preview_if_unused(&self, hash: &str) -> Result<Option<bool>> {
        if !files::valid_hash(hash) {
            return Err(Error::Invalid);
        }
        let b = self.book()?;
        if book_references_hash(&b, hash) {
            return Ok(None);
        }
        super::attachments::unlink_checked(self.previews.as_ref(), hash).map(Some)
    }
    /// Consumes a volatile `AttachmentPurpose::VoiceAudio` upload once and immediately unlinks it.
    pub fn consume_voice_audio(
        &self,
        owner: Owner,
        token: &AttachmentToken,
        sid: Option<&SessionId>,
    ) -> Result<Vec<u8>> {
        self.consume(owner, token, AttachmentPurpose::VoiceAudio, sid)
            .map(|(_, bytes, _)| bytes)
    }

    pub(super) fn consume(
        &self,
        owner: Owner,
        token: &AttachmentToken,
        purpose: AttachmentPurpose,
        sid: Option<&SessionId>,
    ) -> Result<(BeginMedia, Vec<u8>, Option<super::FolderContextManifest>)> {
        let t = self.take(owner, token)?;
        let src = t.source;
        if src.purpose != purpose || src.session_id.as_ref() != sid {
            return Err(Error::Denied);
        }
        let TicketSource::Staged { part, manifest } = t.backing else {
            return Err(Error::Denied);
        };
        let bytes = part.verified(src.byte_len.get(), src.sha256.as_str())?;
        part.unlink()?;
        Ok((src, bytes, manifest))
    }
    pub(super) fn take_composer_ticket(
        &self,
        owner: Owner,
        token: &AttachmentToken,
        sid: &SessionId,
    ) -> Result<(BeginMedia, TicketSource)> {
        let t = self.take(owner, token)?;
        if t.source.purpose != AttachmentPurpose::ComposerAttachment
            || t.source.session_id.as_ref() != Some(sid)
        {
            return Err(Error::Denied);
        }
        Ok((t.source, t.backing))
    }
    pub fn sweep_expired(&self, now: Instant) -> Result<()> {
        self.book()?.sweep(now);
        // Failed unlinks remain recognizable on disk. Live parts hold exclusive locks.
        files::sweep(&self.staging, Duration::ZERO)?;
        files::sweep(&self.avatars, LIFETIME)?;
        files::sweep(&self.previews, LIFETIME)?;
        files::sweep(&self.attachments, LIFETIME)
    }
}

fn book_references_hash(b: &StageBook, sha256: &str) -> bool {
    b.tickets.values().any(|t| {
        t.source.sha256.as_str() == sha256
            || matches!(
                &t.backing,
                TicketSource::Persisted {
                    asset: MessageAttachment::StagedAsset {
                        attachment_id,
                        preview_hash,
                        ..
                    }
                } if attachment_id == sha256
                    || preview_hash.as_ref().is_some_and(|p| p.as_str() == sha256)
            )
    })
}
