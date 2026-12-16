//! Pure zero-dependency Ed25519 release manifest contract, canonical signing bytes,
//! and fail-closed upgrade eligibility checks aligned with `d21-update-bundle.py`.

use core::fmt;
use std::collections::BTreeMap;

use crate::lite_format::{ConfigVal, parse_json, write_canonical_json_ascii};
pub use crate::semver::{PreReleaseId, SemVer, parse_semver};

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const SIGNING_DOMAIN: &str = "hexagon-d21-release-manifest-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestPayload {
    pub compression: Option<String>,
    pub filename: Option<String>,
    pub format: Option<String>,
    pub sha256: String,
    pub size_bytes: u64,
    pub uncompressed_sha256: Option<String>,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManifestSignature {
    pub algorithm: String,
    pub domain: String,
    pub signature_hex: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseManifest {
    pub schema_version: u32,
    pub version: String,
    pub channel: String,
    pub os: String,
    pub arch: String,
    pub min_protocol_version: u32,
    pub max_protocol_version: Option<u32>,
    pub published_at_ms: Option<u64>,
    pub release_notes: Option<Vec<String>>,
    pub public_key_hex: Option<String>,
    pub payload: ManifestPayload,
    pub signature: Option<ManifestSignature>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    UnsupportedSchemaVersion(u32),
    InvalidField(&'static str),
    InvalidSemVer(String),
    InvalidManifestJson,
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for ManifestError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeEligibility {
    pub current: SemVer,
    pub target: SemVer,
    pub min_protocol_version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpgradeEligibilityError {
    InvalidCurrentVersion(String),
    InvalidTargetVersion(String),
    DowngradeOrSameVersion { current: String, target: String },
    InvalidMinProtocolVersion(u32),
    ProtocolVersionIncompatible { current: u32, min_required: u32 },
    TargetPreviouslyRolledBack { target: String },
}

impl fmt::Display for UpgradeEligibilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for UpgradeEligibilityError {}

/// Enforces anti-downgrade, anti-replay, protocol compatibility, and rollback refusal.
pub fn validate_upgrade_eligibility(
    current_ver: &str,
    target_ver: &str,
    min_protocol_version: u32,
    current_protocol_version: u32,
    last_rolled_back_ver: Option<&str>,
) -> Result<UpgradeEligibility, UpgradeEligibilityError> {
    use UpgradeEligibilityError as E;
    let (cur, tgt) = (current_ver.trim(), target_ver.trim());
    let current = parse_semver(cur).map_err(|_| E::InvalidCurrentVersion(cur.into()))?;
    let target = parse_semver(tgt).map_err(|_| E::InvalidTargetVersion(tgt.into()))?;
    if target <= current {
        return Err(E::DowngradeOrSameVersion {
            current: cur.into(),
            target: tgt.into(),
        });
    }
    if min_protocol_version == 0 {
        return Err(E::InvalidMinProtocolVersion(0));
    }
    if min_protocol_version > current_protocol_version {
        return Err(E::ProtocolVersionIncompatible {
            current: current_protocol_version,
            min_required: min_protocol_version,
        });
    }
    let blocked = last_rolled_back_ver
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|rb| rb == tgt || parse_semver(rb).is_ok_and(|p| p == target));
    if blocked {
        return Err(E::TargetPreviouslyRolledBack { target: tgt.into() });
    }
    Ok(UpgradeEligibility {
        current,
        target,
        min_protocol_version,
    })
}

/// Emits canonical Ed25519 signing bytes matching `d21-update-bundle.py` byte-for-byte.
pub fn canonical_signing_bytes(m: &ReleaseManifest) -> Result<Vec<u8>, ManifestError> {
    if m.schema_version != MANIFEST_SCHEMA_VERSION {
        return Err(ManifestError::UnsupportedSchemaVersion(m.schema_version));
    }
    let p = &m.payload;
    let valid = !m.version.trim().is_empty()
        && m.min_protocol_version > 0
        && p.sha256.len() == 64
        && p.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        && p.size_bytes > 0;
    if !valid {
        return Err(ManifestError::InvalidField("manifest"));
    }
    let mut pl = BTreeMap::new();
    pl.insert("sha256".into(), ConfigVal::Str(p.sha256.clone()));
    pl.insert(
        "size_bytes".into(),
        ConfigVal::Num(p.size_bytes.to_string()),
    );
    for (k, v) in [
        ("compression", &p.compression),
        ("filename", &p.filename),
        ("format", &p.format),
        ("uncompressed_sha256", &p.uncompressed_sha256),
        ("url", &p.url),
    ] {
        if let Some(s) = v {
            pl.insert(k.into(), ConfigVal::Str(s.clone()));
        }
    }
    let mut r = BTreeMap::new();
    for (k, v) in [
        ("arch", &m.arch),
        ("channel", &m.channel),
        ("os", &m.os),
        ("version", &m.version),
    ] {
        r.insert(k.into(), ConfigVal::Str(v.clone()));
    }
    r.insert(
        "min_protocol_version".into(),
        ConfigVal::Num(m.min_protocol_version.to_string()),
    );
    r.insert(
        "schema_version".into(),
        ConfigVal::Num(m.schema_version.to_string()),
    );
    r.insert("payload".into(), ConfigVal::Obj(pl));
    if let Some(v) = m.max_protocol_version {
        r.insert("max_protocol_version".into(), ConfigVal::Num(v.to_string()));
    }
    if let Some(v) = &m.public_key_hex {
        r.insert("public_key_hex".into(), ConfigVal::Str(v.clone()));
    }
    if let Some(v) = m.published_at_ms {
        r.insert("published_at_ms".into(), ConfigVal::Num(v.to_string()));
    }
    if let Some(ns) = &m.release_notes {
        let a = ns.iter().cloned().map(ConfigVal::Str).collect();
        r.insert("release_notes".into(), ConfigVal::Arr(a));
    }
    Ok(emit_domain(r))
}

/// Canonicalizes a raw JSON manifest object (key-order independent, excluding `signature`).
pub fn canonical_signing_bytes_from_json(raw_json: &str) -> Result<Vec<u8>, ManifestError> {
    let ConfigVal::Obj(mut root) =
        parse_json(raw_json).map_err(|_| ManifestError::InvalidManifestJson)?
    else {
        return Err(ManifestError::InvalidManifestJson);
    };
    root.remove("signature");
    Ok(emit_domain(root))
}

fn emit_domain(root: BTreeMap<String, ConfigVal>) -> Vec<u8> {
    let mut out = format!("{SIGNING_DOMAIN}\n");
    write_canonical_json_ascii(&mut out, &ConfigVal::Obj(root));
    out.into_bytes()
}
