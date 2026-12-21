//! Fixed-whitelist workspace instruction discovery (`AGENTS.md` -> `CLAUDE.md` -> `.cursorrules`)
//! with root-FD `O_NOFOLLOW`, `PrivacyShield` gating, `SecretRedactor`, deduplication, and budgets.
use super::*;
use hex_core::{PrivacyBlockReason, PrivacyDecision, PrivacyShield, SecretRedactor, sha256};
use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, fstatat},
};
use std::{collections::HashSet, fs::File, io::Read, os::unix::fs::MetadataExt};

pub(super) const INSTRUCTION_CANDIDATES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", ".cursorrules"];

pub(super) struct DiscoveredPolicy {
    pub files: Vec<DiscoveredInstructionFile>,
    pub total_tokens: u64,
    pub prompt_text: Option<String>,
}

const fn is_zero_width_or_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061c}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

fn decode_utf8_prefix(bytes: &[u8], cap: usize) -> Option<&str> {
    if bytes.len() <= cap {
        return std::str::from_utf8(bytes).ok();
    }
    let slice = &bytes[..cap];
    match std::str::from_utf8(slice) {
        Ok(text) => Some(text),
        Err(err) if err.error_len().is_none() => {
            let valid_len = err.valid_up_to();
            let tail_valid = match std::str::from_utf8(&bytes[valid_len..]) {
                Ok(_) => true,
                Err(tail_err) => tail_err.valid_up_to() > 0,
            };
            if !tail_valid {
                return None;
            }
            std::str::from_utf8(&slice[..valid_len]).ok()
        }
        Err(_) => None,
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn unsafe_entry(
    rel_path: &str,
    byte_len: u64,
    status: InstructionFileStatus,
) -> Result<DiscoveredInstructionFile> {
    Ok(DiscoveredInstructionFile {
        rel_path: rel_path.to_owned(),
        status,
        byte_len: safe(byte_len)?,
        included_bytes: SafeU64::ZERO,
        estimated_tokens: SafeU64::ZERO,
        sha256: None,
    })
}

fn format_blocks(blocks: &[(String, String)]) -> Option<String> {
    if blocks.is_empty() {
        return None;
    }
    let mut out = String::new();
    for (name, body) in blocks {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("<workspace_instructions source=\"");
        out.push_str(name);
        out.push_str("\">\n");
        out.push_str(body);
        if !body.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("</workspace_instructions>");
    }
    Some(out)
}

pub(super) fn discover_instructions(
    root_fd: &File,
    shield: &PrivacyShield,
) -> Result<DiscoveredPolicy> {
    let redactor = SecretRedactor::new();
    let per_file_cap = MAX_INSTRUCTION_FILE_BYTES as usize;
    let mut remaining_total = MAX_TOTAL_INSTRUCTION_BYTES as usize;
    let mut seen_hashes = HashSet::new();
    let mut files = Vec::new();
    let mut blocks = Vec::new();
    let mut total_tokens = 0u64;

    for name in INSTRUCTION_CANDIDATES {
        let stat = match fstatat(root_fd, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(st) => st,
            Err(Errno::ENOENT) => continue,
            Err(_) => {
                files.push(unsafe_entry(
                    name,
                    0,
                    InstructionFileStatus::BlockedUnsafeFile,
                )?);
                continue;
            }
        };
        let stat_len = u64::try_from(stat.st_size).unwrap_or(0);
        match shield.evaluate(name, false) {
            PrivacyDecision::Blocked(PrivacyBlockReason::HexignoreRule) => {
                files.push(unsafe_entry(
                    name,
                    stat_len,
                    InstructionFileStatus::IgnoredByHexignore,
                )?);
                continue;
            }
            PrivacyDecision::Blocked(_) => {
                files.push(unsafe_entry(
                    name,
                    0,
                    InstructionFileStatus::BlockedUnsafeFile,
                )?);
                continue;
            }
            PrivacyDecision::Allowed => {}
        }
        let fd = match openat(
            root_fd,
            name,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(_) => {
                files.push(unsafe_entry(
                    name,
                    stat_len,
                    InstructionFileStatus::BlockedUnsafeFile,
                )?);
                continue;
            }
        };
        let file = File::from(fd);
        let Ok(meta) = file.metadata() else {
            files.push(unsafe_entry(
                name,
                stat_len,
                InstructionFileStatus::BlockedUnsafeFile,
            )?);
            continue;
        };
        let actual_len = meta.len();
        if !meta.is_file() || meta.nlink() != 1 {
            files.push(unsafe_entry(
                name,
                actual_len,
                InstructionFileStatus::BlockedUnsafeFile,
            )?);
            continue;
        }
        let mut raw = Vec::new();
        if (&file)
            .take((per_file_cap + 4) as u64)
            .read_to_end(&mut raw)
            .is_err()
        {
            files.push(unsafe_entry(
                name,
                actual_len,
                InstructionFileStatus::BlockedUnsafeFile,
            )?);
            continue;
        }
        let Some(text) = decode_utf8_prefix(&raw, per_file_cap) else {
            files.push(unsafe_entry(
                name,
                actual_len,
                InstructionFileStatus::BlockedUnsafeFile,
            )?);
            continue;
        };
        if text.chars().any(|c| {
            is_zero_width_or_bidi(c) || (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        }) {
            files.push(unsafe_entry(
                name,
                actual_len,
                InstructionFileStatus::BlockedUnsafeFile,
            )?);
            continue;
        }
        if redactor.inspect(text).is_err() {
            files.push(unsafe_entry(
                name,
                actual_len,
                InstructionFileStatus::BlockedSecretRedaction,
            )?);
            continue;
        }
        let digest = sha256(text.as_bytes()).to_hex();
        if !seen_hashes.insert(digest.clone()) {
            files.push(DiscoveredInstructionFile {
                rel_path: name.to_owned(),
                status: InstructionFileStatus::Deduplicated,
                byte_len: safe(actual_len)?,
                included_bytes: SafeU64::ZERO,
                estimated_tokens: SafeU64::ZERO,
                sha256: Some(Sha256Hex::new(digest)),
            });
            continue;
        }
        if remaining_total == 0 {
            files.push(DiscoveredInstructionFile {
                rel_path: name.to_owned(),
                status: InstructionFileStatus::SkippedBudgetExhausted,
                byte_len: safe(actual_len)?,
                included_bytes: SafeU64::ZERO,
                estimated_tokens: SafeU64::ZERO,
                sha256: Some(Sha256Hex::new(digest)),
            });
            continue;
        }
        let included = truncate_utf8(text, remaining_total.min(per_file_cap));
        let was_truncated = actual_len > included.len() as u64;
        remaining_total = remaining_total.saturating_sub(included.len());
        let est_tokens = included.chars().count().div_ceil(4) as u64;
        total_tokens = total_tokens.saturating_add(est_tokens);
        files.push(DiscoveredInstructionFile {
            rel_path: name.to_owned(),
            status: if was_truncated {
                InstructionFileStatus::Truncated
            } else {
                InstructionFileStatus::Loaded
            },
            byte_len: safe(actual_len)?,
            included_bytes: safe(included.len() as u64)?,
            estimated_tokens: safe(est_tokens)?,
            sha256: Some(Sha256Hex::new(digest)),
        });
        if !included.trim().is_empty() {
            blocks.push((name.to_owned(), included.to_owned()));
        }
    }

    Ok(DiscoveredPolicy {
        files,
        total_tokens,
        prompt_text: format_blocks(&blocks),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_utf8_prefix_rejects_invalid_boundary_continuation_and_accepts_valid_multibyte() {
        let cap = 32_768;
        // Invalid multi-byte sequence crossing cap: lead byte 0xC3 at cap-1, invalid 0xFF at cap.
        let mut bad = vec![b'a'; cap + 8];
        bad[cap - 1] = 0xC3;
        bad[cap] = 0xFF;
        assert!(decode_utf8_prefix(&bad, cap).is_none());

        // Valid 2-byte UTF-8 ('é' = 0xC3 0xA9) crossing cap.
        let mut valid_2 = vec![b'a'; cap + 8];
        valid_2[cap - 1] = 0xC3;
        valid_2[cap] = 0xA9;
        let decoded_2 = decode_utf8_prefix(&valid_2, cap);
        assert!(decoded_2.is_some_and(|s| s.len() == cap - 1));

        // Valid 3-byte UTF-8 ('中' = 0xE4 0xB8 0xAD) crossing cap.
        let mut valid_3 = vec![b'a'; cap + 8];
        valid_3[cap - 1] = 0xE4;
        valid_3[cap] = 0xB8;
        valid_3[cap + 1] = 0xAD;
        let decoded_3 = decode_utf8_prefix(&valid_3, cap);
        assert!(decoded_3.is_some_and(|s| s.len() == cap - 1));
    }

    #[test]
    fn discover_instructions_blocks_invalid_boundary_utf8_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cap = MAX_INSTRUCTION_FILE_BYTES as usize;
        let mut bad = vec![b'x'; cap + 8];
        bad[cap - 1] = 0xC3;
        bad[cap] = 0xFF;
        std::fs::write(dir.path().join("AGENTS.md"), &bad)?;
        let root_fd = File::open(dir.path())?;
        let discovered = discover_instructions(&root_fd, &PrivacyShield::absent())?;
        assert_eq!(discovered.files.len(), 1);
        assert_eq!(
            discovered.files[0].status,
            InstructionFileStatus::BlockedUnsafeFile
        );
        assert_eq!(discovered.total_tokens, 0);
        assert!(discovered.prompt_text.is_none());
        Ok(())
    }
}
