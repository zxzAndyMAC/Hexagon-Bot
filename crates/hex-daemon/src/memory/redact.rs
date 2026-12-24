use crate::{Error, Result};
use std::collections::HashMap;

fn validate_common_with_multiline(text: &str, allow_multiline: bool) -> Result<()> {
    let has_forbidden_char = text.chars().any(|c| {
        let disallowed_control = if allow_multiline {
            c.is_control() && !matches!(c, '\n' | '\r' | '\t')
        } else {
            c.is_control()
        };
        disallowed_control
            || matches!(
                c,
                '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{feff}'
            )
    });
    if text.trim().is_empty() || text.len() > 8192 || has_forbidden_char {
        return Err(Error::Denied);
    }
    hex_core::SecretRedactor::new()
        .inspect(text)
        .map_err(|_| Error::Denied)?;
    let lower = text.to_uppercase().to_lowercase();
    let compact: String = lower.chars().filter(|c| !c.is_whitespace()).collect();
    if [
        "token",
        "password",
        "passphrase",
        "oauth",
        "keychain",
        "refresh_token",
        "glpat-",
        "gho_",
        "ghs_",
        "ghu_",
        "ghr_",
        "key:",
        "pwd:",
        "passwd",
        "secret",
        "api_key",
        "apikey",
        "api-key",
        "privatekey",
        "authorization",
        "bearer",
        "cookie",
        "sk-",
        "ghp_",
        "github_pat_",
        "xox",
        "akia",
        "ssh-",
        "-----begin",
        "://",
        "data:",
        "www.",
        "eyj",
        "credential",
        "basic ",
        "=",
    ]
    .iter()
    .any(|key| lower.contains(key) || compact.contains(key))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

fn shannon_entropy(s: &str) -> f64 {
    let mut counts = HashMap::<char, usize>::new();
    let mut total = 0usize;
    for c in s.chars() {
        *counts.entry(c).or_insert(0) += 1;
        total += 1;
    }
    if total == 0 {
        return 0.0;
    }
    let len = total as f64;
    counts
        .into_values()
        .map(|n| {
            let p = n as f64 / len;
            -p * p.log2()
        })
        .sum()
}

fn is_benign_code_identifier(word: &str) -> bool {
    let mut candidate = word.trim_matches(|c: char| {
        matches!(
            c,
            '`' | '\''
                | '"'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | ','
                | ';'
                | ':'
                | '.'
                | '!'
                | '?'
        )
    });
    if let Some(stripped) = candidate.strip_suffix("()") {
        candidate = stripped;
    }
    if candidate.is_empty()
        || candidate.len() >= 32
        || word.len().saturating_sub(candidate.len()) > 6
        || candidate.bytes().all(|b| b.is_ascii_hexdigit())
        || candidate
            .bytes()
            .filter(|&b| b != b'_' && b != b'.')
            .all(|b| b.is_ascii_hexdigit())
    {
        return false;
    }
    let mut seg_count = 0usize;
    for seg in candidate.split(['_', '.']) {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_alphabetic()) {
            return false;
        }
        let upper_count = seg.bytes().filter(|b| b.is_ascii_uppercase()).count();
        let has_lower = seg.bytes().any(|b| b.is_ascii_lowercase());
        if upper_count >= 4 && has_lower && shannon_entropy(seg) >= 3.8 {
            return false;
        }
        seg_count += 1;
    }
    seg_count > 0
}

/// Reject the entire write. Masking a known prefix can leave the useful
/// part of an unfamiliar credential in FTS, markdown or the WAL.
pub fn validate(text: &str) -> Result<()> {
    validate_common_with_multiline(text, true)?;
    for word in text.split(|c: char| !c.is_ascii_graphic()) {
        if word.len() < 16 {
            continue;
        }
        if is_benign_code_identifier(word) {
            continue;
        }
        let mut counts = [0usize; 128];
        for b in word.bytes() {
            counts[b as usize] += 1;
        }
        let entropy = counts
            .into_iter()
            .filter(|&n| n > 0)
            .map(|n| {
                let p = n as f64 / word.len() as f64;
                -p * p.log2()
            })
            .sum::<f64>();
        if entropy >= 3.5 || word.len() >= 32 || word.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

/// Dedicated entropy and credential guard for workspace directory basenames.
/// Unlike free-text memory validation, hyphen/underscore/dot/space-delimited
/// project names are inspected per segment and across segment boundaries so
/// ordinary directory names pass while opaque tokens and UUIDs fail closed.
pub(crate) fn validate_workspace_leaf(name: &str) -> Result<()> {
    validate_common_with_multiline(name, false)?;
    if name
        .chars()
        .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return Err(Error::Denied);
    }
    let segments: Vec<&str> = name
        .split(['-', '_', '.', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    for seg in &segments {
        let char_len = seg.chars().count();
        if char_len >= 32 {
            return Err(Error::Denied);
        }
        if char_len >= 16 {
            let entropy = shannon_entropy(seg);
            if entropy >= 3.5 {
                let has_non_alpha = seg.chars().any(|c| !c.is_alphabetic());
                let upper_count = seg.chars().filter(|c| c.is_ascii_uppercase()).count();
                let has_lower = seg.chars().any(|c| c.is_ascii_lowercase());
                if has_non_alpha || (upper_count >= 4 && has_lower && entropy >= 3.8) {
                    return Err(Error::Denied);
                }
            }
        }
    }
    let alnum: String = name
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.' | ' '))
        .collect();
    if alnum.chars().count() >= 16 {
        if alnum.bytes().all(|b| b.is_ascii_hexdigit()) && alnum.bytes().any(|b| b.is_ascii_digit())
        {
            return Err(Error::Denied);
        }
        let mixed_ul_digit_segments = segments
            .iter()
            .filter(|seg| {
                seg.bytes().any(|b| b.is_ascii_uppercase())
                    && seg.bytes().any(|b| b.is_ascii_lowercase())
                    && seg.bytes().any(|b| b.is_ascii_digit())
            })
            .count();
        if mixed_ul_digit_segments >= 2 {
            return Err(Error::Denied);
        }
        let mixed_alnum_segments = segments
            .iter()
            .filter(|seg| {
                seg.chars().count() >= 4
                    && seg.bytes().any(|b| b.is_ascii_alphabetic())
                    && seg.bytes().any(|b| b.is_ascii_digit())
            })
            .count();
        if mixed_alnum_segments >= 3 && shannon_entropy(&alnum) >= 3.5 {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_leaf_allows_benign_project_names() {
        for name in [
            "hex-v374-pelican-project",
            "hexagon-desktop-app",
            "HexagonDesktop-v3.7.4",
            "w35-daemon-hiring-voice",
            "中文项目-hex-v374-pelican",
            "md-check",
        ] {
            assert!(
                validate_workspace_leaf(name).is_ok(),
                "expected benign workspace leaf to pass: {name}"
            );
        }
    }

    #[test]
    fn workspace_leaf_rejects_credentials_bidi_and_high_entropy_patterns() {
        for name in [
            "token-unsafe",
            "bad\u{202e}name",
            "A9k7g2Zt5Q1hM3xP",
            "aB9k-7G2z-T5q1-H8mN",
            "550e8400-e29b-41d4-a716-446655440000",
            "9f86-d081-884c-7d65",
            "k9x2-m7q4-p8w3-z6v1",
            "proj-A8b3C9d2E7f1G5h4",
            "AbCdEfGhIjKlMnOpQrSt",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(
                validate_workspace_leaf(name).is_err(),
                "expected sensitive or high-entropy workspace leaf to fail closed: {name}"
            );
        }
    }

    #[test]
    fn free_text_validate_remains_strict_for_hyphenated_high_entropy_words() {
        assert!(validate("keep A9!k7$g2@Zt5%Q1h").is_err());
        assert!(validate("hex-v374-pelican-project").is_err());
        assert!(validate("prefer local builds").is_ok());
    }

    #[test]
    fn free_text_allows_multiline_and_benign_code_identifiers_while_workspace_leaf_stays_single_line()
     {
        let multiline = "user: How should we render smooth frames?\n\tassistant: Use `requestAnimationFrame()` and `window.requestAnimationFrame`, plus max_recovery_attempts and Last-Event-ID.\r\nKeep commits focused.";
        assert!(
            validate(multiline).is_ok(),
            "multiline free-text memory with benign code identifiers must pass"
        );
        for leaf in ["line1\nline2", "line1\rline2", "col1\tcol2"] {
            assert!(
                validate_workspace_leaf(leaf).is_err(),
                "workspace leaf must still reject multiline/tab control chars: {leaf:?}"
            );
        }
        for benign in [
            "requestAnimationFrame",
            "`requestAnimationFrame()`",
            "window.requestAnimationFrame",
            "`window.requestAnimationFrame`,",
            "max_recovery_attempts",
            "Last-Event-ID",
        ] {
            assert!(
                validate(benign).is_ok(),
                "expected benign identifier to pass validate: {benign}"
            );
        }
    }

    #[test]
    fn free_text_validate_rejects_secrets_hex_random_mixed_case_and_forbidden_controls() {
        for bad in [
            "hex-v374-pelican-project",
            "AbCdEfGhIjKlMnOpQrSt",
            "A9!k7$g2@Zt5%Q1h",
            "deadbeefcafebabe1234",
            "deadbeefcafebabe",
            "sk-live-0123456789abcdef0123456789",
            "AKIAIOSFODNN7EXAMPLE",
            "Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig",
            "line1\x07bell\nline2",
            "line1\u{200b}zero-width\nline2",
            "line1\u{202e}bidi-override\nline2",
            "line1\u{feff}bom\nline2",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "a1b2c3d4e5f6g7h8i9j0k1l2m3n4o5p6",
        ] {
            assert!(
                validate(bad).is_err(),
                "expected sensitive/malformed text to fail closed: {bad:?}"
            );
        }
        assert!(!is_benign_code_identifier(".."));
        assert!(!is_benign_code_identifier("__"));
        assert!(!is_benign_code_identifier("foo..bar"));
        assert!(!is_benign_code_identifier("deadbeefcafebabe"));
    }
}
