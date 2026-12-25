//! D16/D18 SCM account isolation, Git worktree lifecycle, two-layer leases,
//! `ActiveTurnGuard`, `QuotaReserveGate`, and superseded check-run deduplication.
//!
//! Security & liveness cost model (fail-closed):
//! - False negative (blocking reclaim or background polling when uncertain):
//!   delays cleanup or defers background polling by one tick.
//! - False positive (reclaiming an active worktree, mutating a busy shared
//!   checkout, or exhausting interactive SCM quota): corrupts in-flight user
//!   work or starves interactive commands.

mod lease_policy;
pub use lease_policy::*;
mod reclaim;
pub use reclaim::*;

use core::fmt;
use core::str::FromStr;
use std::collections::{BTreeMap, BTreeSet};

use crate::id::{BasisPoints, IdGen, TurnId, UuidParseError, UuidV7, WorkspaceScopeId};
use crate::time::LogicalTime;

/// Default interactive reserve ratio for [`QuotaReserveGate`] (`1_000` bps = 10.00%).
pub const DEFAULT_RESERVE_RATIO_BPS: BasisPoints = BasisPoints::clamped(1_000);

/// Errors returned when constructing validated SCM account or worktree specifications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScmScopeError {
    EmptyHost,
    InvalidHostWhitespace,
    EmptyAccountId,
    InvalidAccountIdControlChar,
    EmptyBranchName,
}

impl fmt::Display for ScmScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyHost => f.write_str("SCM host must not be empty"),
            Self::InvalidHostWhitespace => {
                f.write_str("SCM host must not contain whitespace or control characters")
            }
            Self::EmptyAccountId => f.write_str("SCM account identifier must not be empty"),
            Self::InvalidAccountIdControlChar => {
                f.write_str("SCM account identifier must not contain control characters")
            }
            Self::EmptyBranchName => f.write_str("worktree branch name must not be empty"),
        }
    }
}

impl std::error::Error for ScmScopeError {}

/// Strict multi-account isolation scope (`(normalized_lowercase_host, account_id)`).
///
/// Connections, rate-limit budgets, and caches MUST key by [`AccountScope`] so
/// credentials and quota state never bleed across hosts or accounts.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AccountScope {
    host: String,
    account_id: String,
}

impl AccountScope {
    /// Validates and normalizes an `(host, account_id)` pair.
    pub fn new(
        host: impl AsRef<str>,
        account_id: impl AsRef<str>,
    ) -> Result<Self, ScmScopeError> {
        let trimmed_host = host.as_ref().trim();
        if trimmed_host.is_empty() {
            return Err(ScmScopeError::EmptyHost);
        }
        if trimmed_host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(ScmScopeError::InvalidHostWhitespace);
        }

        let trimmed_account = account_id.as_ref().trim();
        if trimmed_account.is_empty() {
            return Err(ScmScopeError::EmptyAccountId);
        }
        if trimmed_account.chars().any(char::is_control) {
            return Err(ScmScopeError::InvalidAccountIdControlChar);
        }

        Ok(Self {
            host: trimmed_host.to_ascii_lowercase(),
            account_id: trimmed_account.to_owned(),
        })
    }

    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    #[must_use]
    pub fn account_id(&self) -> &str {
        &self.account_id
    }
}

impl fmt::Display for AccountScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.host, self.account_id)
    }
}

/// Nominal identifier for a Git checkout or managed worktree.
///
/// Distinct at compile time from [`SessionId`](crate::SessionId) and [`BotId`](crate::BotId).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorktreeId(UuidV7);

impl WorktreeId {
    #[must_use]
    pub const fn from_uuid(uuid: UuidV7) -> Self {
        Self(uuid)
    }

    #[must_use]
    pub fn generate(id_gen: &mut dyn IdGen) -> Self {
        Self(id_gen.next_uuid_v7())
    }

    #[must_use]
    pub const fn as_uuid(self) -> UuidV7 {
        self.0
    }
}

impl fmt::Display for WorktreeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

impl FromStr for WorktreeId {
    type Err = UuidParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self(s.parse()?))
    }
}

/// Whether a checkout is the user's shared working tree or an isolated managed worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CheckoutKind {
    SharedCheckout,
    ManagedWorktree,
}

/// Encapsulated, validated specification of a tracked Git checkout / managed worktree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeSpec {
    worktree_id: WorktreeId,
    common_dir_id: WorkspaceScopeId,
    kind: CheckoutKind,
    branch_name: String,
    account_scope: Option<AccountScope>,
}

impl WorktreeSpec {
    pub fn new(
        worktree_id: WorktreeId,
        common_dir_id: WorkspaceScopeId,
        kind: CheckoutKind,
        branch_name: impl Into<String>,
        account_scope: Option<AccountScope>,
    ) -> Result<Self, ScmScopeError> {
        let branch = branch_name.into();
        let trimmed = branch.trim();
        if trimmed.is_empty() {
            return Err(ScmScopeError::EmptyBranchName);
        }
        Ok(Self {
            worktree_id,
            common_dir_id,
            kind,
            branch_name: trimmed.to_owned(),
            account_scope,
        })
    }

    #[must_use]
    pub const fn worktree_id(&self) -> WorktreeId {
        self.worktree_id
    }

    #[must_use]
    pub const fn common_dir_id(&self) -> WorkspaceScopeId {
        self.common_dir_id
    }

    #[must_use]
    pub const fn kind(&self) -> CheckoutKind {
        self.kind
    }

    #[must_use]
    pub fn branch_name(&self) -> &str {
        &self.branch_name
    }

    #[must_use]
    pub const fn account_scope(&self) -> Option<&AccountScope> {
        self.account_scope.as_ref()
    }
}

/// Two-stage instant-reclaim lifecycle state for a managed worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeLifecycle {
    Active,
    Quiescing,
    TombstonedInTrash { tombstoned_at: LogicalTime },
    Reaped { reaped_at: LogicalTime },
}

/// Four-fold liveness + symlink safety snapshot required before tombstoning a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct ReclaimPrecheck {
    pub active_turns: u32,
    pub pending_write_effects: u32,
    pub lock_holding_subprocesses: u32,
    pub unsaved_approvals: u32,
    pub is_symlink_target: bool,
}

/// Individual gate failure reported when worktree reclaim is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReclaimGateFailure {
    ActiveTurnsPresent { count: u32 },
    PendingWriteEffects { count: u32 },
    LockHoldingSubprocesses { count: u32 },
    UnsavedApprovals { count: u32 },
    SymlinkTargetRejected,
    ActiveTurnGuardBusy { active_turns: usize },
    ConflictingWorktreeLeases { active_leases: usize },
}

/// Structured refusal reason returned by [`WorktreeStateMachine`] transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReclaimBlockedReason {
    SharedCheckoutCannotBeReclaimed,
    InvalidLifecycleTransition {
        current: WorktreeLifecycle,
    },
    GatesFailed {
        failures: Vec<ReclaimGateFailure>,
    },
    MonotonicTimeRegression {
        tombstoned_at: LogicalTime,
        now: LogicalTime,
    },
}

impl fmt::Display for ReclaimBlockedReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SharedCheckoutCannotBeReclaimed => {
                f.write_str("primary shared checkout can never be reclaimed or moved to trash")
            }
            Self::InvalidLifecycleTransition { current } => {
                write!(f, "invalid worktree lifecycle transition from {current:?}")
            }
            Self::GatesFailed { failures } => {
                write!(
                    f,
                    "worktree reclaim blocked by {} failing safety gate(s)",
                    failures.len()
                )
            }
            Self::MonotonicTimeRegression { tombstoned_at, now } => write!(
                f,
                "reap timestamp {now} precedes tombstone timestamp {tombstoned_at}"
            ),
        }
    }
}

impl std::error::Error for ReclaimBlockedReason {}

/// Encapsulated pure state machine governing instant trash-rename worktree reclamation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeStateMachine {
    spec: WorktreeSpec,
    lifecycle: WorktreeLifecycle,
}

impl WorktreeStateMachine {
    #[must_use]
    pub const fn new(spec: WorktreeSpec) -> Self {
        Self {
            spec,
            lifecycle: WorktreeLifecycle::Active,
        }
    }

    #[must_use]
    pub const fn spec(&self) -> &WorktreeSpec {
        &self.spec
    }

    #[must_use]
    pub const fn worktree_id(&self) -> WorktreeId {
        self.spec.worktree_id
    }

    #[must_use]
    pub const fn lifecycle(&self) -> WorktreeLifecycle {
        self.lifecycle
    }

    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self.lifecycle, WorktreeLifecycle::Reaped { .. })
    }

    /// Transitions `Active -> Quiescing`.
    pub fn begin_quiesce(&mut self) -> Result<WorktreeLifecycle, ReclaimBlockedReason> {
        if self.lifecycle != WorktreeLifecycle::Active {
            return Err(ReclaimBlockedReason::InvalidLifecycleTransition {
                current: self.lifecycle,
            });
        }
        self.lifecycle = WorktreeLifecycle::Quiescing;
        Ok(self.lifecycle)
    }

    /// Transitions `Quiescing -> Active`.
    pub fn abort_quiesce(&mut self) -> Result<WorktreeLifecycle, ReclaimBlockedReason> {
        if self.lifecycle != WorktreeLifecycle::Quiescing {
            return Err(ReclaimBlockedReason::InvalidLifecycleTransition {
                current: self.lifecycle,
            });
        }
        self.lifecycle = WorktreeLifecycle::Active;
        Ok(self.lifecycle)
    }

    /// Transitions `Quiescing -> TombstonedInTrash` ONLY when ALL 4 liveness gates,
    /// non-symlink check, [`ActiveTurnGuard`], and [`WorktreeLeaseManager`] pass.
    ///
    /// On failure, enumerates EVERY failing gate in [`ReclaimBlockedReason::GatesFailed`].
    pub fn tombstone_to_trash(
        &mut self,
        precheck: &ReclaimPrecheck,
        active_turn_guard: &ActiveTurnGuard,
        lease_manager: &WorktreeLeaseManager,
        now: LogicalTime,
    ) -> Result<WorktreeLifecycle, ReclaimBlockedReason> {
        if self.spec.kind == CheckoutKind::SharedCheckout {
            return Err(ReclaimBlockedReason::SharedCheckoutCannotBeReclaimed);
        }
        if self.lifecycle != WorktreeLifecycle::Quiescing {
            return Err(ReclaimBlockedReason::InvalidLifecycleTransition {
                current: self.lifecycle,
            });
        }

        let mut failures = Vec::new();
        if precheck.active_turns > 0 {
            failures.push(ReclaimGateFailure::ActiveTurnsPresent {
                count: precheck.active_turns,
            });
        }
        if precheck.pending_write_effects > 0 {
            failures.push(ReclaimGateFailure::PendingWriteEffects {
                count: precheck.pending_write_effects,
            });
        }
        if precheck.lock_holding_subprocesses > 0 {
            failures.push(ReclaimGateFailure::LockHoldingSubprocesses {
                count: precheck.lock_holding_subprocesses,
            });
        }
        if precheck.unsaved_approvals > 0 {
            failures.push(ReclaimGateFailure::UnsavedApprovals {
                count: precheck.unsaved_approvals,
            });
        }
        if precheck.is_symlink_target {
            failures.push(ReclaimGateFailure::SymlinkTargetRejected);
        }

        let guarded_turns = active_turn_guard.active_turn_count(self.spec.worktree_id);
        if guarded_turns > 0 {
            failures.push(ReclaimGateFailure::ActiveTurnGuardBusy {
                active_turns: guarded_turns,
            });
        }

        let delete_target = LeaseTarget::Worktree {
            worktree_id: self.spec.worktree_id,
            slot: WorktreeLeaseSlot::WorkspaceDelete,
            level: LeaseLevel::ExclusiveWrite,
        };
        if !lease_manager.can_acquire(&delete_target) {
            failures.push(ReclaimGateFailure::ConflictingWorktreeLeases {
                active_leases: lease_manager.active_worktree_lease_count(self.spec.worktree_id),
            });
        }

        if !failures.is_empty() {
            return Err(ReclaimBlockedReason::GatesFailed { failures });
        }

        self.lifecycle = WorktreeLifecycle::TombstonedInTrash { tombstoned_at: now };
        Ok(self.lifecycle)
    }

    /// Transitions `TombstonedInTrash -> Reaped` (strictly terminal; requires `now >= tombstoned_at`).
    pub fn complete_reap(
        &mut self,
        now: LogicalTime,
    ) -> Result<WorktreeLifecycle, ReclaimBlockedReason> {
        let WorktreeLifecycle::TombstonedInTrash { tombstoned_at } = self.lifecycle else {
            return Err(ReclaimBlockedReason::InvalidLifecycleTransition {
                current: self.lifecycle,
            });
        };
        if now < tombstoned_at {
            return Err(ReclaimBlockedReason::MonotonicTimeRegression { tombstoned_at, now });
        }
        self.lifecycle = WorktreeLifecycle::Reaped { reaped_at: now };
        Ok(self.lifecycle)
    }
}

/// Git operation class checked against [`ActiveTurnGuard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GitMutationKind {
    StatusRead,
    CheckoutBranch,
    Rebase,
    Reset,
    Rollback,
    Reclaim,
}

impl GitMutationKind {
    #[must_use]
    pub const fn is_destructive(self) -> bool {
        !matches!(self, Self::StatusRead)
    }
}

/// Errors returned by [`ActiveTurnGuard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveTurnGuardError {
    SharedCheckoutBusy {
        active_turns: usize,
    },
    TurnAlreadyRegistered {
        worktree_id: WorktreeId,
        turn_id: TurnId,
    },
    TurnNotRegistered {
        worktree_id: WorktreeId,
        turn_id: TurnId,
    },
    CheckoutKindMismatch {
        worktree_id: WorktreeId,
        recorded: CheckoutKind,
        provided: CheckoutKind,
    },
}

impl fmt::Display for ActiveTurnGuardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SharedCheckoutBusy { active_turns } => write!(
                f,
                "destructive git mutation blocked on shared checkout with {active_turns} active turn(s)"
            ),
            Self::TurnAlreadyRegistered {
                worktree_id,
                turn_id,
            } => write!(
                f,
                "turn {turn_id} is already registered on worktree {worktree_id}"
            ),
            Self::TurnNotRegistered {
                worktree_id,
                turn_id,
            } => write!(
                f,
                "turn {turn_id} is not registered on worktree {worktree_id}"
            ),
            Self::CheckoutKindMismatch {
                worktree_id,
                recorded,
                provided,
            } => write!(
                f,
                "checkout kind mismatch on worktree {worktree_id}: recorded {recorded:?}, provided {provided:?}"
            ),
        }
    }
}

impl std::error::Error for ActiveTurnGuardError {}

/// Tracks live turns per worktree and hard-blocks destructive Git mutations on
/// busy [`CheckoutKind::SharedCheckout`] directories.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActiveTurnGuard {
    active_by_worktree: BTreeMap<WorktreeId, (CheckoutKind, BTreeSet<TurnId>)>,
}

impl ActiveTurnGuard {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_turn(
        &mut self,
        worktree_id: WorktreeId,
        kind: CheckoutKind,
        turn_id: TurnId,
    ) -> Result<(), ActiveTurnGuardError> {
        let entry = self
            .active_by_worktree
            .entry(worktree_id)
            .or_insert_with(|| (kind, BTreeSet::new()));
        if entry.0 != kind {
            return Err(ActiveTurnGuardError::CheckoutKindMismatch {
                worktree_id,
                recorded: entry.0,
                provided: kind,
            });
        }
        if !entry.1.insert(turn_id) {
            return Err(ActiveTurnGuardError::TurnAlreadyRegistered {
                worktree_id,
                turn_id,
            });
        }
        Ok(())
    }

    pub fn release_turn(
        &mut self,
        worktree_id: WorktreeId,
        turn_id: TurnId,
    ) -> Result<(), ActiveTurnGuardError> {
        let Some((_, turns)) = self.active_by_worktree.get_mut(&worktree_id) else {
            return Err(ActiveTurnGuardError::TurnNotRegistered {
                worktree_id,
                turn_id,
            });
        };
        if !turns.remove(&turn_id) {
            return Err(ActiveTurnGuardError::TurnNotRegistered {
                worktree_id,
                turn_id,
            });
        }
        if turns.is_empty() {
            self.active_by_worktree.remove(&worktree_id);
        }
        Ok(())
    }

    #[must_use]
    pub fn active_turn_count(&self, worktree_id: WorktreeId) -> usize {
        self.active_by_worktree
            .get(&worktree_id)
            .map_or(0, |(_, turns)| turns.len())
    }

    /// Hard-rejects destructive mutations on [`CheckoutKind::SharedCheckout`]
    /// whenever at least one turn is active, while always permitting [`GitMutationKind::StatusRead`].
    pub fn check_git_mutation(
        &self,
        worktree_id: WorktreeId,
        kind: CheckoutKind,
        mutation: GitMutationKind,
    ) -> Result<(), ActiveTurnGuardError> {
        if !mutation.is_destructive() {
            return Ok(());
        }
        let active_turns = self.active_turn_count(worktree_id);
        let recorded_shared = self
            .active_by_worktree
            .get(&worktree_id)
            .is_some_and(|(recorded, _)| *recorded == CheckoutKind::SharedCheckout);
        if (kind == CheckoutKind::SharedCheckout || recorded_shared) && active_turns > 0 {
            return Err(ActiveTurnGuardError::SharedCheckoutBusy { active_turns });
        }
        Ok(())
    }
}

/// Concurrency mode for a worktree-slot lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LeaseLevel {
    CheckoutRead,
    ExclusiveWrite,
}

/// Four-slot worktree lease domain (aligned with D16/D18 concurrency arbitration).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorktreeLeaseSlot {
    WorkspaceDelete,
    GitMutate,
    Terminal,
    TurnStart,
}

/// Two-layer lock target: repository common-dir write lock or worktree-slot lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LeaseTarget {
    CommonDirWrite(WorkspaceScopeId),
    Worktree {
        worktree_id: WorktreeId,
        slot: WorktreeLeaseSlot,
        level: LeaseLevel,
    },
}

/// Opaque single-use handle returned by [`WorktreeLeaseManager::acquire`] (`!Clone`, `!Copy`).
#[derive(Debug, PartialEq, Eq)]
pub struct LeaseToken {
    manager_id: UuidV7,
    id: u64,
    target: LeaseTarget,
}

impl LeaseToken {
    #[must_use]
    pub const fn id(&self) -> u64 {
        self.id
    }

    #[must_use]
    pub const fn target(&self) -> LeaseTarget {
        self.target
    }
}

/// Errors returned by [`WorktreeLeaseManager`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseError {
    CommonDirWriteHeld {
        scope_id: WorkspaceScopeId,
    },
    WorkspaceDeleteConflict {
        worktree_id: WorktreeId,
    },
    SlotConflict {
        worktree_id: WorktreeId,
        slot: WorktreeLeaseSlot,
    },
    InvalidDeleteLeaseLevel,
    UnknownLeaseToken {
        token_id: u64,
    },
    TokenSequenceExhausted,
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CommonDirWriteHeld { scope_id } => {
                write!(f, "common-dir write lease already held for {scope_id}")
            }
            Self::WorkspaceDeleteConflict { worktree_id } => {
                write!(f, "workspace delete lease conflict on worktree {worktree_id}")
            }
            Self::SlotConflict { worktree_id, slot } => {
                write!(f, "lease conflict on worktree {worktree_id} slot {slot:?}")
            }
            Self::InvalidDeleteLeaseLevel => {
                f.write_str("WorkspaceDelete slot requires LeaseLevel::ExclusiveWrite")
            }
            Self::UnknownLeaseToken { token_id } => {
                write!(f, "unknown or mismatched lease token id {token_id}")
            }
            Self::TokenSequenceExhausted => f.write_str("lease token sequence exhausted"),
        }
    }
}

impl std::error::Error for LeaseError {}

/// Pure two-layer lease state machine mediating common-dir exclusive writes and
/// per-worktree four-slot read/write concurrency (`!Clone`, `!Copy`, zero global mutable state).
///
/// Intentionally omits `Clone` so lease-manager authority can never be duplicated (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::WorktreeLeaseManager;
/// fn require_clone<T: Clone>() {}
/// require_clone::<WorktreeLeaseManager>();
/// ```
///
/// Positive control (constructed deterministically via `from_id_gen`):
/// ```
/// use hex_core::{DeterministicIdGen, WorktreeLeaseManager};
/// let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 1);
/// let mgr = WorktreeLeaseManager::from_id_gen(&mut id_gen);
/// assert_eq!(mgr.active_lease_count(), 0);
/// ```
#[derive(Debug)]
pub struct WorktreeLeaseManager {
    manager_id: UuidV7,
    next_token_id: u64,
    active_leases: BTreeMap<u64, LeaseTarget>,
}

impl WorktreeLeaseManager {
    /// Creates a new lease manager bound to an explicit deterministic `manager_id`.
    #[must_use]
    pub const fn new(manager_id: UuidV7) -> Self {
        Self {
            manager_id,
            next_token_id: 0,
            active_leases: BTreeMap::new(),
        }
    }

    /// Creates a new lease manager with a fresh [`UuidV7`] from an injected [`IdGen`].
    #[must_use]
    pub fn from_id_gen(id_gen: &mut dyn IdGen) -> Self {
        Self::new(id_gen.next_uuid_v7())
    }

    #[must_use]
    pub const fn manager_id(&self) -> UuidV7 {
        self.manager_id
    }

    #[must_use]
    pub fn active_lease_count(&self) -> usize {
        self.active_leases.len()
    }

    #[must_use]
    pub fn active_worktree_lease_count(&self, worktree_id: WorktreeId) -> usize {
        self.active_leases
            .values()
            .filter(|target| {
                matches!(
                    target,
                    LeaseTarget::Worktree {
                        worktree_id: held_id,
                        ..
                    } if *held_id == worktree_id
                )
            })
            .count()
    }

    #[must_use]
    pub fn has_common_dir_write(&self, scope_id: WorkspaceScopeId) -> bool {
        self.active_leases
            .values()
            .any(|target| *target == LeaseTarget::CommonDirWrite(scope_id))
    }

    #[must_use]
    pub fn can_acquire(&self, target: &LeaseTarget) -> bool {
        self.check_conflict(target).is_ok()
    }

    fn check_conflict(&self, target: &LeaseTarget) -> Result<(), LeaseError> {
        match *target {
            LeaseTarget::CommonDirWrite(scope_id) => {
                if self.has_common_dir_write(scope_id) {
                    return Err(LeaseError::CommonDirWriteHeld { scope_id });
                }
                Ok(())
            }
            LeaseTarget::Worktree {
                worktree_id,
                slot,
                level,
            } => {
                if slot == WorktreeLeaseSlot::WorkspaceDelete
                    && level != LeaseLevel::ExclusiveWrite
                {
                    return Err(LeaseError::InvalidDeleteLeaseLevel);
                }

                for held in self.active_leases.values() {
                    let LeaseTarget::Worktree {
                        worktree_id: held_wt,
                        slot: held_slot,
                        level: held_level,
                    } = *held
                    else {
                        continue;
                    };
                    if held_wt != worktree_id {
                        continue;
                    }
                    // WorkspaceDelete conflicts with ANY lease on the same worktree (both directions).
                    if slot == WorktreeLeaseSlot::WorkspaceDelete
                        || held_slot == WorktreeLeaseSlot::WorkspaceDelete
                    {
                        return Err(LeaseError::WorkspaceDeleteConflict { worktree_id });
                    }
                    if held_slot == slot
                        && (level == LeaseLevel::ExclusiveWrite
                            || held_level == LeaseLevel::ExclusiveWrite)
                    {
                        return Err(LeaseError::SlotConflict { worktree_id, slot });
                    }
                }
                Ok(())
            }
        }
    }

    pub fn acquire(&mut self, target: LeaseTarget) -> Result<LeaseToken, LeaseError> {
        self.check_conflict(&target)?;
        let token_id = self
            .next_token_id
            .checked_add(1)
            .ok_or(LeaseError::TokenSequenceExhausted)?;
        self.next_token_id = token_id;
        self.active_leases.insert(token_id, target);
        Ok(LeaseToken {
            manager_id: self.manager_id,
            id: token_id,
            target,
        })
    }

    pub fn release(&mut self, token: LeaseToken) -> Result<(), LeaseError> {
        if token.manager_id != self.manager_id {
            return Err(LeaseError::UnknownLeaseToken { token_id: token.id });
        }
        match self.active_leases.get(&token.id) {
            Some(stored) if *stored == token.target => {
                self.active_leases.remove(&token.id);
                Ok(())
            }
            _ => Err(LeaseError::UnknownLeaseToken { token_id: token.id }),
        }
    }
}

/// Priority class evaluated by [`QuotaReserveGate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestPriority {
    BackgroundPoll,
    UserInitiated,
}

/// Server response disposition recorded after an SCM API round-trip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiResponseDisposition {
    /// Standard response that consumed `cost` quota units.
    Consumed { cost: u32 },
    /// HTTP 304 Not Modified via ETag; strictly MUST NOT debit remaining quota.
    NotModified304,
}

/// Reason an SCM request was denied by [`QuotaReserveGate`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaDenyReason {
    ReserveThresholdReached {
        remaining: u32,
        limit: u32,
        reserve_ratio_bps: BasisPoints,
    },
    QuotaExhausted {
        reset_at: LogicalTime,
    },
}

/// Decision returned by [`QuotaReserveGate::evaluate_request`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaGateDecision {
    Allowed,
    Denied(QuotaDenyReason),
}

/// Read-only view of an [`AccountScope`]'s tracked quota bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccountQuotaSnapshot {
    pub limit: u32,
    pub remaining: u32,
    pub reset_at: LogicalTime,
    pub updated_at: LogicalTime,
}

/// Per-[`AccountScope`] SCM quota reserve gate enforcing exact integer 10% interactive
/// reserve protection and zero local debiting on HTTP 304 Not Modified responses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaReserveGate {
    reserve_ratio_bps: BasisPoints,
    buckets: BTreeMap<AccountScope, AccountQuotaSnapshot>,
}

impl Default for QuotaReserveGate {
    fn default() -> Self {
        Self::new(DEFAULT_RESERVE_RATIO_BPS)
    }
}

impl QuotaReserveGate {
    #[must_use]
    pub fn new(reserve_ratio_bps: BasisPoints) -> Self {
        Self {
            reserve_ratio_bps,
            buckets: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn reserve_ratio_bps(&self) -> BasisPoints {
        self.reserve_ratio_bps
    }

    #[must_use]
    pub fn snapshot(&self, scope: &AccountScope) -> Option<AccountQuotaSnapshot> {
        self.buckets.get(scope).copied()
    }

    /// Updates authoritative server-reported rate-limit headers for `scope`.
    pub fn record_server_quota(
        &mut self,
        scope: AccountScope,
        limit: u32,
        remaining: u32,
        reset_at: LogicalTime,
        now: LogicalTime,
    ) {
        self.buckets.insert(
            scope,
            AccountQuotaSnapshot {
                limit,
                remaining,
                reset_at,
                updated_at: now,
            },
        );
    }

    /// Records a response disposition for `scope`.
    ///
    /// [`ApiResponseDisposition::NotModified304`] strictly leaves `remaining` unchanged.
    pub fn record_response(
        &mut self,
        scope: &AccountScope,
        disposition: ApiResponseDisposition,
    ) {
        let Some(bucket) = self.buckets.get_mut(scope) else {
            return;
        };
        match disposition {
            ApiResponseDisposition::NotModified304 => {}
            ApiResponseDisposition::Consumed { cost } => {
                bucket.remaining = bucket.remaining.saturating_sub(cost);
            }
        }
    }

    /// Evaluates whether a request for `scope` at `priority` may proceed at monotonic `now`.
    #[must_use]
    pub fn evaluate_request(
        &self,
        scope: &AccountScope,
        priority: RequestPriority,
        now: LogicalTime,
    ) -> QuotaGateDecision {
        let Some(bucket) = self.buckets.get(scope) else {
            return QuotaGateDecision::Allowed;
        };
        if now >= bucket.reset_at {
            return QuotaGateDecision::Allowed;
        }
        match priority {
            RequestPriority::BackgroundPoll => {
                let below_reserve = bucket.limit == 0
                    || u128::from(bucket.remaining) * 10_000
                        < u128::from(bucket.limit) * u128::from(self.reserve_ratio_bps.as_u16());
                if below_reserve {
                    QuotaGateDecision::Denied(QuotaDenyReason::ReserveThresholdReached {
                        remaining: bucket.remaining,
                        limit: bucket.limit,
                        reserve_ratio_bps: self.reserve_ratio_bps,
                    })
                } else if bucket.remaining == 0 {
                    QuotaGateDecision::Denied(QuotaDenyReason::QuotaExhausted {
                        reset_at: bucket.reset_at,
                    })
                } else {
                    QuotaGateDecision::Allowed
                }
            }
            RequestPriority::UserInitiated => {
                if bucket.remaining == 0 {
                    QuotaGateDecision::Denied(QuotaDenyReason::QuotaExhausted {
                        reset_at: bucket.reset_at,
                    })
                } else {
                    QuotaGateDecision::Allowed
                }
            }
        }
    }
}

/// Lifecycle state of an SCM CI check run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CheckRunStatus {
    Cancelled,
    Superseded,
    Queued,
    InProgress,
    Completed,
}

/// Pure CI check run sample used for superseded-run deduplication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckRunSample {
    pub run_id: u64,
    pub pipeline_id: String,
    pub trigger_event: String,
    pub check_name: String,
    pub attempt: u32,
    pub started_at: LogicalTime,
    pub status: CheckRunStatus,
}

/// Deduplicates superseded/canceled check runs grouped by `(pipeline_id, trigger_event, check_name)`,
/// retaining strictly the latest attempt per group in deterministic sorted key order.
#[must_use]
pub fn dedupe_superseded_check_runs(runs: &[CheckRunSample]) -> Vec<CheckRunSample> {
    let mut winners: BTreeMap<(&str, &str, &str), &CheckRunSample> = BTreeMap::new();
    for sample in runs {
        let key = (
            sample.pipeline_id.as_str(),
            sample.trigger_event.as_str(),
            sample.check_name.as_str(),
        );
        match winners.get(&key) {
            Some(current) => {
                let candidate_rank = (
                    sample.attempt,
                    sample.started_at,
                    sample.run_id,
                    sample.status,
                );
                let current_rank = (
                    current.attempt,
                    current.started_at,
                    current.run_id,
                    current.status,
                );
                if candidate_rank > current_rank {
                    winners.insert(key, sample);
                }
            }
            None => {
                winners.insert(key, sample);
            }
        }
    }
    winners.into_values().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;
    use crate::id::DeterministicIdGen;

    #[test]
    fn account_scope_normalizes_host_and_rejects_empty() -> Result<(), Box<dyn std::error::Error>> {
        let a = AccountScope::new("GitHub.COM", "alice")?;
        let b = AccountScope::new("github.com", "alice")?;
        let c = AccountScope::new("github.com", "bob")?;
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(a.host(), "github.com");
        assert_eq!(a.account_id(), "alice");
        assert_eq!(AccountScope::new("   ", "alice"), Err(ScmScopeError::EmptyHost));
        assert_eq!(
            AccountScope::new("git hub.com", "alice"),
            Err(ScmScopeError::InvalidHostWhitespace)
        );
        assert_eq!(
            AccountScope::new("github.com", ""),
            Err(ScmScopeError::EmptyAccountId)
        );
        Ok(())
    }

    #[test]
    fn worktree_lifecycle_enforces_all_four_gates_symlink_guard_and_leases()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 1);
        let wt_id = WorktreeId::generate(&mut id_gen);
        let scope_id = WorkspaceScopeId::from_digest(sha256(b"/repo/.git"));
        let spec = WorktreeSpec::new(wt_id, scope_id, CheckoutKind::ManagedWorktree, "hex/feat", None)?;
        let mut fsm = WorktreeStateMachine::new(spec);
        let mut guard = ActiveTurnGuard::new();
        let mut leases = WorktreeLeaseManager::from_id_gen(&mut id_gen);
        let turn = TurnId::generate(&mut id_gen);

        // Cannot tombstone directly from Active
        assert!(matches!(
            fsm.tombstone_to_trash(&ReclaimPrecheck::default(), &guard, &leases, LogicalTime::new(10)),
            Err(ReclaimBlockedReason::InvalidLifecycleTransition {
                current: WorktreeLifecycle::Active
            })
        ));

        fsm.begin_quiesce()?;
        guard.register_turn(wt_id, CheckoutKind::ManagedWorktree, turn)?;
        let term_lease = leases.acquire(LeaseTarget::Worktree {
            worktree_id: wt_id,
            slot: WorktreeLeaseSlot::Terminal,
            level: LeaseLevel::CheckoutRead,
        })?;

        let dirty = ReclaimPrecheck {
            active_turns: 1,
            pending_write_effects: 2,
            lock_holding_subprocesses: 3,
            unsaved_approvals: 4,
            is_symlink_target: true,
        };
        let err = fsm.tombstone_to_trash(&dirty, &guard, &leases, LogicalTime::new(20));
        match err {
            Err(ReclaimBlockedReason::GatesFailed { failures }) => {
                assert_eq!(failures.len(), 7);
                assert!(failures.contains(&ReclaimGateFailure::ActiveTurnsPresent { count: 1 }));
                assert!(failures.contains(&ReclaimGateFailure::PendingWriteEffects { count: 2 }));
                assert!(failures.contains(&ReclaimGateFailure::LockHoldingSubprocesses { count: 3 }));
                assert!(failures.contains(&ReclaimGateFailure::UnsavedApprovals { count: 4 }));
                assert!(failures.contains(&ReclaimGateFailure::SymlinkTargetRejected));
                assert!(failures.contains(&ReclaimGateFailure::ActiveTurnGuardBusy { active_turns: 1 }));
                assert!(failures.contains(&ReclaimGateFailure::ConflictingWorktreeLeases { active_leases: 1 }));
            }
            other => return Err(format!("expected GatesFailed, got {other:?}").into()),
        }

        // Clear all blockers and succeed
        guard.release_turn(wt_id, turn)?;
        leases.release(term_lease)?;
        assert_eq!(
            fsm.tombstone_to_trash(&ReclaimPrecheck::default(), &guard, &leases, LogicalTime::new(50))?,
            WorktreeLifecycle::TombstonedInTrash {
                tombstoned_at: LogicalTime::new(50),
            }
        );

        // Regression rejected
        assert_eq!(
            fsm.complete_reap(LogicalTime::new(49)),
            Err(ReclaimBlockedReason::MonotonicTimeRegression {
                tombstoned_at: LogicalTime::new(50),
                now: LogicalTime::new(49),
            })
        );
        // Reaped is strictly terminal
        assert_eq!(
            fsm.complete_reap(LogicalTime::new(50))?,
            WorktreeLifecycle::Reaped {
                reaped_at: LogicalTime::new(50),
            }
        );
        assert!(fsm.is_terminal());
        assert!(fsm.begin_quiesce().is_err());
        assert!(fsm.abort_quiesce().is_err());
        assert!(fsm.complete_reap(LogicalTime::new(60)).is_err());

        // WorktreeSpec rejects empty branch names and exposes read-only getters
        assert_eq!(
            WorktreeSpec::new(wt_id, scope_id, CheckoutKind::ManagedWorktree, "   ", None),
            Err(ScmScopeError::EmptyBranchName)
        );
        assert_eq!(fsm.spec().branch_name(), "hex/feat");
        assert_eq!(fsm.spec().kind(), CheckoutKind::ManagedWorktree);

        // SharedCheckout can NEVER be tombstoned to trash even when quiesced and clean
        let shared_wt = WorktreeId::generate(&mut id_gen);
        let shared_spec =
            WorktreeSpec::new(shared_wt, scope_id, CheckoutKind::SharedCheckout, "main", None)?;
        let mut shared_fsm = WorktreeStateMachine::new(shared_spec);
        shared_fsm.begin_quiesce()?;
        assert_eq!(
            shared_fsm.tombstone_to_trash(
                &ReclaimPrecheck::default(),
                &guard,
                &leases,
                LogicalTime::new(70),
            ),
            Err(ReclaimBlockedReason::SharedCheckoutCannotBeReclaimed)
        );
        assert_eq!(shared_fsm.lifecycle(), WorktreeLifecycle::Quiescing);
        Ok(())
    }

    #[test]
    fn active_turn_guard_blocks_shared_checkout_mutations_only()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 2);
        let shared = WorktreeId::generate(&mut id_gen);
        let managed = WorktreeId::generate(&mut id_gen);
        let t1 = TurnId::generate(&mut id_gen);
        let t2 = TurnId::generate(&mut id_gen);

        let mut guard = ActiveTurnGuard::new();
        guard.register_turn(shared, CheckoutKind::SharedCheckout, t1)?;
        guard.register_turn(managed, CheckoutKind::ManagedWorktree, t2)?;

        assert!(guard.check_git_mutation(shared, CheckoutKind::SharedCheckout, GitMutationKind::StatusRead).is_ok());
        for mutation in [
            GitMutationKind::CheckoutBranch,
            GitMutationKind::Rebase,
            GitMutationKind::Reset,
            GitMutationKind::Rollback,
            GitMutationKind::Reclaim,
        ] {
            assert_eq!(
                guard.check_git_mutation(shared, CheckoutKind::SharedCheckout, mutation),
                Err(ActiveTurnGuardError::SharedCheckoutBusy { active_turns: 1 })
            );
        }
        assert!(guard.check_git_mutation(managed, CheckoutKind::ManagedWorktree, GitMutationKind::CheckoutBranch).is_ok());

        guard.release_turn(shared, t1)?;
        assert!(guard.check_git_mutation(shared, CheckoutKind::SharedCheckout, GitMutationKind::Rebase).is_ok());
        Ok(())
    }

    #[test]
    fn lease_manager_enforces_two_layer_exclusivity_and_token_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 3);
        let scope_a = WorkspaceScopeId::from_digest(sha256(b"repo-a"));
        let scope_b = WorkspaceScopeId::from_digest(sha256(b"repo-b"));
        let wt = WorktreeId::generate(&mut id_gen);

        let mut mgr_a = WorktreeLeaseManager::from_id_gen(&mut id_gen);
        let mut mgr_b = WorktreeLeaseManager::from_id_gen(&mut id_gen);
        assert_ne!(mgr_a.manager_id(), mgr_b.manager_id());

        let cd_a = mgr_a.acquire(LeaseTarget::CommonDirWrite(scope_a))?;
        assert_eq!(
            mgr_a.acquire(LeaseTarget::CommonDirWrite(scope_a)),
            Err(LeaseError::CommonDirWriteHeld { scope_id: scope_a })
        );
        let cd_b = mgr_a.acquire(LeaseTarget::CommonDirWrite(scope_b))?;

        let r1 = mgr_a.acquire(LeaseTarget::Worktree {
            worktree_id: wt,
            slot: WorktreeLeaseSlot::GitMutate,
            level: LeaseLevel::CheckoutRead,
        })?;
        let r2 = mgr_a.acquire(LeaseTarget::Worktree {
            worktree_id: wt,
            slot: WorktreeLeaseSlot::GitMutate,
            level: LeaseLevel::CheckoutRead,
        })?;
        // Exclusive write on same slot conflicts with active reads
        assert_eq!(
            mgr_a.acquire(LeaseTarget::Worktree {
                worktree_id: wt,
                slot: WorktreeLeaseSlot::GitMutate,
                level: LeaseLevel::ExclusiveWrite,
            }),
            Err(LeaseError::SlotConflict {
                worktree_id: wt,
                slot: WorktreeLeaseSlot::GitMutate,
            })
        );
        // WorkspaceDelete conflicts with any active worktree lease
        assert_eq!(
            mgr_a.acquire(LeaseTarget::Worktree {
                worktree_id: wt,
                slot: WorktreeLeaseSlot::WorkspaceDelete,
                level: LeaseLevel::ExclusiveWrite,
            }),
            Err(LeaseError::WorkspaceDeleteConflict { worktree_id: wt })
        );
        // Foreign token from another manager rejected
        let foreign = mgr_b.acquire(LeaseTarget::CommonDirWrite(scope_a))?;
        assert!(matches!(
            mgr_a.release(foreign),
            Err(LeaseError::UnknownLeaseToken { .. })
        ));

        mgr_a.release(r1)?;
        mgr_a.release(r2)?;
        let del = mgr_a.acquire(LeaseTarget::Worktree {
            worktree_id: wt,
            slot: WorktreeLeaseSlot::WorkspaceDelete,
            level: LeaseLevel::ExclusiveWrite,
        })?;
        assert_eq!(
            mgr_a.acquire(LeaseTarget::Worktree {
                worktree_id: wt,
                slot: WorktreeLeaseSlot::TurnStart,
                level: LeaseLevel::CheckoutRead,
            }),
            Err(LeaseError::WorkspaceDeleteConflict { worktree_id: wt })
        );
        mgr_a.release(del)?;
        mgr_a.release(cd_a)?;
        mgr_a.release(cd_b)?;
        assert_eq!(mgr_a.active_lease_count(), 0);
        Ok(())
    }

    #[test]
    fn quota_reserve_gate_isolates_accounts_and_preserves_304()
    -> Result<(), Box<dyn std::error::Error>> {
        let alice = AccountScope::new("github.com", "alice")?;
        let bob = AccountScope::new("github.com", "bob")?;
        let mut gate = QuotaReserveGate::default();
        let reset = LogicalTime::new(10_000);
        let now = LogicalTime::new(1_000);

        gate.record_server_quota(alice.clone(), 5_000, 500, reset, now);
        gate.record_server_quota(bob.clone(), 5_000, 499, reset, now);

        // Exact 10% (500 / 5000) allows background poll; 499 / 5000 denies background poll
        assert_eq!(
            gate.evaluate_request(&alice, RequestPriority::BackgroundPoll, now),
            QuotaGateDecision::Allowed
        );
        assert!(matches!(
            gate.evaluate_request(&bob, RequestPriority::BackgroundPoll, now),
            QuotaGateDecision::Denied(QuotaDenyReason::ReserveThresholdReached { .. })
        ));
        // UserInitiated still allowed on bob while remaining > 0
        assert_eq!(
            gate.evaluate_request(&bob, RequestPriority::UserInitiated, now),
            QuotaGateDecision::Allowed
        );

        // 304 strictly does NOT debit alice
        gate.record_response(&alice, ApiResponseDisposition::NotModified304);
        assert_eq!(gate.snapshot(&alice).map(|s| s.remaining), Some(500));
        // Consumed 1 drops alice to 499 -> background poll denied
        gate.record_response(&alice, ApiResponseDisposition::Consumed { cost: 1 });
        assert!(matches!(
            gate.evaluate_request(&alice, RequestPriority::BackgroundPoll, now),
            QuotaGateDecision::Denied(QuotaDenyReason::ReserveThresholdReached { .. })
        ));
        // After reset_at, both resume
        assert_eq!(
            gate.evaluate_request(&alice, RequestPriority::BackgroundPoll, reset),
            QuotaGateDecision::Allowed
        );
        Ok(())
    }

    #[test]
    fn dedupe_superseded_check_runs_keeps_latest_attempt() {
        let runs = vec![
            CheckRunSample {
                run_id: 10,
                pipeline_id: "ci".to_owned(),
                trigger_event: "pull_request".to_owned(),
                check_name: "clippy".to_owned(),
                attempt: 1,
                started_at: LogicalTime::new(100),
                status: CheckRunStatus::Cancelled,
            },
            CheckRunSample {
                run_id: 11,
                pipeline_id: "ci".to_owned(),
                trigger_event: "pull_request".to_owned(),
                check_name: "clippy".to_owned(),
                attempt: 2,
                started_at: LogicalTime::new(200),
                status: CheckRunStatus::Completed,
            },
            CheckRunSample {
                run_id: 12,
                pipeline_id: "ci".to_owned(),
                trigger_event: "pull_request".to_owned(),
                check_name: "test".to_owned(),
                attempt: 1,
                started_at: LogicalTime::new(150),
                status: CheckRunStatus::InProgress,
            },
        ];
        let deduped = dedupe_superseded_check_runs(&runs);
        assert_eq!(deduped.len(), 2);
        assert_eq!(deduped[0].check_name, "clippy");
        assert_eq!(deduped[0].attempt, 2);
        assert_eq!(deduped[0].run_id, 11);
        assert_eq!(deduped[1].check_name, "test");
    }
}
