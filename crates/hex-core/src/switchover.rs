//! Pure `SwitchoverFsm`, cross-attempt `ActionLedger`, staged switchover transaction boundary,
//! and per-Bot `GroupTurnCoordinator`.
//!
//! Enforces Z0-ARCH Decision B, Z0-INV INV-01/02/03/06, Z0-QA P01/P04/P05/P07,
//! and Z0-AGENT A04 / F01–F11 / W01–W06:
//! - Cross-attempt stable `ActionKey` (NEVER contains `ExecutionEpoch` or provider call ID).
//! - `ActionLedger::mark_approved` requires a verified [`ConsumedPermit`]; blocks automatic
//!   switchover & automatic replay whenever any write action is `Dispatching` or `OutcomeUnknown`.
//! - Strict `RunState` preconditions on `Start`, `DriverFailed`, `SwitchCas`, and `ManualSwitch` (P0-2).
//! - Candidate scanning over `0..slots.len()` filtered by `!attempted_slots.contains(&idx)`,
//!   preserving acyclic single-visit per Turn while allowing out-of-order manual switch targets (P1-4).
//! - Genuine `Opening -> Opened -> Running` lifecycle and staged `prepare_switch_tx` /
//!   `commit_switch_tx` / `rollback_switch_tx` transaction boundary (`F04`).
//! - Generation fence (`!= current_epoch`) routes by event kind BEFORE dropping (`P04+P05`):
//!   hard-drops visible text, new tool intents, new permissions, and group messages (`F01`, `F06`, `W06`),
//!   while admitting late deduplicated usage (`F06`, `P05`) and existing `EffectReceipt` reconciliation (`W06`,
//!   emitting `ReconcileEffectReceipt` ONLY on `Ok(())` commit).
//! - Permanent `Cancelled` tombstone immune to timers, outbox redelivery, manual switch, and late frames (`F02`, `P07`).
//! - Encapsulated `SwitchoverState` with private fields and read-only getters (P2-4).

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::auth::ConsumedPermit;
use crate::backend::ExecutionMode;
use crate::fallback::{
    CandidateRequirements, FailureGate, FailureKind, FailureSignal, FallbackChain, SlotHealth,
    SlotSkipReason, SwitchoverMode, classify_failure,
};
use crate::hash::ContentDigest;
use crate::id::{ActionId, AttemptId, BackendId, BotId, ExecutionEpoch, PoolId, SessionId, TurnId};
use crate::memory::WorkspaceScope;
use crate::telemetry::{UsageDelta, UsageIngestOutcome, UsageLedger};
use crate::time::LogicalTime;

/// Ownership dimension of a cross-attempt stable [`ActionKey`].
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ActionOwner {
    Bot(BotId),
    /// Shared cross-Bot business task key ensuring at most 1 execution across bots (`W05`).
    SharedTask(String),
}

/// Cross-attempt stable external action key (`W01–W06`, `P01`).
///
/// Rationale: intentionally omits `ExecutionEpoch`, `AttemptId`, and provider call ID so
/// switching engines or restarting recovers the exact same key and prevents duplicate writes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionKey {
    pub owner: ActionOwner,
    pub workspace: WorkspaceScope,
    pub logical_task: String,
    pub action_slot: String,
    pub ordinal: u32,
}

/// Canonical fingerprint of an action's tool, target, and normalized arguments (`W03`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActionFingerprint {
    pub tool: String,
    pub target: String,
    pub args_digest: ContentDigest,
}

/// Immutable receipt proving an external action was committed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectReceipt {
    pub action_id: ActionId,
    pub result_summary: String,
    pub result_digest: ContentDigest,
}

/// Proof obtained via read-only reconciliation that an action did NOT take effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotAppliedProof {
    pub probe_name: String,
    pub evidence: String,
}

/// Lifecycle state of an external action in [`ActionLedger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionState {
    Proposed,
    Approved,
    Dispatching {
        action_id: ActionId,
        dispatched_epoch: ExecutionEpoch,
    },
    Committed(EffectReceipt),
    ProvenNotApplied(NotAppliedProof),
    OutcomeUnknown(String),
}

/// Decision returned when proposing or re-proposing an [`ActionKey`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionProposalOutcome {
    /// New action slot accepted into `Proposed` state; caller must obtain authorization before dispatch.
    Proceed,
    /// Identical committed action exists — reuse its receipt with 0 additional writes (`W01`).
    ReuseReceipt(EffectReceipt),
    /// Same key proposed with different tool/target/args — fail-closed conflict (`W03`).
    Conflict,
    /// Action is currently `Dispatching` or `OutcomeUnknown` — block auto-replay & dependent writes (`W02`, `P01`).
    BlockedByInFlightOrUnknown,
    /// Action was proven not applied — caller must obtain a fresh `Authorized` permit before re-dispatch.
    RequiresFreshPermit,
    /// Shared task already claimed by another active Bot (`W05`).
    AlreadyClaimedByPeer(BotId),
}

/// Errors returned by [`ActionLedger`] state transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionLedgerError {
    ActionNotFound,
    InvalidStateTransition(&'static str),
    DuplicateDispatchBlocked,
    PermitSubjectMismatch,
}

impl fmt::Display for ActionLedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ActionNotFound => f.write_str("action key not found in ledger"),
            Self::InvalidStateTransition(msg) => {
                write!(f, "invalid action state transition: {msg}")
            }
            Self::DuplicateDispatchBlocked => {
                f.write_str("duplicate external dispatch blocked by action ledger")
            }
            Self::PermitSubjectMismatch => {
                f.write_str("consumed permit subject does not match action owner")
            }
        }
    }
}

impl std::error::Error for ActionLedgerError {}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActionRecord {
    fingerprint: ActionFingerprint,
    state: ActionState,
    claimed_by: Option<BotId>,
    dispatch_count: u64,
}

/// Durable-intent external action ledger enforcing single-execution invariants (`W01–W06`, `P01`, `INV-06`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActionLedger {
    records: BTreeMap<ActionKey, ActionRecord>,
    total_external_dispatches: u64,
    opaque_reconciliation_required: bool,
}

impl ActionLedger {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub const fn total_external_dispatches(&self) -> u64 {
        self.total_external_dispatches
    }

    #[must_use]
    pub fn dispatch_count_for(&self, key: &ActionKey) -> u64 {
        self.records.get(key).map_or(0, |r| r.dispatch_count)
    }

    #[must_use]
    pub fn state_of(&self, key: &ActionKey) -> Option<&ActionState> {
        self.records.get(key).map(|r| &r.state)
    }

    /// Returns `true` if any action is `Dispatching` or `OutcomeUnknown`, or if an opaque
    /// CLI exited with partial cleanup (`W02`, `W04`, `P01`).
    #[must_use]
    pub fn has_blocking_unknown_write(&self) -> bool {
        self.opaque_reconciliation_required
            || self.records.values().any(|r| {
                matches!(
                    r.state,
                    ActionState::Dispatching { .. } | ActionState::OutcomeUnknown(_)
                )
            })
    }

    #[must_use]
    pub fn dependent_writes_enabled(&self) -> bool {
        !self.has_blocking_unknown_write()
    }

    #[must_use]
    pub const fn requires_reconciliation(&self) -> bool {
        self.opaque_reconciliation_required
    }

    /// Proposes or re-proposes an action (`W01`, `W02`, `W03`, `W05`).
    pub fn propose(
        &mut self,
        key: ActionKey,
        fingerprint: ActionFingerprint,
        proposing_bot: BotId,
    ) -> ActionProposalOutcome {
        if let Some(existing) = self.records.get(&key) {
            if existing.fingerprint != fingerprint {
                return ActionProposalOutcome::Conflict;
            }
            return match &existing.state {
                ActionState::Committed(receipt) => {
                    ActionProposalOutcome::ReuseReceipt(receipt.clone())
                }
                ActionState::Dispatching { .. } | ActionState::OutcomeUnknown(_) => {
                    ActionProposalOutcome::BlockedByInFlightOrUnknown
                }
                ActionState::ProvenNotApplied(_) => ActionProposalOutcome::RequiresFreshPermit,
                ActionState::Proposed | ActionState::Approved => {
                    if let Some(claimer) = existing.claimed_by
                        && claimer != proposing_bot
                    {
                        ActionProposalOutcome::AlreadyClaimedByPeer(claimer)
                    } else {
                        ActionProposalOutcome::Proceed
                    }
                }
            };
        }

        self.records.insert(
            key,
            ActionRecord {
                fingerprint,
                state: ActionState::Proposed,
                claimed_by: Some(proposing_bot),
                dispatch_count: 0,
            },
        );
        ActionProposalOutcome::Proceed
    }

    /// Marks a proposed action as `Approved` ONLY when presented with a verified [`ConsumedPermit`] (P2-4).
    pub fn mark_approved<Scope, Op>(
        &mut self,
        key: &ActionKey,
        permit: &ConsumedPermit<Scope, Op>,
    ) -> Result<(), ActionLedgerError> {
        if let ActionOwner::Bot(owner_bot) = key.owner
            && permit.subject() != owner_bot
        {
            return Err(ActionLedgerError::PermitSubjectMismatch);
        }
        let rec = self
            .records
            .get_mut(key)
            .ok_or(ActionLedgerError::ActionNotFound)?;
        match rec.state {
            ActionState::Proposed | ActionState::ProvenNotApplied(_) => {
                rec.state = ActionState::Approved;
                Ok(())
            }
            _ => Err(ActionLedgerError::InvalidStateTransition(
                "only Proposed or ProvenNotApplied actions can be approved",
            )),
        }
    }

    /// Transitions an `Approved` action to `Dispatching` BEFORE external side-effect submission.
    ///
    /// Never permits re-dispatching an already `Dispatching`, `Committed`, or `OutcomeUnknown`
    /// action (kills `model.py` `forget` mutant / `P01`).
    pub fn begin_dispatch(
        &mut self,
        key: &ActionKey,
        action_id: ActionId,
        epoch: ExecutionEpoch,
    ) -> Result<(), ActionLedgerError> {
        let rec = self
            .records
            .get_mut(key)
            .ok_or(ActionLedgerError::ActionNotFound)?;
        if !matches!(rec.state, ActionState::Approved) {
            return Err(ActionLedgerError::DuplicateDispatchBlocked);
        }
        rec.state = ActionState::Dispatching {
            action_id,
            dispatched_epoch: epoch,
        };
        rec.dispatch_count = rec.dispatch_count.saturating_add(1);
        self.total_external_dispatches = self.total_external_dispatches.saturating_add(1);
        Ok(())
    }

    /// Commits a receipt for a `Dispatching` or `OutcomeUnknown` action (including late receipts
    /// arriving after an epoch fence; `W06`).
    pub fn commit_receipt(
        &mut self,
        key: &ActionKey,
        receipt: EffectReceipt,
    ) -> Result<(), ActionLedgerError> {
        let rec = self
            .records
            .get_mut(key)
            .ok_or(ActionLedgerError::ActionNotFound)?;
        match rec.state {
            ActionState::Dispatching { .. } | ActionState::OutcomeUnknown(_) => {
                rec.state = ActionState::Committed(receipt);
                Ok(())
            }
            ActionState::Committed(ref existing) if existing == &receipt => Ok(()),
            _ => Err(ActionLedgerError::InvalidStateTransition(
                "receipt can only commit a Dispatching or OutcomeUnknown action",
            )),
        }
    }

    /// Marks an in-flight action as `OutcomeUnknown` when delivery/crash/probe is inconclusive (`W02`).
    pub fn mark_outcome_unknown(
        &mut self,
        key: &ActionKey,
        reason: impl Into<String>,
    ) -> Result<(), ActionLedgerError> {
        let rec = self
            .records
            .get_mut(key)
            .ok_or(ActionLedgerError::ActionNotFound)?;
        match rec.state {
            ActionState::Dispatching { .. } | ActionState::OutcomeUnknown(_) => {
                rec.state = ActionState::OutcomeUnknown(reason.into());
                Ok(())
            }
            _ => Err(ActionLedgerError::InvalidStateTransition(
                "only Dispatching actions can become OutcomeUnknown",
            )),
        }
    }

    /// Marks an action as `ProvenNotApplied` via an authorized read-only reconciliation probe.
    pub fn mark_proven_not_applied(
        &mut self,
        key: &ActionKey,
        proof: NotAppliedProof,
    ) -> Result<(), ActionLedgerError> {
        let rec = self
            .records
            .get_mut(key)
            .ok_or(ActionLedgerError::ActionNotFound)?;
        match rec.state {
            ActionState::Dispatching { .. } | ActionState::OutcomeUnknown(_) => {
                rec.state = ActionState::ProvenNotApplied(proof);
                Ok(())
            }
            _ => Err(ActionLedgerError::InvalidStateTransition(
                "only Dispatching or OutcomeUnknown actions can be proven not applied",
            )),
        }
    }

    /// Records partial cleanup of an `Opaque` external CLI (`W04`), blocking automatic
    /// write resumption until explicit reconciliation completes.
    pub fn mark_opaque_partial_cleanup(&mut self) {
        self.opaque_reconciliation_required = true;
    }

    /// Clears the opaque reconciliation gate after explicit user/probe confirmation.
    pub fn clear_opaque_reconciliation(&mut self) {
        self.opaque_reconciliation_required = false;
    }
}

/// Terminal outcome of a Turn in [`SwitchoverFsm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchoverOutcome {
    Completed,
    Cancelled,
    Failed(FailureKind),
}

/// Reason a Turn paused fail-closed awaiting user action or external recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchoverPauseReason {
    UnconfiguredChain,
    Exhausted {
        per_slot_reasons: Vec<(usize, SlotSkipReason)>,
    },
    ManualSwitchRequired,
    BudgetBlocked,
    AuthRequired,
    InvalidCredential,
    Denied,
    PolicyHardRefusal,
    PermissionDeniedByUser,
    UnknownSideEffectInFlight,
    AmbiguousProbeOnly,
    UnverifiedSignal,
    CapsuleBudgetExceeded {
        required_tokens: u32,
        available_budget: u32,
        goal_truncated: bool,
    },
    ReconciliationRequired,
}

/// State-machine lifecycle phase (`Z0-AGENT` §2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunState {
    Selecting,
    Opening,
    Running,
    Draining,
    Reconciling,
    Cooling(LogicalTime),
    Paused(SwitchoverPauseReason),
    Finished(SwitchoverOutcome),
}

/// Pure inputs to [`SwitchoverFsm::step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecisionInput {
    Start,
    Opened {
        attempt_id: AttemptId,
        epoch: ExecutionEpoch,
    },
    TextDelta {
        epoch: ExecutionEpoch,
        text: String,
    },
    /// Replay text delivered during ACP `session/load` — NEVER emits live text (`A04`).
    ReplayText {
        epoch: ExecutionEpoch,
        text: String,
    },
    ToolIntent {
        epoch: ExecutionEpoch,
        key: ActionKey,
        fingerprint: ActionFingerprint,
    },
    /// Replay tool call delivered during ACP `session/load` — NEVER triggers actions (`A04`).
    ReplayToolIntent {
        epoch: ExecutionEpoch,
        key: ActionKey,
        fingerprint: ActionFingerprint,
    },
    PermissionRequest {
        epoch: ExecutionEpoch,
        request_name: String,
    },
    GroupMessage {
        epoch: ExecutionEpoch,
        text: String,
    },
    LateUsage {
        epoch: ExecutionEpoch,
        delta: UsageDelta,
    },
    EffectReceiptArrived {
        epoch: ExecutionEpoch,
        key: ActionKey,
        receipt: EffectReceipt,
    },
    DriverFailed {
        epoch: ExecutionEpoch,
        signal: FailureSignal,
        has_emitted_output: bool,
    },
    /// Mid-turn manual switch to a specific slot index (`F11`, `F07`).
    ManualSwitch {
        target_slot_index: usize,
        expected_epoch: Option<ExecutionEpoch>,
        capsule_required_tokens: u32,
        target_input_budget: u32,
    },
    /// Explicit atomic CAS switchover commit (`F03`).
    SwitchCas {
        expected_epoch: ExecutionEpoch,
        target_slot_index: Option<usize>,
    },
    CleanupConfirmed {
        partial_opaque_cleanup: bool,
    },
    ReconciledSafe,
    Activate,
    OutboxRedelivery {
        epoch: ExecutionEpoch,
        outbox_key: String,
    },
    Tick,
    Completed {
        epoch: ExecutionEpoch,
    },
    Cancel,
}

/// Pure side-effect intents emitted by [`SwitchoverFsm::step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomainEffect {
    PersistStartIntent {
        outbox_key: String,
        slot_index: usize,
        backend_id: BackendId,
        epoch: ExecutionEpoch,
    },
    StartAttempt {
        outbox_key: String,
        slot_index: usize,
        backend_id: BackendId,
        epoch: ExecutionEpoch,
        transport_request_num: u32,
    },
    CancelAttempt {
        epoch: ExecutionEpoch,
    },
    EmitVisibleText {
        epoch: ExecutionEpoch,
        text: String,
    },
    AcceptToolIntent {
        epoch: ExecutionEpoch,
        key: ActionKey,
    },
    ForwardPermissionRequest {
        epoch: ExecutionEpoch,
        request_name: String,
    },
    ForwardGroupMessage {
        epoch: ExecutionEpoch,
        text: String,
    },
    RecordUsage {
        delta: Box<UsageDelta>,
        late_fenced: bool,
    },
    ReconcileEffectReceipt {
        key: ActionKey,
        receipt: EffectReceipt,
    },
    ScheduleRetryTimer {
        wake_at: LogicalTime,
        epoch: ExecutionEpoch,
    },
    RequestReadOnlyReconcile,
    DropStaleFrame {
        frame_epoch: ExecutionEpoch,
        current_epoch: ExecutionEpoch,
    },
    TurnTerminated {
        outcome: SwitchoverOutcome,
    },
}

/// Errors returned when staging a switchover transaction via [`SwitchoverFsm::prepare_switch_tx`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwitchTxError {
    InvalidRunState,
    EpochMismatch {
        expected: ExecutionEpoch,
        actual: ExecutionEpoch,
    },
    BlockingUnknownWrite,
    SlotIneligible(SlotSkipReason),
    NoEligibleCandidate,
    EpochOverflow,
}

impl fmt::Display for SwitchTxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRunState => {
                f.write_str("run state does not permit switchover transaction")
            }
            Self::EpochMismatch { expected, actual } => write!(
                f,
                "switchover CAS epoch mismatch: expected {}, actual {}",
                expected.get(),
                actual.get()
            ),
            Self::BlockingUnknownWrite => {
                f.write_str("blocking unknown write in flight; reconcile before switchover")
            }
            Self::SlotIneligible(r) => write!(f, "target slot ineligible: {r:?}"),
            Self::NoEligibleCandidate => f.write_str("no eligible candidate slot in chain"),
            Self::EpochOverflow => f.write_str("execution epoch overflow"),
        }
    }
}

impl std::error::Error for SwitchTxError {}

/// Staged atomic switchover transaction (`F04`).
///
/// Must be either committed with [`SwitchoverFsm::commit_switch_tx`] or rolled back with
/// [`SwitchoverFsm::rollback_switch_tx`]; rolling back leaves the live [`SwitchoverState`]
/// completely unmodified (same epoch, same active slot, `new_starts == 0`, `old_cancelled == false`).
#[derive(Clone, Debug)]
pub struct StagedSwitchTx {
    staged_state: SwitchoverState,
    staged_effects: Vec<DomainEffect>,
}

impl StagedSwitchTx {
    #[must_use]
    pub const fn staged_epoch(&self) -> ExecutionEpoch {
        self.staged_state.epoch
    }

    #[must_use]
    pub fn staged_effects(&self) -> &[DomainEffect] {
        &self.staged_effects
    }
}

#[derive(Clone, Debug)]
enum PendingReconcileIntent {
    AutoNextEligible,
    TargetedSlot(usize),
}

/// Encapsulated state of a single Bot's Turn inside [`SwitchoverFsm`] (P2-4: private fields, read-only getters).
#[derive(Clone, Debug)]
pub struct SwitchoverState {
    session_id: SessionId,
    bot_id: BotId,
    turn_id: TurnId,
    epoch: ExecutionEpoch,
    run_state: RunState,
    chain: FallbackChain,
    execution_mode: ExecutionMode,
    switched_mode_pending: bool,
    active_slot_index: Option<usize>,
    pending_target_slot: Option<usize>,
    pending_reconcile_intent: Option<PendingReconcileIntent>,
    attempted_slots: BTreeSet<usize>,
    exhausted_pools: BTreeSet<PoolId>,
    requirements: CandidateRequirements,
    retries_on_current_slot: u8,
    total_retry_wait_ms: u64,
    total_transport_requests: u32,
    actions_started_in_current_attempt: u32,
    starts_emitted: u32,
    start_intents_persisted: u32,
    terminal_count: u32,
    wraps: u32,
    old_cancelled: bool,
    goal_truncated: bool,
    auto_write_resume: bool,
    action_ledger: ActionLedger,
    emitted_visible_text: String,
    accepted_permissions: u32,
    accepted_tool_intents: u32,
    consumed_outbox_keys: BTreeSet<String>,
    pending_outbox_start: Option<(String, usize, ExecutionEpoch)>,
    cleaned_up: bool,
}

impl SwitchoverState {
    #[must_use]
    pub fn new(
        session_id: SessionId,
        bot_id: BotId,
        turn_id: TurnId,
        initial_epoch: ExecutionEpoch,
        chain: FallbackChain,
        execution_mode: ExecutionMode,
    ) -> Self {
        Self {
            session_id,
            bot_id,
            turn_id,
            epoch: initial_epoch,
            run_state: RunState::Selecting,
            chain,
            execution_mode,
            switched_mode_pending: false,
            active_slot_index: None,
            pending_target_slot: None,
            pending_reconcile_intent: None,
            attempted_slots: BTreeSet::new(),
            exhausted_pools: BTreeSet::new(),
            requirements: CandidateRequirements::default(),
            retries_on_current_slot: 0,
            total_retry_wait_ms: 0,
            total_transport_requests: 0,
            actions_started_in_current_attempt: 0,
            starts_emitted: 0,
            start_intents_persisted: 0,
            terminal_count: 0,
            wraps: 0,
            old_cancelled: false,
            goal_truncated: false,
            auto_write_resume: true,
            action_ledger: ActionLedger::new(),
            emitted_visible_text: String::new(),
            accepted_permissions: 0,
            accepted_tool_intents: 0,
            consumed_outbox_keys: BTreeSet::new(),
            pending_outbox_start: None,
            cleaned_up: false,
        }
    }

    /// Initializes a Turn already running on `active_slot_index` at `epoch` (useful for
    /// mid-turn switchover scenarios `F01`, `F02`, `F03`, `F04`, `F11`).
    #[must_use]
    pub fn running_on(
        session_id: SessionId,
        bot_id: BotId,
        turn_id: TurnId,
        epoch: ExecutionEpoch,
        chain: FallbackChain,
        execution_mode: ExecutionMode,
        active_slot_index: usize,
    ) -> Self {
        let mut s = Self::new(session_id, bot_id, turn_id, epoch, chain, execution_mode);
        s.run_state = RunState::Running;
        s.active_slot_index = Some(active_slot_index);
        s.attempted_slots.insert(active_slot_index);
        s.total_transport_requests = 1;
        s
    }

    #[must_use]
    pub const fn session_id(&self) -> SessionId {
        self.session_id
    }

    #[must_use]
    pub const fn bot_id(&self) -> BotId {
        self.bot_id
    }

    #[must_use]
    pub const fn turn_id(&self) -> TurnId {
        self.turn_id
    }

    #[must_use]
    pub const fn epoch(&self) -> ExecutionEpoch {
        self.epoch
    }

    #[must_use]
    pub const fn run_state(&self) -> &RunState {
        &self.run_state
    }

    #[must_use]
    pub const fn chain(&self) -> &FallbackChain {
        &self.chain
    }

    #[must_use]
    pub const fn execution_mode(&self) -> ExecutionMode {
        self.execution_mode
    }

    /// Only a newly activated route can change the transport's effect boundary.
    pub fn bind_switched_mode(&mut self, mode: ExecutionMode) -> Result<(), SwitchTxError> {
        if self.run_state != RunState::Opening
            || !self.switched_mode_pending
            || self.epoch.get() == 0
        {
            return Err(SwitchTxError::InvalidRunState);
        }
        if self.action_ledger.has_blocking_unknown_write() {
            return Err(SwitchTxError::BlockingUnknownWrite);
        }
        self.execution_mode = mode;
        self.switched_mode_pending = false;
        Ok(())
    }

    #[must_use]
    pub const fn active_slot_index(&self) -> Option<usize> {
        self.active_slot_index
    }

    #[must_use]
    pub const fn pending_target_slot(&self) -> Option<usize> {
        self.pending_target_slot
    }

    #[must_use]
    pub const fn attempted_slots(&self) -> &BTreeSet<usize> {
        &self.attempted_slots
    }

    #[must_use]
    pub const fn exhausted_pools(&self) -> &BTreeSet<PoolId> {
        &self.exhausted_pools
    }

    #[must_use]
    pub const fn retries_on_current_slot(&self) -> u8 {
        self.retries_on_current_slot
    }

    #[must_use]
    pub const fn total_retry_wait_ms(&self) -> u64 {
        self.total_retry_wait_ms
    }

    #[must_use]
    pub const fn total_transport_requests(&self) -> u32 {
        self.total_transport_requests
    }

    #[must_use]
    pub const fn starts_emitted(&self) -> u32 {
        self.starts_emitted
    }

    #[must_use]
    pub const fn start_intents_persisted(&self) -> u32 {
        self.start_intents_persisted
    }

    #[must_use]
    pub const fn terminal_count(&self) -> u32 {
        self.terminal_count
    }

    #[must_use]
    pub const fn wraps(&self) -> u32 {
        self.wraps
    }

    #[must_use]
    pub const fn old_cancelled(&self) -> bool {
        self.old_cancelled
    }

    #[must_use]
    pub const fn goal_truncated(&self) -> bool {
        self.goal_truncated
    }

    #[must_use]
    pub const fn auto_write_resume(&self) -> bool {
        self.auto_write_resume
    }

    #[must_use]
    pub const fn action_ledger(&self) -> &ActionLedger {
        &self.action_ledger
    }

    #[must_use]
    pub fn emitted_visible_text(&self) -> &str {
        &self.emitted_visible_text
    }

    #[must_use]
    pub const fn accepted_permissions(&self) -> u32 {
        self.accepted_permissions
    }

    #[must_use]
    pub const fn accepted_tool_intents(&self) -> u32 {
        self.accepted_tool_intents
    }

    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(self.run_state, RunState::Finished(_))
    }

    #[must_use]
    pub const fn is_cancelled(&self) -> bool {
        matches!(
            self.run_state,
            RunState::Finished(SwitchoverOutcome::Cancelled)
        )
    }

    #[must_use]
    pub fn active_backend_id(&self) -> Option<BackendId> {
        self.active_slot_index
            .and_then(|idx| self.chain.slot(idx))
            .map(|s| s.backend_id)
    }

    /// Proposes an action in this lane's [`ActionLedger`].
    pub fn propose_action(
        &mut self,
        key: ActionKey,
        fingerprint: ActionFingerprint,
    ) -> ActionProposalOutcome {
        self.action_ledger.propose(key, fingerprint, self.bot_id)
    }

    /// Approves an action using a verified [`ConsumedPermit`].
    pub fn approve_action<Scope, Op>(
        &mut self,
        key: &ActionKey,
        permit: &ConsumedPermit<Scope, Op>,
    ) -> Result<(), ActionLedgerError> {
        self.action_ledger.mark_approved(key, permit)
    }

    /// Records external dispatch of an approved action at the current epoch and marks the
    /// current attempt as having started an external side effect (blocking blind transport retry).
    pub fn begin_action_dispatch(
        &mut self,
        key: &ActionKey,
        action_id: ActionId,
    ) -> Result<(), ActionLedgerError> {
        self.action_ledger
            .begin_dispatch(key, action_id, self.epoch)?;
        self.actions_started_in_current_attempt =
            self.actions_started_in_current_attempt.saturating_add(1);
        Ok(())
    }

    /// Marks an in-flight action as `OutcomeUnknown` (`W02`).
    pub fn mark_action_unknown(
        &mut self,
        key: &ActionKey,
        reason: impl Into<String>,
    ) -> Result<(), ActionLedgerError> {
        self.action_ledger.mark_outcome_unknown(key, reason)
    }

    /// Marks an in-flight/unknown action as `ProvenNotApplied` via read-only reconciliation.
    pub fn mark_action_proven_not_applied(
        &mut self,
        key: &ActionKey,
        proof: NotAppliedProof,
    ) -> Result<(), ActionLedgerError> {
        self.action_ledger.mark_proven_not_applied(key, proof)
    }

    fn make_outbox_key(&self, epoch: ExecutionEpoch, slot_index: usize) -> String {
        format!(
            "{}:{}:{}:{}:start:{}",
            self.session_id,
            self.bot_id,
            self.turn_id,
            epoch.get(),
            slot_index
        )
    }
}

/// Pure sans-I/O switchover reducer (`step(state, input, now) -> (state, Vec<DomainEffect>)`).
pub struct SwitchoverFsm;

impl SwitchoverFsm {
    /// Stages an atomic switchover transaction WITHOUT mutating `state` (`F04`).
    ///
    /// Validates allowed source `RunState`, CAS `expected_epoch`, absence of blocking unknown
    /// writes, and full candidate slot eligibility BEFORE bumping `epoch` or staging effects.
    pub fn prepare_switch_tx(
        state: &SwitchoverState,
        expected_epoch: ExecutionEpoch,
        target_slot_index: Option<usize>,
        now: LogicalTime,
    ) -> Result<StagedSwitchTx, SwitchTxError> {
        if !is_switch_allowed_state(&state.run_state) {
            return Err(SwitchTxError::InvalidRunState);
        }
        if expected_epoch != state.epoch {
            return Err(SwitchTxError::EpochMismatch {
                expected: expected_epoch,
                actual: state.epoch,
            });
        }
        if state.action_ledger.has_blocking_unknown_write() {
            return Err(SwitchTxError::BlockingUnknownWrite);
        }

        let slot_idx = match target_slot_index {
            Some(idx) => {
                state
                    .chain
                    .check_slot_eligible(
                        idx,
                        &state.attempted_slots,
                        &state.exhausted_pools,
                        &state.requirements,
                        now,
                    )
                    .map_err(SwitchTxError::SlotIneligible)?;
                idx
            }
            None => state
                .chain
                .select_next_candidate(
                    0,
                    &state.attempted_slots,
                    &state.exhausted_pools,
                    &state.requirements,
                    now,
                )
                .selected_index
                .ok_or(SwitchTxError::NoEligibleCandidate)?,
        };

        let next_epoch = state.epoch.next().ok_or(SwitchTxError::EpochOverflow)?;
        let prev_epoch = state.epoch;
        let mut staged = state.clone();
        let mut staged_effects = Vec::new();
        stage_drain_to_slot(
            &mut staged,
            prev_epoch,
            next_epoch,
            slot_idx,
            &mut staged_effects,
        );
        Ok(StagedSwitchTx {
            staged_state: staged,
            staged_effects,
        })
    }

    /// Commits a previously staged [`StagedSwitchTx`], atomically yielding the new state and effects (`F04`).
    #[must_use]
    pub fn commit_switch_tx(tx: StagedSwitchTx) -> (SwitchoverState, Vec<DomainEffect>) {
        (tx.staged_state, tx.staged_effects)
    }

    /// Rolls back a staged [`StagedSwitchTx`], leaving `original` completely unmodified with 0 effects (`F04`).
    #[must_use]
    pub fn rollback_switch_tx(
        original: SwitchoverState,
        _tx: StagedSwitchTx,
    ) -> (SwitchoverState, Vec<DomainEffect>) {
        (original, Vec::new())
    }

    /// Pure deterministic state-machine step.
    ///
    /// Critical invariant (`P04+P05` conflict resolution):
    /// Generation fencing routes by `DecisionInput` kind BEFORE dropping stale frames:
    /// - `LateUsage` and `EffectReceiptArrived` are ALWAYS admitted even for fenced epochs
    ///   or cancelled turns so billing and action reconciliation never lose facts.
    /// - `ReplayText` and `ReplayToolIntent` (`A04`) are ALWAYS ignored for live text & actions.
    /// - `TextDelta`, `ToolIntent`, `PermissionRequest`, and `GroupMessage` with
    ///   `epoch != state.epoch` (or in non-Running/terminal states) are ALWAYS hard-dropped.
    #[must_use]
    pub fn step(
        mut state: SwitchoverState,
        input: DecisionInput,
        now: LogicalTime,
    ) -> (SwitchoverState, Vec<DomainEffect>) {
        let mut effects = Vec::new();

        // 1. Always admit late usage, late effect receipts, replay-only frames, and Cancel BEFORE terminal gating.
        match input {
            DecisionInput::LateUsage { epoch, delta } => {
                let late_fenced = epoch != state.epoch || state.is_terminal();
                effects.push(DomainEffect::RecordUsage {
                    delta: Box::new(delta),
                    late_fenced,
                });
                return (state, effects);
            }
            DecisionInput::EffectReceiptArrived {
                epoch: _,
                key,
                receipt,
            } => {
                // P1-4: Emit ReconcileEffectReceipt ONLY when commit_receipt succeeds.
                if state
                    .action_ledger
                    .commit_receipt(&key, receipt.clone())
                    .is_ok()
                {
                    effects.push(DomainEffect::ReconcileEffectReceipt { key, receipt });
                }
                return (state, effects);
            }
            DecisionInput::ReplayText { .. } | DecisionInput::ReplayToolIntent { .. } => {
                // A04: Replay events produce 0 live text and 0 actions.
                return (state, effects);
            }
            DecisionInput::Cancel => {
                if state.is_terminal() {
                    return (state, effects);
                }
                let prev_epoch = state.epoch;
                state.switched_mode_pending = false;
                state.run_state = RunState::Finished(SwitchoverOutcome::Cancelled);
                state.terminal_count += 1;
                state.old_cancelled = true;
                state.pending_target_slot = None;
                state.pending_outbox_start = None;
                state.pending_reconcile_intent = None;
                effects.push(DomainEffect::CancelAttempt { epoch: prev_epoch });
                effects.push(DomainEffect::TurnTerminated {
                    outcome: SwitchoverOutcome::Cancelled,
                });
                return (state, effects);
            }
            _ => {}
        }

        // 2. Permanent terminal tombstone (F02, P07): Cancelled / Completed / Failed can NEVER resurrect.
        if state.is_terminal() {
            match input {
                DecisionInput::TextDelta { epoch, .. }
                | DecisionInput::ToolIntent { epoch, .. }
                | DecisionInput::PermissionRequest { epoch, .. }
                | DecisionInput::GroupMessage { epoch, .. } => {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                }
                DecisionInput::CleanupConfirmed {
                    partial_opaque_cleanup,
                } if partial_opaque_cleanup && state.execution_mode == ExecutionMode::Opaque => {
                    state.action_ledger.mark_opaque_partial_cleanup();
                    state.auto_write_resume = false;
                }
                _ => {}
            }
            return (state, effects);
        }

        // 3. Active non-terminal transitions with strict RunState preconditions (P0-2).
        match input {
            DecisionInput::Start => {
                // P0-2: ONLY valid in Selecting AND when no blocking unknown write exists.
                if state.run_state != RunState::Selecting
                    || state.action_ledger.has_blocking_unknown_write()
                {
                    return (state, effects);
                }
                if state.chain.can_start_turn().is_err() {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::UnconfiguredChain);
                    return (state, effects);
                }
                let selection = state.chain.select_next_candidate(
                    0,
                    &state.attempted_slots,
                    &state.exhausted_pools,
                    &state.requirements,
                    now,
                );
                let Some(slot_idx) = selection.selected_index else {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                        per_slot_reasons: selection.skip_reasons,
                    });
                    return (state, effects);
                };
                start_slot(&mut state, slot_idx, &mut effects);
            }

            DecisionInput::Opened {
                attempt_id: _,
                epoch,
            } => {
                if epoch == state.epoch && state.run_state == RunState::Opening {
                    state.switched_mode_pending = false;
                    state.run_state = RunState::Running;
                } else if epoch != state.epoch {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                }
            }

            DecisionInput::TextDelta { epoch, text } => {
                if epoch != state.epoch || state.run_state != RunState::Running {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                } else {
                    state.emitted_visible_text.push_str(&text);
                    effects.push(DomainEffect::EmitVisibleText { epoch, text });
                }
            }

            DecisionInput::ToolIntent {
                epoch,
                key,
                fingerprint,
            } => {
                if epoch != state.epoch || state.run_state != RunState::Running {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                } else {
                    let bot_id = state.bot_id;
                    let outcome = state
                        .action_ledger
                        .propose(key.clone(), fingerprint, bot_id);
                    if outcome == ActionProposalOutcome::Proceed {
                        state.accepted_tool_intents += 1;
                        state.actions_started_in_current_attempt =
                            state.actions_started_in_current_attempt.saturating_add(1);
                        effects.push(DomainEffect::AcceptToolIntent { epoch, key });
                    }
                }
            }

            DecisionInput::PermissionRequest {
                epoch,
                request_name,
            } => {
                if epoch != state.epoch || state.run_state != RunState::Running {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                } else {
                    state.accepted_permissions += 1;
                    effects.push(DomainEffect::ForwardPermissionRequest {
                        epoch,
                        request_name,
                    });
                }
            }

            DecisionInput::GroupMessage { epoch, text } => {
                if epoch != state.epoch || state.run_state != RunState::Running {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                } else {
                    effects.push(DomainEffect::ForwardGroupMessage { epoch, text });
                }
            }

            DecisionInput::Completed { epoch } => {
                if epoch != state.epoch || state.run_state != RunState::Running {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                } else {
                    state.switched_mode_pending = false;
                    state.run_state = RunState::Finished(SwitchoverOutcome::Completed);
                    state.terminal_count += 1;
                    effects.push(DomainEffect::TurnTerminated {
                        outcome: SwitchoverOutcome::Completed,
                    });
                }
            }

            DecisionInput::SwitchCas {
                expected_epoch,
                target_slot_index,
            } => {
                // P0-2: Strict source RunState + CAS + unknown write + target eligibility checks BEFORE mutating epoch!
                if !is_switch_allowed_state(&state.run_state) || expected_epoch != state.epoch {
                    return (state, effects);
                }
                if state.action_ledger.has_blocking_unknown_write() {
                    state.pending_reconcile_intent = Some(match target_slot_index {
                        Some(idx) => PendingReconcileIntent::TargetedSlot(idx),
                        None => PendingReconcileIntent::AutoNextEligible,
                    });
                    state.run_state = RunState::Reconciling;
                    effects.push(DomainEffect::RequestReadOnlyReconcile);
                    return (state, effects);
                }
                let Ok(tx) =
                    Self::prepare_switch_tx(&state, expected_epoch, target_slot_index, now)
                else {
                    return (state, effects);
                };
                return Self::commit_switch_tx(tx);
            }

            DecisionInput::ManualSwitch {
                target_slot_index,
                expected_epoch,
                capsule_required_tokens,
                target_input_budget,
            } => {
                // P0-2: Strict source RunState + CAS + budget + unknown write + full slot eligibility BEFORE mutating epoch!
                if !is_switch_allowed_state(&state.run_state) {
                    return (state, effects);
                }
                if let Some(exp) = expected_epoch
                    && exp != state.epoch
                {
                    return (state, effects);
                }
                // F07: Never truncate the goal when target input budget is too small.
                if capsule_required_tokens > target_input_budget {
                    state.goal_truncated = false;
                    state.run_state =
                        RunState::Paused(SwitchoverPauseReason::CapsuleBudgetExceeded {
                            required_tokens: capsule_required_tokens,
                            available_budget: target_input_budget,
                            goal_truncated: false,
                        });
                    return (state, effects);
                }
                // Validate full target slot eligibility BEFORE checking/mutating anything else.
                if let Err(skip_reason) = state.chain.check_slot_eligible(
                    target_slot_index,
                    &state.attempted_slots,
                    &state.exhausted_pools,
                    &state.requirements,
                    now,
                ) {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                        per_slot_reasons: vec![(target_slot_index, skip_reason)],
                    });
                    return (state, effects);
                }
                if state.action_ledger.has_blocking_unknown_write() {
                    state.pending_reconcile_intent =
                        Some(PendingReconcileIntent::TargetedSlot(target_slot_index));
                    state.run_state = RunState::Reconciling;
                    effects.push(DomainEffect::RequestReadOnlyReconcile);
                    return (state, effects);
                }
                let Some(next_epoch) = state.epoch.next() else {
                    return (state, effects);
                };
                let prev_epoch = state.epoch;
                stage_drain_to_slot(
                    &mut state,
                    prev_epoch,
                    next_epoch,
                    target_slot_index,
                    &mut effects,
                );
            }

            DecisionInput::DriverFailed {
                epoch,
                signal,
                has_emitted_output,
            } => {
                // P0-2: DriverFailed ONLY valid in Opening | Running (and matching epoch).
                if epoch != state.epoch {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
                    return (state, effects);
                }
                if !matches!(state.run_state, RunState::Opening | RunState::Running) {
                    return (state, effects);
                }

                let mut effective_signal = signal;
                if state.action_ledger.has_blocking_unknown_write() {
                    effective_signal.has_unknown_write_in_flight = true;
                }
                let classification = classify_failure(&effective_signal);

                // Fail-closed pause cases (E02, E04, E06, E07, E08, E10, A03, P01).
                if !classification.auto_switch {
                    let pause = match (classification.kind, classification.gate) {
                        (FailureKind::QuotaExhausted, FailureGate::BudgetBlocked) => {
                            SwitchoverPauseReason::BudgetBlocked
                        }
                        (FailureKind::AuthRequired, _) => SwitchoverPauseReason::AuthRequired,
                        (FailureKind::InvalidCredential, _) => {
                            SwitchoverPauseReason::InvalidCredential
                        }
                        (FailureKind::Denied, _) => SwitchoverPauseReason::Denied,
                        (FailureKind::PolicyHardRefusal, _) => {
                            SwitchoverPauseReason::PolicyHardRefusal
                        }
                        (FailureKind::PermissionDeniedByUser, _) => {
                            SwitchoverPauseReason::PermissionDeniedByUser
                        }
                        (FailureKind::UnknownSideEffectInFlight, _) => {
                            // P1-4: Preserve pending continuation intent so ReconciledSafe can advance cleanly.
                            state.pending_reconcile_intent =
                                Some(PendingReconcileIntent::AutoNextEligible);
                            state.run_state = RunState::Reconciling;
                            effects.push(DomainEffect::RequestReadOnlyReconcile);
                            return (state, effects);
                        }
                        (FailureKind::Unverified, _) => SwitchoverPauseReason::UnverifiedSignal,
                        (FailureKind::UserCancelled, _) => {
                            state.switched_mode_pending = false;
                            state.run_state = RunState::Finished(SwitchoverOutcome::Cancelled);
                            state.terminal_count += 1;
                            effects.push(DomainEffect::TurnTerminated {
                                outcome: SwitchoverOutcome::Cancelled,
                            });
                            return (state, effects);
                        }
                        _ => SwitchoverPauseReason::AmbiguousProbeOnly,
                    };
                    state.run_state = RunState::Paused(pause);
                    return (state, effects);
                }

                // P1-4: Evaluate same-slot bounded transport retry BEFORE cross-slot SwitchoverMode check,
                // gated strictly on zero emitted visible text AND zero started actions on current attempt!
                let can_retry_same_slot = classification.allow_same_slot_retry
                    && !has_emitted_output
                    && state.emitted_visible_text.is_empty()
                    && state.actions_started_in_current_attempt == 0
                    && !state.action_ledger.has_blocking_unknown_write()
                    && state.retries_on_current_slot
                        < state.chain.policy.max_transport_retries_per_slot;

                if can_retry_same_slot {
                    let backoff_ms = state.chain.policy.compute_backoff_ms(
                        state.retries_on_current_slot,
                        effective_signal.retry_after_ms,
                        0,
                    );
                    if state.total_retry_wait_ms.saturating_add(backoff_ms)
                        <= state.chain.policy.max_total_retry_wait_ms
                    {
                        state.retries_on_current_slot += 1;
                        state.total_retry_wait_ms =
                            state.total_retry_wait_ms.saturating_add(backoff_ms);
                        let wake_at = now.saturating_add(backoff_ms);
                        state.run_state = RunState::Cooling(wake_at);
                        effects.push(DomainEffect::ScheduleRetryTimer {
                            wake_at,
                            epoch: state.epoch,
                        });
                        return (state, effects);
                    }
                }

                // P1-4: Cross-slot policy gate: ManualOnly / Disabled pause with ManualSwitchRequired.
                if state.chain.policy.mode != SwitchoverMode::Automatic {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::ManualSwitchRequired);
                    return (state, effects);
                }

                // Update health/pool tracking before scanning ALL unattempted slots (0..slots.len()).
                if let Some(active_idx) = state.active_slot_index
                    && let Some(active_slot) = state.chain.slot(active_idx).cloned()
                {
                    if classification.mark_pool_exhausted {
                        state.exhausted_pools.insert(active_slot.pool_id.clone());
                        state.chain.mark_pool_cooling_down(
                            &active_slot.pool_id,
                            None,
                            "quota_exhausted",
                        );
                    } else if classification.kind == FailureKind::AuthExpired {
                        let _ = state
                            .chain
                            .set_slot_health(active_idx, SlotHealth::AuthExpired);
                    } else if classification.kind == FailureKind::RateLimited {
                        let until = effective_signal
                            .retry_after_ms
                            .map(|ms| now.saturating_add(ms));
                        let _ = state.chain.set_slot_health(
                            active_idx,
                            SlotHealth::CoolingDown {
                                until,
                                reason: "rate_limited".to_owned(),
                            },
                        );
                    }
                    if classification.kind == FailureKind::ContextOverflow {
                        state.requirements.min_strictly_larger_window_than =
                            Some(active_slot.context_window_tokens);
                    }
                }

                // P1-4: Scan 0..slots.len() filtered by !attempted_slots (so ManualSwitch 0->2 still leaves slot 1 eligible!).
                let selection = state.chain.select_next_candidate(
                    0,
                    &state.attempted_slots,
                    &state.exhausted_pools,
                    &state.requirements,
                    now,
                );
                let Some(next_slot_idx) = selection.selected_index else {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                        per_slot_reasons: selection.skip_reasons,
                    });
                    return (state, effects);
                };

                let Some(next_epoch) = state.epoch.next() else {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                        per_slot_reasons: Vec::new(),
                    });
                    return (state, effects);
                };
                let prev_epoch = state.epoch;
                stage_drain_to_slot(
                    &mut state,
                    prev_epoch,
                    next_epoch,
                    next_slot_idx,
                    &mut effects,
                );
            }

            DecisionInput::CleanupConfirmed {
                partial_opaque_cleanup,
            } => {
                if partial_opaque_cleanup && state.execution_mode == ExecutionMode::Opaque {
                    state.action_ledger.mark_opaque_partial_cleanup();
                    state.auto_write_resume = false;
                    state.run_state = RunState::Reconciling;
                    effects.push(DomainEffect::RequestReadOnlyReconcile);
                    return (state, effects);
                }
                if state.action_ledger.has_blocking_unknown_write() {
                    state.run_state = RunState::Reconciling;
                    effects.push(DomainEffect::RequestReadOnlyReconcile);
                    return (state, effects);
                }
                if state.run_state == RunState::Draining {
                    state.cleaned_up = true;
                }
            }

            DecisionInput::ReconciledSafe => {
                state.action_ledger.clear_opaque_reconciliation();
                if state.run_state != RunState::Reconciling
                    || state.action_ledger.has_blocking_unknown_write()
                {
                    return (state, effects);
                }

                // P1-4: Resolve pending continuation intent cleanly so Draining is NEVER stranded with pending_target_slot == None.
                if state.pending_target_slot.is_some() {
                    state.cleaned_up = true;
                    state.run_state = RunState::Draining;
                    return (state, effects);
                }

                let intent = state
                    .pending_reconcile_intent
                    .take()
                    .unwrap_or(PendingReconcileIntent::AutoNextEligible);
                let next_slot = match intent {
                    PendingReconcileIntent::TargetedSlot(idx) => {
                        match state.chain.check_slot_eligible(
                            idx,
                            &state.attempted_slots,
                            &state.exhausted_pools,
                            &state.requirements,
                            now,
                        ) {
                            Ok(()) => Ok(idx),
                            Err(reason) => Err(vec![(idx, reason)]),
                        }
                    }
                    PendingReconcileIntent::AutoNextEligible => {
                        let sel = state.chain.select_next_candidate(
                            0,
                            &state.attempted_slots,
                            &state.exhausted_pools,
                            &state.requirements,
                            now,
                        );
                        sel.selected_index.ok_or(sel.skip_reasons)
                    }
                };

                match next_slot {
                    Ok(slot_idx) => {
                        if let Some(next_epoch) = state.epoch.next() {
                            let prev_epoch = state.epoch;
                            stage_drain_to_slot(
                                &mut state,
                                prev_epoch,
                                next_epoch,
                                slot_idx,
                                &mut effects,
                            );
                            state.cleaned_up = true;
                        } else {
                            state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                                per_slot_reasons: Vec::new(),
                            });
                        }
                    }
                    Err(reasons) => {
                        state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                            per_slot_reasons: reasons,
                        });
                    }
                }
            }

            DecisionInput::Activate => {
                if state.run_state != RunState::Draining
                    || !state.cleaned_up
                    || state.action_ledger.has_blocking_unknown_write()
                {
                    return (state, effects);
                }
                if let Some((outbox_key, slot_idx, target_epoch)) =
                    state.pending_outbox_start.take()
                {
                    if target_epoch == state.epoch
                        && state.consumed_outbox_keys.insert(outbox_key.clone())
                    {
                        activate_slot(&mut state, slot_idx, outbox_key, &mut effects);
                    }
                } else if let Some(slot_idx) = state.pending_target_slot.take() {
                    let outbox_key = state.make_outbox_key(state.epoch, slot_idx);
                    if state.consumed_outbox_keys.insert(outbox_key.clone()) {
                        activate_slot(&mut state, slot_idx, outbox_key, &mut effects);
                    }
                }
            }

            DecisionInput::OutboxRedelivery { epoch, outbox_key } => {
                if epoch != state.epoch
                    || state.run_state != RunState::Draining
                    || !state.cleaned_up
                    || state.action_ledger.has_blocking_unknown_write()
                {
                    return (state, effects);
                }
                // F03: Idempotent outbox consumption guarantees at most 1 StartAttempt per outbox key.
                if !state.consumed_outbox_keys.insert(outbox_key.clone()) {
                    return (state, effects);
                }
                if let Some(slot_idx) = state.pending_target_slot.take() {
                    state.pending_outbox_start = None;
                    activate_slot(&mut state, slot_idx, outbox_key, &mut effects);
                }
            }

            DecisionInput::Tick => {
                if let RunState::Cooling(deadline) = state.run_state
                    && now >= deadline
                    && let Some(slot_idx) = state.active_slot_index
                    && let Some(slot) = state.chain.slot(slot_idx)
                {
                    state.total_transport_requests += 1;
                    let outbox_key = format!(
                        "{}:retry:{}:{}",
                        state.make_outbox_key(state.epoch, slot_idx),
                        state.retries_on_current_slot,
                        state.total_transport_requests
                    );
                    state.switched_mode_pending = false;
                    state.run_state = RunState::Opening;
                    effects.push(DomainEffect::StartAttempt {
                        outbox_key,
                        slot_index: slot_idx,
                        backend_id: slot.backend_id,
                        epoch: state.epoch,
                        transport_request_num: state.total_transport_requests,
                    });
                }
            }

            DecisionInput::LateUsage { .. }
            | DecisionInput::EffectReceiptArrived { .. }
            | DecisionInput::ReplayText { .. }
            | DecisionInput::ReplayToolIntent { .. }
            | DecisionInput::Cancel => {}
        }

        (state, effects)
    }
}

const fn is_switch_allowed_state(run_state: &RunState) -> bool {
    matches!(
        run_state,
        RunState::Opening | RunState::Running | RunState::Cooling(_) | RunState::Paused(_)
    )
}

fn stage_drain_to_slot(
    state: &mut SwitchoverState,
    prev_epoch: ExecutionEpoch,
    next_epoch: ExecutionEpoch,
    slot_idx: usize,
    effects: &mut Vec<DomainEffect>,
) {
    state.epoch = next_epoch;
    state.old_cancelled = true;
    state.pending_target_slot = Some(slot_idx);
    state.cleaned_up = false;
    state.run_state = RunState::Draining;
    let outbox_key = state.make_outbox_key(next_epoch, slot_idx);
    if let Some(slot) = state.chain.slot(slot_idx) {
        state.start_intents_persisted += 1;
        state.pending_outbox_start = Some((outbox_key.clone(), slot_idx, next_epoch));
        effects.push(DomainEffect::CancelAttempt { epoch: prev_epoch });
        effects.push(DomainEffect::PersistStartIntent {
            outbox_key,
            slot_index: slot_idx,
            backend_id: slot.backend_id,
            epoch: next_epoch,
        });
    }
}

fn start_slot(state: &mut SwitchoverState, slot_idx: usize, effects: &mut Vec<DomainEffect>) {
    let outbox_key = state.make_outbox_key(state.epoch, slot_idx);
    if !state.consumed_outbox_keys.insert(outbox_key.clone()) {
        return;
    }
    state.start_intents_persisted += 1;
    activate_slot(state, slot_idx, outbox_key, effects);
}

fn activate_slot(
    state: &mut SwitchoverState,
    slot_idx: usize,
    outbox_key: String,
    effects: &mut Vec<DomainEffect>,
) {
    if state.attempted_slots.contains(&slot_idx) {
        state.wraps += 1;
        state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
            per_slot_reasons: vec![(slot_idx, SlotSkipReason::AlreadyAttempted)],
        });
        return;
    }
    let Some(slot) = state.chain.slot(slot_idx) else {
        return;
    };
    state.switched_mode_pending =
        state.active_slot_index.is_some_and(|old| old != slot_idx) && state.epoch.get() > 0;
    state.active_slot_index = Some(slot_idx);
    state.pending_target_slot = None;
    state.attempted_slots.insert(slot_idx);
    state.retries_on_current_slot = 0;
    state.total_retry_wait_ms = 0;
    state.actions_started_in_current_attempt = 0;
    state.total_transport_requests += 1;
    state.starts_emitted += 1;
    // P1-4: Enter Opening so DecisionInput::Opened genuinely transitions Opening -> Running.
    state.run_state = RunState::Opening;
    effects.push(DomainEffect::StartAttempt {
        outbox_key,
        slot_index: slot_idx,
        backend_id: slot.backend_id,
        epoch: state.epoch,
        transport_request_num: state.total_transport_requests,
    });
}

/// Multi-Bot lane coordinator isolating each Bot's [`SwitchoverState`] within a group (`F06`, `P04`, `P06`).
///
/// Switching or fencing Bot A NEVER modifies Bot B's epoch, run state, or visible stream.
#[derive(Clone, Debug, Default)]
pub struct GroupTurnCoordinator {
    lanes: BTreeMap<BotId, SwitchoverState>,
    usage_ledger: UsageLedger,
    visible_stream_log: Vec<(BotId, ExecutionEpoch, String)>,
}

impl GroupTurnCoordinator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_lane(&mut self, state: SwitchoverState) {
        self.lanes.insert(state.bot_id, state);
    }

    #[must_use]
    pub fn lane(&self, bot_id: BotId) -> Option<&SwitchoverState> {
        self.lanes.get(&bot_id)
    }

    #[must_use]
    pub const fn usage_ledger(&self) -> &UsageLedger {
        &self.usage_ledger
    }

    #[must_use]
    pub fn visible_stream_log(&self) -> &[(BotId, ExecutionEpoch, String)] {
        &self.visible_stream_log
    }

    /// Concatenated visible output emitted across all accepted group frames.
    #[must_use]
    pub fn combined_visible_text(&self) -> String {
        let mut out = String::new();
        for (_, _, text) in &self.visible_stream_log {
            out.push_str(text);
        }
        out
    }

    /// Routes an input strictly to `bot_id`'s isolated lane and applies usage/visible effects.
    pub fn step_bot(
        &mut self,
        bot_id: BotId,
        input: DecisionInput,
        now: LogicalTime,
    ) -> Option<(Vec<DomainEffect>, Vec<UsageIngestOutcome>)> {
        let current = self.lanes.remove(&bot_id)?;
        let (next_state, effects) = SwitchoverFsm::step(current, input, now);
        let mut usage_outcomes = Vec::new();
        for effect in &effects {
            match effect {
                DomainEffect::EmitVisibleText { epoch, text } => {
                    self.visible_stream_log.push((bot_id, *epoch, text.clone()));
                }
                DomainEffect::RecordUsage { delta, .. } => {
                    usage_outcomes.push(self.usage_ledger.ingest((**delta).clone()));
                }
                _ => {}
            }
        }
        self.lanes.insert(bot_id, next_state);
        Some((effects, usage_outcomes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthVerifyContext, AuthorityPair};
    use crate::backend::CapabilityMask;
    use crate::fallback::{
        DataEgressScope, FallbackSlot, ProviderErrorCode, ProviderFamily, SignalOrigin,
        SpendLimitScope, SwitchoverPolicy,
    };
    use crate::id::{DeterministicIdGen, FallbackChainId, Revision};
    use crate::time::SeededEntropy;

    fn make_slot(id_gen: &mut DeterministicIdGen, pool: &str) -> FallbackSlot {
        FallbackSlot {
            backend_id: BackendId::generate(id_gen),
            model_id: format!("model-{pool}"),
            pool_id: PoolId::new(pool),
            effort: None,
            permission_profile: None,
            context_window_tokens: 128_000,
            allowed_data_egress: DataEgressScope::Unrestricted,
            capabilities: CapabilityMask::STREAMING,
        }
    }

    fn issue_consumed(
        bot: BotId,
    ) -> Result<ConsumedPermit<&'static str, &'static str>, Box<dyn std::error::Error>> {
        let mut ent = SeededEntropy::from_seed(99);
        let (issuer, verifier) = AuthorityPair::bootstrap(&mut ent);
        let p = issuer.issue(
            bot,
            "action",
            "dispatch",
            None,
            LogicalTime::new(0),
            LogicalTime::new(100),
        )?;
        let ctx = AuthVerifyContext {
            now: LogicalTime::new(10),
            expected_subject: bot,
            expected_scope: &"action",
            expected_fencing: None,
            min_revocation_epoch: 1,
        };
        Ok(verifier.verify_and_consume(p, &ctx)?)
    }

    #[test]
    fn v44_mode_is_bound_once_only_after_an_actual_switch() {
        use ExecutionMode::{HostMediated, Opaque};
        let mut ids = DeterministicIdGen::new(1_700_000_000_000, 44);
        for (from, to, opened) in [
            (HostMediated, Opaque, true),
            (Opaque, HostMediated, false),
            (Opaque, HostMediated, true),
            (HostMediated, Opaque, false),
        ] {
            let chain = FallbackChain::new(
                FallbackChainId::generate(&mut ids),
                Revision::initial(),
                vec![make_slot(&mut ids, "a"), make_slot(&mut ids, "b")],
                SwitchoverPolicy::default(),
            );
            let mut s = SwitchoverState::new(
                SessionId::generate(&mut ids),
                BotId::generate(&mut ids),
                TurnId::generate(&mut ids),
                ExecutionEpoch::new(0),
                chain,
                from,
            );
            let step = |s, i| SwitchoverFsm::step(s, i, LogicalTime::new(1)).0;
            s = step(s, DecisionInput::Start);
            assert!(s.bind_switched_mode(to).is_err());
            if opened {
                let epoch = s.epoch();
                s = step(
                    s,
                    DecisionInput::Opened {
                        attempt_id: AttemptId::generate(&mut ids),
                        epoch,
                    },
                );
                assert!(s.bind_switched_mode(to).is_err());
            }
            let epoch = s.epoch();
            s = step(
                s,
                DecisionInput::DriverFailed {
                    epoch,
                    signal: FailureSignal {
                        adapter_version: 1,
                        origin: SignalOrigin::ControlChannel,
                        provider: ProviderFamily::Platform,
                        correlated_to_active_request: true,
                        code: ProviderErrorCode::ServiceUnavailable503,
                        retry_after_ms: None,
                        server_forbids_retry: true,
                        has_conflicting_evidence: false,
                        has_unknown_write_in_flight: false,
                        display_locale_hint: None,
                    },
                    has_emitted_output: false,
                },
            );
            assert_eq!(s.run_state(), &RunState::Draining);
            assert!(s.bind_switched_mode(to).is_err());
            s = step(
                s,
                DecisionInput::CleanupConfirmed {
                    partial_opaque_cleanup: false,
                },
            );
            s = step(s, DecisionInput::Activate);
            assert_eq!(s.active_slot_index(), Some(1));
            let invariant = |s: &SwitchoverState| {
                (
                    s.epoch(),
                    s.attempted_slots().clone(),
                    s.exhausted_pools().clone(),
                    s.total_transport_requests(),
                    s.action_ledger().total_external_dispatches(),
                    s.old_cancelled(),
                )
            };
            let mut blocked = s.clone();
            blocked.action_ledger.mark_opaque_partial_cleanup();
            assert!(matches!(
                blocked.bind_switched_mode(to),
                Err(SwitchTxError::BlockingUnknownWrite)
            ));
            assert_eq!(blocked.execution_mode(), from);
            assert!(blocked.action_ledger().has_blocking_unknown_write());
            // A timer can reopen the same epoch, but cannot confer another route binding.
            let mut retry = s.clone();
            retry.run_state = RunState::Cooling(LogicalTime::new(1));
            retry = step(retry, DecisionInput::Tick);
            assert_eq!(retry.run_state(), &RunState::Opening);
            assert_eq!(retry.epoch(), s.epoch());
            assert!(retry.bind_switched_mode(to).is_err());
            let before = invariant(&s);
            assert!(s.bind_switched_mode(to).is_ok());
            assert_eq!(s.execution_mode(), to);
            assert_eq!(invariant(&s), before);
            assert!(s.bind_switched_mode(from).is_err());
            let epoch = s.epoch();
            s = step(
                s,
                DecisionInput::Opened {
                    attempt_id: AttemptId::generate(&mut ids),
                    epoch,
                },
            );
            assert!(s.bind_switched_mode(from).is_err());
            if to == Opaque {
                s = step(
                    s,
                    DecisionInput::CleanupConfirmed {
                        partial_opaque_cleanup: true,
                    },
                );
                assert!(s.action_ledger().requires_reconciliation());
                assert!(!s.auto_write_resume());
            }
        }
    }
    #[test]
    fn strict_runstate_preconditions_block_invalid_start_and_driver_failed_in_paused() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
        let chain = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            vec![make_slot(&mut id_gen, "p1"), make_slot(&mut id_gen, "p2")],
            SwitchoverPolicy::default(),
        );
        let state = SwitchoverState::new(
            SessionId::generate(&mut id_gen),
            BotId::generate(&mut id_gen),
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            chain,
            ExecutionMode::HostMediated,
        );

        // Start enters Opening; duplicate Start in Opening is rejected (P0-2)
        let (state, eff1) = SwitchoverFsm::step(state, DecisionInput::Start, LogicalTime::new(0));
        assert_eq!(state.run_state(), &RunState::Opening);
        assert_eq!(eff1.len(), 1);
        let (state, eff_dup) =
            SwitchoverFsm::step(state, DecisionInput::Start, LogicalTime::new(1));
        assert!(eff_dup.is_empty());
        assert_eq!(state.starts_emitted(), 1);

        // Opened transitions Opening -> Running
        let (state, _) = SwitchoverFsm::step(
            state,
            DecisionInput::Opened {
                attempt_id: AttemptId::generate(&mut id_gen),
                epoch: ExecutionEpoch::new(1),
            },
            LogicalTime::new(2),
        );
        assert_eq!(state.run_state(), &RunState::Running);

        // BudgetBlocked enters Paused(BudgetBlocked)
        let (state, _) = SwitchoverFsm::step(
            state,
            DecisionInput::DriverFailed {
                epoch: ExecutionEpoch::new(1),
                signal: FailureSignal {
                    adapter_version: 1,
                    origin: SignalOrigin::ControlChannel,
                    provider: ProviderFamily::OpenAi,
                    correlated_to_active_request: true,
                    code: ProviderErrorCode::SpendLimitExceeded {
                        scope: SpendLimitScope::Workspace,
                    },
                    retry_after_ms: None,
                    server_forbids_retry: false,
                    has_conflicting_evidence: false,
                    has_unknown_write_in_flight: false,
                    display_locale_hint: None,
                },
                has_emitted_output: false,
            },
            LogicalTime::new(3),
        );
        assert_eq!(
            state.run_state(),
            &RunState::Paused(SwitchoverPauseReason::BudgetBlocked)
        );

        // P0-2: Subsequent DriverFailed while Paused MUST be rejected (never auto-switches out of BudgetBlocked!)
        let (state_after, eff_after) = SwitchoverFsm::step(
            state,
            DecisionInput::DriverFailed {
                epoch: ExecutionEpoch::new(1),
                signal: FailureSignal {
                    adapter_version: 1,
                    origin: SignalOrigin::ControlChannel,
                    provider: ProviderFamily::OpenAi,
                    correlated_to_active_request: true,
                    code: ProviderErrorCode::CreditBalanceExhausted,
                    retry_after_ms: None,
                    server_forbids_retry: false,
                    has_conflicting_evidence: false,
                    has_unknown_write_in_flight: false,
                    display_locale_hint: None,
                },
                has_emitted_output: false,
            },
            LogicalTime::new(4),
        );
        assert!(eff_after.is_empty());
        assert_eq!(
            state_after.run_state(),
            &RunState::Paused(SwitchoverPauseReason::BudgetBlocked)
        );
        assert_eq!(state_after.epoch(), ExecutionEpoch::new(1));
    }

    #[test]
    fn manual_switch_0_to_2_leaves_slot_1_eligible_and_reconcile_advances()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 14);
        let bot = BotId::generate(&mut id_gen);
        let s0 = make_slot(&mut id_gen, "p0");
        let s1 = make_slot(&mut id_gen, "p1");
        let s1_id = s1.backend_id;
        let s2 = make_slot(&mut id_gen, "p2");
        let chain = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            vec![s0, s1, s2],
            SwitchoverPolicy::default(),
        );
        let state = SwitchoverState::running_on(
            SessionId::generate(&mut id_gen),
            bot,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            chain,
            ExecutionMode::HostMediated,
            0,
        );

        // ManualSwitch 0 -> 2
        let (state, _) = SwitchoverFsm::step(
            state,
            DecisionInput::ManualSwitch {
                target_slot_index: 2,
                expected_epoch: Some(ExecutionEpoch::new(1)),
                capsule_required_tokens: 50,
                target_input_budget: 1_000,
            },
            LogicalTime::new(10),
        );
        let (state, _) = SwitchoverFsm::step(
            state,
            DecisionInput::CleanupConfirmed {
                partial_opaque_cleanup: false,
            },
            LogicalTime::new(11),
        );
        let (state, _) = SwitchoverFsm::step(state, DecisionInput::Activate, LogicalTime::new(12));
        let (mut state, _) = SwitchoverFsm::step(
            state,
            DecisionInput::Opened {
                attempt_id: AttemptId::generate(&mut id_gen),
                epoch: ExecutionEpoch::new(2),
            },
            LogicalTime::new(13),
        );
        assert_eq!(state.active_slot_index(), Some(2));

        // Add an in-flight action so DriverFailed enters Reconciling (P1-4)
        let key = ActionKey {
            owner: ActionOwner::Bot(bot),
            workspace: WorkspaceScope::Unbound,
            logical_task: "t".to_owned(),
            action_slot: "w".to_owned(),
            ordinal: 1,
        };
        let fp = ActionFingerprint {
            tool: "write".to_owned(),
            target: "f".to_owned(),
            args_digest: crate::hash::sha256(b"x"),
        };
        let _ = state.propose_action(key.clone(), fp);
        let permit = issue_consumed(bot)?;
        state.approve_action(&key, &permit)?;
        let aid = ActionId::generate(&mut id_gen);
        state.begin_action_dispatch(&key, aid)?;

        let (state, _) = SwitchoverFsm::step(
            state,
            DecisionInput::DriverFailed {
                epoch: ExecutionEpoch::new(2),
                signal: FailureSignal {
                    adapter_version: 1,
                    origin: SignalOrigin::ControlChannel,
                    provider: ProviderFamily::OpenAi,
                    correlated_to_active_request: true,
                    code: ProviderErrorCode::CreditBalanceExhausted,
                    retry_after_ms: None,
                    server_forbids_retry: false,
                    has_conflicting_evidence: false,
                    has_unknown_write_in_flight: false,
                    display_locale_hint: None,
                },
                has_emitted_output: false,
            },
            LogicalTime::new(20),
        );
        assert_eq!(state.run_state(), &RunState::Reconciling);

        // Receipt reconciles action, ReconciledSafe selects slot 1 (0..slots.len() scan!)
        let (state, eff_rcpt) = SwitchoverFsm::step(
            state,
            DecisionInput::EffectReceiptArrived {
                epoch: ExecutionEpoch::new(2),
                key,
                receipt: EffectReceipt {
                    action_id: aid,
                    result_summary: "ok".to_owned(),
                    result_digest: crate::hash::sha256(b"ok"),
                },
            },
            LogicalTime::new(21),
        );
        assert!(matches!(
            eff_rcpt.as_slice(),
            [DomainEffect::ReconcileEffectReceipt { .. }]
        ));
        let (state, _) =
            SwitchoverFsm::step(state, DecisionInput::ReconciledSafe, LogicalTime::new(22));
        assert_eq!(state.run_state(), &RunState::Draining);
        assert_eq!(state.pending_target_slot(), Some(1));

        let (state, _) = SwitchoverFsm::step(state, DecisionInput::Activate, LogicalTime::new(23));
        assert_eq!(state.active_backend_id(), Some(s1_id));
        assert_eq!(state.run_state(), &RunState::Opening);
        Ok(())
    }

    #[test]
    fn action_ledger_requires_consumed_permit_and_blocks_duplicate_dispatch()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 2);
        let bot = BotId::generate(&mut id_gen);
        let key = ActionKey {
            owner: ActionOwner::Bot(bot),
            workspace: WorkspaceScope::Unbound,
            logical_task: "ticket".to_owned(),
            action_slot: "create".to_owned(),
            ordinal: 1,
        };
        let fp = ActionFingerprint {
            tool: "issue_create".to_owned(),
            target: "tracker".to_owned(),
            args_digest: crate::hash::sha256(b"title=fix"),
        };

        let mut ledger = ActionLedger::new();
        assert_eq!(
            ledger.propose(key.clone(), fp.clone(), bot),
            ActionProposalOutcome::Proceed
        );
        let permit = issue_consumed(bot)?;
        ledger.mark_approved(&key, &permit)?;
        let action_id = ActionId::generate(&mut id_gen);
        ledger.begin_dispatch(&key, action_id, ExecutionEpoch::new(1))?;

        assert_eq!(
            ledger.propose(key.clone(), fp.clone(), bot),
            ActionProposalOutcome::BlockedByInFlightOrUnknown
        );
        assert_eq!(ledger.total_external_dispatches(), 1);

        let receipt = EffectReceipt {
            action_id,
            result_summary: "created #101".to_owned(),
            result_digest: crate::hash::sha256(b"101"),
        };
        ledger.commit_receipt(&key, receipt.clone())?;
        assert_eq!(
            ledger.propose(key, fp, bot),
            ActionProposalOutcome::ReuseReceipt(receipt)
        );
        assert_eq!(ledger.total_external_dispatches(), 1);
        Ok(())
    }

    #[test]
    fn effect_receipt_for_unknown_key_emits_no_reconcile_effect() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 33);
        let bot = BotId::generate(&mut id_gen);
        let chain = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            vec![make_slot(&mut id_gen, "p1")],
            SwitchoverPolicy::default(),
        );
        let state = SwitchoverState::running_on(
            SessionId::generate(&mut id_gen),
            bot,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            chain,
            ExecutionMode::HostMediated,
            0,
        );
        let unknown_key = ActionKey {
            owner: ActionOwner::Bot(bot),
            workspace: WorkspaceScope::Unbound,
            logical_task: "missing".to_owned(),
            action_slot: "x".to_owned(),
            ordinal: 1,
        };
        let (_, effects) = SwitchoverFsm::step(
            state,
            DecisionInput::EffectReceiptArrived {
                epoch: ExecutionEpoch::new(1),
                key: unknown_key,
                receipt: EffectReceipt {
                    action_id: ActionId::generate(&mut id_gen),
                    result_summary: "ghost".to_owned(),
                    result_digest: crate::hash::sha256(b"ghost"),
                },
            },
            LogicalTime::new(10),
        );
        assert!(effects.is_empty());
    }
}
