//! Working-Tree Git queries & mutations isolated from Shadow Checkpoint repositories.

use super::cat_file_pool::{CatFileBatchPool, MAX_CAT_FILE_BLOB_BYTES};
use super::shadow_diff::parse_unified_diff;
pub use super::wt_guard::validate_wt_rel_path;
use super::wt_guard::{
    ensure_no_index_lock, ensure_safe_file_target, live_file_sha256, redact_diff_entry,
    verify_rel_path_nofollow, verify_single_file_hunk_patch, verify_staged_commit_safe,
};
use super::{
    GitOut, VerifiedHookBundle, bound_diff_entry, detect_repo_state, git_nul_list,
    parse_commit_records, parse_porcelain_entry, resolve_git_dir, run_git_bounded,
    run_git_staged_hooks, sanitize_source_text, synth_untracked_diff,
};
use crate::{Error, Result};
use hex_core::{HexignoreState, PrivacyShield, SecretRedactor, sha256};
use hex_protocol::{
    DiffFileEntry, ErrorCode, GitCommitEntry, GitSyncOp, GitWorkingStatus, MAX_GIT_BATCH_PATHS,
    MAX_GIT_COMMIT_LOG_LIMIT, MAX_GIT_STATUS_ENTRIES, SafeU64, Sha256Hex, WorkspaceScopeId,
};
use std::path::Path;
use std::time::Duration;

const LOCAL_TIMEOUT: Duration = Duration::from_secs(15);
const SYNC_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_DIFF_ENTRY_BYTES: usize = 42 * 1024;
const LOG_FMT: &str = "--format=%H\x1f%h\x1f%s\x1f%an\x1f%ct\x1f%P\x1e";

fn git_local(repo: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<GitOut> {
    run_git_bounded(repo, args, stdin, LOCAL_TIMEOUT)
}

fn run_paths(repo: &Path, prefix: &[&str], paths: &[String]) -> Result<GitOut> {
    let mut args = prefix.to_vec();
    args.extend(paths.iter().map(String::as_str));
    git_local(repo, &args, None)
}

fn parse_ab(v: &str) -> (u32, u32) {
    let mut ab = v.split_whitespace();
    let p = |t: Option<&str>, c| {
        t.and_then(|x| x.strip_prefix(c))
            .and_then(|x| x.parse().ok())
            .unwrap_or(0)
    };
    (p(ab.next(), '+'), p(ab.next(), '-'))
}

pub fn working_status(
    repo: &Path,
    scope_id: WorkspaceScopeId,
    shield: &PrivacyShield,
    observed_at_ms: SafeU64,
) -> Result<GitWorkingStatus> {
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    let st = [
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
    ];
    let out = git_local(repo, &st, None)?;
    if !out.success {
        return Err(Error::Denied);
    }
    let (mut branch, mut head_oid, mut upstream) = (None, None, None);
    let (mut ahead, mut behind, mut detached, mut truncated) = (0u32, 0u32, false, false);
    let mut entries = Vec::new();
    let visible = |p: &str| {
        validate_wt_rel_path(p, shield).is_ok()
            && (!hex_core::privacy_shield::is_safe_workspace_skill_path(p, false)
                || verify_rel_path_nofollow(repo, p, true, true).is_ok())
    };
    let mut iter = out.stdout.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = iter.next() {
        let s = String::from_utf8_lossy(rec);
        if let Some(v) = s.strip_prefix("# branch.oid ") {
            head_oid = (v != "(initial)").then(|| v.to_owned());
        } else if let Some(v) = s.strip_prefix("# branch.head ") {
            if v == "(detached)" {
                detached = true;
            } else {
                branch = Some(v.to_owned());
            }
        } else if let Some(v) = s.strip_prefix("# branch.upstream ") {
            upstream = Some(v.to_owned());
        } else if let Some(v) = s.strip_prefix("# branch.ab ") {
            (ahead, behind) = parse_ab(v);
        } else if let Some(e) = parse_porcelain_entry(&s, &mut iter) {
            let vis = visible(&e.rel_path) && e.orig_rel_path.as_deref().is_none_or(visible);
            if vis && entries.len() >= MAX_GIT_STATUS_ENTRIES {
                truncated = true;
            } else if vis {
                entries.push(e);
            }
        }
    }
    let repo_state = detect_repo_state(&resolve_git_dir(repo)?, detached);
    Ok(GitWorkingStatus {
        workspace_scope_id: scope_id,
        branch,
        head_oid,
        upstream,
        ahead,
        behind,
        repo_state,
        entries,
        truncated,
        observed_at_ms,
    })
}

fn empty_entry(rel_path: &str, binary: bool, sha: Option<Sha256Hex>) -> DiffFileEntry {
    DiffFileEntry {
        relative_path: rel_path.to_owned(),
        added_lines: 0,
        removed_lines: 0,
        binary,
        hunks: Vec::new(),
        current_sha256: sha,
    }
}

pub fn working_diff(
    repo: &Path,
    common_dir: &Path,
    pool: &CatFileBatchPool,
    rel_path: &str,
    staged: bool,
    shield: &PrivacyShield,
) -> Result<(DiffFileEntry, bool)> {
    ensure_safe_file_target(repo, rel_path, shield)?;
    let spec = format!("HEAD:{rel_path}");
    if let Ok(Some(meta)) = pool.check_object(common_dir, &spec, shield, None)
        && (meta.object_type != "blob" || meta.size > MAX_CAT_FILE_BLOB_BYTES)
    {
        let sha = live_file_sha256(repo, rel_path).ok().flatten();
        return Ok((empty_entry(rel_path, true, sha), true));
    }
    const BASE_DIFF: [&str; 5] = [
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--unified=3",
        "--no-renames",
    ];
    let mut args = BASE_DIFF.to_vec();
    if staged {
        args.push("--cached");
    }
    args.extend(["--", rel_path]);
    let out = git_local(repo, &args, None)?;
    if !out.success {
        return Err(Error::Denied);
    }
    let txt = String::from_utf8_lossy(&out.stdout);
    let mut entry = if let Some(first) = parse_unified_diff("wt", &txt).into_iter().next() {
        let mut e = first.entry;
        e.relative_path = rel_path.to_owned();
        e
    } else {
        const UNTRACKED: [&str; 5] = ["ls-files", "--others", "--exclude-standard", "-z", "--"];
        let mut u = UNTRACKED.to_vec();
        u.push(rel_path);
        if !staged && git_local(repo, &u, None).is_ok_and(|o| o.success && !o.stdout.is_empty()) {
            synth_untracked_diff(repo, rel_path)?
        } else {
            empty_entry(rel_path, false, None)
        }
    };
    entry.current_sha256 = live_file_sha256(repo, rel_path)?.or_else(|| {
        pool.read_blob(common_dir, &spec, shield, None)
            .ok()
            .flatten()
            .map(|b| Sha256Hex::new(sha256(&b.bytes).to_hex()))
    });
    redact_diff_entry(&mut entry);
    let truncated = bound_diff_entry(&mut entry, MAX_DIFF_ENTRY_BYTES);
    Ok((entry, truncated))
}

pub fn commit_log(
    repo: &Path,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> Result<(Vec<GitCommitEntry>, Option<String>, bool)> {
    let cap = limit
        .unwrap_or(MAX_GIT_COMMIT_LOG_LIMIT)
        .clamp(1, MAX_GIT_COMMIT_LOG_LIMIT);
    let n_str = (cap + 1).to_string();
    let mut args = vec!["log", LOG_FMT, "-n", &n_str];
    if let Some(c) = cursor {
        if !matches!(c.len(), 40 | 64) || !c.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid);
        }
        args.extend(["--skip=1", c]);
    }
    let out = git_local(repo, &args, None)?;
    if !out.success {
        return Ok((Vec::new(), None, false));
    }
    let mut commits = parse_commit_records(&out.stdout)?;
    let has_more = commits.len() > cap as usize;
    if has_more {
        commits.truncate(cap as usize);
    }
    let next = has_more
        .then(|| commits.last().map(|c| c.oid.clone()))
        .flatten();
    Ok((commits, next, has_more))
}

pub fn stage_paths(repo: &Path, paths: &[String], shield: &PrivacyShield) -> Result<Vec<String>> {
    validate_batch(repo, paths, shield)?;
    ensure_no_index_lock(repo)?;
    run_paths(repo, &["add", "--"], paths)?
        .success
        .then(|| paths.to_vec())
        .ok_or(Error::Denied)
}

pub fn unstage_paths(repo: &Path, paths: &[String], shield: &PrivacyShield) -> Result<Vec<String>> {
    validate_batch(repo, paths, shield)?;
    ensure_no_index_lock(repo)?;
    let has_head = git_local(repo, &["rev-parse", "--verify", "--quiet", "HEAD"], None)?.success;
    let pfx: &[&str] = if has_head {
        &["reset", "-q", "HEAD", "--"]
    } else {
        &["rm", "--cached", "-q", "--"]
    };
    run_paths(repo, pfx, paths)?
        .success
        .then(|| paths.to_vec())
        .ok_or(Error::Denied)
}

pub fn apply_hunk_index(
    repo: &Path,
    rel_path: &str,
    hunk_patch: &str,
    reverse: bool,
    expected_sha256: &Sha256Hex,
    shield: &PrivacyShield,
) -> Result<Sha256Hex> {
    ensure_safe_file_target(repo, rel_path, shield)?;
    ensure_no_index_lock(repo)?;
    verify_single_file_hunk_patch(hunk_patch, rel_path)?;
    if live_file_sha256(repo, rel_path)?.ok_or(Error::Rpc(ErrorCode::NotFound))? != *expected_sha256
    {
        return Err(Error::Stale);
    }
    let args: &[&str] = if reverse {
        &["apply", "--cached", "--unidiff-zero", "-R", "-"]
    } else {
        &["apply", "--cached", "--unidiff-zero", "-"]
    };
    if !git_local(repo, args, Some(hunk_patch.as_bytes()))?.success {
        return Err(Error::Stale);
    }
    live_file_sha256(repo, rel_path)?.ok_or(Error::OutcomeUnknown)
}

pub fn discard_working_paths(
    repo: &Path,
    paths: &[String],
    include_untracked: bool,
    shield: &PrivacyShield,
) -> Result<Vec<String>> {
    validate_batch(repo, paths, shield)?;
    let tracked = git_nul_list(repo, &["ls-files", "-z", "--"], paths)?;
    let untracked = git_nul_list(
        repo,
        &["ls-files", "--others", "--exclude-standard", "-z", "--"],
        paths,
    )?;
    for p in tracked.iter().chain(untracked.iter()) {
        validate_wt_rel_path(p, shield)?;
        verify_rel_path_nofollow(repo, p, true, true)?;
    }
    let mut discarded = Vec::new();
    if !tracked.is_empty() {
        if !run_paths(repo, &["restore", "--worktree", "--"], &tracked)?.success {
            return Err(Error::Denied);
        }
        discarded.extend(tracked);
    }
    if include_untracked && !untracked.is_empty() {
        if !run_paths(repo, &["clean", "-fd", "--"], &untracked)?.success {
            return Err(Error::Denied);
        }
        discarded.extend(untracked);
    }
    Ok(discarded)
}

pub fn create_commit(
    repo: &Path,
    message: &str,
    amend: bool,
    skip_hooks: bool,
    hooks: Option<&VerifiedHookBundle>,
    shield: &PrivacyShield,
) -> Result<GitCommitEntry> {
    if message.trim().is_empty() || message.len() > 16_384 {
        return Err(Error::Invalid);
    }
    SecretRedactor::new()
        .inspect(message)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    if amend && super::head_commit(repo)?.is_none() {
        return Err(Error::Public(
            ErrorCode::ValidationFailed,
            "Create a first commit before amending.",
        ));
    }
    verify_staged_commit_safe(repo, shield)?;
    let mut args = vec!["commit"];
    if skip_hooks {
        args.push("--no-verify");
    }
    if amend {
        args.push("--amend");
    }
    args.extend(["-F", "-"]);
    let out = if !skip_hooks
        && let Some(b) = hooks
        && b.has_hooks()
    {
        run_git_staged_hooks(repo, b, &args, Some(message.as_bytes()), LOCAL_TIMEOUT)?
    } else {
        git_local(repo, &args, Some(message.as_bytes()))?
    };
    if !out.success {
        return Err(Error::Stale);
    }
    let head = git_local(repo, &["log", "-n", "1", LOG_FMT, "HEAD"], None)?;
    parse_commit_records(&head.stdout)?
        .into_iter()
        .next()
        .ok_or(Error::OutcomeUnknown)
}

pub fn run_sync_op(
    repo: &Path,
    op: GitSyncOp,
    hooks: Option<&VerifiedHookBundle>,
) -> Result<String> {
    let out = match op {
        GitSyncOp::Fetch => run_git_bounded(repo, &["fetch", "--prune"], None, SYNC_TIMEOUT)?,
        GitSyncOp::Pull { rebase } => {
            let a: &[&str] = if rebase {
                &["pull", "--rebase"]
            } else {
                &["pull"]
            };
            run_git_bounded(repo, a, None, SYNC_TIMEOUT)?
        }
        GitSyncOp::Push {
            force_with_lease,
            set_upstream,
        } => {
            let mut args = vec!["push"];
            if force_with_lease {
                args.push("--force-with-lease");
            }
            if set_upstream {
                args.push("-u");
            }
            match hooks.filter(|b| b.has_hooks()) {
                Some(b) => run_git_staged_hooks(repo, b, &args, None, SYNC_TIMEOUT)?,
                None => run_git_bounded(repo, &args, None, SYNC_TIMEOUT)?,
            }
        }
    };
    if !out.success {
        return Err(Error::Stale);
    }
    let raw = format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = sanitize_source_text(&SecretRedactor::new(), raw.trim(), 1_024);
    Ok(if summary.is_empty() {
        "ok".to_owned()
    } else {
        summary
    })
}

fn validate_batch(repo: &Path, paths: &[String], shield: &PrivacyShield) -> Result<()> {
    if paths.is_empty() || paths.len() > MAX_GIT_BATCH_PATHS {
        return Err(Error::Invalid);
    }
    for p in paths {
        ensure_safe_file_target(repo, p, shield)?;
    }
    Ok(())
}
