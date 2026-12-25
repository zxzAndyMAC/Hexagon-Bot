//! Multi-root lease ordering, symlink hop bounds, Git ref/`cat-file` sanitization,
//! and non-destructive branch switch planning (`INV-V38-GIT-01/02`, `INV-P1-GIT-01`).

use core::fmt;
use std::collections::BTreeSet;

use crate::lock_hierarchy::{
    LOCK_LEVEL_CHECKOUT, LOCK_LEVEL_COMMON_DIR, LOCK_LEVEL_WORKTREE_LEASE,
};

pub const MAX_SYMLINK_HOPS: usize = 40;
pub const MAX_GIT_BRANCH_NAME_BYTES: usize = 255;
pub const AUTO_STASH_MESSAGE: &str = "hexagon-auto-stash";
pub const BRANCH_SWITCH_LOCK_ORDER: [u8; 3] = [
    LOCK_LEVEL_COMMON_DIR,
    LOCK_LEVEL_WORKTREE_LEASE,
    LOCK_LEVEL_CHECKOUT,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScmPolicyError {
    EmptyPath,
    ForbiddenControlChar,
    SymlinkHopLimitExceeded { max_hops: usize },
    SymlinkCycleDetected,
    InvalidBranchName(&'static str),
    InvalidCatFileSpec(&'static str),
    ActiveTurnConflict,
}

impl fmt::Display for ScmPolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SCM policy violation: {self:?}")
    }
}
impl std::error::Error for ScmPolicyError {}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorktreeLeaseTarget {
    pub canonical_common_dir: String,
    pub canonical_worktree: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScmLockAcquisition {
    pub lock_level: u8,
    pub canonical_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchSwitchRequest {
    pub branch_name: String,
    pub stash_dirty: bool,
    pub has_active_turn: bool,
    pub has_pending_write_batch: bool,
}

/// Non-destructive branch switch plan; by construction, no `--force` variant exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BranchSwitchPlan {
    SwitchNonForce {
        branch: String,
        requires_checkout_lock_order: [u8; 3],
    },
    AutoStashThenSwitch {
        branch: String,
        stash_message: &'static str,
        requires_checkout_lock_order: [u8; 3],
    },
}

/// Pure symlink-chain resolver enforcing cycle detection and `<= max_hops` indirections.
pub fn resolve_symlink_chain<F>(
    start: &str,
    max_hops: usize,
    mut read_link: F,
) -> Result<String, ScmPolicyError>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut cur = normalize_lexical_path(start)?;
    let mut seen = BTreeSet::from([cur.clone()]);
    let mut hops = 0usize;
    while let Some(target) = read_link(&cur) {
        if hops >= max_hops {
            return Err(ScmPolicyError::SymlinkHopLimitExceeded { max_hops });
        }
        let next = if target.starts_with('/') {
            target
        } else {
            match cur.rsplit_once('/') {
                Some(("", _)) => format!("/{target}"),
                Some((parent, _)) => format!("{parent}/{target}"),
                None => target,
            }
        };
        cur = normalize_lexical_path(&next)?;
        hops += 1;
        if !seen.insert(cur.clone()) {
            return Err(ScmPolicyError::SymlinkCycleDetected);
        }
    }
    Ok(cur)
}

/// Deduplicated, permutation-invariant lock plan sorted by `(lock_level ASC, path bytes ASC)`.
#[must_use]
pub fn plan_multi_root_leases(
    targets: &[WorktreeLeaseTarget],
    include_checkout: bool,
) -> Vec<ScmLockAcquisition> {
    let mut plan = BTreeSet::new();
    let mut add = |lock_level, path: &str| {
        plan.insert(ScmLockAcquisition {
            lock_level,
            canonical_path: path.to_owned(),
        });
    };
    for t in targets {
        add(LOCK_LEVEL_COMMON_DIR, &t.canonical_common_dir);
        add(LOCK_LEVEL_WORKTREE_LEASE, &t.canonical_worktree);
        if include_checkout {
            add(LOCK_LEVEL_CHECKOUT, &t.canonical_worktree);
        }
    }
    plan.into_iter().collect()
}

/// Validates a Git branch name per strict `git check-ref-format` and flag-injection defenses.
pub fn validate_git_branch_name(name: &str) -> Result<(), ScmPolicyError> {
    use ScmPolicyError::InvalidBranchName as ErrB;
    if name.is_empty() || name.len() > MAX_GIT_BRANCH_NAME_BYTES || name == "@" {
        return Err(ErrB("empty, overlong, or bare '@'"));
    }
    if name.starts_with(['-', '.', '/']) || name.ends_with(['/', '.']) || name.ends_with(".lock") {
        return Err(ErrB("invalid edge char or .lock suffix"));
    }
    if name.contains("..") || name.contains("@{") || name.contains("//") {
        return Err(ErrB("contains forbidden sequence"));
    }
    if name
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f || b" ~^:?*[\\".contains(&b))
    {
        return Err(ErrB("contains forbidden character"));
    }
    if name
        .split('/')
        .any(|s| s.is_empty() || s.starts_with('.') || s.ends_with(".lock"))
    {
        return Err(ErrB("invalid path component"));
    }
    Ok(())
}

/// Validates a `git cat-file --batch` specifier: 40/64-hex OID or `<rev>:<rel_path>`.
pub fn validate_cat_file_spec(spec: &str) -> Result<(), ScmPolicyError> {
    use ScmPolicyError::InvalidCatFileSpec as ErrC;
    if spec.is_empty() || spec.starts_with('-') || spec.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ErrC("empty, leading dash, or control char"));
    }
    let Some((rev, rel)) = spec.split_once(':') else {
        return is_hex_oid(spec)
            .then_some(())
            .ok_or(ErrC("expected 40/64-hex OID or rev:path"));
    };
    if !is_hex_oid(rev) {
        validate_git_branch_name(rev).map_err(|_| ErrC("invalid revision"))?;
    }
    if rel.is_empty() || rel.starts_with('/') || rel.ends_with('/') || rel.contains(['\\', ':']) {
        return Err(ErrC("invalid relative path"));
    }
    if rel
        .split('/')
        .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return Err(ErrC("path traversal or empty segment"));
    }
    Ok(())
}

/// Evaluates a non-destructive branch switch request (`INV-V38-GIT-01`, `INV-V38-GIT-02`).
pub fn evaluate_branch_switch(
    req: &BranchSwitchRequest,
) -> Result<BranchSwitchPlan, ScmPolicyError> {
    validate_git_branch_name(&req.branch_name)?;
    if req.has_active_turn || req.has_pending_write_batch {
        return Err(ScmPolicyError::ActiveTurnConflict);
    }
    let branch = req.branch_name.clone();
    let order = BRANCH_SWITCH_LOCK_ORDER;
    Ok(if req.stash_dirty {
        BranchSwitchPlan::AutoStashThenSwitch {
            branch,
            stash_message: AUTO_STASH_MESSAGE,
            requires_checkout_lock_order: order,
        }
    } else {
        BranchSwitchPlan::SwitchNonForce {
            branch,
            requires_checkout_lock_order: order,
        }
    })
}

fn is_hex_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn normalize_lexical_path(raw: &str) -> Result<String, ScmPolicyError> {
    if raw.is_empty() {
        return Err(ScmPolicyError::EmptyPath);
    }
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ScmPolicyError::ForbiddenControlChar);
    }
    let abs = raw.starts_with('/');
    let mut stack: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." if !stack.is_empty() && stack.last() != Some(&"..") => {
                stack.pop();
            }
            ".." if !abs => stack.push(".."),
            ".." => {}
            seg => stack.push(seg),
        }
    }
    Ok(if abs {
        format!("/{}", stack.join("/"))
    } else if stack.is_empty() {
        ".".to_owned()
    } else {
        stack.join("/")
    })
}
