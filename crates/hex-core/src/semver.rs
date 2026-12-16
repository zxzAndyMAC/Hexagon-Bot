//! Pure zero-dependency strict SemVer 2.0.0 parser and total precedence ordering.

use core::cmp::Ordering;
use core::fmt;

use crate::upgrade_manifest::ManifestError;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PreReleaseId {
    Numeric(u64),
    AlphaNumeric(String),
}

/// Strict SemVer 2.0.0 version (build metadata retained for display, ignored in precedence per §10).
#[derive(Clone, Debug)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PreReleaseId>,
    pub build: Option<String>,
}

impl PartialEq for SemVer {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == Ordering::Equal
    }
}

impl Eq for SemVer {}

impl Ord for SemVer {
    fn cmp(&self, o: &Self) -> Ordering {
        (
            self.major,
            self.minor,
            self.patch,
            self.prerelease.is_empty(),
            &self.prerelease,
        )
            .cmp(&(
                o.major,
                o.minor,
                o.patch,
                o.prerelease.is_empty(),
                &o.prerelease,
            ))
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        for (i, id) in self.prerelease.iter().enumerate() {
            let s = if i == 0 { "-" } else { "." };
            match id {
                PreReleaseId::Numeric(n) => write!(f, "{s}{n}")?,
                PreReleaseId::AlphaNumeric(v) => write!(f, "{s}{v}")?,
            }
        }
        self.build.as_ref().map_or(Ok(()), |b| write!(f, "+{b}"))
    }
}

fn parse_num(s: &str) -> Option<u64> {
    let ok = !s.is_empty()
        && (s.len() == 1 || !s.starts_with('0'))
        && s.bytes().all(|b| b.is_ascii_digit());
    ok.then(|| s.parse().ok()).flatten()
}

/// Parses a strict SemVer 2.0.0 string (`MAJOR.MINOR.PATCH[-prerelease][+build]`).
pub fn parse_semver(raw: &str) -> Result<SemVer, ManifestError> {
    let err = || ManifestError::InvalidSemVer(raw.to_owned());
    let ok_id =
        |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let (no_b, build) = match raw.split_once('+') {
        Some((h, b)) if b.split('.').all(ok_id) => (h, Some(b.to_owned())),
        Some(_) => return Err(err()),
        None => (raw, None),
    };
    let (core, pre_raw) = match no_b.split_once('-') {
        Some((c, p)) if !p.is_empty() => (c, Some(p)),
        Some(_) => return Err(err()),
        None => (no_b, None),
    };
    let ns: Vec<u64> = core.split('.').filter_map(parse_num).collect();
    if core.split('.').count() != 3 || ns.len() != 3 {
        return Err(err());
    }
    let prerelease = pre_raw
        .into_iter()
        .flat_map(|s| s.split('.'))
        .map(|p| match ok_id(p) {
            false => Err(err()),
            true if p.bytes().all(|b| b.is_ascii_digit()) => {
                parse_num(p).map(PreReleaseId::Numeric).ok_or_else(err)
            }
            true => Ok(PreReleaseId::AlphaNumeric(p.to_owned())),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SemVer {
        major: ns[0],
        minor: ns[1],
        patch: ns[2],
        prerelease,
        build,
    })
}
