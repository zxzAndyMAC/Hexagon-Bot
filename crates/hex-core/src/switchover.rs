//! Pure `SwitchoverFsm`, cross-attempt `ActionLedger`, and per-Bot `GroupTurnCoordinator`.
//!
//! Enforces Z0-ARCH Decision B, Z0-INV INV-01/02/03/06, Z0-QA P01/P04/P05/P07,
//! and Z0-AGENT F01–F11 / W01–W06:
//! - Cross-attempt stable `ActionKey` (NEVER contains `ExecutionEpoch` or provider call ID).
//! - `ActionLedger` blocks automatic switchover & automatic replay whenever any write
//!   action is `Dispatching` or `OutcomeUnknown` (kills `model.py` `forget` mutant).
//! - Single Turn per-slot max 1 attempt (`attempts <= slots.len()`, acyclic, 0 wraparound `F05`).
//! - Bounded same-slot transport retries (`1 + max_transport_retries_per_slot` per slot;
//!   for 2 slots with cap 2 => max 6 transport requests `F05`).
//! - Generation fence (`!= current_epoch`) routes by event kind BEFORE dropping (`P04+P05`):
//!   hard-drops visible text, new tool intents, new permissions, and group messages (`F01`, `F06`, `W06`),
//!   while admitting late deduplicated usage (`F06`, `P05`) and existing `EffectReceipt` reconciliation (`W06`).
//! - Permanent `Cancelled` tombstone immune to timers, outbox redelivery, manual switch, and late frames (`F02`, `P07`).
//! - `GroupTurnCoordinator` isolates per-Bot lanes so Bot A switchover causes zero disruption to Bot B (`F06`).

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::backend::ExecutionMode;
use crate::fallback::{
    CandidateRequirements, FailureGate, FailureKind, FailureSignal, FallbackChain, SlotHealth,
    SlotSkipReason, SwitchoverMode, classify_failure,
};
use crate::hash::ContentDigest;
use crate::id::{
    ActionId, AttemptId, BackendId, BotId, ExecutionEpoch, PoolId, SessionId, TurnId,
};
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
}

impl fmt::Display for ActionLedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ActionNotFound => f.write_str("action key not found in ledger"),
            Self::InvalidStateTransition(msg) => write!(f, "invalid action state transition: {msg}"),
            Self::DuplicateDispatchBlocked => {
                f.write_str("duplicate external dispatch blocked by action ledger")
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

    /// Marks a proposed action as `Approved` after policy/permit authorization.
    pub fn mark_approved(&mut self, key: &ActionKey) -> Result<(), ActionLedgerError> {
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
    ToolIntent {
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
    /// Simulated or real transaction rollback before commit (`F04`).
    SwitchTxRollback,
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
        delta: UsageDelta,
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

/// Complete state of a single Bot's Turn inside [`SwitchoverFsm`].
#[derive(Clone, Debug)]
pub struct SwitchoverState {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub epoch: ExecutionEpoch,
    pub run_state: RunState,
    pub chain: FallbackChain,
    pub execution_mode: ExecutionMode,
    pub active_slot_index: Option<usize>,
    pub pending_target_slot: Option<usize>,
    pub attempted_slots: BTreeSet<usize>,
    pub exhausted_pools: BTreeSet<PoolId>,
    pub requirements: CandidateRequirements,
    pub retries_on_current_slot: u8,
    pub total_retry_wait_ms: u64,
    pub total_transport_requests: u32,
    pub starts_emitted: u32,
    pub start_intents_persisted: u32,
    pub terminal_count: u32,
    pub wraps: u32,
    pub old_cancelled: bool,
    pub goal_truncated: bool,
    pub auto_write_resume: bool,
    pub action_ledger: ActionLedger,
    pub emitted_visible_text: String,
    pub accepted_permissions: u32,
    pub accepted_tool_intents: u32,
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
            active_slot_index: None,
            pending_target_slot: None,
            attempted_slots: BTreeSet::new(),
            exhausted_pools: BTreeSet::new(),
            requirements: CandidateRequirements::default(),
            retries_on_current_slot: 0,
            total_retry_wait_ms: 0,
            total_transport_requests: 0,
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
    /// Pure deterministic state-machine step.
    ///
    /// Critical invariant (`P04+P05` conflict resolution):
    /// Generation fencing routes by `DecisionInput` kind BEFORE dropping stale frames:
    /// - `LateUsage` and `EffectReceiptArrived` are ALWAYS admitted even for fenced epochs
    ///   or cancelled turns so billing and action reconciliation never lose facts.
    /// - `TextDelta`, `ToolIntent`, `PermissionRequest`, and `GroupMessage` with
    ///   `epoch != state.epoch` (or in non-Running/terminal states) are ALWAYS hard-dropped.
    #[must_use]
    pub fn step(
        mut state: SwitchoverState,
        input: DecisionInput,
        now: LogicalTime,
    ) -> (SwitchoverState, Vec<DomainEffect>) {
        let mut effects = Vec::new();

        // 1. Always admit late usage and late effect receipts BEFORE epoch/terminal rejection (P04+P05, F06, W06).
        match input {
            DecisionInput::LateUsage { epoch, delta } => {
                let late_fenced = epoch != state.epoch || state.is_terminal();
                effects.push(DomainEffect::RecordUsage { delta, late_fenced });
                return (state, effects);
            }
            DecisionInput::EffectReceiptArrived {
                epoch: _,
                key,
                receipt,
            } => {
                let _ = state.action_ledger.commit_receipt(&key, receipt.clone());
                effects.push(DomainEffect::ReconcileEffectReceipt { key, receipt });
                return (state, effects);
            }
            DecisionInput::Cancel => {
                if state.is_terminal() {
                    return (state, effects);
                }
                let prev_epoch = state.epoch;
                state.run_state = RunState::Finished(SwitchoverOutcome::Cancelled);
                state.terminal_count += 1;
                state.old_cancelled = true;
                state.pending_target_slot = None;
                state.pending_outbox_start = None;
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

        // 3. Active non-terminal transitions.
        match input {
            DecisionInput::Start => {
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

            DecisionInput::Opened { attempt_id: _, epoch } => {
                if epoch == state.epoch && state.run_state == RunState::Opening {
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
                    let outcome = state.action_ledger.propose(key.clone(), fingerprint, bot_id);
                    if outcome == crate::switchover::ActionProposalOutcome::Proceed {
                        state.accepted_tool_intents += 1;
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
                    state.run_state = RunState::Finished(SwitchoverOutcome::Completed);
                    state.terminal_count += 1;
                    effects.push(DomainEffect::TurnTerminated {
                        outcome: SwitchoverOutcome::Completed,
                    });
                }
            }

            DecisionInput::SwitchTxRollback => {
                // F04: Rollback leaves epoch, active slot, cancel state, and starts untouched.
            }

            DecisionInput::SwitchCas {
                expected_epoch,
                target_slot_index,
            } => {
                if expected_epoch != state.epoch {
                    return (state, effects);
                }
                if state.action_ledger.has_blocking_unknown_write() {
                    state.run_state = RunState::Reconciling;
                    effects.push(DomainEffect::RequestReadOnlyReconcile);
                    return (state, effects);
                }
                let Some(next_epoch) = state.epoch.next() else {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::UnconfiguredChain);
                    return (state, effects);
                };
                let target_idx = match target_slot_index {
                    Some(idx) if idx < state.chain.slots().len() => Some(idx),
                    Some(_) => None,
                    None => state
                        .chain
                        .select_next_candidate(
                            0,
                            &state.attempted_slots,
                            &state.exhausted_pools,
                            &state.requirements,
                            now,
                        )
                        .selected_index,
                };
                let Some(slot_idx) = target_idx else {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                        per_slot_reasons: Vec::new(),
                    });
                    return (state, effects);
                };
                let prev_epoch = state.epoch;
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

            DecisionInput::ManualSwitch {
                target_slot_index,
                expected_epoch,
                capsule_required_tokens,
                target_input_budget,
            } => {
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
                if target_slot_index >= state.chain.slots().len()
                    || state.attempted_slots.contains(&target_slot_index)
                {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                        per_slot_reasons: vec![(
                            target_slot_index,
                            SlotSkipReason::AlreadyAttempted,
                        )],
                    });
                    return (state, effects);
                }
                if state.action_ledger.has_blocking_unknown_write() {
                    state.run_state = RunState::Reconciling;
                    effects.push(DomainEffect::RequestReadOnlyReconcile);
                    return (state, effects);
                }
                let Some(next_epoch) = state.epoch.next() else {
                    return (state, effects);
                };
                let prev_epoch = state.epoch;
                state.epoch = next_epoch;
                state.old_cancelled = true;
                state.pending_target_slot = Some(target_slot_index);
                state.cleaned_up = false;
                state.run_state = RunState::Draining;
                let outbox_key = state.make_outbox_key(next_epoch, target_slot_index);
                if let Some(slot) = state.chain.slot(target_slot_index) {
                    state.start_intents_persisted += 1;
                    state.pending_outbox_start =
                        Some((outbox_key.clone(), target_slot_index, next_epoch));
                    effects.push(DomainEffect::CancelAttempt { epoch: prev_epoch });
                    effects.push(DomainEffect::PersistStartIntent {
                        outbox_key,
                        slot_index: target_slot_index,
                        backend_id: slot.backend_id,
                        epoch: next_epoch,
                    });
                }
            }

            DecisionInput::DriverFailed {
                epoch,
                signal,
                has_emitted_output,
            } => {
                if epoch != state.epoch {
                    effects.push(DomainEffect::DropStaleFrame {
                        frame_epoch: epoch,
                        current_epoch: state.epoch,
                    });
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
                            state.run_state = RunState::Reconciling;
                            effects.push(DomainEffect::RequestReadOnlyReconcile);
                            return (state, effects);
                        }
                        (FailureKind::Unverified, _) => SwitchoverPauseReason::UnverifiedSignal,
                        (FailureKind::UserCancelled, _) => {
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

                // Policy mode check: ManualOnly / Disabled never auto-switch.
                if state.chain.policy.mode != SwitchoverMode::Automatic {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::AmbiguousProbeOnly);
                    return (state, effects);
                }

                // Same-slot bounded transport retry when allowed and no output/effects yet (F05, E03, E09).
                let can_retry_same_slot = classification.allow_same_slot_retry
                    && !has_emitted_output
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

                // Update health/pool tracking before advancing to next candidate slot.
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

                // Select next unattempted eligible slot (acyclic, zero wraparound).
                let start_from = state.active_slot_index.map_or(0, |i| i + 1);
                let selection = state.chain.select_next_candidate(
                    start_from,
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

                // Fence old epoch and enter Draining before activating next candidate (F01).
                let Some(next_epoch) = state.epoch.next() else {
                    state.run_state = RunState::Paused(SwitchoverPauseReason::Exhausted {
                        per_slot_reasons: Vec::new(),
                    });
                    return (state, effects);
                };
                let prev_epoch = state.epoch;
                state.epoch = next_epoch;
                state.old_cancelled = true;
                state.pending_target_slot = Some(next_slot_idx);
                state.cleaned_up = false;
                state.run_state = RunState::Draining;
                let outbox_key = state.make_outbox_key(next_epoch, next_slot_idx);
                if let Some(slot) = state.chain.slot(next_slot_idx) {
                    state.start_intents_persisted += 1;
                    state.pending_outbox_start =
                        Some((outbox_key.clone(), next_slot_idx, next_epoch));
                    effects.push(DomainEffect::CancelAttempt { epoch: prev_epoch });
                    effects.push(DomainEffect::PersistStartIntent {
                        outbox_key,
                        slot_index: next_slot_idx,
                        backend_id: slot.backend_id,
                        epoch: next_epoch,
                    });
                }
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
                state.cleaned_up = true;
            }

            DecisionInput::ReconciledSafe => {
                state.action_ledger.clear_opaque_reconciliation();
                if !state.action_ledger.has_blocking_unknown_write()
                    && state.run_state == RunState::Reconciling
                {
                    state.cleaned_up = true;
                    state.run_state = RunState::Draining;
                }
            }

            DecisionInput::Activate => {
                if state.run_state != RunState::Draining
                    || !state.cleaned_up
                    || state.action_ledger.has_blocking_unknown_write()
                {
                    return (state, effects);
                }
                if let Some((outbox_key, slot_idx, target_epoch)) = state.pending_outbox_start.take()
                {
                    if target_epoch == state.epoch && state.consumed_outbox_keys.insert(outbox_key.clone()) {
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
                    state.run_state = RunState::Running;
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
            | DecisionInput::Cancel => {}
        }

        (state, effects)
    }
}

fn start_slot(
    state: &mut SwitchoverState,
    slot_idx: usize,
    effects: &mut Vec<DomainEffect>,
) {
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
    state.active_slot_index = Some(slot_idx);
    state.pending_target_slot = None;
    state.attempted_slots.insert(slot_idx);
    state.retries_on_current_slot = 0;
    state.total_retry_wait_ms = 0;
    state.total_transport_requests += 1;
    state.starts_emitted += 1;
    state.run_state = RunState::Running;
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
                    usage_outcomes.push(self.usage_ledger.ingest(delta.clone()));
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
    use crate::backend::CapabilityMask;
    use crate::fallback::{DataEgressScope, FallbackSlot, SwitchoverPolicy};
    use crate::id::{DeterministicIdGen, FallbackChainId, Revision};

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

    #[test]
    fn empty_chain_is_paused_unconfigured() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
        let chain = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            Vec::new(),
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
        let (next, effects) = SwitchoverFsm::step(state, DecisionInput::Start, LogicalTime::new(0));
        assert_eq!(
            next.run_state,
            RunState::Paused(SwitchoverPauseReason::UnconfiguredChain)
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn action_ledger_blocks_duplicate_dispatch_and_reuses_committed_receipt()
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
        ledger.mark_approved(&key)?;
        let action_id = ActionId::generate(&mut id_gen);
        ledger.begin_dispatch(&key, action_id, ExecutionEpoch::new(1))?;

        // Duplicate dispatch while Dispatching is blocked
        assert_eq!(
            ledger.propose(key.clone(), fp.clone(), bot),
            ActionProposalOutcome::BlockedByInFlightOrUnknown
        );
        assert_eq!(ledger.total_external_dispatches(), 1);

        // Receipt commits; re-proposal reuses receipt without new dispatch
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
    fn group_coordinator_isolates_bot_b_when_bot_a_switches() {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 3);
        let session = SessionId::generate(&mut id_gen);
        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);
        let chain_a = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            vec![make_slot(&mut id_gen, "p1"), make_slot(&mut id_gen, "p2")],
            SwitchoverPolicy::default(),
        );
        let chain_b = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            vec![make_slot(&mut id_gen, "p3")],
            SwitchoverPolicy::default(),
        );

        let mut coord = GroupTurnCoordinator::new();
        coord.register_lane(SwitchoverState::running_on(
            session,
            bot_a,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            chain_a,
            ExecutionMode::HostMediated,
            0,
        ));
        coord.register_lane(SwitchoverState::running_on(
            session,
            bot_b,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            chain_b,
            ExecutionMode::HostMediated,
            0,
        ));

        let _ = coord.step_bot(
            bot_a,
            DecisionInput::SwitchCas {
                expected_epoch: ExecutionEpoch::new(1),
                target_slot_index: Some(1),
            },
            LogicalTime::new(10),
        );
        let _ = coord.step_bot(
            bot_b,
            DecisionInput::TextDelta {
                epoch: ExecutionEpoch::new(1),
                text: "b".to_owned(),
            },
            LogicalTime::new(11),
        );
        let _ = coord.step_bot(
            bot_a,
            DecisionInput::TextDelta {
                epoch: ExecutionEpoch::new(1),
                text: "a".to_owned(),
            },
            LogicalTime::new(12),
        );

        assert_eq!(coord.lane(bot_a).map(|l| l.epoch.get()), Some(2));
        assert_eq!(coord.lane(bot_b).map(|l| l.epoch.get()), Some(1));
        assert_eq!(coord.combined_visible_text(), "b");
    }
}
