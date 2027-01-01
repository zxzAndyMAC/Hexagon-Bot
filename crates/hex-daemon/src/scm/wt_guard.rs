//! Working-tree path, `O_NOFOLLOW` traversal, redaction, staged-commit, and two-phase hunk guards.

use super::{cat_file_pool, git_nul_list, open_dir_nofollow, resolve_git_dir, run_git_bounded};
use crate::{Error, Result};
use hex_core::{HexignoreState, PrivacyShield, SecretRedactor, sha256};
use hex_protocol::{DiffFileEntry, ErrorCode, Sha256Hex};
use nix::{
    errno::Errno,
    fcntl::{AtFlags, OFlag, openat},
    sys::stat::{Mode, fstatat},
};
use std::{fs, io::Read, os::unix::fs::MetadataExt, path::Path, time::Duration};

const GUARD_TIMEOUT: Duration = Duration::from_secs(15);

/// Validates a working-tree relative path against pathspec magic/globs, traversal, and `PrivacyShield`.
pub fn validate_wt_rel_path(rel: &str, shield: &PrivacyShield) -> Result<()> {
    if rel.starts_with('-') || rel.contains(['*', '?', '[']) {
        return Err(Error::Invalid);
    }
    validate_literal_rel_path(rel, shield)
}

pub(super) fn validate_literal_rel_path(rel: &str, shield: &PrivacyShield) -> Result<()> {
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    let bad = rel.is_empty()
        || rel.len() > 1024
        || rel.starts_with(['/', ':'])
        || rel.ends_with('/')
        || rel.contains(['\\', '\0'])
        || rel.bytes().any(|b| b < 0x20 || b == 0x7f);
    if bad {
        return Err(Error::Invalid);
    }
    for seg in rel.split('/') {
        if matches!(seg, "" | "." | "..") {
            return Err(Error::Invalid);
        }
        if seg.eq_ignore_ascii_case(".git") || seg.eq_ignore_ascii_case(".hexignore") {
            return Err(Error::Denied);
        }
    }
    if !shield.evaluate_skill_readable(rel, false).is_allowed() {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) fn walk_parent_dirs_nofollow(
    repo: &Path,
    rel_path: &str,
    allow_missing: bool,
) -> Result<Option<(fs::File, String)>> {
    let mut parts = rel_path.split('/').peekable();
    let mut dir = open_dir_nofollow(repo)?;
    let fl = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    while let Some(seg) = parts.next() {
        if parts.peek().is_none() {
            return Ok(Some((dir, seg.to_owned())));
        }
        match fstatat(&dir, seg, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Ok(st) if (st.st_mode & nix::libc::S_IFMT) == nix::libc::S_IFDIR => {
                dir = fs::File::from(
                    openat(&dir, seg, fl, Mode::empty()).map_err(|_| Error::Denied)?,
                );
            }
            Err(Errno::ENOENT) if allow_missing => return Ok(None),
            Err(Errno::ENOENT) => return Err(Error::Rpc(ErrorCode::NotFound)),
            _ => return Err(Error::Denied),
        }
    }
    Err(Error::Invalid)
}

/// Verifies every intermediate directory and the leaf of `rel_path` via `openat(..., O_NOFOLLOW)`.
pub(crate) fn verify_rel_path_nofollow(
    repo: &Path,
    rel_path: &str,
    allow_missing: bool,
    forbid_dir: bool,
) -> Result<()> {
    let Some((dir, leaf)) = walk_parent_dirs_nofollow(repo, rel_path, allow_missing)? else {
        return Ok(());
    };
    match fstatat(&dir, leaf.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(st) => {
            let kind = st.st_mode & nix::libc::S_IFMT;
            let ok = (kind == nix::libc::S_IFREG && st.st_nlink == 1)
                || (!forbid_dir && kind == nix::libc::S_IFDIR);
            if ok { Ok(()) } else { Err(Error::Denied) }
        }
        Err(Errno::ENOENT) if allow_missing => Ok(()),
        Err(Errno::ENOENT) => Err(Error::Rpc(ErrorCode::NotFound)),
        Err(_) => Err(Error::Denied),
    }
}

/// Reads a bounded regular file under `repo` enforcing `O_NOFOLLOW` on every path component.
pub(crate) fn read_rel_file_nofollow_bounded(
    repo: &Path,
    rel_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>> {
    let (file, _) = open_rel_file_nofollow_with_stat(repo, rel_path)?;
    let mut bytes = Vec::new();
    (&file)
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes || file.metadata()?.nlink() != 1 {
        return Err(Error::Denied);
    }
    Ok(bytes)
}

pub(super) fn open_rel_file_nofollow_with_stat(
    repo: &Path,
    rel_path: &str,
) -> Result<(fs::File, fs::Metadata)> {
    let Some((dir, leaf)) = walk_parent_dirs_nofollow(repo, rel_path, false)? else {
        return Err(Error::Rpc(ErrorCode::NotFound));
    };
    let st = match fstatat(&dir, leaf.as_str(), AtFlags::AT_SYMLINK_NOFOLLOW) {
        Ok(s) => s,
        Err(Errno::ENOENT) => return Err(Error::Rpc(ErrorCode::NotFound)),
        Err(_) => return Err(Error::Denied),
    };
    if (st.st_mode & nix::libc::S_IFMT) != nix::libc::S_IFREG || st.st_nlink != 1 {
        return Err(Error::Denied);
    }
    let fl = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file =
        fs::File::from(openat(&dir, leaf.as_str(), fl, Mode::empty()).map_err(|_| Error::Denied)?);
    let opened = file.metadata()?;
    if !opened.is_file()
        || opened.nlink() != 1
        || opened.dev() != st.st_dev as u64
        || opened.ino() != st.st_ino
    {
        return Err(Error::Denied);
    }
    Ok((file, opened))
}

pub(crate) fn live_file_sha256(repo: &Path, rel_path: &str) -> Result<Option<Sha256Hex>> {
    match read_rel_file_nofollow_bounded(repo, rel_path, cat_file_pool::MAX_CAT_FILE_BLOB_BYTES) {
        Ok(bytes) => Ok(Some(Sha256Hex::new(sha256(&bytes).to_hex()))),
        Err(Error::Rpc(ErrorCode::NotFound)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Rejects symlinks, on-disk directories, index-tracked directory prefixes (`<rel>/...`),
/// and `HEAD` directory trees (`HEAD:<rel>^{tree}`).
pub(crate) fn ensure_safe_file_target(
    repo: &Path,
    rel_path: &str,
    shield: &PrivacyShield,
) -> Result<()> {
    validate_wt_rel_path(rel_path, shield)?;
    verify_rel_path_nofollow(repo, rel_path, true, true)?;
    let prefix = format!("{rel_path}/");
    let tracked = git_nul_list(
        repo,
        &["ls-files", "-z", "--"],
        std::slice::from_ref(&prefix),
    )?;
    if tracked.iter().any(|p| p.starts_with(&prefix)) {
        return Err(Error::Denied);
    }
    let head_spec = format!("HEAD:{rel_path}");
    let head_type = run_git_bounded(repo, &["cat-file", "-t", &head_spec], None, GUARD_TIMEOUT)?;
    if head_type.success && head_type.stdout.trim_ascii() != b"blob" {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) fn ensure_no_index_lock(repo: &Path) -> Result<()> {
    if resolve_git_dir(repo)?
        .join("index.lock")
        .symlink_metadata()
        .is_ok()
    {
        return Err(Error::Stale);
    }
    Ok(())
}

/// Redacts all diff hunk headers and line bodies via `SecretRedactor` (including cross-line check).
pub(crate) fn redact_diff_entry(entry: &mut DiffFileEntry) {
    let red = SecretRedactor::new();
    let scrub = |raw: &str| {
        if red.inspect(raw).is_ok() {
            raw.to_owned()
        } else {
            red.redact_for_diagnostic(raw)
        }
    };
    for hunk in &mut entry.hunks {
        hunk.header = scrub(&hunk.header);
        for line in &mut hunk.lines {
            line.text = scrub(&line.text);
        }
        let joined: String = hunk
            .lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if red.inspect(&joined).is_err() {
            for line in &mut hunk.lines {
                line.text = "[REDACTED]".to_owned();
            }
        }
    }
}

/// Dual-checks the Git staging area before `CreateGitCommit`:
/// 1. Every staged path must pass `PrivacyShield` + `O_NOFOLLOW`.
/// 2. Staged diff content must pass `SecretRedactor::inspect` fail-closed.
pub(crate) fn verify_staged_commit_safe(repo: &Path, shield: &PrivacyShield) -> Result<()> {
    // Raw NUL pairs include the index mode even when the working copy was replaced.
    let names = run_git_bounded(
        repo,
        &["diff", "--cached", "--raw", "--no-renames", "-z"],
        None,
        GUARD_TIMEOUT,
    )?;
    if !names.success || names.stdout_truncated {
        return Err(Error::Denied);
    }
    let mut records = names.stdout.split(|&b| b == 0).filter(|s| !s.is_empty());
    let mut verified = std::collections::HashSet::new();
    let mut blocked = 0;
    while let Some(header) = records.next() {
        let raw = records.next().ok_or(Error::Denied)?;
        let mode = header.split(|&b| b == b' ').nth(1);
        let mut safe = matches!(mode, Some(b"100644" | b"100755" | b"000000"))
            && std::str::from_utf8(raw).is_ok_and(|rel| {
                validate_wt_rel_path(rel, shield).is_ok()
                    && verify_rel_path_nofollow(repo, rel, true, true).is_ok()
            });
        // A binary diff or a partial hunk cannot attest to the whole staged instruction.
        if safe
            && mode != Some(b"000000".as_slice())
            && let Ok(path) = std::str::from_utf8(raw)
            && hex_core::privacy_shield::is_safe_workspace_skill_path(path, false)
        {
            let blob = run_git_bounded(
                repo,
                &["cat-file", "blob", &format!(":{path}")],
                None,
                GUARD_TIMEOUT,
            )?;
            safe = blob.success
                && !blob.stdout_truncated
                && !blob.stdout.contains(&0)
                && std::str::from_utf8(&blob.stdout)
                    .is_ok_and(|text| SecretRedactor::new().inspect_workspace_source(text).is_ok());
        }
        if safe {
            verified.insert(
                std::str::from_utf8(raw)
                    .map_err(|_| Error::Denied)?
                    .to_owned(),
            );
        } else {
            blocked += 1;
        }
    }
    if blocked > 0 {
        return Err(Error::Protocol(Box::new(hex_protocol::ProtocolError::new(
            ErrorCode::SecretRedactionBlocked,
            format!(
                "{blocked} staged file(s) blocked by PrivacyShield. Unstage the sensitive files in a terminal before committing."
            ),
        ))));
    }
    let args = [
        "diff",
        "--cached",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--no-color",
        "--unified=0",
    ];
    let diff = run_git_bounded(repo, &args, None, GUARD_TIMEOUT)?;
    if !diff.success || diff.stdout_truncated {
        return Err(Error::Denied);
    }
    SecretRedactor::new()
        .inspect(&staged::staged_content(&String::from_utf8_lossy(&diff.stdout), &verified)?)
        .map_err(|_| Error::Public(ErrorCode::SecretRedactionBlocked, "Sensitive data detected in the index. Remove it and stage the cleaned files before committing."))?;
    Ok(())
}

/// Strict two-phase `Header -> Hunk` unified diff validator for `ApplyGitHunkIndex`.
pub(crate) fn verify_single_file_hunk_patch(patch: &str, rel_path: &str) -> Result<()> {
    if patch.is_empty() || patch.contains('\0') {
        return Err(Error::Invalid);
    }
    let (a, b) = (format!("a/{rel_path}"), format!("b/{rel_path}"));
    let dg = format!("diff --git {a} {b}");
    let (mut in_hunk, mut saw_dg, mut saw_idx) = (false, false, false);
    let (mut old_null, mut new_null): (Option<bool>, Option<bool>) = (None, None);
    let (mut rem_old, mut rem_new, mut prev_kind) = (0usize, 0usize, None::<u8>);

    for raw in patch.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if !in_hunk {
            if line == dg && !saw_dg && !saw_idx && old_null.is_none() && new_null.is_none() {
                saw_dg = true;
            } else if line.starts_with("index ") && !saw_idx && old_null.is_none() {
                if !is_valid_regular_index_line(line) {
                    return Err(Error::Denied);
                }
                saw_idx = true;
            } else if let Some(t) = line.strip_prefix("--- ")
                && old_null.is_none()
                && new_null.is_none()
            {
                old_null = match t {
                    "/dev/null" => Some(true),
                    x if x == a => Some(false),
                    _ => return Err(Error::Denied),
                };
            } else if let Some(t) = line.strip_prefix("+++ ")
                && old_null.is_some()
                && new_null.is_none()
            {
                let is_null = match t {
                    "/dev/null" => true,
                    x if x == b => false,
                    _ => return Err(Error::Denied),
                };
                if old_null == Some(true) && is_null {
                    return Err(Error::Denied);
                }
                new_null = Some(is_null);
            } else if old_null.is_some()
                && new_null.is_some()
                && let Some((oc, nc)) = parse_hunk_counts(line)
            {
                (in_hunk, rem_old, rem_new, prev_kind) = (true, oc, nc, None);
            } else {
                return Err(Error::Denied);
            }
            continue;
        }
        if line == "\\ No newline at end of file" {
            prev_kind.take().ok_or(Error::Denied)?;
        } else if rem_old == 0 && rem_new == 0 {
            let (oc, nc) = parse_hunk_counts(line).ok_or(Error::Denied)?;
            (rem_old, rem_new, prev_kind) = (oc, nc, None);
        } else {
            match line.as_bytes().first().copied() {
                Some(b' ') if rem_old > 0 && rem_new > 0 => {
                    (rem_old, rem_new, prev_kind) = (rem_old - 1, rem_new - 1, Some(b' '));
                }
                Some(b'-') if rem_old > 0 => {
                    (rem_old, prev_kind) = (rem_old - 1, Some(b'-'));
                }
                Some(b'+') if rem_new > 0 => {
                    (rem_new, prev_kind) = (rem_new - 1, Some(b'+'));
                }
                _ => return Err(Error::Denied),
            }
        }
    }
    if in_hunk && rem_old == 0 && rem_new == 0 {
        Ok(())
    } else {
        Err(Error::Invalid)
    }
}

mod staged;

fn is_valid_regular_index_line(line: &str) -> bool {
    let mut parts = line.split(' ');
    let (Some("index"), Some(range)) = (parts.next(), parts.next()) else {
        return false;
    };
    let Some((lhs, rhs)) = range.split_once("..") else {
        return false;
    };
    let is_hex = |s: &str| (4..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit());
    is_hex(lhs)
        && is_hex(rhs)
        && matches!(
            (parts.next(), parts.next()),
            (None, None) | (Some("100644" | "100755"), None)
        )
}

fn parse_hunk_counts(line: &str) -> Option<(usize, usize)> {
    let (ranges, _) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old_s, new_s) = ranges.split_once(" +")?;
    let parse_cnt = |s: &str| -> Option<usize> {
        let digits = |d: &str| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit());
        match s.split_once(',') {
            Some((a, b)) if digits(a) && digits(b) => b.parse().ok(),
            None if digits(s) => Some(1),
            _ => None,
        }
    };
    let (oc, nc) = (parse_cnt(old_s)?, parse_cnt(new_s)?);
    (oc > 0 || nc > 0).then_some((oc, nc))
}
