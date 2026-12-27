//! Validated account references. Resolution and secret bytes stay in the host.
use crate::{SecretRef, SecretRefError, SecretRefIssuer, SecretRefScheme, UuidV7};

pub const SECRET_LEASE_MS: u64 = 300_000;
const ALLOWED_ENV: &[&str] = &[
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "OP_SERVICE_ACCOUNT_TOKEN",
];

/// Borrowed URI only. No formatting traits, even for rejected input.
pub struct SecretRefUri<'a> {
    uri: &'a str,
    scheme: SecretRefScheme,
}

impl<'a> SecretRefUri<'a> {
    pub fn parse(uri: &'a str) -> Option<Self> {
        let (scheme, path) = uri.split_once("://")?;
        let scheme = match scheme {
            "keychain" if path.parse::<UuidV7>().is_ok() => SecretRefScheme::Keychain,
            "op" if path.split('/').count() == 3 && path.split('/').all(valid_segment) => {
                SecretRefScheme::OnePassword
            }
            "env" if ALLOWED_ENV.contains(&path) => SecretRefScheme::EnvVar,
            _ => return None,
        };
        Some(Self { uri, scheme })
    }

    pub fn as_str(&self) -> &'a str {
        self.uri
    }

    pub fn scheme(&self) -> SecretRefScheme {
        self.scheme
    }

    pub fn mint(&self, issuer: &SecretRefIssuer) -> Result<SecretRef, SecretRefError> {
        issuer.mint(self.scheme, self.uri)
    }
}

fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(['-', '.'])
        && !s.contains("..")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseInvalidation {
    Sleep,
    ScreenLocked,
}

/// One per registry. Capture before starting a read, check both on completion
/// and on cache hits. Exhaustion permanently disables reuse.
#[derive(Default)]
pub struct SecretLeaseEpoch(u64);

pub struct SecretLease {
    epoch: u64,
    started_ms: u64,
}

impl SecretLeaseEpoch {
    pub fn current(&self) -> u64 {
        self.0
    }
    pub fn begin(&self, now_ms: u64) -> SecretLease {
        SecretLease {
            epoch: self.0,
            started_ms: now_ms,
        }
    }

    pub fn invalidate(&mut self, _reason: LeaseInvalidation) {
        self.0 = self.0.saturating_add(1);
    }

    #[must_use]
    pub fn accepts(&self, lease: &SecretLease, now_ms: u64) -> bool {
        self.0 != u64::MAX
            && self.0 == lease.epoch
            && now_ms
                .checked_sub(lease.started_ms)
                .is_some_and(|age| age < SECRET_LEASE_MS)
    }
}
