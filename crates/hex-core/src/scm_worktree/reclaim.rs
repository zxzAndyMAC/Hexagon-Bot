//! Only the porcelain status gate. Under an exclusive lease the host must still
//! recheck identity, liveness and contents, rename atomically on the same volume
//! and reap by tombstone identity. A directory proof must cover its entire subtree.

use std::collections::BTreeSet;

use crate::PrivacyShield;

const BUILD_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".next",
    ".nuxt",
    "dist",
    "build",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".turbo",
    ".vite",
];

/// Requires successful, complete, UTF-8 porcelain v1 output with --ignored and
/// --untracked-files=all. Proofs name exact ignored paths including trailing '/'.
#[must_use]
pub fn reclaim_status_allows(
    status: &str,
    regenerable: &BTreeSet<&str>,
    shield: &PrivacyShield,
) -> bool {
    status.split_terminator('\n').all(|line| {
        let Some(raw) = line.strip_prefix("!! ") else {
            return false;
        };
        if raw.is_empty()
            || raw.trim() != raw
            || raw.contains('"')
            || raw.contains(" -> ")
            || !regenerable.contains(raw)
        {
            return false;
        }
        let (path, directories) = match raw.strip_suffix('/') {
            Some(dir) => (dir, dir),
            None => {
                let Some((parent, _)) = raw.rsplit_once('/') else {
                    return false;
                };
                (raw, parent)
            }
        };
        shield.evaluate(path, raw.ends_with('/')).is_allowed()
            && directories
                .split('/')
                .any(|name| BUILD_DIRS.contains(&name))
            && !path.split('/').any(sensitive)
    })
}

fn sensitive(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with(".env")
        || matches!(
            lower.as_str(),
            ".hexignore" | ".gitignore" | ".htpasswd" | "auth.json"
        )
        || [
            "credential",
            "private_key",
            "password",
            "secret",
            "keychain",
            "api_key",
            "api_token",
        ]
        .iter()
        .any(|&marker| lower.contains(marker))
}
