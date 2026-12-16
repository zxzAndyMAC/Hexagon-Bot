//! On-demand read-only loader for `Contents/Resources/THIRD-PARTY-NOTICES.json`.
//!
//! Security & memory invariants:
//! - Hard byte cap: `<= 1 MiB` (`MAX_NOTICES_BYTES`).
//! - Opens with `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK`, regular file with `nlink == 1`.
//! - Zero static cache: loaded on demand and dropped after returning (0 B idle RAM).
//! - Non-packaged debug dev runs fall back to a minimal read-only structure; packaged `.app`
//!   bundles fail closed if the notices file is missing, symlinked, or oversized.

use crate::{Result, denied, invalid, unavailable};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

/// Maximum permitted byte size for `THIRD-PARTY-NOTICES.json` (`1 MiB`).
pub const MAX_NOTICES_BYTES: usize = 1024 * 1024;

/// Single third-party Rust crate or npm package notice entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoticePackage {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

fn default_bundled_source() -> String {
    "bundled".to_owned()
}

/// Structured open-source notices payload returned by `hex_read_third_party_notices`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThirdPartyNotices {
    pub schema_version: u32,
    #[serde(default)]
    pub generated_from_lock_sha256: String,
    #[serde(default = "default_bundled_source")]
    pub source: String,
    #[serde(default)]
    pub rust_crates: Vec<NoticePackage>,
    #[serde(default)]
    pub npm_packages: Vec<NoticePackage>,
}

impl ThirdPartyNotices {
    /// Minimal read-only fallback returned when running unpackaged in local development.
    #[must_use]
    pub fn dev_fallback() -> Self {
        Self {
            schema_version: 1,
            generated_from_lock_sha256: String::new(),
            source: "dev_fallback".to_owned(),
            rust_crates: Vec::new(),
            npm_packages: Vec::new(),
        }
    }
}

/// Derives `Contents/Resources/THIRD-PARTY-NOTICES.json` if `exe_path` lies inside a `.app` bundle.
#[must_use]
pub fn bundled_notices_path(exe_path: &Path) -> Option<PathBuf> {
    if !exe_path.is_absolute() {
        return None;
    }
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension()? != "app" {
        return None;
    }
    Some(contents_dir.join("Resources/THIRD-PARTY-NOTICES.json"))
}

/// Reads and validates a `THIRD-PARTY-NOTICES.json` file with `O_NOFOLLOW` and `<= 1 MiB` cap.
pub fn read_notices_file(path: &Path) -> Result<ThirdPartyNotices> {
    if !path.is_absolute() {
        return Err(denied());
    }
    let file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK | nix::libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| denied())?;
    let meta = file.metadata().map_err(|_| denied())?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > MAX_NOTICES_BYTES as u64 {
        return Err(denied());
    }
    let mut buf = Vec::new();
    file.take((MAX_NOTICES_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|_| denied())?;
    if buf.len() > MAX_NOTICES_BYTES {
        return Err(denied());
    }
    let parsed: ThirdPartyNotices = serde_json::from_slice(&buf).map_err(|_| invalid())?;
    if parsed.schema_version == 0 {
        return Err(invalid());
    }
    Ok(parsed)
}

/// Loads notices for a given executable path (`embedded = true` forbids dev fallback).
pub fn read_for_exe(exe_path: &Path, embedded: bool) -> Result<ThirdPartyNotices> {
    match bundled_notices_path(exe_path) {
        Some(path) => read_notices_file(&path),
        None if !embedded && cfg!(debug_assertions) => Ok(ThirdPartyNotices::dev_fallback()),
        None => Err(denied()),
    }
}

/// On-demand async loader invoked by `hex_read_third_party_notices` (0 B idle RAM).
pub async fn load() -> Result<ThirdPartyNotices> {
    crate::files::blocking(|| {
        let exe = std::env::current_exe().map_err(|_| unavailable())?;
        read_for_exe(&exe, crate::trust::EMBEDDED)
    })
    .await?
}
