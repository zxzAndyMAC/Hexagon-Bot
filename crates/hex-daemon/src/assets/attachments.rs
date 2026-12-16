use super::{AssetStore, BeginMedia, Owner, Staged, files, store::TicketSource};
use crate::{Error, Result};
use hex_protocol::{
    AttachmentKind, AttachmentPurpose, AttachmentToken, MessageAttachment, SafeU64,
    SessionDraftAttachment, SessionId, Sha256Hex,
};
use std::time::Duration;

pub struct ModelImage {
    pub bytes: Vec<u8>,
    pub mime_type: &'static str,
}
const SEND_CAP: u64 = 5 * 1024 * 1024 * 3 / 4 - 1024;
impl AssetStore {
    pub fn stage_attachment(
        &self,
        owner: Owner,
        session: &SessionId,
        name: &str,
        mime: &str,
        bytes: &[u8],
        ttl: Duration,
    ) -> Result<Staged> {
        self.stage(
            owner,
            BeginMedia {
                purpose: AttachmentPurpose::ComposerAttachment,
                session_id: Some(session.clone()),
                asset_kind: if super::image::format(bytes).is_some()
                    || mime.to_ascii_lowercase().starts_with("image/")
                {
                    AttachmentKind::Image
                } else {
                    AttachmentKind::Document
                },
                display_name: name.into(),
                mime_type: mime.into(),
                byte_len: SafeU64::new(bytes.len() as u64).map_err(|_| Error::Invalid)?,
                sha256: Sha256Hex::new(files::digest(bytes)),
            },
            bytes,
            ttl,
        )
    }
    pub fn consume_attachment(
        &self,
        owner: Owner,
        session: &SessionId,
        token: &AttachmentToken,
    ) -> Result<MessageAttachment> {
        self.consume_for_send(owner, session, token).map(|p| p.0)
    }
    /// Return fitted bytes only to the caller redeeming this exact session's ticket.
    pub fn consume_for_send(
        &self,
        owner: Owner,
        session: &SessionId,
        token: &AttachmentToken,
    ) -> Result<(MessageAttachment, Option<ModelImage>)> {
        let (asset, bytes) = self.consume_for_delivery(owner, session, token)?;
        let model = matches!(
            asset,
            MessageAttachment::StagedAsset {
                asset_kind: AttachmentKind::Image,
                ..
            }
        )
        .then_some(ModelImage {
            bytes,
            mime_type: "image/png",
        });
        Ok((asset, model))
    }

    pub(crate) fn consume_for_delivery(
        &self,
        owner: Owner,
        session: &SessionId,
        token: &AttachmentToken,
    ) -> Result<(MessageAttachment, Vec<u8>)> {
        let (src, backing) = self.take_composer_ticket(owner, token, session)?;
        let (mut bytes, manifest) = match backing {
            TicketSource::Persisted { asset } => {
                let MessageAttachment::StagedAsset {
                    ref attachment_id,
                    asset_kind,
                    byte_len,
                    ..
                } = asset
                else {
                    return Err(Error::Invalid);
                };
                let bytes =
                    self.read_persisted_for_delivery(attachment_id, asset_kind, byte_len.get())?;
                return Ok((asset, bytes));
            }
            TicketSource::Staged { part, manifest } => {
                let bytes = part.verified(src.byte_len.get(), src.sha256.as_str())?;
                part.unlink()?;
                (bytes, manifest)
            }
        };
        let mut preview_hash = None;
        let mut width = None;
        let mut height = None;
        let mut mime_type = src.mime_type;
        let mut model = None;
        if src.asset_kind == AttachmentKind::Image {
            let image = super::image::Decoded::open(&bytes, src.purpose)?;
            width = Some(image.width);
            height = Some(image.height);
            mime_type = format!(
                "image/{}",
                super::image::format(&bytes).ok_or(Error::Invalid)?
            );
            let fitted = image.fit(8000, SEND_CAP)?;
            let preview = image.fit(256, 256 * 1024)?;
            preview_hash = Some(Sha256Hex::new(files::publish(&self.previews, &preview)?));
            model = Some(fitted);
        }
        let mut folder_file_count = None;
        let mut folder_truncated = false;
        if let Some(manifest) = manifest {
            folder_file_count = Some(manifest.file_count);
            folder_truncated = manifest.folder_truncated;
            bytes = manifest.encode()?;
            mime_type = "inode/directory".into();
        }
        let asset = MessageAttachment::StagedAsset {
            attachment_id: files::publish(&self.attachments, &bytes)?,
            asset_kind: src.asset_kind,
            display_name: src.display_name,
            mime_type,
            byte_len: SafeU64::new(bytes.len() as u64).map_err(|_| Error::Invalid)?,
            width,
            height,
            preview_hash,
            folder_file_count,
            folder_truncated,
        };
        if serde_json::to_vec(&asset)
            .map_err(|_| Error::Invalid)?
            .len()
            >= 1024
        {
            return Err(Error::Invalid);
        }
        Ok((asset, model.unwrap_or(bytes)))
    }

    /// Reads an already-persisted attachment blob read-only by its verified content hash and
    /// normalizes images into metadata-stripped fitted PNG bytes identical to initial delivery.
    /// Returns `NotFound` fail-closed if the blob was cleaned up or is missing.
    pub(crate) fn read_persisted_for_delivery(
        &self,
        attachment_id: &str,
        asset_kind: AttachmentKind,
        expected_len: u64,
    ) -> Result<Vec<u8>> {
        if !files::valid_hash(attachment_id) {
            return Err(Error::Invalid);
        }
        let fd = nix::fcntl::openat(
            self.attachments.as_ref(),
            attachment_id,
            nix::fcntl::OFlag::O_RDONLY
                | nix::fcntl::OFlag::O_NOFOLLOW
                | nix::fcntl::OFlag::O_NONBLOCK
                | nix::fcntl::OFlag::O_CLOEXEC,
            nix::sys::stat::Mode::empty(),
        )
        .map_err(|e| match e {
            nix::errno::Errno::ENOENT => Error::Rpc(hex_protocol::ErrorCode::NotFound),
            _ => Error::Denied,
        })?;
        let file = std::fs::File::from(fd);
        let meta = file.metadata()?;
        use std::os::unix::fs::MetadataExt;
        if !meta.is_file()
            || meta.uid() != nix::unistd::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
            || meta.nlink() != 1
        {
            return Err(Error::Denied);
        }
        let bytes = files::verified(file, expected_len, attachment_id)?;
        if asset_kind == AttachmentKind::Image {
            let image = super::image::Decoded::open(&bytes, AttachmentPurpose::ComposerAttachment)?;
            return image.fit(8000, SEND_CAP);
        }
        Ok(bytes)
    }

    /// Zero-byte-read `O_NOFOLLOW` `fstatat` liveness probe for a persisted draft attachment.
    pub fn probe_persisted_blob(&self, attachment_id: &str, expected_byte_len: u64) -> bool {
        if !files::valid_hash(attachment_id) {
            return false;
        }
        let Ok(st) = nix::sys::stat::fstatat(
            self.attachments.as_ref(),
            attachment_id,
            nix::fcntl::AtFlags::AT_SYMLINK_NOFOLLOW,
        ) else {
            return false;
        };
        let is_reg = (nix::sys::stat::SFlag::from_bits_truncate(st.st_mode)
            & nix::sys::stat::SFlag::S_IFMT)
            == nix::sys::stat::SFlag::S_IFREG;
        is_reg
            && st.st_uid == nix::unistd::geteuid().as_raw()
            && (st.st_mode & 0o077) == 0
            && st.st_nlink == 1
            && st.st_size >= 0
            && (st.st_size as u64) == expected_byte_len
    }

    /// Unlinks an unreferenced persisted attachment blob by verified 64-char SHA-256 hex.
    pub fn unlink_persisted_attachment(&self, hash: &str) -> Result<bool> {
        unlink_checked(self.attachments.as_ref(), hash)
    }

    /// Unlinks an unreferenced persisted preview blob by verified 64-char SHA-256 hex.
    pub fn unlink_persisted_preview(&self, hash: &str) -> Result<bool> {
        unlink_checked(self.previews.as_ref(), hash)
    }

    /// Mints a zero-copy `resend_token` for a persisted [`SessionDraftAttachment`].
    pub fn mint_persisted_draft_ticket(
        &self,
        owner: Owner,
        session: &SessionId,
        draft: &SessionDraftAttachment,
    ) -> Result<AttachmentToken> {
        let staged = MessageAttachment::StagedAsset {
            attachment_id: draft.attachment_id.clone(),
            asset_kind: draft.asset_kind,
            display_name: draft.display_name.clone(),
            mime_type: draft.mime_type.clone(),
            byte_len: draft.byte_len,
            width: draft.width,
            height: draft.height,
            preview_hash: draft.preview_hash.clone(),
            folder_file_count: draft.folder_file_count,
            folder_truncated: draft.folder_truncated,
        };
        self.mint_persisted_ticket(owner, session, &staged)
    }

    /// Converts a materialized [`MessageAttachment::StagedAsset`] into a persisted draft record.
    pub fn into_draft_attachment(att: MessageAttachment) -> Result<SessionDraftAttachment> {
        let MessageAttachment::StagedAsset {
            attachment_id,
            asset_kind,
            display_name,
            mime_type,
            byte_len,
            width,
            height,
            preview_hash,
            folder_file_count,
            folder_truncated,
        } = att
        else {
            return Err(Error::Invalid);
        };
        Ok(SessionDraftAttachment {
            attachment_id,
            asset_kind,
            display_name,
            mime_type,
            byte_len,
            width,
            height,
            preview_hash,
            folder_file_count,
            folder_truncated,
            missing: false,
            resend_token: None,
        })
    }
}

pub(super) fn unlink_checked(dir: &std::fs::File, hash: &str) -> Result<bool> {
    if !files::valid_hash(hash) {
        return Err(Error::Invalid);
    }
    match nix::unistd::unlinkat(dir, hash, nix::unistd::UnlinkatFlags::NoRemoveDir) {
        Ok(()) => Ok(true),
        Err(nix::errno::Errno::ENOENT) => Ok(false),
        Err(_) => Err(Error::Denied),
    }
}
