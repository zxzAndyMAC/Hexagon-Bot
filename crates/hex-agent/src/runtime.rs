//! One serialized lane. The host commits reducer effects before performing I/O.
//! No timer, process, permission or storage is fabricated by the reducer.
use super::*;
use hex_core::{
    ActionFingerprint, ActionId, ActionOwner, ActionProposalOutcome, BillingMode, BillingScope,
    ConsumedPermit, CounterScope, DecisionInput as Input, DomainEffect, PauseReason,
    ProviderErrorCode, RunState, SampleId, SpeedMeter, SwitchoverFsm, SwitchoverState, TimestampMs,
    UsageDelta, UsageRecordId, WorkspaceScopeId,
};
use std::collections::{HashMap, HashSet};

/// Host-assigned once per request. Account keys must be opaque and pool scoped.
pub struct Attribution {
    pub record_id: UsageRecordId,
    pub account: Option<BillingScope>,
    pub workspace: Option<WorkspaceScopeId>,
    pub domain: String,
    pub billing: BillingMode,
}

struct Request {
    fence: TurnDispatch,
    attribution: Attribution,
    host: hex_core::ExecutionHostId,
    model: String,
    dispatch_at: LogicalTime,
    speed: SpeedMeter,
    items: HashMap<String, String>,
    last_seq: u64,
    first_text: Option<LogicalTime>,
    prior_round_output: bool,
}

/// Host must atomically CAS state, event sequence and outbox, checking the full
/// binding again. Only RecordUsage and matched receipts may cross an old fence.
pub trait RuntimeHost: AgentHostPort {
    fn timestamp(&self) -> TimestampMs;
    /// Opt in only when commit maps rich native observations to the same
    /// unknown-write reconciliation barrier as ToolObserved.
    fn accepts_rich_tools(&self) -> bool {
        false
    }
    fn commit(
        &mut self,
        state: &SwitchoverState,
        effects: &[DomainEffect],
        event: Option<&Event>,
    ) -> Result<()>;
}

/// A schema-checked business slot, never just a provider call ID.
pub struct ActionIntent {
    pub key: ActionKey,
    pub fingerprint: ActionFingerprint,
    pub args: Value,
}
pub type ToolPermit = ConsumedPermit<ActionKey, ActionFingerprint>;
pub trait ToolPort: RuntimeHost {
    /// Check the shared ledger, policy and arguments, then consume a single-use
    /// AuthorityPair permit bound to this subject, key, fingerprint and fence.
    fn decide(
        &mut self,
        fence: &TurnDispatch,
        action: &ActionIntent,
    ) -> Result<(ActionId, ToolPermit)>;
    /// Recheck fence and permit binding at submission. Dispatching is already durable.
    fn execute(
        &mut self,
        fence: &TurnDispatch,
        action: ActionIntent,
        id: ActionId,
        permit: ToolPermit,
    ) -> Result<EffectReceipt>;
}

pub struct TurnRuntime {
    // A Composer lane is consumed by compose_blocking. Never commit its
    // provisional JSON to the conversation or the reducer's text history.
    pub(crate) draft: Option<Box<live::DraftBuffer>>,
    state: SwitchoverState,
    active: Option<RequestId>,
    requests: HashMap<RequestId, Request>,
    observed: HashSet<(AttemptId, String)>,
    dispatched: HashMap<ActionKey, (TurnDispatch, ActionId)>,
}
impl TurnRuntime {
    /// Fresh lane. Crash recovery requires host restoration of request and action bindings.
    pub fn new(state: SwitchoverState) -> Self {
        Self {
            draft: None,
            state,
            active: None,
            requests: HashMap::new(),
            observed: HashSet::new(),
            dispatched: HashMap::new(),
        }
    }
    pub fn state(&self) -> &SwitchoverState {
        &self.state
    }
    pub fn bind_switched_mode(&mut self, mode: Mode) -> Result<()> {
        self.state
            .bind_switched_mode(mode)
            .map_err(|_| AgentError::Denied)
    }
    pub fn billing_scope(&self, request: RequestId) -> Option<&BillingScope> {
        self.requests.get(&request)?.attribution.account.as_ref()
    }
    pub fn speed(&self, request: RequestId) -> Option<&SpeedMeter> {
        self.requests.get(&request).map(|r| &r.speed)
    }
    /// First visible text is independent of whether a provider publishes live counts.
    pub fn first_text(&self, request: RequestId) -> Option<LogicalTime> {
        self.requests.get(&request)?.first_text
    }
    /// Dispatch to first nonempty answer, even for final-only token counters.
    pub fn ttft_ms(&self, request: RequestId) -> Option<u64> {
        let r = self.requests.get(&request)?;
        Some(r.first_text?.saturating_sub(r.dispatch_at))
    }
    pub fn pause(
        &mut self,
        request: RequestId,
        reason: PauseReason,
        paused: bool,
        now: LogicalTime,
    ) -> Result<()> {
        let r = self.requests.get_mut(&request).ok_or(AgentError::Stale)?;
        if paused {
            r.speed.enter_pause(reason, now)
        } else {
            r.speed.exit_pause(reason, now)
        }
        Ok(())
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        self.active == Some(f.request)
            && self.requests.get(&f.request).is_some_and(|r| r.fence == *f)
            && self.state.epoch() == f.token.epoch
            && *self.state.run_state() == RunState::Running
    }
    fn step(&mut self, h: &mut dyn RuntimeHost, input: Input, event: Option<&Event>) -> Result<()> {
        let (next, mut effects) = SwitchoverFsm::step(self.state.clone(), input, h.now());
        if event.is_some_and(|e| e.origin == Origin::Reconcile) {
            // Core knows epochs. A retired transport retry can share the live epoch.
            for effect in &mut effects {
                if let DomainEffect::RecordUsage { late_fenced, .. } = effect {
                    *late_fenced = true;
                }
            }
        }
        if let Err(error) = h.commit(&next, &effects, event) {
            // A lost CAS must never leave the old run authorized for tools.
            self.active = None;
            return Err(error);
        }
        if next.run_state() != &RunState::Running
            && let Some(r) = self.active.and_then(|id| self.requests.get_mut(&id))
        {
            r.speed.stop(h.now());
        }
        self.state = next;
        Ok(())
    }
    /// Host control channel only. Driver evidence enters through port(), not here.
    pub fn control(&mut self, h: &mut dyn RuntimeHost, input: Input) -> Result<()> {
        match input {
            Input::Start
            | Input::Cancel
            | Input::Tick
            | Input::ManualSwitch { .. }
            | Input::SwitchCas { .. }
            | Input::ReconciledSafe
            | Input::Activate
            | Input::OutboxRedelivery { .. }
            | Input::CleanupConfirmed { .. } => self.step(h, input, None),
            _ => Err(AgentError::Denied),
        }
    }
    /// Invoke for a committed StartAttempt only. The host consumes that outbox
    /// entry in claim_start, including failed starts and transport retries.
    pub fn open(
        &mut self,
        h: &mut dyn RuntimeHost,
        driver: &dyn AgentDriver,
        spec: OpenSpec,
        attribution: Attribution,
    ) -> Result<Session> {
        let f = &spec.fence;
        let s = &self.state;
        if s.run_state() != &RunState::Opening
            || f.token != FencingToken::new(s.session_id(), s.bot_id(), s.turn_id(), s.epoch())
            || s.active_slot_index() != Some(f.slot)
            || s.active_backend_id() != Some(f.backend_id)
            || self.requests.contains_key(&f.request)
            || self.requests.values().any(|r| {
                (r.fence.attempt == f.attempt) != (r.fence.slot == f.slot)
                    || r.fence.membership_revision != f.membership_revision
            })
        {
            return Err(AgentError::Stale);
        }
        let slot = s.chain().slot(f.slot).ok_or(AgentError::Stale)?;
        if driver.mode() != s.execution_mode()
            || spec.backend.execution_mode != s.execution_mode()
            || spec.backend.id != f.backend_id
            || !spec.backend.is_dispatch_ready(h.now())
            || driver.model().is_some_and(|m| m != slot.model_id)
            || attribution.domain.is_empty()
            || attribution.account.as_ref().is_some_and(|a| {
                a.host_id != spec.backend.host_id
                    || a.pool_id != slot.pool_id
                    || a.account_key.is_empty()
                    || a.provider.is_empty()
            })
        {
            return Err(AgentError::Denied);
        }
        for key in self.dispatched.keys() {
            if let Some(hex_core::ActionState::Committed(receipt)) = s.action_ledger().state_of(key)
                && !spec.prompt.completed_tool_receipts.iter().any(|prior| {
                    prior.action_slot == key.action_slot
                        && prior.result_digest == receipt.result_digest
                })
            {
                return Err(AgentError::Conflict);
            }
        }
        let dispatch_at = h.now();
        let request = Request {
            fence: f.clone(),
            attribution,
            host: spec.backend.host_id.clone(),
            model: slot.model_id.clone(),
            dispatch_at,
            speed: SpeedMeter::new(dispatch_at),
            items: HashMap::new(),
            last_seq: 0,
            first_text: None,
            prior_round_output: false,
        };
        let epoch = f.token.epoch;
        let attempt_id = f.attempt;
        let id = f.request;
        let opened = driver.open(spec, h);
        if let Err(e) = opened {
            if matches!(e, AgentError::Unavailable | AgentError::Timeout) {
                self.step(
                    h,
                    Input::DriverFailed {
                        epoch,
                        signal: signal(Provider::Platform, ProviderErrorCode::ConnectionTimeout),
                        has_emitted_output: false,
                    },
                    None,
                )?;
            }
            return Err(e);
        }
        let mut session = opened?;
        if let Err(e) = self.step(h, Input::Opened { attempt_id, epoch }, None) {
            // The host may already have opened a process or HTTP request.
            // Cancel the exact reserved run without publishing a terminal.
            let _ = session.cancel(&mut self.port(h));
            return Err(e);
        }
        // Transport retries keep the attempt, so retain their observations too.
        self.observed.retain(|(attempt, _)| *attempt == attempt_id);
        self.requests.insert(id, request);
        self.active = Some(id);
        Ok(session)
    }
    /// Advance the active same-turn multi-tool lane to a newly minted `RequestId` so each HTTP
    /// round owns a distinct `(attempt_id, request_id, accounting_domain)` slot in `UsageLedger`.
    pub(crate) fn advance_tool_round(
        &mut self,
        current: &TurnDispatch,
        next_request: RequestId,
        now: LogicalTime,
    ) -> Result<TurnDispatch> {
        if !self.current(current) {
            return Err(AgentError::Stale);
        }
        if next_request == current.request || self.requests.contains_key(&next_request) {
            return Err(AgentError::Conflict);
        }
        let prev = self
            .requests
            .get(&current.request)
            .ok_or(AgentError::Stale)?;
        let next_fence = TurnDispatch {
            request: next_request,
            ..current.clone()
        };
        let next_attr = Attribution {
            record_id: UsageRecordId::from_uuid(next_request.as_uuid()),
            account: prev.attribution.account.clone(),
            workspace: prev.attribution.workspace,
            domain: prev.attribution.domain.clone(),
            billing: prev.attribution.billing.clone(),
        };
        let next_req = Request {
            fence: next_fence.clone(),
            attribution: next_attr,
            host: prev.host.clone(),
            model: prev.model.clone(),
            dispatch_at: now,
            speed: SpeedMeter::new(now),
            items: HashMap::new(),
            last_seq: 0,
            first_text: None,
            prior_round_output: true,
        };
        self.requests.insert(next_request, next_req);
        self.active = Some(next_request);
        Ok(next_fence)
    }

    /// Use this port for every feed/tick/cancel/eof, including retired sessions.
    pub fn port<'a>(&'a mut self, host: &'a mut dyn RuntimeHost) -> LanePort<'a> {
        LanePort { lane: self, host }
    }

    fn receive(&mut self, h: &mut dyn RuntimeHost, mut event: Event) -> Result<()> {
        let f = &event.fence;
        let epoch = f.token.epoch;
        let live = self.current(f) && h.current(f) && event.origin == Origin::Live;
        let r = self
            .requests
            .get_mut(&f.request)
            .filter(|r| r.fence == *f)
            .ok_or(AgentError::Stale)?;
        if event.seq <= r.last_seq || event.origin == Origin::Replay {
            return Ok(());
        }
        r.last_seq = event.seq;
        let now = h.now();
        let legacy = matches!(
            event.payload,
            Payload::ToolObserved(_) | Payload::ToolRichEvent(_)
        ) && !h.accepts_rich_tools();
        if legacy && let Payload::ToolRichEvent(tool) = &event.payload {
            event.payload = Payload::ToolObserved(tool.original_call.clone());
        }
        let input = match &event.payload {
            Payload::Usage {
                counts,
                basis,
                source,
            } => {
                if live
                    && let Some(total) = counts.output
                    && !r.items.is_empty()
                {
                    r.speed.record_visible_output(total, now);
                }
                let a = &r.attribution;
                let delta = UsageDelta {
                    record_id: a.record_id,
                    session_id: f.token.session_id,
                    bot_id: f.token.bot_id,
                    turn_id: f.token.turn_id,
                    attempt_id: f.attempt,
                    attempt_epoch: epoch,
                    request_id: f.request,
                    backend_id: f.backend_id,
                    sample_id: Some(SampleId::new(event.seq.to_string())),
                    host_id: r.host.clone(),
                    model_id: r.model.clone(),
                    accounting_domain: a.domain.clone(),
                    attributed_account: a.account.as_ref().map(|s| s.account_key.clone()),
                    workspace_scope_id: a.workspace,
                    origin: if live {
                        Origin::Live
                    } else {
                        Origin::Reconcile
                    },
                    measurement_source: *source,
                    basis: *basis,
                    scope: CounterScope::Request,
                    billing_mode: a.billing.clone(),
                    counts: *counts,
                    incomplete: *basis != hex_core::CounterBasis::Final,
                    observed_at: h.timestamp(),
                };
                if live && let Some(draft) = &mut self.draft {
                    let _ = draft.usage.ingest(delta.clone());
                }
                Input::LateUsage { epoch, delta }
            }
            Payload::ReceiptConfirmed(key, receipt) => {
                if h.redactor().inspect(&receipt.result_summary).is_err()
                    || self.dispatched.get(key) != Some(&(f.clone(), receipt.action_id))
                {
                    return Err(AgentError::Conflict);
                }
                Input::EffectReceiptArrived {
                    epoch,
                    key: key.clone(),
                    receipt: receipt.clone(),
                }
            }
            Payload::WriteUnknown(key) => {
                if !self
                    .dispatched
                    .get(key)
                    .is_some_and(|(bound, _)| bound == f)
                {
                    return Err(AgentError::Conflict);
                }
                self.state
                    .mark_action_unknown(key, "unconfirmed")
                    .map_err(|_| AgentError::Conflict)?;
                Input::DriverFailed {
                    epoch,
                    signal: signal(
                        Provider::Platform,
                        ProviderErrorCode::UnknownSideEffectInFlight,
                    ),
                    has_emitted_output: true,
                }
            }
            _ if !live => return Ok(()),
            Payload::ToolArgumentsDelta { .. }
            | Payload::ToolRichEvent(_)
            | Payload::ToolObserved(_)
            | Payload::Intent { .. }
                if self.draft.is_some() =>
            {
                return Err(AgentError::Denied);
            }
            Payload::ToolObserved(id) if legacy => {
                if id.len() > 128 {
                    return Err(AgentError::TooLarge);
                }
                let key = (f.attempt, id.clone());
                if self.observed.contains(&key) {
                    return Ok(());
                }
                if self.observed.len() >= 64 {
                    return Err(AgentError::TooLarge);
                }
                h.commit(&self.state, &[], Some(&event))?;
                self.observed.insert(key);
                return Ok(());
            }
            Payload::ThinkingDelta(_) | Payload::Citation(_) if self.draft.is_some() => {
                return Ok(());
            }
            Payload::Delta(k, text) | Payload::Snapshot(k, text) => {
                if self.draft.is_some() && r.items.len() >= 64 && !r.items.contains_key(k) {
                    return Err(AgentError::TooLarge);
                }
                let prev = r.items.entry(k.clone()).or_default();
                let delta = if matches!(event.payload, Payload::Snapshot(..)) {
                    text.strip_prefix(prev.as_str())
                        .ok_or(AgentError::Conflict)?
                } else {
                    text
                };
                prev.push_str(delta);
                if delta.is_empty() {
                    return Ok(());
                }
                if let Some(draft) = &mut self.draft {
                    return draft.append(delta);
                }
                r.first_text.get_or_insert(now);
                r.speed.generation_started(now);
                Input::TextDelta {
                    epoch,
                    text: delta.into(),
                }
            }
            Payload::Quota(snapshot) => {
                if r.attribution.account.as_ref() != Some(&snapshot.scope) {
                    return Err(AgentError::Denied);
                }
                // Even exact online quota is advice for the next reservation.
                // It is never a control error for an active stream.
                return h.commit(&self.state, &[], Some(&event));
            }
            Payload::Terminal(stop) => {
                let signal = match stop {
                    Stop::Completed if !self.state.action_ledger().has_blocking_unknown_write() => {
                        return self.step(h, Input::Completed { epoch }, Some(&event));
                    }
                    Stop::Cancelled => return self.step(h, Input::Cancel, Some(&event)),
                    Stop::Failed(f) => f.clone(),
                    Stop::Completed => signal(
                        Provider::Platform,
                        ProviderErrorCode::UnknownSideEffectInFlight,
                    ),
                    // EOF alone cannot distinguish an invalid protocol from
                    // a transport outage or an opaque external write.
                    Stop::Interrupted => signal(
                        Provider::Platform,
                        ProviderErrorCode::Unmapped { http_status: None },
                    ),
                    Stop::Refused => {
                        signal(Provider::Platform, ProviderErrorCode::PolicyHardRefusal)
                    }
                    Stop::TurnLimit | Stop::Truncated | Stop::Unverified => signal(
                        Provider::Platform,
                        ProviderErrorCode::Unmapped { http_status: None },
                    ),
                };
                Input::DriverFailed {
                    epoch,
                    signal,
                    has_emitted_output: r.prior_round_output || !r.items.is_empty(),
                }
            }
            // The host must validate intent schema and map to a stable slot
            // before calling execute_once. Opaque tools are observations only.
            Payload::ThinkingDelta(_)
            | Payload::ToolArgumentsDelta { .. }
            | Payload::Citation(_)
            | Payload::ContextUsed(_)
            | Payload::ToolRichEvent(_)
            | Payload::ToolObserved(_)
            | Payload::Intent { .. } => return h.commit(&self.state, &[], Some(&event)),
        };
        self.step(h, input, Some(&event))
    }

    /// A registered read-only probe confirmed a dispatch after a lost response.
    /// The key and the original request AND action ID must agree, even after cancellation.
    pub fn confirm(
        &mut self,
        h: &mut dyn RuntimeHost,
        f: &TurnDispatch,
        key: ActionKey,
        receipt: EffectReceipt,
    ) -> Result<()> {
        if h.redactor().inspect(&receipt.result_summary).is_err()
            || self.dispatched.get(&key) != Some(&(f.clone(), receipt.action_id))
        {
            return Err(AgentError::Conflict);
        }
        if let Some(hex_core::ActionState::Committed(prior)) =
            self.state.action_ledger().state_of(&key)
            && prior != &receipt
        {
            return Err(AgentError::Conflict);
        }
        self.step(
            h,
            Input::EffectReceiptArrived {
                epoch: f.token.epoch,
                key,
                receipt,
            },
            None,
        )
    }
    pub fn execute_once(
        &mut self,
        h: &mut dyn ToolPort,
        f: &TurnDispatch,
        action: ActionIntent,
    ) -> Result<EffectReceipt> {
        let key = action.key.clone();
        if self.state.execution_mode() != Mode::HostMediated
            || !action.args.is_object()
            || matches!(key.owner,ActionOwner::Bot(id) if id!=f.token.bot_id)
            || action.fingerprint.args_digest
                != hex_core::sha256(action.args.to_string().as_bytes())
        {
            return Err(AgentError::Denied);
        }
        if self.state.action_ledger().has_blocking_unknown_write() {
            return Err(AgentError::UnknownWrite);
        }
        if !self.current(f) || !h.current(f) {
            return Err(AgentError::Stale);
        }
        let epoch = f.token.epoch;
        let fingerprint = action.fingerprint.clone();
        match self
            .state
            .clone()
            .propose_action(key.clone(), fingerprint.clone())
        {
            ActionProposalOutcome::ReuseReceipt(receipt) => return Ok(receipt),
            ActionProposalOutcome::BlockedByInFlightOrUnknown => {
                return Err(AgentError::UnknownWrite);
            }
            ActionProposalOutcome::Conflict | ActionProposalOutcome::AlreadyClaimedByPeer(_) => {
                return Err(AgentError::Conflict);
            }
            ActionProposalOutcome::Proceed | ActionProposalOutcome::RequiresFreshPermit => {}
        }
        self.step(
            h,
            Input::ToolIntent {
                epoch,
                key: key.clone(),
                fingerprint: fingerprint.clone(),
            },
            None,
        )?;
        let (id, permit) = h.decide(f, &action)?;
        if !h.current(f)
            || permit.fencing() != Some(f.token)
            || permit.subject() != f.token.bot_id
            || permit.scope() != &key
            || permit.op() != &fingerprint
        {
            return Err(AgentError::Denied);
        }
        let mut next = self.state.clone();
        next.approve_action(&key, &permit)
            .map_err(|_| AgentError::Denied)?;
        next.begin_action_dispatch(&key, id)
            .map_err(|_| AgentError::Conflict)?;
        if let Err(error) = h.commit(&next, &[], None) {
            self.active = None;
            return Err(error);
        }
        self.state = next;
        self.dispatched.insert(key.clone(), (f.clone(), id));
        match h.execute(f, action, id, permit) {
            Ok(receipt)
                if receipt.action_id == id
                    && h.redactor().inspect(&receipt.result_summary).is_ok() =>
            {
                self.step(
                    h,
                    Input::EffectReceiptArrived {
                        epoch,
                        key,
                        receipt: receipt.clone(),
                    },
                    None,
                )?;
                Ok(receipt)
            }
            _ => {
                self.state
                    .mark_action_unknown(&key, "unconfirmed")
                    .map_err(|_| AgentError::Conflict)?;
                self.step(
                    h,
                    Input::DriverFailed {
                        epoch,
                        signal: signal(
                            Provider::Platform,
                            ProviderErrorCode::UnknownSideEffectInFlight,
                        ),
                        has_emitted_output: true,
                    },
                    None,
                )?;
                Err(AgentError::UnknownWrite)
            }
        }
    }
}

/// Borrowed adapter ensuring even fake frames cross the exact same reducer.
pub struct LanePort<'a> {
    lane: &'a mut TurnRuntime,
    host: &'a mut dyn RuntimeHost,
}
impl ResourcePort for LanePort<'_> {
    fn read(&mut self, f: &TurnDispatch, read: ScopedRead) -> Result<String> {
        self.host.read(f, read)
    }
}
impl AgentHostPort for LanePort<'_> {
    fn verifier(&self) -> &PlatformHandleVerifier {
        self.host.verifier()
    }
    fn redactor(&self) -> &SecretRedactor {
        self.host.redactor()
    }
    fn now(&self) -> LogicalTime {
        self.host.now()
    }
    fn claim_start(&mut self, _: &OpenSpec) -> Result<()> {
        Err(AgentError::Denied)
    }
    fn workspace(&self, r: &RunRef) -> Result<String> {
        self.host.workspace(r)
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        self.lane.current(f) && self.host.current(f)
    }
    fn send(
        &mut self,
        r: &RunRef,
        f: &TurnDispatch,
        c: Option<&SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        self.host.send(r, f, c, io)
    }
    fn emit(&mut self, e: Event) -> Result<()> {
        self.lane.receive(self.host, e)
    }
}
