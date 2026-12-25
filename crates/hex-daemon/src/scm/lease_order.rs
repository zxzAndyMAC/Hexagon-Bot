//! Symlink-normalized Git root resolution (`<= 40` hops) and deterministic multi-root
//! RAII lock ordering (`LOCK_LEVEL_COMMON_DIR(2) -> LOCK_LEVEL_WORKTREE_LEASE(3) -> LOCK_LEVEL_CHECKOUT(5)`).

use super::{Registry, State, git};
use crate::{Error, Result};
use hex_core::{
    lock_hierarchy::{
        LOCK_LEVEL_CHECKOUT, LOCK_LEVEL_COMMON_DIR, LOCK_LEVEL_WORKTREE_LEASE, OrderedMutexGuard,
    },
    scm_worktree::{
        MAX_SYMLINK_HOPS, ScmLockAcquisition, ScmPolicyError, WorktreeId, WorktreeLeaseTarget,
        plan_multi_root_leases, resolve_symlink_chain,
    },
};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

/// RAII multi-root SCM lease guard. Field drop order enforces `L5 -> L3 -> L2`.
pub struct ScmLeaseGuard<'a> {
    _checkout: Option<OrderedMutexGuard<'a, LOCK_LEVEL_CHECKOUT, ()>>,
    _lease: OrderedMutexGuard<'a, LOCK_LEVEL_WORKTREE_LEASE, State>,
    _common: OrderedMutexGuard<'a, LOCK_LEVEL_COMMON_DIR, ()>,
    acquisitions: Vec<ScmLockAcquisition>,
}

impl ScmLeaseGuard<'_> {
    #[must_use]
    pub fn acquisitions(&self) -> &[ScmLockAcquisition] {
        &self.acquisitions
    }

    #[must_use]
    pub fn has_registered_active_turn(&self, worktree_id: Option<WorktreeId>) -> bool {
        worktree_id.is_some_and(|id| self._lease.active.active_turn_count(id) > 0)
    }
}

/// Acquires `L2 -> L3 [-> L5]` with canonical acquisition plan sorted by `plan_multi_root_leases`.
pub(crate) fn acquire_multi_root_leases<'a>(
    registry: &'a Registry,
    targets: &[WorktreeLeaseTarget],
    include_checkout: bool,
) -> Result<ScmLeaseGuard<'a>> {
    if targets.is_empty() {
        return Err(Error::Invalid);
    }
    let acquisitions = plan_multi_root_leases(targets, include_checkout);
    let common = registry.common_dir.lock().map_err(|_| Error::Stale)?;
    let lease = registry
        .state
        .lock_after(common.token())
        .map_err(|_| Error::Stale)?;
    let checkout = if include_checkout {
        Some(
            registry
                .checkout
                .lock_after(lease.token())
                .map_err(|_| Error::Stale)?,
        )
    } else {
        None
    };
    Ok(ScmLeaseGuard {
        _checkout: checkout,
        _lease: lease,
        _common: common,
        acquisitions,
    })
}

/// Resolves an absolute path enforcing `<= max_hops` symlink indirections and cycle detection.
pub fn resolve_path_bounded(path: &Path, max_hops: usize) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(Error::Denied);
    }
    let raw = path.to_str().ok_or(Error::Invalid)?;
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(Error::Invalid);
    }
    let mut remaining = max_hops;
    let mut visited = BTreeSet::new();
    let mut queue = split_components_rev(path);
    let mut cur = PathBuf::from("/");
    while let Some(part) = queue.pop() {
        if part == ".." {
            cur.pop();
            continue;
        }
        cur.push(&part);
        let cur_str = cur.to_str().ok_or(Error::Invalid)?.to_owned();
        if fs::read_link(&cur).is_ok() {
            let mut local_hops = 0usize;
            let resolved = resolve_symlink_chain(&cur_str, remaining, |p| {
                let target = fs::read_link(p).ok()?;
                local_hops += 1;
                target.to_str().map(str::to_owned)
            })
            .map_err(map_policy_err)?;
            if local_hops > remaining || !visited.insert((cur_str, resolved.clone())) {
                return Err(Error::Denied);
            }
            remaining -= local_hops;
            cur = PathBuf::from("/");
            queue.extend(split_components_rev(Path::new(&resolved)));
        }
    }
    let meta = fs::symlink_metadata(&cur).map_err(|_| Error::Denied)?;
    if meta.file_type().is_symlink() {
        return Err(Error::Denied);
    }
    Ok(cur)
}

fn split_components_rev(path: &Path) -> Vec<String> {
    let mut parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(seg) => seg.to_str().map(str::to_owned),
            Component::ParentDir => Some("..".to_owned()),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect();
    parts.reverse();
    parts
}

/// Resolves `canonical_worktree` and `canonical_common_dir` with `<= 40`-hop symlink bounds.
pub fn resolve_git_roots(worktree: &Path) -> Result<WorktreeLeaseTarget> {
    let wt = resolve_path_bounded(worktree, MAX_SYMLINK_HOPS)?;
    if !wt.is_dir() || wt.iter().any(|p| p.eq_ignore_ascii_case(".git")) {
        return Err(Error::Denied);
    }
    let raw_common = git(
        &wt,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let common = resolve_path_bounded(Path::new(&raw_common), MAX_SYMLINK_HOPS)?;
    if !common.is_dir() {
        return Err(Error::Denied);
    }
    Ok(WorktreeLeaseTarget {
        canonical_common_dir: common.to_str().ok_or(Error::Invalid)?.to_owned(),
        canonical_worktree: wt.to_str().ok_or(Error::Invalid)?.to_owned(),
    })
}

fn map_policy_err(err: ScmPolicyError) -> Error {
    match err {
        ScmPolicyError::SymlinkCycleDetected | ScmPolicyError::SymlinkHopLimitExceeded { .. } => {
            Error::Denied
        }
        ScmPolicyError::ActiveTurnConflict => Error::Stale,
        _ => Error::Invalid,
    }
}
