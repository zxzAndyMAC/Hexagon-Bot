//! Pure pool transitions. Host owns the locks, no-follow scan and trash handoff.
use crate::{
    LeaseLevel, LeaseTarget, LeaseToken, PrivacyShield, ReclaimPrecheck, WorkspaceScopeId,
    WorktreeId, WorktreeLeaseSlot, scm_worktree::reclaim_status_allows,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolSlot {
    StandbyWarm,
    Leased(WorktreeId),
    Releasing(WorktreeId),
    Quarantined(WorktreeId),
}

pub struct WorktreePoolStateMachine {
    scope: WorkspaceScopeId,
    slots: Vec<PoolSlot>,
}

/// None denotes an incomplete or failed probe. Status is the exact porcelain v1 -z output.
#[derive(Default)]
pub struct PoolCleanCheck<'a> {
    pub status: Option<&'a [u8]>,
    pub liveness: Option<ReclaimPrecheck>,
    pub child_or_pty_holders: Option<usize>,
    pub identity_matches: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoolReturn {
    Reused,
    HandOffToTrash,
}

impl WorktreePoolStateMachine {
    pub fn new(scope: WorkspaceScopeId, capacity: usize) -> Option<Self> {
        (2..=3).contains(&capacity).then(|| Self {
            scope,
            slots: vec![PoolSlot::StandbyWarm; capacity],
        })
    }

    pub fn slots(&self) -> &[PoolSlot] {
        &self.slots
    }

    /// Called under L2 then L3 with a fresh logical worktree ID per checkout.
    pub fn lease(&mut self, common: &LeaseToken, write: &LeaseToken) -> Option<usize> {
        let LeaseTarget::Worktree {
            worktree_id: id,
            slot: WorktreeLeaseSlot::GitMutate,
            level: LeaseLevel::ExclusiveWrite,
        } = write.target()
        else {
            return None;
        };
        if common.target() != LeaseTarget::CommonDirWrite(self.scope)
            || self.slots.iter().any(|s| {
                matches!(s, PoolSlot::Leased(i) | PoolSlot::Releasing(i)
                | PoolSlot::Quarantined(i) if *i == id)
            })
        {
            return None;
        }
        let index = self
            .slots
            .iter()
            .position(|s| *s == PoolSlot::StandbyWarm)?;
        self.slots[index] = PoolSlot::Leased(id);
        Some(index)
    }

    pub fn begin_release(&mut self, id: WorktreeId) -> Option<()> {
        let slot = self
            .slots
            .iter_mut()
            .find(|s| **s == PoolSlot::Leased(id))?;
        *slot = PoolSlot::Releasing(id);
        Some(())
    }

    #[must_use]
    pub fn finish_release(
        &mut self,
        id: WorktreeId,
        check: PoolCleanCheck<'_>,
    ) -> Option<PoolReturn> {
        let slot = self
            .slots
            .iter_mut()
            .find(|s| **s == PoolSlot::Releasing(id))?;
        if check.status == Some(&[])
            && check.liveness == Some(ReclaimPrecheck::default())
            && check.child_or_pty_holders == Some(0)
            && check.identity_matches
        {
            *slot = PoolSlot::StandbyWarm;
            Some(PoolReturn::Reused)
        } else {
            *slot = PoolSlot::Quarantined(id);
            Some(PoolReturn::HandOffToTrash)
        }
    }
}

pub const MIN_COW_FREE_BYTES: u64 = 5 * 1024 * 1024 * 1024;

pub struct CowSeedInput<'a> {
    pub directory: &'a str,
    pub macos_apfs: bool,
    pub source_dev: u64,
    pub target_dev: u64,
    pub free_bytes: u64,
    /// Only a complete, no-follow, link-free recursive scan can supply Some.
    /// Entries are relative to the dependency directory, with trailing / for directories.
    pub verified_entries: Option<&'a [&'a str]>,
    pub shield: &'a PrivacyShield,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CowSeedDecision {
    Clone,
    BareOnly,
    PauseLowSpace,
}

pub fn plan_cow_seed(i: &CowSeedInput<'_>) -> CowSeedDecision {
    use CowSeedDecision::*;
    if i.free_bytes < MIN_COW_FREE_BYTES {
        return PauseLowSpace;
    }
    let Some(entries) = i.verified_entries else {
        return BareOnly;
    };
    if !i.macos_apfs
        || i.source_dev != i.target_dev
        || !matches!(i.directory, "node_modules" | ".venv")
        || !i.shield.evaluate(i.directory, true).is_allowed()
    {
        return BareOnly;
    }
    for entry in entries {
        let path = format!("{}/{entry}", i.directory);
        // Apply exactly the existing ignored-build-path, secret and privacy rules.
        if entry.is_empty()
            || entry.contains(['\n', '\r'])
            || !reclaim_status_allows(&format!("!! {path}"), &[path.as_str()].into(), i.shield)
        {
            return BareOnly;
        }
    }
    Clone
}

/// Closed grammar for the remote argument. The host must still disable
/// hooks, helpers and untrusted Git config, and pass the argument after --.
pub struct SafeCloneUrlPolicy;

impl SafeCloneUrlPolicy {
    #[must_use]
    pub fn allows(url: &str) -> bool {
        fn atom(s: &str) -> bool {
            !s.is_empty()
                && !s.starts_with('-')
                && !s.contains("..")
                && s != "."
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        }
        fn host(s: &str) -> bool {
            s.len() <= 253
                && s.split('.').all(|part| {
                    atom(part) && part.len() <= 63 && !part.ends_with('-') && !part.contains('_')
                })
        }
        fn authority(s: &str) -> bool {
            match s.split_once(':') {
                Some((h, port)) => {
                    host(h)
                        && port.bytes().all(|b| b.is_ascii_digit())
                        && port.parse::<u16>().is_ok_and(|p| p != 0)
                }
                None => host(s),
            }
        }
        let path = if let Some((h, path)) =
            url.strip_prefix("https://").and_then(|s| s.split_once('/'))
        {
            if !authority(h) {
                return false;
            }
            path
        } else if let Some((login, path)) =
            url.strip_prefix("ssh://").and_then(|s| s.split_once('/'))
        {
            if !login
                .split_once('@')
                .is_some_and(|(user, h)| atom(user) && authority(h))
            {
                return false;
            }
            path
        } else if let Some((h, path)) = url.strip_prefix("git@").and_then(|s| s.split_once(':')) {
            if !host(h) || !path.contains('/') {
                return false;
            }
            path
        } else {
            return false;
        };
        path.split('/').all(|part| {
            atom(part)
                && ![".git", "hooks", ".githooks", "core.hookspath"]
                    .iter()
                    .any(|name| part.eq_ignore_ascii_case(name))
        })
    }
}
