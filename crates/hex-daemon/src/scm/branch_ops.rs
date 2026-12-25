//! Non-destructive Git branch & stash operations (`INV-V38-GIT-01`, `INV-V38-GIT-02`).
//! By construction, `switch_branch` NEVER passes `--force`, `-f`, or `--discard-changes`.

use super::{GitOut, parse_stash_records, run_git_bounded};
use crate::{Error, Result};
use hex_core::SecretRedactor;
use hex_core::scm_worktree::{
    AUTO_STASH_MESSAGE, BranchSwitchPlan, BranchSwitchRequest, ScmPolicyError,
    evaluate_branch_switch, validate_git_branch_name,
};
use hex_protocol::{
    ErrorCode, GitBranchEntry, GitBranchSwitchResult, GitStashEntry, GitStashOp,
    MAX_GIT_BRANCH_LIST_LIMIT, ProtocolError, WorkspaceScopeId,
};
use std::{path::Path, time::Duration};

const BRANCH_TIMEOUT: Duration = Duration::from_secs(15);
const BRANCH_FMT: &str = "--format=%(refname)\x1f%(refname:short)\x1f%(HEAD)\x1f%(objectname)\x1f%(upstream:short)\x1f%(upstream:track)\x1f%(worktreepath)\x1e";

fn run_br(repo: &Path, args: &[&str]) -> Result<GitOut> {
    run_git_bounded(repo, args, None, BRANCH_TIMEOUT)
}

fn rev_oid(repo: &Path, rev: &str) -> Result<Option<String>> {
    let out = run_br(repo, &["rev-parse", "--verify", rev])?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    Ok((out.success && !s.is_empty()).then_some(s))
}

pub fn list_branches(repo: &Path, limit: Option<u32>) -> Result<(Vec<GitBranchEntry>, bool)> {
    let cap = limit
        .unwrap_or(MAX_GIT_BRANCH_LIST_LIMIT)
        .clamp(1, MAX_GIT_BRANCH_LIST_LIMIT) as usize;
    let out = run_br(
        repo,
        &["for-each-ref", BRANCH_FMT, "refs/heads", "refs/remotes"],
    )?;
    if !out.success {
        return Err(Error::Denied);
    }
    let (mut branches, mut truncated) = (Vec::new(), false);
    for rec in String::from_utf8_lossy(&out.stdout).split('\x1e') {
        let p: Vec<&str> = rec.trim_matches(['\n', '\r']).split('\x1f').collect();
        if p.len() < 7 || p[0].ends_with("/HEAD") || validate_git_branch_name(p[1]).is_err() {
            continue;
        }
        if branches.len() >= cap {
            truncated = true;
            break;
        }
        let (mut ahead, mut behind) = (0, 0);
        for tok in p[5].trim_matches(['[', ']']).split(',').map(str::trim) {
            if let Some(v) = tok.strip_prefix("ahead ") {
                ahead = v.parse().unwrap_or(0);
            } else if let Some(v) = tok.strip_prefix("behind ") {
                behind = v.parse().unwrap_or(0);
            }
        }
        let wt = Path::new(p[6]).file_name().and_then(|s| s.to_str());
        let ne = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        branches.push(GitBranchEntry {
            name: p[1].to_owned(),
            is_current: p[2] == "*",
            is_remote: p[0].starts_with("refs/remotes/"),
            head_oid: ne(p[3]),
            upstream: ne(p[4]),
            ahead,
            behind,
            worktree_label: (!p[6].is_empty())
                .then_some(wt)
                .flatten()
                .map(str::to_owned),
        });
    }
    Ok((branches, truncated))
}

pub fn switch_branch(
    repo: &Path,
    scope_id: WorkspaceScopeId,
    branch_name: &str,
    stash_dirty: bool,
    has_active_turn: bool,
    has_pending_write_batch: bool,
) -> Result<GitBranchSwitchResult> {
    let req = BranchSwitchRequest {
        branch_name: branch_name.to_owned(),
        stash_dirty,
        has_active_turn,
        has_pending_write_batch,
    };
    let (target, stash_ref) = match evaluate_branch_switch(&req).map_err(map_err)? {
        BranchSwitchPlan::SwitchNonForce { branch, .. } => (branch, None),
        BranchSwitchPlan::AutoStashThenSwitch {
            branch,
            stash_message,
            ..
        } => {
            let st = run_br(
                repo,
                &["status", "--porcelain=v2", "-z", "--untracked-files=all"],
            )?;
            if !st.success {
                return Err(Error::Stale);
            }
            let sr = if !st.stdout.is_empty() {
                let before_len = list_stashes(repo)?.len();
                let before_top = rev_oid(repo, "stash@{0}")?;
                if !run_br(repo, &["stash", "push", "-u", "-m", stash_message])?.success {
                    return Err(Error::Stale);
                }
                let after = list_stashes(repo)?;
                let after_top = rev_oid(repo, "stash@{0}")?;
                let created =
                    after.len() == before_len + 1 && after_top.is_some() && after_top != before_top;
                if !created {
                    return Err(Error::Stale);
                }
                let top = after.first().ok_or(Error::Stale)?;
                if !top.message.contains(stash_message) && !top.message.contains(AUTO_STASH_MESSAGE)
                {
                    return Err(Error::Stale);
                }
                Some(top.stash_ref.clone())
            } else {
                None
            };
            (branch, sr)
        }
    };
    let sw = run_br(repo, &["switch", "--no-guess", "--", &target])?;
    if !sw.success {
        if let Some(sr) = stash_ref {
            let msg = format!("Branch switch failed; dirty changes preserved in {sr}");
            let err = ProtocolError::new(ErrorCode::Conflict, msg)
                .with_details(format!("stash_ref={sr}"));
            return Err(Error::Protocol(Box::new(err)));
        }
        let miss = String::from_utf8_lossy(&sw.stderr).contains("invalid reference");
        return Err(if miss {
            Error::Rpc(ErrorCode::NotFound)
        } else {
            Error::Stale
        });
    }
    Ok(GitBranchSwitchResult {
        workspace_scope_id: scope_id,
        branch_name: target,
        head_oid: rev_oid(repo, "HEAD")?,
        stash_ref,
    })
}

pub fn create_branch(
    repo: &Path,
    branch_name: &str,
    start_point: Option<&str>,
    checkout: bool,
    has_active_turn: bool,
) -> Result<GitBranchEntry> {
    validate_git_branch_name(branch_name).map_err(map_err)?;
    if has_active_turn {
        return Err(Error::Stale);
    }
    if let Some(sp) = start_point {
        let oid = matches!(sp.len(), 40 | 64) && sp.bytes().all(|b| b.is_ascii_hexdigit());
        if !oid && validate_git_branch_name(sp).is_err() {
            return Err(Error::Invalid);
        }
    }
    let full = format!("refs/heads/{branch_name}");
    if run_br(repo, &["show-ref", "--verify", "--quiet", &full])?.success {
        return Err(Error::Stale);
    }
    let out = match (checkout, start_point) {
        (true, Some(sp)) => run_br(repo, &["switch", "-c", branch_name, "--", sp])?,
        (true, None) => run_br(repo, &["switch", "-c", branch_name])?,
        (false, Some(sp)) => run_br(repo, &["branch", "--", branch_name, sp])?,
        (false, None) => run_br(repo, &["branch", "--", branch_name])?,
    };
    if !out.success {
        return Err(Error::Stale);
    }
    Ok(GitBranchEntry {
        name: branch_name.to_owned(),
        is_current: checkout,
        is_remote: false,
        head_oid: rev_oid(repo, &full)?,
        upstream: None,
        ahead: 0,
        behind: 0,
        worktree_label: None,
    })
}

pub fn list_stashes(repo: &Path) -> Result<Vec<GitStashEntry>> {
    let out = run_br(repo, &["stash", "list", "--format=%gd\x1f%gs\x1f%ct\x1e"])?;
    if !out.success {
        return Ok(Vec::new());
    }
    parse_stash_records(&out.stdout)
}

pub fn run_stash_op(repo: &Path, op: &GitStashOp) -> Result<(Option<String>, u32)> {
    let sr = match op {
        GitStashOp::Push {
            message,
            include_untracked,
        } => {
            let mut args = vec!["stash", "push"];
            if *include_untracked {
                args.push("-u");
            }
            if let Some(msg) = message {
                let bad =
                    msg.trim().is_empty() || msg.len() > 256 || msg.chars().any(char::is_control);
                if bad {
                    return Err(Error::Invalid);
                }
                SecretRedactor::new()
                    .inspect(msg)
                    .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                args.extend(["-m", msg]);
            }
            if !run_br(repo, &args)?.success {
                return Err(Error::Stale);
            }
            list_stashes(repo)?.first().map(|s| s.stash_ref.clone())
        }
        GitStashOp::Pop { index }
        | GitStashOp::Apply { index }
        | GitStashOp::Drop { index, .. } => {
            let sub = match op {
                GitStashOp::Pop { .. } => "pop",
                GitStashOp::Apply { .. } => "apply",
                _ => "drop",
            };
            let r = format!("stash@{{{index}}}");
            if !run_br(repo, &["stash", sub, &r])?.success {
                return Err(Error::Stale);
            }
            Some(r)
        }
    };
    Ok((sr, list_stashes(repo)?.len() as u32))
}

fn map_err(err: ScmPolicyError) -> Error {
    if err == ScmPolicyError::ActiveTurnConflict {
        Error::Stale
    } else {
        Error::Invalid
    }
}
