use super::{AssetStore, BeginMedia, Owner, Staged, files, image};
use crate::{Error, Result};
use hex_protocol::*;
use std::time::{Duration, Instant};

type Release = Box<dyn FnOnce()>;
type Pin = Box<dyn FnOnce(&AssetStore, Sha256Hex) -> Result<Release>>;
enum Publication {
    Pending(Pin),
    Pinned(Release),
}

// The synchronous command worker owns the pin across normalization, publication
// and the owner's commit. A plain AssetStore caller has no wire transaction.
thread_local! {
    static PUBLICATION: std::cell::Cell<Option<Publication>> = const { std::cell::Cell::new(None) };
}

impl AssetStore {
    pub(crate) fn track_avatar(
        pin: impl FnOnce(&AssetStore, Sha256Hex) -> Result<Release> + 'static,
    ) -> Result<impl Drop> {
        // A thread-local pin must never move into the SQLite writer closure.
        struct Guard(std::marker::PhantomData<std::rc::Rc<()>>);
        impl Drop for Guard {
            fn drop(&mut self) {
                if let Some(Publication::Pinned(release)) = PUBLICATION.take() {
                    release();
                }
            }
        }
        if let Some(active) = PUBLICATION.replace(Some(Publication::Pending(Box::new(pin)))) {
            PUBLICATION.set(Some(active));
            return Err(Error::Stale);
        }
        Ok(Guard(std::marker::PhantomData))
    }

    fn publish_avatar_bytes(&self, bytes: &[u8]) -> Result<Sha256Hex> {
        match PUBLICATION.take() {
            Some(Publication::Pending(pin)) => {
                let release = pin(self, Sha256Hex::new(files::digest(bytes)))?;
                PUBLICATION.set(Some(Publication::Pinned(release)));
            }
            Some(active) => {
                PUBLICATION.set(Some(active));
                return Err(Error::Stale);
            }
            None => {}
        }
        Ok(Sha256Hex::new(files::publish(&self.avatars, bytes)?))
    }

    pub fn import_remote_avatar(&self, bytes: &[u8], deadline: Instant) -> Result<Sha256Hex> {
        let png = image::Sips::remote_avatar(bytes, deadline)?;
        self.publish_avatar_bytes(&png)
    }

    pub(crate) fn unlink_avatar(&self, hash: &Sha256Hex) -> Result<bool> {
        super::attachments::unlink_checked(&self.avatars, hash.as_str())
    }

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
    #[cfg(test)]
    pub(crate) fn publish_fixture_avatar(&self, bytes: &[u8]) -> Result<Sha256Hex> {
        self.publish_avatar(bytes, SafeU64::ZERO)
            .map(|avatar| avatar.hash)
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
            hash: self.publish_avatar_bytes(bytes)?,
            mime_type: mime_type.into(),
            updated_at_ms,
        })
    }
}
