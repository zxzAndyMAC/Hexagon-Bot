use crate::{Error, Result};

/// Reject the entire write. Masking a known prefix can leave the useful
/// part of an unfamiliar credential in FTS, markdown or the WAL.
pub fn validate(text: &str) -> Result<()> {
    if text.trim().is_empty()
        || text.len() > 8192
        || text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{200b}'..='\u{200f}' | '\u{feff}'))
    {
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
    for word in text.split(|c: char| !c.is_ascii_graphic()) {
        if word.len() < 16 {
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
