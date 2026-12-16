//! Ed25519 manifest signature verification, compile-time pubkey pinning, and availability projection.

use std::{
    collections::VecDeque,
    fmt::Write as FmtWrite,
    fs::{self, File},
    io::{ErrorKind, Write as IoWrite},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use hex_agent::live::{
    DEFAULT_MAX_DOWNLOAD_BYTES, TransferError, TransferPolicy, TurnCancel,
    download_stream_bounded_blocking,
};
use hex_core::upgrade_manifest::{
    MANIFEST_SCHEMA_VERSION, SIGNING_DOMAIN, UpgradeEligibilityError,
    canonical_signing_bytes_from_json, parse_semver, validate_upgrade_eligibility,
};
use hex_protocol::{
    AppUpdateAvailability, PROTOCOL_VERSION, SafeU64, Sha256Hex, UpgradeRollbackReason,
};
use ring::digest::{Context as Sha256Context, SHA256};
use ring::signature::{ED25519, UnparsedPublicKey};
use serde::Deserialize;

use crate::upgrade::extract::ROOT_APP_DIR;
use crate::{Error, Result};

const PINNED_PUBKEY_HEX: Option<&str> = option_env!("HEX_RELEASE_ED25519_PUBKEY_HEX");
const DEFAULT_MANIFEST_URL: Option<&str> = option_env!("HEX_RELEASE_MANIFEST_URL");

/// In-memory test/dev override supplied ONLY via `HostServices` (never disk or runtime env).
#[derive(Clone, Debug)]
pub struct AppUpdateHostConfig {
    pub manifest_url: String,
    pub ed25519_pubkey_hex: String,
    pub policy: TransferPolicy,
    pub current_version_override: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum RuntimeOverlay {
    Downloading {
        target_version: String,
        started_at_ms: u64,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        updated_at_ms: u64,
    },
    StagedVerified {
        target_version: String,
        binary_digest: Sha256Hex,
        total_bytes: u64,
        updated_at_ms: u64,
    },
    RolledBack {
        failed_target_ver: String,
        reason: UpgradeRollbackReason,
        rolled_back_at_ms: u64,
    },
}

impl RuntimeOverlay {
    pub(crate) fn downloading(
        ver: &str,
        started_at_ms: u64,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        updated_at_ms: u64,
    ) -> Self {
        Self::Downloading {
            target_version: ver.to_owned(),
            started_at_ms,
            downloaded_bytes,
            total_bytes,
            updated_at_ms,
        }
    }
    pub(crate) fn rolled_back(ver: String, reason: UpgradeRollbackReason) -> Self {
        Self::RolledBack {
            failed_target_ver: ver,
            reason,
            rolled_back_at_ms: super::now().unwrap_or(0),
        }
    }
}

pub(crate) fn verify_eligible_manifest(
    raw: &[u8],
    pk: &[u8; 32],
    url: &str,
    current_ver: &str,
    want_ver: &str,
    want_sha: &Sha256Hex,
    last_rb: Option<&str>,
) -> std::result::Result<VerifiedManifest, StageErr> {
    let m = verify_signed_manifest(raw, pk, url).map_err(|_| StageErr::Signature)?;
    let ok = validate_upgrade_eligibility(
        current_ver,
        &m.version,
        m.min_protocol_version,
        PROTOCOL_VERSION,
        last_rb,
    )
    .is_ok();
    if m.version != want_ver || m.payload_sha256 != *want_sha || !ok {
        return Err(StageErr::Digest);
    }
    Ok(m)
}

#[derive(Deserialize)]
struct RawManifest {
    schema_version: u32,
    version: String,
    channel: String,
    #[serde(default)]
    min_protocol_version: u32,
    published_at_ms: Option<u64>,
    #[serde(default)]
    release_notes: Vec<String>,
    public_key_hex: Option<String>,
    payload: RawPayload,
    signature: Option<RawSignature>,
}

#[derive(Deserialize)]
struct RawPayload {
    sha256: String,
    size_bytes: u64,
    url: Option<String>,
    filename: Option<String>,
}

#[derive(Deserialize)]
struct RawSignature {
    algorithm: String,
    domain: String,
    signature_hex: String,
}

pub(crate) struct VerifiedManifest {
    pub version: String,
    pub channel: String,
    pub min_protocol_version: u32,
    pub published_at_ms: Option<u64>,
    pub release_notes: Vec<String>,
    pub payload_sha256: Sha256Hex,
    pub payload_bytes: u64,
    pub payload_url: String,
}

pub(crate) fn safe_u64(n: u64) -> Result<SafeU64> {
    SafeU64::new(n).map_err(|_| Error::Invalid)
}
pub(crate) fn decode_hex_fixed<const N: usize>(hex_str: &str) -> Result<[u8; N]> {
    let s = hex_str.trim();
    if s.len() != N * 2 || !s.is_ascii() {
        return Err(Error::Denied);
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).map_err(|_| Error::Denied)?;
    }
    Ok(out)
}

pub(crate) fn encode_hex_lower(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(&mut out, "{b:02x}");
            out
        })
}

pub(crate) fn resolve_config(
    cfg: Option<&AppUpdateHostConfig>,
) -> Result<(String, [u8; 32], TransferPolicy, String)> {
    match cfg {
        Some(c) => Ok((
            c.manifest_url.clone(),
            decode_hex_fixed::<32>(&c.ed25519_pubkey_hex)?,
            c.policy,
            c.current_version_override
                .clone()
                .unwrap_or_else(|| super::VERSION.to_owned()),
        )),
        None => Ok((
            DEFAULT_MANIFEST_URL.ok_or(Error::Denied)?.to_owned(),
            decode_hex_fixed::<32>(PINNED_PUBKEY_HEX.ok_or(Error::Denied)?)?,
            TransferPolicy::production(),
            super::VERSION.to_owned(),
        )),
    }
}

pub(crate) fn valid_target_version(ver: &str) -> Result<()> {
    let ok = !ver.is_empty()
        && ver.len() <= 64
        && !ver.contains(['/', '\\', '\0'])
        && !ver.contains("..")
        && parse_semver(ver).is_ok();
    ok.then_some(()).ok_or(Error::Invalid)
}

pub(crate) fn verify_signed_manifest(
    raw: &[u8],
    pinned_pk: &[u8; 32],
    manifest_url: &str,
) -> Result<VerifiedManifest> {
    let raw_json = std::str::from_utf8(raw).map_err(|_| Error::Invalid)?;
    let parsed: RawManifest = serde_json::from_str(raw_json).map_err(|_| Error::Invalid)?;
    let sig = parsed.signature.as_ref().ok_or(Error::Denied)?;
    if sig.algorithm != "ed25519-rfc8032" || sig.domain != SIGNING_DOMAIN {
        return Err(Error::Denied);
    }
    if let Some(ref embedded) = parsed.public_key_hex
        && decode_hex_fixed::<32>(embedded)? != *pinned_pk
    {
        return Err(Error::Denied);
    }
    let sig_bytes = decode_hex_fixed::<64>(&sig.signature_hex)?;
    let canonical = canonical_signing_bytes_from_json(raw_json).map_err(|_| Error::Invalid)?;
    UnparsedPublicKey::new(&ED25519, pinned_pk)
        .verify(&canonical, &sig_bytes)
        .map_err(|_| Error::Denied)?;
    if parsed.schema_version != MANIFEST_SCHEMA_VERSION
        || parsed.min_protocol_version == 0
        || parsed.payload.size_bytes == 0
        || parsed.payload.size_bytes > DEFAULT_MAX_DOWNLOAD_BYTES
    {
        return Err(Error::Invalid);
    }
    valid_target_version(&parsed.version)?;
    let sha = decode_hex_fixed::<32>(&parsed.payload.sha256)?;
    let payload_sha256 = Sha256Hex::new(encode_hex_lower(&sha));
    let payload_url = match (&parsed.payload.url, &parsed.payload.filename) {
        (Some(u), _)
            if !u.contains('@') && (u.starts_with("https://") || u.starts_with("http://")) =>
        {
            u.clone()
        }
        (Some(_), _) => return Err(Error::Denied),
        (None, Some(name))
            if !name.is_empty() && !name.contains(['/', '\\', '\0']) && !name.contains("..") =>
        {
            let base = manifest_url.rsplit_once('/').ok_or(Error::Invalid)?.0;
            format!("{base}/{name}")
        }
        _ => return Err(Error::Invalid),
    };
    Ok(VerifiedManifest {
        version: parsed.version,
        channel: parsed.channel,
        min_protocol_version: parsed.min_protocol_version,
        published_at_ms: parsed.published_at_ms,
        release_notes: parsed.release_notes.into_iter().take(32).collect(),
        payload_sha256,
        payload_bytes: parsed.payload.size_bytes,
        payload_url,
    })
}

pub(crate) fn build_availability(
    current_version: String,
    m: VerifiedManifest,
    last_rb: Option<&str>,
) -> Result<AppUpdateAvailability> {
    let (update_available, blocked_rolled_back) = match validate_upgrade_eligibility(
        &current_version,
        &m.version,
        m.min_protocol_version,
        PROTOCOL_VERSION,
        last_rb,
    ) {
        Ok(_) => (true, false),
        Err(UpgradeEligibilityError::TargetPreviouslyRolledBack { .. }) => (false, true),
        Err(_) => (false, false),
    };
    Ok(AppUpdateAvailability {
        current_version,
        latest_version: Some(m.version),
        update_available,
        release_notes: m.release_notes,
        published_at_ms: m.published_at_ms.map(safe_u64).transpose()?,
        payload_bytes: Some(safe_u64(m.payload_bytes)?),
        payload_sha256: Some(m.payload_sha256),
        min_protocol_version: m.min_protocol_version,
        channel: m.channel,
        blocked_rolled_back,
        checked_at_ms: safe_u64(super::now()?)?,
    })
}

pub(crate) fn validate_archive_path(raw: &str, is_dir: bool) -> Result<Vec<String>> {
    if raw.is_empty()
        || raw.contains(['\0', '\\'])
        || raw.starts_with('/')
        || (!is_dir && raw.ends_with('/'))
    {
        return Err(Error::Denied);
    }
    let trimmed = if is_dir {
        raw.trim_end_matches('/')
    } else {
        raw
    };
    let comps: Vec<String> = trimmed
        .split('/')
        .map(|s| {
            (!s.is_empty() && s != "." && s != "..")
                .then(|| s.to_owned())
                .ok_or(Error::Denied)
        })
        .collect::<Result<_>>()?;
    if comps.first().map(String::as_str) != Some(ROOT_APP_DIR) || (!is_dir && comps.len() < 2) {
        return Err(Error::Denied);
    }
    Ok(comps)
}

pub(crate) fn validate_archive_symlink(entry_comps: &[String], target: &str) -> Result<()> {
    if entry_comps.len() < 2
        || target.is_empty()
        || target.contains(['\0', '\\'])
        || target.starts_with('/')
    {
        return Err(Error::Denied);
    }
    let (mut depth, mut seen_normal) = (entry_comps.len() - 1, false);
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." if !seen_normal && depth > 1 => depth -= 1,
            ".." => return Err(Error::Denied),
            _ => seen_normal = true,
        }
    }
    (depth >= 1).then_some(()).ok_or(Error::Denied)
}

pub(crate) fn verify_extracted_symlinks(app_root: &Path, symlinks: &[PathBuf]) -> Result<()> {
    let root = fs::canonicalize(app_root).map_err(|_| Error::Denied)?;
    for link in symlinks {
        match fs::canonicalize(link) {
            Ok(resolved) if resolved.starts_with(&root) => continue,
            Ok(_) => return Err(Error::Denied),
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(Error::Denied),
            Err(_) => verify_dangling_symlink(&root, link)?,
        }
    }
    Ok(())
}

fn read_rel_link(path: &Path) -> Result<String> {
    let raw = fs::read_link(path).map_err(|_| Error::Denied)?;
    let s = raw.to_str().ok_or(Error::Denied)?;
    (!raw.is_absolute() && !s.is_empty() && !s.starts_with('/') && !s.contains(['\0', '\\']))
        .then(|| s.to_owned())
        .ok_or(Error::Denied)
}

fn verify_dangling_symlink(root: &Path, link: &Path) -> Result<()> {
    let mut cur = link
        .parent()
        .and_then(|p| fs::canonicalize(p).ok())
        .filter(|p| p.starts_with(root))
        .ok_or(Error::Denied)?;
    let mut pending: VecDeque<String> =
        read_rel_link(link)?.split('/').map(str::to_owned).collect();
    let mut hops = 0u8;
    while let Some(seg) = pending.pop_front() {
        match seg.as_str() {
            "" | "." => continue,
            ".." if cur.pop() && cur.starts_with(root) => continue,
            ".." => return Err(Error::Denied),
            _ => cur.push(&seg),
        }
        if !cur.starts_with(root) {
            return Err(Error::Denied);
        }
        match cur.symlink_metadata() {
            Ok(m) if m.file_type().is_symlink() => {
                hops += 1;
                if hops > 40 {
                    return Err(Error::Denied);
                }
                let t = read_rel_link(&cur)?;
                cur.pop();
                t.rsplit('/').for_each(|p| pending.push_front(p.to_owned()));
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(Error::Denied),
        }
    }
    cur.starts_with(root).then_some(()).ok_or(Error::Denied)
}

pub(crate) enum StageErr {
    Cancelled,
    Signature,
    Digest,
    Failed(&'static str),
}

pub(crate) fn download_verified_tmp(
    policy: &TransferPolicy,
    url: &str,
    expected_bytes: u64,
    expected_sha: &str,
    tmp: &Path,
    cancel: &TurnCancel,
    mut on_progress: impl FnMut(u64) -> bool,
) -> std::result::Result<(), StageErr> {
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(tmp)
        .map_err(|_| StageErr::Failed("staging file failed"))?;
    let (mut hasher, mut done) = (Sha256Context::new(&SHA256), 0u64);
    let dl = download_stream_bounded_blocking(policy, url, expected_bytes, cancel, |chunk| {
        if !on_progress(done.saturating_add(chunk.len() as u64)) {
            return Err(TransferError::Cancelled);
        }
        file.write_all(chunk)
            .map_err(|_| TransferError::CallbackFailed("write".into()))?;
        hasher.update(chunk);
        done = done.saturating_add(chunk.len() as u64);
        Ok(())
    });
    let synced = dl.is_ok() && file.sync_all().is_ok();
    drop(file);
    let ok = synced
        && done == expected_bytes
        && encode_hex_lower(hasher.finish().as_ref()) == expected_sha;
    if matches!(dl, Err(TransferError::Cancelled)) {
        let _ = fs::remove_file(tmp);
        Err(StageErr::Cancelled)
    } else if !ok {
        let _ = fs::remove_file(tmp);
        Err(StageErr::Digest)
    } else {
        Ok(())
    }
}
