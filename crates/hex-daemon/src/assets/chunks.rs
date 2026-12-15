use super::Connection;
use super::{AssetStore, files, image};
use crate::{Error, Result};
use hex_protocol::*;
use nix::fcntl::OFlag;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub enum MediaKind {
    Avatar,
    AttachmentPreview,
}

impl AssetStore {
    pub fn read_chunk(
        &self,
        kind: MediaKind,
        hash: &Sha256Hex,
        offset: SafeU64,
        max_bytes: SafeU64,
    ) -> Result<QueryResponse> {
        if !files::valid_hash(hash.as_str())
            || !(1..=MAX_MEDIA_CHUNK_BYTES).contains(&max_bytes.get())
        {
            return Err(Error::Invalid);
        }
        let dir = match kind {
            MediaKind::Avatar => &self.avatars,
            MediaKind::AttachmentPreview => &self.previews,
        };
        let f = files::file(dir, hash.as_str(), OFlag::O_RDONLY)?;
        let len = f.metadata()?.len();
        if offset.get() >= len || len > MAX_AVATAR_TOTAL_BYTES {
            return Err(Error::Invalid);
        }
        let data = files::verified(f, len, hash.as_str())?;
        let mime_type = match (kind, image::format(&data)) {
            (_, Some("png")) => "image/png",
            (MediaKind::Avatar, Some("gif")) => "image/gif",
            _ => return Err(Error::Invalid),
        }
        .into();
        let total_bytes = SafeU64::new(len).map_err(|_| Error::Invalid)?;
        let end = offset
            .checked_add(max_bytes.get())
            .ok_or(Error::Invalid)?
            .min(total_bytes);
        let done = end == total_bytes;
        let next_offset = (!done).then_some(end);
        let data_base64 = base64(&data[offset.get() as usize..end.get() as usize])?;
        Ok(match kind {
            MediaKind::Avatar => QueryResponse::AvatarChunk {
                avatar_hash: hash.clone(),
                mime_type,
                total_bytes,
                offset,
                data_base64,
                next_offset,
                done,
            },
            MediaKind::AttachmentPreview => QueryResponse::AttachmentPreviewChunk {
                preview_hash: hash.clone(),
                mime_type,
                total_bytes,
                offset,
                data_base64,
                next_offset,
                done,
            },
        })
    }
}
// D40 temporary exception: the first P2 wire change must replace browser.rs:1150 with this codec.
pub(crate) fn base64(bytes: &[u8]) -> Result<String> {
    if bytes.is_empty() || bytes.len() as u64 > MAX_MEDIA_CHUNK_BYTES {
        return Err(Error::Invalid);
    }
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for part in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=part.len()].copy_from_slice(part);
        let n = u32::from_be_bytes(word);
        for i in 0..4 {
            out.push(if i <= part.len() {
                TABLE[((n >> (18 - i * 6)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    Ok(out)
}

pub(crate) fn decode_base64(encoded: &str) -> Result<Vec<u8>> {
    let len = encoded.len();
    if len == 0 || len > MAX_MEDIA_CHUNK_BYTES.div_ceil(3) as usize * 4 || !len.is_multiple_of(4) {
        return Err(Error::Invalid);
    }
    let data = encoded.trim_end_matches('=');
    let pad = len - data.len();
    if pad > 2 || len / 4 * 3 - pad > MAX_MEDIA_CHUNK_BYTES as usize {
        return Err(Error::Invalid);
    }
    let mut bytes = Vec::with_capacity(len / 4 * 3 - pad);
    let mut bits = 0;
    let mut word = 0u16;
    for b in data.bytes() {
        let digit = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(Error::Invalid),
        };
        word = (word << 6) | u16::from(digit);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((word >> bits) as u8);
        }
    }
    if word & ((1 << bits) - 1) != 0 {
        return Err(Error::Invalid);
    }
    Ok(bytes)
}
impl AssetStore {
    pub fn append_media_base64(
        &self,
        c: Connection,
        id: Uuid,
        offset: SafeU64,
        data: &str,
    ) -> Result<SafeU64> {
        self.append_media(c, id, offset, &decode_base64(data)?)
    }
}
