//! Working-Tree Git wire queries & commands (`V38-DAEMON-GIT`).
//! Enforces scope ownership, `PrivacyShield`, active-turn exclusion, `L2->L3->L5` lease order,
//! 4 destructive Git receipts, and `<= 48 KiB` response payload framing.

use super::*;
use crate::scm::{
    GitHookScope, branch_ops, build_deterministic_commit_draft, exec_git_mutation, lease_order,
    open_dir_nofollow, sanitize_source_text, scan_git_hooks, working_tree,
};
use hex_core::scm_worktree::{WorktreeId, WorktreeLeaseTarget};
use hex_core::{HexignoreState, PrivacyShield, SecretRedactor};
use rusqlite::OptionalExtension;
use std::path::PathBuf;
use std::time::Duration;

struct GitCtx {
    scope_id: WorkspaceScopeId,
    repo_path: PathBuf,
    common_dir: PathBuf,
    lease_target: WorktreeLeaseTarget,
    worktree_id: Option<WorktreeId>,
    shield: PrivacyShield,
}

fn load_ctx(
    k: &Kernel,
    s: &Session,
    sid: Option<SessionId>,
    sc: WorkspaceScopeId,
    require_idle: Option<bool>,
) -> Result<GitCtx> {
    let gen_c = k
        .owner(s, None, Some(sc.clone()))?
        .generation
        .ok_or(Error::Denied)?;
    let repo_path = k.directory(&sc)?;
    let resolved = crate::memory::WorkspaceScope::resolve(Some(&repo_path))?.id();
    let bad = repo_path.iter().any(|p| p.eq_ignore_ascii_case(".git"))
        || repo_path.canonicalize()? != repo_path
        || !workspace::allowed(&repo_path)?
        || resolved.as_deref() != Some(sc.as_str());
    if bad {
        return Err(Error::Denied);
    }
    let dir = open_dir_nofollow(&repo_path)?;
    let fp = workspace::directory_fingerprint(&repo_path, &dir.metadata()?)?;
    let shield = workspace_policy::load_shield_at_dir(&dir);
    if matches!(shield.state(), HexignoreState::Error { .. }) {
        return Err(Error::Denied);
    }
    let sc_c = sc.clone();
    let worktree_id = k.store.db.call(move |db| {
        if let Some(ref sid) = sid {
            // The selected checkout owns the capability. The view must still name this scope.
            let view = SessionSummary::get(db, sid)?;
            if view.archived || view.workspace.scope_id() != Some(&sc_c) {
                return Err(Error::Denied);
            }
        }
        turns::admission::open(db, &gen_c)?;
        if !workspace::selected(db, &sc_c, &gen_c, &fp)? {
            return Err(Error::Denied);
        }
        if let Some(idle)=require_idle {
            turns::scope_activity(db,&sc_c)?.check(idle)?;
        }
        let sql = "SELECT id FROM managed_worktrees WHERE directory=?1 UNION ALL SELECT id FROM shared_checkouts WHERE directory=?1 LIMIT 1";
        let raw: Option<String> = db.query_row(sql, [&fp], |r| r.get(0)).optional()?;
        Ok(raw.and_then(|v| v.parse().ok()))
    })?;
    let lease_target = lease_order::resolve_git_roots(&repo_path)?;
    crate::scm::audit_wt_git_config(&repo_path)?;
    let common_dir = PathBuf::from(&lease_target.canonical_common_dir);
    Ok(GitCtx {
        scope_id: sc,
        repo_path,
        common_dir,
        lease_target,
        worktree_id,
        shield,
    })
}

fn trim<T: serde::Serialize>(items: &mut Vec<T>, truncated: &mut bool) -> Result<()> {
    while json(items)?.len() > MAX_V38_RESPONSE_PAYLOAD_BYTES - 512 && !items.is_empty() {
        items.pop();
        *truncated = true;
    }
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    let _adm = k.store.scm.admission.try_read().map_err(|_| Error::Stale)?;
    let resp = match q {
        Q::GetGitWorkingStatus { workspace_scope_id } => {
            let x = load_ctx(k, s, None, workspace_scope_id, None)?;
            let mut status =
                working_tree::working_status(&x.repo_path, x.scope_id, &x.shield, now()?)?;
            trim(&mut status.entries, &mut status.truncated)?;
            R::GitWorkingStatus { status }
        }
        Q::GetGitWorkingDiff {
            workspace_scope_id,
            rel_path,
            staged,
        } => {
            let x = load_ctx(k, s, None, workspace_scope_id, None)?;
            let pool = k.store.scm.cat_file_pool();
            let (entry, truncated) = working_tree::working_diff(
                &x.repo_path,
                &x.common_dir,
                pool,
                &rel_path,
                staged,
                &x.shield,
            )?;
            R::GitWorkingDiff {
                workspace_scope_id: x.scope_id,
                staged,
                entry,
                truncated,
            }
        }
        Q::ListGitBranches {
            workspace_scope_id,
            limit,
        } => {
            let x = load_ctx(k, s, None, workspace_scope_id, None)?;
            let (mut branches, mut truncated) = branch_ops::list_branches(&x.repo_path, limit)?;
            trim(&mut branches, &mut truncated)?;
            R::GitBranchList {
                workspace_scope_id: x.scope_id,
                branches,
                truncated,
            }
        }
        Q::GetGitCommitLog {
            workspace_scope_id,
            cursor,
            limit,
        } => {
            let x = load_ctx(k, s, None, workspace_scope_id, None)?;
            let (commits, next_cursor, has_more) =
                working_tree::commit_log(&x.repo_path, cursor.as_deref(), limit)?;
            R::GitCommitLog {
                workspace_scope_id: x.scope_id,
                commits,
                next_cursor,
                has_more,
            }
        }
        Q::ListGitStashes { workspace_scope_id } => {
            let x = load_ctx(k, s, None, workspace_scope_id, None)?;
            let wrap = |stashes| R::GitStashList {
                workspace_scope_id: x.scope_id.clone(),
                stashes,
            };
            let budget = FrameBudget::for_shell(&wrap(vec![]), MAX_V38_RESPONSE_PAYLOAD_BYTES)?;
            wrap(budget.take_vec(branch_ops::list_stashes(&x.repo_path)?)?)
        }
        _ => return Err(Error::Invalid),
    };
    if json(&resp)?.len() > MAX_V38_RESPONSE_PAYLOAD_BYTES {
        return Err(Error::Rpc(ErrorCode::InvalidFrame));
    }
    Ok(resp)
}

fn cmd_envelope(c: &C) -> Result<(Option<SessionId>, WorkspaceScopeId, bool, bool)> {
    Ok(match c {
        C::StageGitPaths {
            workspace_scope_id, ..
        }
        | C::UnstageGitPaths {
            workspace_scope_id, ..
        }
        | C::ApplyGitHunkIndex {
            workspace_scope_id, ..
        }
        | C::DiscardGitWorkingPaths {
            workspace_scope_id, ..
        }
        | C::CreateGitCommit {
            workspace_scope_id, ..
        }
        | C::RunGitStashOp {
            workspace_scope_id, ..
        } => (None, workspace_scope_id.clone(), true, false),
        C::RunGitSyncOp {
            workspace_scope_id,
            sync_op,
            ..
        } => (
            None,
            workspace_scope_id.clone(),
            !matches!(sync_op, GitSyncOp::Fetch),
            false,
        ),
        C::SwitchGitBranch {
            session_id,
            workspace_scope_id,
            ..
        }
        | C::CreateGitBranch {
            session_id,
            workspace_scope_id,
            ..
        } => (
            Some(session_id.clone()),
            workspace_scope_id.clone(),
            true,
            true,
        ),
        _ => return Err(Error::Invalid),
    })
}

fn consume(
    k: &Kernel,
    s: &Session,
    r: Option<&ApprovalReceiptId>,
    c: &C,
    hook: Option<String>,
) -> Result<()> {
    let grant = k.take_grant(s, r.ok_or(Error::Denied)?)?;
    let cmd = c.clone();
    k.store.db.write(move |db| match hook {
        Some(d) => grant.consume_git_hooks(db, &cmd, &d),
        None => grant.consume(db, &cmd),
    })
}

pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    if let C::DraftGitCommitIntent { workspace_scope_id } = c {
        let _adm = k.store.scm.admission.try_read().map_err(|_| Error::Stale)?;
        let x = load_ctx(k, s, None, workspace_scope_id, None)?;
        return Ok(A::GitCommitIntentDrafted {
            draft: draft_intent(k, &x)?,
        });
    }
    let (sid, sc, idle, checkout) = cmd_envelope(&c)?;
    let switching = matches!(c, C::SwitchGitBranch { .. });
    if let C::SwitchGitBranch { branch_name, .. } | C::CreateGitBranch { branch_name, .. } = &c {
        worktrees::check_branch(branch_name)?;
    }
    let index_only = matches!(
        c,
        C::StageGitPaths { .. } | C::UnstageGitPaths { .. } | C::ApplyGitHunkIndex { .. }
    );
    // Close the gap between the last idle check and a new workspace turn being admitted.
    let admission = &k.store.scm.admission;
    let (_shared, _exclusive) = if idle && !index_only {
        (None, Some(admission.try_write().map_err(|_| Error::Stale)?))
    } else {
        (Some(admission.try_read().map_err(|_| Error::Stale)?), None)
    };
    let x = load_ctx(k, s, sid, sc, idle.then_some(!index_only))?;
    let hooks = match &c {
        C::DiscardGitWorkingPaths {
            host_approval_receipt_id,
            ..
        }
        | C::RunGitStashOp {
            stash_op:
                GitStashOp::Drop {
                    host_approval_receipt_id,
                    ..
                },
            ..
        } => {
            consume(k, s, host_approval_receipt_id.as_ref(), &c, None)?;
            None
        }
        C::CreateGitCommit {
            skip_hooks,
            hook_approval_receipt_id,
            ..
        } if !*skip_hooks => {
            let b = scan_git_hooks(&x.repo_path, &x.common_dir, GitHookScope::Commit)?;
            if b.has_hooks() || hook_approval_receipt_id.is_some() {
                consume(
                    k,
                    s,
                    hook_approval_receipt_id.as_ref(),
                    &c,
                    Some(b.combined_digest.clone()),
                )?;
            }
            Some(b)
        }
        C::RunGitSyncOp {
            sync_op: GitSyncOp::Push { .. },
            host_approval_receipt_id,
            ..
        } => {
            let b = scan_git_hooks(&x.repo_path, &x.common_dir, GitHookScope::Push)?;
            consume(
                k,
                s,
                host_approval_receipt_id.as_ref(),
                &c,
                Some(b.combined_digest.clone()),
            )?;
            Some(b)
        }
        _ => None,
    };
    let lease = k
        .store
        .scm
        .acquire_leases(std::slice::from_ref(&x.lease_target), checkout)?;
    let busy = lease.has_registered_active_turn(x.worktree_id);
    // Serialize index mutation with ticket resolution so an approved tool cannot resume mid-stage.
    let ack = if index_only {
        k.store.db.call(move |db| {
            let activity = turns::scope_activity(db, &x.scope_id)?;
            activity.check(false)?;
            if busy && activity == turns::ScopeTurnActivity::Idle {
                return Err(Error::Stale);
            }
            exec_git_mutation(&x.repo_path, x.scope_id, &x.shield, c, None, busy, now()?)
        })?
    } else {
        if idle {
            let scope = x.scope_id.clone();
            k.store
                .db
                .call(move |db| turns::scope_activity(db, &scope)?.check(true))?;
            if busy {
                turns::ScopeTurnActivity::ActivelyMutating.check(true)?;
            }
        }
        exec_git_mutation(
            &x.repo_path,
            x.scope_id,
            &x.shield,
            c,
            hooks.as_ref(),
            busy,
            now()?,
        )
        .map_err(|e| {
            if switching {
                worktrees::branch_error(e)
            } else {
                e
            }
        })?
    };
    drop(lease);
    k.changes.notify();
    Ok(ack)
}

fn draft_intent(k: &Kernel, x: &GitCtx) -> Result<GitCommitDraft> {
    let st = working_tree::working_status(&x.repo_path, x.scope_id.clone(), &x.shield, now()?)?;
    let mut draft = build_deterministic_commit_draft(&st, now()?);
    let backend = k.store.db.call(|db| {
        let q = "SELECT backend FROM background_utility_route WHERE singleton=1";
        Ok(db
            .query_row(q, [], |r| r.get::<_, String>(0))
            .optional()?
            .map(BackendId::new))
    });
    if !draft.clusters.is_empty()
        && let Ok(Some(backend)) = backend
    {
        let p = format!(
            "Write a concise git commit subject (<=72 chars) for staged files:\n{}",
            draft.body
        );
        if let Ok(Some(text)) = turns::live::utility::infer_bounded(
            k.providers.clone(),
            backend,
            p,
            Duration::from_secs(4),
            None,
        ) {
            let line = text.lines().next().unwrap_or("").trim();
            let red = SecretRedactor::new();
            if !line.is_empty() && line.len() <= 120 && red.inspect(line).is_ok() {
                draft.subject = sanitize_source_text(&red, line, 256);
            }
        }
    }
    Ok(draft)
}
