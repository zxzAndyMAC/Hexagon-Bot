//! Devin local versioned-symlink verification and honest `UnsupportedUpstream` gate.
//!
//! Security invariants (`INV-P1BC-11`):
//! - NEVER launch an unisolated shared `devin daemon`.
//! - NEVER report false green `Ready` for Devin.
//! - NEVER mix Devin Cloud (`wss://api.devin.ai/acp/live`) into local Worktree backends.

use crate::AgentError;
use hex_core::{ContentDigest, Sha256};
use std::fs::{File, Metadata};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Authoritative reason projected when Devin is installed locally without verified daemon isolation.
pub const DEVIN_UNSUPPORTED_REASON: &str = "Shared devin daemon isolation unverified";

/// Forbidden Devin Cloud WebSocket ACP endpoint that MUST NEVER be mixed into local Worktrees.
pub const DEVIN_CLOUD_ACP_URL: &str = "wss://api.devin.ai/acp/live";

/// Honest local readiness outcome for Devin (intentionally has NO `Ready` variant).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevinLocalReadiness {
    InstallRequired,
    UnsupportedUpstream { reason: String },
}

/// Verified versioned local Devin binary resolved from `~/.local/bin/devin`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedDevinBinary {
    pub symlink_path: PathBuf,
    pub target_path: PathBuf,
    pub version: String,
    pub sha256: ContentDigest,
}

/// Fail-closed verification failures for Devin binary and endpoint inspection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevinVerificationError {
    Missing,
    SymlinkEscape,
    UnsafeParentPermissions,
    NotRegularExecutable,
    HashMismatch,
    CloudEndpointForbidden,
    Io,
}

fn current_euid() -> Option<u32> {
    static EUID: OnceLock<Option<u32>> = OnceLock::new();
    *EUID.get_or_init(|| {
        let out = Command::new("/usr/bin/id")
            .arg("-u")
            .env_clear()
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = std::str::from_utf8(&out.stdout).ok()?;
        out.status
            .success()
            .then(|| text.trim().parse().ok())
            .flatten()
    })
}

fn identity(meta: &Metadata) -> (u64, u64, i64, i64) {
    (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec())
}

fn valid_version_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 64
        && !seg.starts_with('.')
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn verify_owned_dir_chain(
    home: &Path,
    leaf_dir: &Path,
    euid: u32,
) -> std::result::Result<(), DevinVerificationError> {
    use DevinVerificationError::{SymlinkEscape, UnsafeParentPermissions};
    let rel = leaf_dir.strip_prefix(home).map_err(|_| SymlinkEscape)?;
    let mut cur = home.to_path_buf();
    let check_dir = |p: &Path| {
        let meta = p.symlink_metadata().map_err(|_| UnsafeParentPermissions)?;
        if !meta.is_dir() || meta.uid() != euid || meta.mode() & 0o022 != 0 {
            return Err(UnsafeParentPermissions);
        }
        Ok(())
    };
    check_dir(&cur)?;
    for comp in rel.components() {
        let Component::Normal(part) = comp else {
            return Err(SymlinkEscape);
        };
        cur.push(part);
        check_dir(&cur)?;
    }
    Ok(())
}

/// Strictly rejects Devin Cloud (`wss://api.devin.ai/...`) or any remote URL from local Worktrees.
pub fn reject_cloud_endpoint(input: &str) -> std::result::Result<(), DevinVerificationError> {
    let lower = input.trim().to_ascii_lowercase();
    if lower.starts_with("wss://")
        || lower.starts_with("ws://")
        || lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.contains("api.devin.ai")
    {
        return Err(DevinVerificationError::CloudEndpointForbidden);
    }
    Ok(())
}

/// Inspects `~/.local/bin/devin -> ~/.local/share/devin/cli/_versions/<ver>/bin/devin`:
/// verifies trusted parent directory ownership (`uid == euid`), non-group/world-writable
/// permissions (`mode & 0o022 == 0`), regular executable target (`O_NOFOLLOW`), and SHA-256.
pub fn verify_versioned_symlink(
    home: &Path,
    expected_sha256: Option<ContentDigest>,
) -> std::result::Result<VerifiedDevinBinary, DevinVerificationError> {
    use DevinVerificationError::*;
    let euid = current_euid().ok_or(Io)?;
    let canonical_home = home.canonicalize().map_err(|_| UnsafeParentPermissions)?;
    let symlink_path = canonical_home.join(".local/bin/devin");
    if let Some(raw) = symlink_path.to_str() {
        reject_cloud_endpoint(raw)?;
    }
    let link_meta = match symlink_path.symlink_metadata() {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(Missing),
        Err(_) => return Err(Io),
    };
    if link_meta.uid() != euid {
        return Err(UnsafeParentPermissions);
    }
    verify_owned_dir_chain(&canonical_home, &canonical_home.join(".local/bin"), euid)?;
    let target_path = symlink_path.canonicalize().map_err(|_| SymlinkEscape)?;
    let rel = target_path
        .strip_prefix(canonical_home.join(".local/share/devin/cli/_versions"))
        .map_err(|_| SymlinkEscape)?;
    let mut parts = rel.components();
    let version = match parts.next() {
        Some(Component::Normal(v)) => v
            .to_str()
            .filter(|s| valid_version_segment(s))
            .ok_or(SymlinkEscape)?
            .to_owned(),
        _ => return Err(SymlinkEscape),
    };
    if !matches!(parts.next(), Some(Component::Normal(b)) if b == "bin")
        || !matches!(parts.next(), Some(Component::Normal(f)) if f == "devin")
        || parts.next().is_some()
    {
        return Err(SymlinkEscape);
    }
    verify_owned_dir_chain(
        &canonical_home,
        target_path.parent().ok_or(SymlinkEscape)?,
        euid,
    )?;
    let mut file = File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&target_path)
        .map_err(|_| NotRegularExecutable)?;
    let meta = file.metadata().map_err(|_| Io)?;
    let live = target_path.symlink_metadata().map_err(|_| Io)?;
    if !meta.is_file()
        || meta.uid() != euid
        || meta.mode() & 0o111 == 0
        || meta.mode() & 0o022 != 0
        || (live.dev(), live.ino()) != (meta.dev(), meta.ino())
    {
        return Err(NotRegularExecutable);
    }
    let before = identity(&meta);
    let (mut hasher, mut buf) = (Sha256::new(), [0u8; 32768]);
    loop {
        let n = file.read(&mut buf).map_err(|_| Io)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    if identity(&file.metadata().map_err(|_| Io)?) != before {
        return Err(HashMismatch);
    }
    let sha256 = hasher.finalize();
    if expected_sha256.is_some_and(|exp| exp != sha256) {
        return Err(HashMismatch);
    }
    Ok(VerifiedDevinBinary {
        symlink_path,
        target_path,
        version,
        sha256,
    })
}

/// Evaluates honest local readiness for Devin: returns `InstallRequired` when absent,
/// and strictly `UnsupportedUpstream` otherwise — NEVER `Ready`.
#[must_use]
pub fn assess_local_readiness(
    home: &Path,
    expected_sha256: Option<ContentDigest>,
) -> DevinLocalReadiness {
    match verify_versioned_symlink(home, expected_sha256) {
        Err(DevinVerificationError::Missing) => DevinLocalReadiness::InstallRequired,
        Ok(_) | Err(_) => DevinLocalReadiness::UnsupportedUpstream {
            reason: DEVIN_UNSUPPORTED_REASON.to_owned(),
        },
    }
}

/// Fail-closed launch gate: local shared `devin daemon` execution is strictly forbidden.
#[must_use]
pub const fn deny_local_launch() -> AgentError {
    AgentError::Denied
}
