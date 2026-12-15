//! Trusted host staging. The wire layer supplies authenticated ownership and
//! checks access to the corresponding avatar or message before serving chunks.
mod attachments;
mod avatars;
pub(crate) mod chunks;
mod files;
mod folder_index;
mod gif;
mod image;
mod image_gen;
mod store;

pub use attachments::ModelImage;
pub use chunks::MediaKind;
pub use folder_index::{EntryKind, FolderContextManifest, FolderEntry, FolderSnapshotInput};
pub use image::{ImageNormalizer, Sips};
pub use image_gen::{AvatarPrompt, GENERATION_PATH, GENERATION_SIZE, ImageGenTransport};
pub use store::{AssetStore, BeginMedia, Connection, Owner, Staged};
#[cfg(test)]
mod lifecycle;
