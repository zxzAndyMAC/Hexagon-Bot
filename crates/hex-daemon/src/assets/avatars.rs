use super::{AssetStore, BeginMedia, Owner, Staged, files, image};
use crate::{Error, Result};
use hex_protocol::*;
use std::time::Duration;

impl AssetStore {
    pub fn stage_avatar(&self, owner: Owner, bytes: &[u8], ttl: Duration) -> Result<Staged> {
        if bytes.len() as u64 > MAX_AVATAR_TOTAL_BYTES {
            return Err(Error::Invalid);
        }
        self.stage(
            owner,
            BeginMedia {
                purpose: AttachmentPurpose::AvatarUpload,
                asset_kind: AttachmentKind::Image,
                session_id: None,
                display_name: "avatar".into(),
                mime_type: "application/octet-stream".into(),
                sha256: Sha256Hex::new(files::digest(bytes)),
                byte_len: SafeU64::new(bytes.len() as u64).map_err(|_| Error::Invalid)?,
            },
            bytes,
            ttl,
        )
    }
    pub fn upload_avatar(
        &self,
        owner: Owner,
        token: &AttachmentToken,
        crop: Option<AvatarCrop>,
        updated_at_ms: SafeU64,
    ) -> Result<AvatarSpec> {
        let (_, bytes, _) = self.consume(owner, token, AttachmentPurpose::AvatarUpload, None)?;
        let output = self.normalizer.avatar(&bytes, crop)?;
        self.publish_avatar(&output, updated_at_ms)
    }
    pub(super) fn publish_avatar(
        &self,
        bytes: &[u8],
        updated_at_ms: SafeU64,
    ) -> Result<AvatarSpec> {
        if bytes.len() as u64 > MAX_AVATAR_TOTAL_BYTES {
            return Err(Error::Invalid);
        }
        let mime_type = match image::format(bytes) {
            Some("png") => "image/png",
            Some("gif") => "image/gif",
            _ => return Err(Error::Invalid),
        };
        Ok(AvatarSpec {
            hash: Sha256Hex::new(files::publish(&self.avatars, bytes)?),
            mime_type: mime_type.into(),
            updated_at_ms,
        })
    }
}
