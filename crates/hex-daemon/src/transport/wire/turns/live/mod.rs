pub(super) mod journal;
use super::*;
use agent::live::{
    DraftBackend, DraftKind, DraftOutcome, DraftRequest, GeneratedDraft, compose_blocking,
};
use hex_agent::{
    self as agent,
    AgentError::Denied,
    AgentHostPort,
    live::{LiveHost, Observation, Transport},
};
use hex_telemetry::{timing::Generation, usage::UsageProjector};
use std::collections::VecDeque;
use uuid::Uuid;
mod background;
use background::background_host;
pub(in crate::transport::wire) use background::generate;
#[cfg(test)]
mod cancel_tests;
mod coalesce;
#[cfg(test)]
mod design_w_tests;
mod grant;
#[path = "../guardian.rs"]
pub(in crate::transport::wire::turns) mod guardian;
mod guardian_http;
#[cfg(test)]
mod guardian_tests;
mod manual;
mod native;
mod observed;
mod port;
mod project;
pub(in crate::transport::wire) mod steer;
mod steer_mailbox;
#[cfg(test)]
mod steer_tests;
mod tool;
pub(in crate::transport::wire) mod tools;
use native::NativeDirectory;
#[path = "../../context/utility.rs"]
mod http_utility;
pub(in crate::transport::wire) mod internal_failover;
pub(in crate::transport::wire) mod utility;

#[derive(Clone)]
pub(in crate::transport::wire) struct Runtime {
    pub store: Store,
    pub changes: Changes,
    pub ledger: crate::telemetry_store::Telemetry,
    pub providers: Providers,
    pub spool: Option<std::sync::Arc<crate::spool::SpoolStore>>,
}
#[derive(Clone, Default)]
pub(in crate::transport::wire::turns) struct LiveServices {
    pub shutting_down: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub approvals: tools::LiveApprovalBroker,
    pub acp_capabilities: steer::AcpCapabilityRegistry,
    pub diagnostics: tools::diagnostics::DiagnosticsCoordinator,
}
#[derive(Clone, Default)]
struct Control {
    token: std::sync::Arc<std::sync::Mutex<TurnCancel>>,
    manual: manual::Mailbox,
    #[cfg(test)]
    staged: Option<cancel_tests::Staged>,
    partial: std::sync::Arc<std::sync::Mutex<project::SafePartialState>>,
    steer: steer::SteerMailbox,
}
impl Control {
    fn with_steer(steer: steer::SteerMailbox) -> Self {
        Self {
            steer,
            ..Self::default()
        }
    }
    fn steer(&self) -> steer::SteerMailbox {
        self.steer.clone()
    }
    fn cancel(&self) {
        // Preemption iron law: CancelTurn always drains SteerMailbox first.
        self.steer().drain_preempted();
        self.token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cancel()
    }
    fn manual_pending(&self) -> bool {
        self.manual.lock().is_ok_and(|m| m.request.is_some())
    }
    fn renew(&self) -> Result<TurnCancel> {
        let mut token = self.token.lock().map_err(|_| Error::Stopped)?;
        if token.is_cancelled() {
            return Err(Error::Stale);
        }
        *self.partial.lock().map_err(|_| Error::Stopped)? = Default::default();
        *token = TurnCancel::default();
        Ok(token.clone())
    }
}
#[derive(Clone)]
pub(in crate::transport::wire::turns) struct SteerSlot {
    pub steer: steer::SteerMailbox,
}
#[derive(Clone)]
struct CancelSlot {
    control: Control,
    session_id: SessionId,
    unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[derive(Clone, Default)]
pub(super) struct CancelTable(std::sync::Arc<std::sync::Mutex<HashMap<TurnId, Registration>>>);
struct Registration {
    slot: CancelSlot,
    preempted: bool,
}
impl CancelTable {
    fn insert(&self, id: TurnId, slot: CancelSlot) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(
                id,
                Registration {
                    slot,
                    preempted: false,
                },
            );
        }
    }
    fn remove(&self, id: &TurnId) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(id);
        }
    }
    fn preempted(&self, id: &TurnId) -> bool {
        self.0
            .lock()
            .is_ok_and(|m| m.get(id).is_some_and(|r| r.preempted))
    }
    pub(super) fn has_active(&self) -> bool {
        self.0.lock().is_ok_and(|m| !m.is_empty())
    }
    pub(super) fn is_unknown_side_effect(&self, session: &SessionId, id: &TurnId) -> bool {
        self.0.lock().is_ok_and(|map| {
            map.get(id).is_some_and(|Registration { slot, .. }| {
                slot.session_id == *session
                    && slot
                        .unknown_side_effect
                        .load(std::sync::atomic::Ordering::Acquire)
            })
        })
    }
    pub(super) fn lookup_steer_slot(&self, session: &SessionId, id: &TurnId) -> Option<SteerSlot> {
        let map = self.0.lock().ok()?;
        let slot = &map.get(id)?.slot;
        if slot.session_id != *session {
            return None;
        }
        Some(SteerSlot {
            steer: slot.control.steer(),
        })
    }
    // Keep validated output alive across the socket abort, provider drain and scheduler collect.
    pub(super) fn pin_cancel(
        &self,
        session: &SessionId,
        id: &TurnId,
    ) -> Option<impl Clone + use<>> {
        let map = self.0.lock().ok()?;
        let slot = &map.get(id)?.slot;
        (slot.session_id == *session).then(|| slot.control.partial.clone())
    }
    pub(super) fn signal_cancel(&self, session: &SessionId, id: &TurnId) {
        let control = {
            let Ok(mut map) = self.0.lock() else { return };
            let Some(Registration { slot, preempted }) = map.get_mut(id) else {
                return;
            };
            if slot.session_id != *session
                || slot
                    .unknown_side_effect
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return;
            }
            *preempted = true;
            slot.control.clone()
        };
        control.cancel();
    }
}
struct WorkerEntry {
    control: Control,
    session_id: SessionId,
    unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: WorkerHandle,
}
#[derive(Default)]
pub(super) struct Workers {
    entries: HashMap<TurnId, WorkerEntry>,
    cancels: CancelTable,
    services: LiveServices,
}
impl Drop for Workers {
    fn drop(&mut self) {
        self.services
            .shutting_down
            .store(true, std::sync::atomic::Ordering::Release);
        for entry in self.entries.values() {
            entry.control.cancel();
        }
        for (id, entry) in self.entries.drain() {
            self.cancels.remove(&id);
            let _ = entry.handle.join();
        }
    }
}
impl Workers {
    pub(super) fn new(cancels: CancelTable, services: LiveServices) -> Self {
        Self {
            entries: HashMap::new(),
            cancels,
            services,
        }
    }
    pub(super) fn interrupt(&self, id: &TurnId) {
        if let Some(entry) = self.entries.get(id) {
            entry.control.cancel();
        }
    }
    pub(super) fn collect(&mut self) {
        let cancels = &self.cancels;
        self.entries.retain(|id, entry| {
            let alive = !entry.handle.is_finished()
                || std::sync::Arc::strong_count(&entry.control.partial) > 1;
            if !alive {
                cancels.remove(id);
            }
            alive
        });
    }
    pub(super) fn cancel(&mut self, rt: &Runtime, session: &SessionId, id: &TurnId) -> Result<A> {
        // Step 1 (< 1ms, 0 DB lock): verify session & non-PausedUnknownSideEffect, then abort immediately.
        if let Some(entry) = self.entries.get(id)
            && entry.session_id == *session
            && !entry
                .unknown_side_effect
                .load(std::sync::atomic::Ordering::Acquire)
        {
            entry.control.cancel();
        }
        let controls: HashMap<_, _> = self
            .entries
            .iter()
            .filter(|(_, w)| w.session_id == *session)
            .map(|(id, w)| (id.clone(), w.control.clone()))
            .collect();
        // Step 2: authoritative DB commit preserving terminal state and UnknownSideEffect fencing.
        let session_id = session.clone();
        let turn_id = id.clone();
        let ack = rt.store.db.write_transaction(move |tx| {
            let db = &tx;
            let mut partials = Vec::new();
            let mut active = Active::get(db, &turn_id)?;
            require(
                active.online
                    && active.session_id == session_id
                    && active.summary.state != TurnState::PausedUnknownSideEffect,
            )?;
            if active.preserve_terminal(db)? {
                tx.commit()?;
                return Ok(None);
            }
            let mut siblings = Vec::new();
            if let Some(w) = CoordinatorWaveState::find(db, &session_id)?
                && w.owns(&turn_id)
            {
                CoordinatorWaveState::cancel(db, &session_id)?;
                for p in w.batch {
                    if let Some(id) = p.turn
                        && id != turn_id
                        && let Some(mut a) = Active::find(db, &id)?
                        && a.session_id == session_id
                        && a.summary.bot_id == p.bot
                        && a.summary.state != TurnState::PausedUnknownSideEffect
                        && !a.preserve_terminal(db)?
                    {
                        if let Some(control) = controls.get(&id) {
                            control.cancel();
                            partials.push((a, control.take_partial()?, &control.steer));
                        } else {
                            a.cancelled(db)?;
                        }
                        siblings.push(id);
                    }
                }
            }
            if let Some(control) = controls.get(&turn_id) {
                partials.push((active, control.take_partial()?, &control.steer));
            } else {
                active.cancelled(db)?;
            }
            project::commit_cancel(
                tx,
                &partials,
                #[cfg(test)]
                controls.get(&turn_id),
            )?;
            Ok(Some((
                siblings,
                A::TurnCancelAck {
                    session_id,
                    turn_id,
                    cleanup: ProcessCleanupStatus::Unknown,
                },
            )))
        })?;
        rt.changes.notify();
        let (siblings, ack) = ack.ok_or(Error::OutcomeUnknown)?;
        for id in siblings {
            self.cancels.signal_cancel(session, &id);
        }
        Ok(ack)
    }
    pub(super) fn start(&mut self, rt: Runtime, lane: Lane, relay: Relay) {
        let id = lane.active.turn_id.clone();
        let session_id = lane.active.session_id.clone();
        let init_cap = rt.providers.route(&lane.active.summary.backend_id).map_or(
            core::SteerCapability::Unsupported,
            |r| {
                if r.native().is_none() {
                    core::SteerCapability::ActiveToolBoundary
                } else {
                    core::SteerCapability::CancelAndRequeue
                }
            },
        );
        let is_maint = lane.draft.is_some() || lane.utility.is_some();
        let token = Control::with_steer(steer::SteerMailbox::new(init_cap, is_maint));
        if lane.draft.is_none()
            && let Ok(mut pending) = token.manual.lock()
        {
            pending.lane = Some(lane.clone());
        }
        let unknown_side_effect = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = token.clone();
        let unknown_flag = unknown_side_effect.clone();
        let worker = rt.clone();
        let initial = lane.clone();
        let cancels = self.cancels.clone();
        let services = self.services.clone();
        let done_id = id.clone();
        // Registration and cancellation are serialized on the scheduler. The
        // response cannot become visible before this token is installed.
        let slot = CancelSlot {
            control: token.clone(),
            session_id: session_id.clone(),
            unknown_side_effect: unknown_side_effect.clone(),
        };
        cancels.insert(id.clone(), slot);
        let result = spawn_worker("live-turn", move || {
            let mut host = Host::new_with_services(
                worker.clone(),
                initial,
                stop,
                unknown_flag,
                services.clone(),
            );
            let active = &host.lane.active;
            if let Some(logs) = &services.approvals.logs {
                logs.turn(
                    &active.session_id,
                    &active.turn_id,
                    Tag::Started,
                    None,
                    None,
                );
            }
            let run_result = host.execute();
            let cancelled = host.token.is_cancelled();
            if let Some(logs) = services.approvals.logs.as_ref().filter(|l| l.enabled()) {
                let phase = if cancelled {
                    Tag::Cancelled
                } else if run_result.is_err() {
                    Tag::Failed
                } else {
                    Tag::Completed
                };
                logs.turn(
                    &host.lane.active.session_id,
                    &done_id,
                    phase,
                    run_result.as_ref().err().map(worker_error_code),
                    None,
                );
            }
            let shutting_down = services
                .shutting_down
                .load(std::sync::atomic::Ordering::Acquire);
            if run_result.is_ok()
                && !is_maint
                && let Some(sender) = relay.upgrade()
                && let Ok(Some(clock)) = context::speculative::clock(
                    &worker,
                    &host.lane.active.session_id,
                    &host.lane.active.summary,
                )
            {
                let _ = sender.try_send(Job::Shadow(clock));
            }
            // Release per-turn temp directories before publishing TurnFailed or handing off.
            drop(host.cwd.take());
            drop(host.images.take());
            services.approvals.cancel_turn(&done_id);
            host.control.steer().drain_preempted();
            let orphan = {
                let mut pending = host
                    .control
                    .manual
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                pending.lane = None;
                pending.request.take()
            };
            if let Some((_, reply, _)) = orphan {
                reply.send(Err(Error::Stale));
            }
            if let Err(error) = run_result {
                let custom = host.native_failure_notice.take().or_else(|| {
                    worker_error_message(&error).map(|message| FailureNotice {
                        message,
                        cause: None,
                        protocol: match &error {
                            Error::Protocol(err) if native_shield_refusal(err) => Some(err.clone()),
                            _ => None,
                        },
                    })
                });
                let cancellation = cancelled
                    && matches!(
                        error,
                        Error::Stale | Error::Stopped | Error::Rpc(ErrorCode::UserCancelled)
                    );
                // A user cancellation can signal the socket before the scheduler writes its ack.
                if !cancellation || !cancels.preempted(&done_id) || custom.is_some() {
                    worker.fail_with_message(
                        host.lane,
                        worker_error_code(&error),
                        custom,
                        shutting_down && cancellation,
                        host.unknown_side_effect
                            .load(std::sync::atomic::Ordering::Acquire),
                    )
                }
            } else if let Some(next) = host.lane.next.take() {
                if next.check_relay(&worker.store).is_ok()
                    && let Some(sender) = relay.upgrade()
                {
                    if let Err(
                        mpsc::TrySendError::Full(Job::Relay(lane))
                        | mpsc::TrySendError::Disconnected(Job::Relay(lane)),
                    ) = sender.try_send(Job::Relay(next))
                    {
                        worker.fail(*lane, ErrorCode::BackendUnavailable);
                    }
                } else {
                    worker.fail(*next, ErrorCode::BackendUnavailable);
                }
            }
            cancels.remove(&done_id);
            if let Some(tx) = relay.upgrade() {
                let _ = tx.try_send(Job::DrainOutbox);
            }
        });
        match result {
            Ok(handle) => {
                self.entries.insert(
                    id,
                    WorkerEntry {
                        control: token,
                        session_id,
                        unknown_side_effect,
                        handle,
                    },
                );
            }
            Err(_) => {
                self.cancels.remove(&id);
                rt.fail(lane, ErrorCode::BackendUnavailable);
            }
        }
    }
}
#[derive(Default)]
pub(super) struct FailureNotice {
    pub(super) protocol: Option<Box<ProtocolError>>,
    pub(super) message: String,
    pub(super) cause: Option<agent::live::AcpDiagnostic>,
}

impl Runtime {
    pub(super) fn fail(&self, lane: Lane, code: ErrorCode) {
        self.fail_with_message(lane, code, None, false, false);
    }
    fn fail_with_message(
        &self,
        mut lane: Lane,
        code: ErrorCode,
        custom_message: Option<FailureNotice>,
        interrupted: bool,
        unresolved: bool,
    ) {
        let _ = self.store.db.write(move |db| {
            let saved = Active::get(db, &lane.active.turn_id)?;
            require(saved.summary.state != TurnState::PausedUnknownSideEffect)?;
            // The revoker owns the cancellation terminal once Closing wins.
            admission::open(db, &admission::owner_key(&saved.turn_id, false))?;
            let session = SessionSummary::get(db, &saved.session_id)?;
            if let Some(id) = session.workspace.scope_id() {
                admission::check_bind(db, id)?;
            }
            lane.active = saved;
            // A previous pending grant can block admission without this turn running.
            if unresolved && code == ErrorCode::UnknownSideEffectInFlight {
                return persist_unknown_side_effect_review(
                    db,
                    &lane.active.turn_id,
                    "Unverified effect — read-only reconciliation required",
                );
            }
            if interrupted && !lane.halted && custom_message.is_none() {
                return lane.active.interrupted_by_restart(db);
            }
            if lane.active.preserve_terminal(db)? {
                return Ok(());
            }
            lane.failed_with_message(
                db,
                if lane.halted {
                    ErrorCode::QuotaExhausted
                } else {
                    code
                },
                custom_message,
            )
        });
        self.changes.notify();
    }
}
struct Host {
    rt: Runtime,
    services: LiveServices,
    lane: Lane,
    control: Control,
    token: TurnCancel,
    unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    coalescer: coalesce::DeltaCoalescer,
    cache_meta: Option<context::cache::CacheMeta>,
    native_prompt: Option<core::PromptCompileInput>,
    extras: p2::code_intel::Extras,
    has_exact_usage: bool,
    queue: VecDeque<agent::Outbound>,
    bound: Option<agent::TurnDispatch>,
    run: core::UuidV7,
    request_id: core::RequestId,
    dispatched: bool,
    native_spawn_attempted: bool,
    lease: Option<admission::Lease>,
    through: SafeU64,
    verifier: core::PlatformHandleVerifier,
    issuer: core::PlatformHandleIssuer,
    redactor: core::SecretRedactor,
    secret: zeroize::Zeroizing<Vec<u8>>,
    last_guard_error: std::cell::Cell<Option<ErrorCode>>,
    redaction_blocked: std::cell::Cell<bool>,
    pending_text: zeroize::Zeroizing<String>,
    frame_starts: Vec<usize>,
    output: String,
    reasoning: String,
    meter: Generation,
    projector: UsageProjector,
    cwd: Option<NativeDirectory>,
    work_root: Option<w3_work::files::Root>,
    mcp_lazy: bool,
    emitted_tool_receipts: std::sync::Arc<std::sync::Mutex<Vec<ToolReceiptSummary>>>,
    shadow: tools::patch_tool::TurnShadowTracker,
    shadow_boundary: Option<SharedBoundary>,
    native_failure_notice: Option<FailureNotice>,
    round_index: u32,
    direct_call_ids: std::collections::HashSet<String>,
    projected_calls: std::collections::HashMap<String, String>,
    images: Option<port::StagedImages>,
    counts: core::TokenCounts,
    completed: bool,
    price: Option<hex_telemetry::ModelPriceEntry>,
    actual: Option<u64>,
    imported: Option<core::HandoffCapsule>,
}
#[cfg(test)]
thread_local! {
    static ON_QUEUE: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

type WorktreeKey = (u64, u64);
type Wake = std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

struct QueueWaiter {
    ticket: u64,
    wake: Wake,
}

#[derive(Default)]
struct QueueSlot {
    holder: Option<u64>,
    waiters: VecDeque<QueueWaiter>,
}

#[derive(Default)]
struct RegistryState {
    next_ticket: u64,
    slots: HashMap<WorktreeKey, QueueSlot>,
}

#[derive(Default)]
struct WorktreeWriteRegistry {
    state: std::sync::Mutex<RegistryState>,
}

struct WaiterCleanupGuard<'a> {
    registry: &'a WorktreeWriteRegistry,
    key: WorktreeKey,
    ticket: u64,
    armed: bool,
}

impl Drop for WaiterCleanupGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.registry.remove_waiter(self.key, self.ticket);
        }
    }
}

impl WorktreeWriteRegistry {
    fn global() -> &'static Self {
        static REG: std::sync::OnceLock<WorktreeWriteRegistry> = std::sync::OnceLock::new();
        REG.get_or_init(Self::default)
    }

    fn acquire(&self, key: WorktreeKey, cancel: &TurnCancel) -> Result<WorktreeWriteGuard> {
        let mut state = self.state.lock().map_err(|_| Error::Stopped)?;
        if cancel.is_cancelled() {
            return Err(Error::Stale);
        }
        let ticket = state.next_ticket;
        state.next_ticket = ticket.checked_add(1).ok_or(Error::Stopped)?;
        let slot = state.slots.entry(key).or_default();
        if slot.holder.is_none() && slot.waiters.is_empty() {
            slot.holder = Some(ticket);
            return Ok(WorktreeWriteGuard { key, ticket });
        }
        let wake = Wake::default();
        slot.waiters.push_back(QueueWaiter {
            ticket,
            wake: wake.clone(),
        });
        drop(state);
        let mut cleanup = WaiterCleanupGuard {
            registry: self,
            key,
            ticket,
            armed: true,
        };
        #[cfg(test)]
        if let Some(f) = ON_QUEUE.take() {
            f();
        }

        let mut ready = wake.0.lock().map_err(|_| Error::Stopped)?;
        while !*ready {
            if cancel.is_cancelled() {
                return Err(Error::Stale);
            }
            (ready, _) = wake
                .1
                .wait_timeout(ready, Duration::from_millis(25))
                .map_err(|_| Error::Stopped)?;
        }
        drop(ready);
        let mut state = self.state.lock().map_err(|_| Error::Stopped)?;
        if cancel.is_cancelled() {
            return Err(Error::Stale);
        }
        let slot = state.slots.get_mut(&key).ok_or(Error::Stopped)?;
        if slot.holder.is_some() || slot.waiters.front().map(|w| w.ticket) != Some(ticket) {
            return Err(Error::Stopped);
        }
        slot.waiters.pop_front();
        slot.holder = Some(ticket);
        cleanup.armed = false;
        Ok(WorktreeWriteGuard { key, ticket })
    }

    fn remove_waiter(&self, key: WorktreeKey, ticket: u64) {
        self.depart(key, |slot| slot.waiters.retain(|w| w.ticket != ticket));
    }

    fn release(&self, key: WorktreeKey, ticket: u64) {
        self.depart(key, |slot| {
            if slot.holder == Some(ticket) {
                slot.holder = None;
            }
        });
    }

    fn depart(&self, key: WorktreeKey, remove: impl FnOnce(&mut QueueSlot)) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(slot) = state.slots.get_mut(&key) else {
            return;
        };
        remove(slot);
        if slot.holder.is_some() {
            return;
        }
        let Some(next) = slot.waiters.front() else {
            state.slots.remove(&key);
            return;
        };
        // The head stays queued while state is unlocked, so newcomers cannot barge.
        let wake = next.wake.clone();
        drop(state);
        *wake
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        wake.1.notify_one();
    }
}

struct WorktreeWriteGuard {
    key: WorktreeKey,
    ticket: u64,
}

impl WorktreeWriteGuard {
    fn verify(&self, root: &std::path::Path, identity: &str) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let current = root.symlink_metadata()?;
        if !current.is_dir()
            || self.key != (current.dev(), current.ino())
            || workspace::directory_fingerprint(root, &current)? != identity
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn inv_v414_sec2_writer_queue_cancel_releases_slot() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let root = tempfile::tempdir()?;
    let meta = root.path().metadata()?;
    let key = (meta.dev(), meta.ino());
    let registry = WorktreeWriteRegistry::global();
    let first = registry.acquire(key, &TurnCancel::default())?;
    let ready = std::sync::Barrier::new(4);
    let cancelled = TurnCancel::default();
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = Vec::new();
        for token in [
            cancelled.clone(),
            TurnCancel::default(),
            TurnCancel::default(),
        ] {
            let ready = &ready;
            jobs.push(scope.spawn(move || {
                ready.wait();
                registry.acquire(key, &token).map(drop)
            }));
        }
        ready.wait();
        cancelled.cancel();
        assert!(jobs.remove(0).join().is_ok_and(|v| v.is_err()));
        assert!(jobs.iter().all(|j| !j.is_finished()));
        drop(first);
        for job in jobs {
            job.join().map_err(|_| Error::Stopped)??;
        }
        Ok(())
    })?;
    drop(registry.acquire(key, &TurnCancel::default())?);
    Ok(())
}

#[cfg(test)]
#[test]
fn writer_rechecks_identity_after_acquisition_and_observes_cancel() -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("root");
    std::fs::create_dir(&root)?;
    let root = root.canonicalize()?;
    let initial = root.symlink_metadata()?;
    let key = (initial.dev(), initial.ino());
    let identity = workspace::fingerprint(&root)?;
    let cancel = TurnCancel::default();
    let registry = WorktreeWriteRegistry::global();
    let guard = registry.acquire(key, &cancel)?;
    guard.verify(&root, &identity)?;
    std::fs::rename(&root, tmp.path().join("prior"))?;
    std::fs::create_dir(&root)?;
    drop(guard);
    let guard = registry.acquire(key, &cancel)?;
    assert!(guard.verify(&root, &identity).is_err());
    cancel.cancel();
    assert!(registry.acquire(key, &cancel).is_err());
    Ok(())
}

impl Drop for WorktreeWriteGuard {
    fn drop(&mut self) {
        WorktreeWriteRegistry::global().release(self.key, self.ticket);
    }
}

static SHADOW_PRE_CAPTURES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static SHADOW_POST_CAPTURES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static SHADOW_INTERRUPTED_RECORDS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

const KIND_TURN_SHADOW_INTERRUPTED: &str = "TurnShadowInterrupted";
const KIND_TURN_SHADOW_RECONCILED: &str = "TurnShadowReconciled";
const KIND_TURN_SHADOW_RECONCILE_CONFLICT: &str = "TurnShadowReconcileConflict";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum ShadowTurnState {
    Pending,
    Interrupted,
    Reconciled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct InterruptedShadowRecord {
    state: ShadowTurnState,
    session_id: SessionId,
    turn_id: TurnId,
    workspace_scope_id: Option<WorkspaceScopeId>,
    root_identity: String,
    workspace_dir: String,
    generation: Option<String>,
    pre_checkpoint_ref: String,
    pre_tree_sha: String,
    #[serde(default)]
    opaque_exec_occurred: bool,
    attributed_post_digests: Option<std::collections::BTreeMap<String, Option<String>>>,
    reason: Option<String>,
    started_at_ms: SafeU64,
    interrupted_at_ms: Option<SafeU64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ReconciledShadowRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    state: Option<ShadowTurnState>,
    session_id: SessionId,
    turn_id: TurnId,
    workspace_scope_id: Option<WorkspaceScopeId>,
    root_identity: String,
    generation: Option<String>,
    pre_checkpoint_ref: String,
    pre_tree_sha: String,
    reverted_files: Vec<String>,
    reconciled_at_ms: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decision: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ReconcileConflictRecord {
    session_id: SessionId,
    turn_id: TurnId,
    stored_root_identity: String,
    observed_root_identity: Option<String>,
    stored_generation: Option<String>,
    observed_generation: Option<String>,
    pre_checkpoint_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preserved_path: Option<String>,
    detail: String,
    recorded_at_ms: SafeU64,
}

/// Returns monotonic `(pre_captures, post_captures, interrupted_records)` counters
/// across all unified turn-boundary Shadow Checkpoints (`INV-ADE-21, 22`).
pub fn shadow_checkpoint_counters() -> (usize, usize, usize) {
    (
        SHADOW_PRE_CAPTURES.load(std::sync::atomic::Ordering::Acquire),
        SHADOW_POST_CAPTURES.load(std::sync::atomic::Ordering::Acquire),
        SHADOW_INTERRUPTED_RECORDS.load(std::sync::atomic::Ordering::Acquire),
    )
}

/// Marks the active turn's `Pending` shadow record as having executed an opaque command
/// (`run_shell`, `hex_proc_start`, or native CLI) and clears `attributed_post_digests = None`
/// STRICTLY BEFORE spawning the process so reopen stays fail-closed (`INV-ADE-22`).
pub(super) fn mark_turn_shadow_opaque_exec(store: &Store, turn_id: &TurnId) -> Result<()> {
    use rusqlite::OptionalExtension;
    let key = turn_id.as_str().to_owned();
    store.db.write(move |db| {
        let existing: Option<String> = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = existing else {
            return Ok(());
        };
        let mut rec: InterruptedShadowRecord = decode(raw)?;
        if rec.state != ShadowTurnState::Pending {
            return Ok(());
        }
        rec.opaque_exec_occurred = true;
        rec.attributed_post_digests = None;
        let updated = json(&rec)?;
        let updated_rows = db.execute(
            "UPDATE wire_records SET body=?1 WHERE kind=?2 AND id=?3",
            rusqlite::params![updated, KIND_TURN_SHADOW_INTERRUPTED, key],
        )?;
        if updated_rows != 1 {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    })
}

/// Durably merges cryptographically attributed post-write file states (`Some(sha256)` for
/// created/modified files, `None` for deletions) into the active turn's `Pending` shadow
/// record immediately upon managed-write commit (`INV-ADE-22`). No-op if the turn is tainted
/// by an opaque shell/process/CLI execution (`opaque_exec_occurred == true`).
pub(super) fn record_turn_shadow_managed_writes(
    store: &Store,
    turn_id: &TurnId,
    writes: &[(String, Option<String>)],
) -> Result<()> {
    use rusqlite::OptionalExtension;
    if writes.is_empty() {
        return Ok(());
    }
    let key = turn_id.as_str().to_owned();
    let entries = writes.to_vec();
    store.db.write(move |db| {
        let existing: Option<String> = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = existing else {
            return Ok(());
        };
        let mut rec: InterruptedShadowRecord = decode(raw)?;
        if rec.state != ShadowTurnState::Pending || rec.opaque_exec_occurred {
            return Ok(());
        }
        let map = rec
            .attributed_post_digests
            .get_or_insert_with(Default::default);
        for (rel, digest) in entries {
            map.insert(rel, digest);
        }
        let updated = json(&rec)?;
        let updated_rows = db.execute(
            "UPDATE wire_records SET body=?1 WHERE kind=?2 AND id=?3",
            rusqlite::params![updated, KIND_TURN_SHADOW_INTERRUPTED, key],
        )?;
        if updated_rows != 1 {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    })
}

fn run_hardened_git_readonly(git_dir: &std::path::Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = std::process::Command::new("/usr/bin/git")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_DIR", git_dir)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.symlinks=false",
            "-c",
            "core.quotepath=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "credential.helper=",
        ])
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(Error::Invalid);
    }
    Ok(out.stdout)
}

fn read_pre_tree_blobs(
    git_dir: &std::path::Path,
    pre_tree_sha: &str,
) -> Result<std::collections::BTreeMap<String, (u32, String)>> {
    let raw = run_hardened_git_readonly(git_dir, &["ls-tree", "-r", "-z", pre_tree_sha])?;
    let mut map = std::collections::BTreeMap::new();
    for entry in raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let text = std::str::from_utf8(entry).map_err(|_| Error::Invalid)?;
        let (meta, rel) = text.split_once('\t').ok_or(Error::Invalid)?;
        let mut parts = meta.split_whitespace();
        let mode_str = parts.next().ok_or(Error::Invalid)?;
        let kind = parts.next().ok_or(Error::Invalid)?;
        let oid = parts.next().ok_or(Error::Invalid)?;
        if kind == "blob" {
            let mode = if mode_str == "100755" { 0o755 } else { 0o644 };
            map.insert(rel.to_owned(), (mode, oid.to_owned()));
        }
    }
    Ok(map)
}

fn load_reconcile_shield(root: &std::path::Path) -> Result<core::PrivacyShield> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let hexignore = root.join(".hexignore");
    match std::fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(&hexignore)
    {
        Ok(f) => {
            if !f.metadata()?.is_file() {
                return Err(Error::Denied);
            }
            let mut buf = Vec::new();
            f.take((core::MAX_HEXIGNORE_BYTES as u64).saturating_add(1))
                .read_to_end(&mut buf)?;
            if buf.len() > core::MAX_HEXIGNORE_BYTES {
                return Err(Error::Denied);
            }
            let text = String::from_utf8(buf).map_err(|_| Error::Denied)?;
            core::PrivacyShield::from_hexignore(&text).map_err(|_| Error::Denied)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(core::PrivacyShield::absent()),
        Err(e) => Err(e.into()),
    }
}

fn walk_workspace_digests(
    dir: &std::path::Path,
    prefix: &str,
    shield: &core::PrivacyShield,
    out: &mut std::collections::BTreeMap<String, String>,
) -> Result<()> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name_os = entry.file_name();
        let name = name_os.to_str().ok_or(Error::Denied)?;
        if name == ".git" || name.starts_with(".hex-write-setaside-") {
            continue;
        }
        let path = entry.path();
        let meta = path.symlink_metadata()?;
        if meta.file_type().is_symlink() {
            return Err(Error::Denied);
        }
        let rel = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if meta.is_dir() {
            if core::is_index_noise_dir(name) || !shield.evaluate(&rel, true).is_allowed() {
                continue;
            }
            walk_workspace_digests(&path, &rel, shield, out)?;
        } else if meta.is_file() {
            if !shield.evaluate(&rel, false).is_allowed() {
                continue;
            }
            let file = std::fs::File::options()
                .read(true)
                .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
                .open(&path)?;
            if !file.metadata()?.is_file() {
                return Err(Error::Denied);
            }
            let mut buf = Vec::new();
            file.take(crate::scm::MAX_SHADOW_FILE_BYTES.saturating_add(1))
                .read_to_end(&mut buf)?;
            if (buf.len() as u64) > crate::scm::MAX_SHADOW_FILE_BYTES {
                return Err(Error::Denied);
            }
            out.insert(rel, core::sha256(&buf).to_hex());
        }
    }
    Ok(())
}

type PreTreeBlobs = std::collections::BTreeMap<String, (u32, String)>;
type WorkingTreeDiffs = std::collections::BTreeMap<String, Option<String>>;

fn inspect_workspace_diffs_against_pre(
    git_dir: &std::path::Path,
    live_root: &std::path::Path,
    pre_tree_sha: &str,
) -> Result<(PreTreeBlobs, WorkingTreeDiffs)> {
    let pre_blobs = read_pre_tree_blobs(git_dir, pre_tree_sha)?;
    let shield = load_reconcile_shield(live_root)?;
    let mut live_files = std::collections::BTreeMap::new();
    walk_workspace_digests(live_root, "", &shield, &mut live_files)?;
    let mut diffs = std::collections::BTreeMap::new();
    for (rel, (_, blob_oid)) in &pre_blobs {
        let pre_bytes = run_hardened_git_readonly(git_dir, &["cat-file", "blob", blob_oid])?;
        let pre_sha = core::sha256(&pre_bytes).to_hex();
        match live_files.get(rel) {
            None => {
                diffs.insert(rel.clone(), None);
            }
            Some(cur_sha) if cur_sha != &pre_sha => {
                diffs.insert(rel.clone(), Some(cur_sha.clone()));
            }
            Some(_) => {}
        }
    }
    for (rel, cur_sha) in &live_files {
        if !pre_blobs.contains_key(rel) {
            diffs.insert(rel.clone(), Some(cur_sha.clone()));
        }
    }
    Ok((pre_blobs, diffs))
}

fn validate_safe_rel_path(live_root: &std::path::Path, rel: &str) -> Result<std::path::PathBuf> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.contains('\0')
        || rel.split('/').any(|seg| matches!(seg, "" | "." | ".."))
    {
        return Err(Error::Denied);
    }
    let mut cur = live_root.to_path_buf();
    for seg in rel.split('/') {
        cur.push(seg);
        if let Ok(meta) = cur.symlink_metadata()
            && meta.file_type().is_symlink()
        {
            return Err(Error::Denied);
        }
    }
    Ok(cur)
}

fn read_live_file_sha256_nofollow(target: &std::path::Path) -> Result<Option<String>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    match target.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => return Err(Error::Denied),
        Ok(_) => {}
    }
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(target)?;
    if !file.metadata()?.is_file() {
        return Err(Error::Denied);
    }
    let mut buf = Vec::new();
    file.take(crate::scm::MAX_SHADOW_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut buf)?;
    if (buf.len() as u64) > crate::scm::MAX_SHADOW_FILE_BYTES {
        return Err(Error::Denied);
    }
    Ok(Some(core::sha256(&buf).to_hex()))
}

#[cfg(test)]
type BeforePublishHook<'a> = &'a dyn Fn(&str) -> Result<()>;
#[cfg(test)]
type AfterQuarantineHook<'a> = &'a dyn Fn(&str, &std::path::Path, &std::path::Path) -> Result<()>;

#[cfg(test)]
#[derive(Default)]
struct ReconcileTestHooks<'a> {
    before_publish: Option<BeforePublishHook<'a>>,
    after_quarantine: Option<AfterQuarantineHook<'a>>,
}

#[derive(Debug, PartialEq, Eq)]
enum QuarantineRestoreOutcome {
    Restored,
    PreservedConflict {
        preserved_path: std::path::PathBuf,
        reason: String,
    },
}

#[derive(Debug)]
enum RevertFailure {
    Conflict {
        preserved_path: Option<std::path::PathBuf>,
        reason: String,
    },
    Other(Error),
}

impl From<Error> for RevertFailure {
    fn from(err: Error) -> Self {
        Self::Other(err)
    }
}

impl From<std::io::Error> for RevertFailure {
    fn from(err: std::io::Error) -> Self {
        Self::Other(err.into())
    }
}

/// Lossless, non-clobbering restore of a quarantined file back to `target` (`INV-ADE-22`).
/// Uses ONLY kernel-atomic `hard_link` (never clobbering `rename`, never deleting on
/// `AlreadyExists` or any other I/O error). Unlinks `quarantine` ONLY after `hard_link`
/// succeeds; otherwise preserves `quarantine` intact on disk and returns its exact path.
fn restore_quarantined_file(
    quarantine: &std::path::Path,
    target: &std::path::Path,
) -> QuarantineRestoreOutcome {
    match std::fs::hard_link(quarantine, target) {
        Ok(()) => match std::fs::remove_file(quarantine) {
            Ok(()) => QuarantineRestoreOutcome::Restored,
            Err(err) => QuarantineRestoreOutcome::PreservedConflict {
                preserved_path: quarantine.to_path_buf(),
                reason: format!("hard_link_restored_but_quarantine_unlink_failed: {err}"),
            },
        },
        Err(err) => QuarantineRestoreOutcome::PreservedConflict {
            preserved_path: quarantine.to_path_buf(),
            reason: err.to_string(),
        },
    }
}

fn prepare_reconcile_staged_file(
    git_dir: &std::path::Path,
    parent: &std::path::Path,
    mode: u32,
    blob_oid: &str,
) -> Result<tempfile::NamedTempFile> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    let bytes = run_hardened_git_readonly(git_dir, &["cat-file", "blob", blob_oid])?;
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".hex-reconcile-tmp-")
        .tempfile_in(parent)?;
    tmp.write_all(&bytes)?;
    tmp.as_file()
        .set_permissions(std::fs::Permissions::from_mode(mode))?;
    tmp.as_file().sync_all()?;
    Ok(tmp)
}

fn revert_verified_attributed_writes(
    git_dir: &std::path::Path,
    live_root: &std::path::Path,
    expected_root_identity: &str,
    pre_blobs: &PreTreeBlobs,
    attributed: &WorkingTreeDiffs,
    #[cfg(test)] hooks: Option<&ReconcileTestHooks<'_>>,
) -> std::result::Result<Vec<String>, RevertFailure> {
    let mut reverted = Vec::with_capacity(attributed.len());
    for (rel, expected_disk) in attributed {
        let initial_target = validate_safe_rel_path(live_root, rel)?;
        let parent = initial_target.parent().ok_or(Error::Invalid)?.to_path_buf();
        match (pre_blobs.get(rel), expected_disk) {
            (Some((mode, blob_oid)), None) => {
                // Recreate path: prepare & sync Pre bytes FIRST, then run final root+target
                // re-verification and atomic `persist_noclobber` (`EEXIST` -> Conflict).
                let tmp = prepare_reconcile_staged_file(git_dir, &parent, *mode, blob_oid)?;
                #[cfg(test)]
                if let Some(hook) = hooks.and_then(|h| h.before_publish) {
                    hook(rel)?;
                }
                if workspace::fingerprint(live_root)? != expected_root_identity {
                    return Err(RevertFailure::Conflict {
                        preserved_path: None,
                        reason: "root_identity_drift_before_recreate".to_owned(),
                    });
                }
                let target = validate_safe_rel_path(live_root, rel)?;
                if read_live_file_sha256_nofollow(&target)?.is_some() {
                    return Err(RevertFailure::Conflict {
                        preserved_path: None,
                        reason: "recreate_target_appeared_concurrently".to_owned(),
                    });
                }
                match tmp.persist_noclobber(&target) {
                    Ok(_) => reverted.push(rel.clone()),
                    Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                        return Err(RevertFailure::Conflict {
                            preserved_path: None,
                            reason: "recreate_noclobber_exists".to_owned(),
                        });
                    }
                    Err(e) => return Err(e.error.into()),
                }
            }
            (Some((mode, blob_oid)), Some(expected_sha)) => {
                // Replace path: prepare & sync Pre bytes FIRST, then run final root+target
                // re-verification + quarantine re-hash + `persist_noclobber` so no concurrent
                // human edit can ever be silently overwritten (`INV-ADE-22`).
                let tmp = prepare_reconcile_staged_file(git_dir, &parent, *mode, blob_oid)?;
                #[cfg(test)]
                if let Some(hook) = hooks.and_then(|h| h.before_publish) {
                    hook(rel)?;
                }
                if workspace::fingerprint(live_root)? != expected_root_identity {
                    return Err(RevertFailure::Conflict {
                        preserved_path: None,
                        reason: "root_identity_drift_before_replace".to_owned(),
                    });
                }
                let target = validate_safe_rel_path(live_root, rel)?;
                if read_live_file_sha256_nofollow(&target)?.as_deref()
                    != Some(expected_sha.as_str())
                {
                    return Err(RevertFailure::Conflict {
                        preserved_path: None,
                        reason: "replace_target_digest_drift".to_owned(),
                    });
                }
                let quarantine = parent.join(format!(
                    ".hex-reconcile-q-{}-{}.tmp",
                    std::process::id(),
                    uid()
                ));
                match std::fs::rename(&target, &quarantine) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(RevertFailure::Conflict {
                            preserved_path: None,
                            reason: "replace_target_vanished".to_owned(),
                        });
                    }
                    Err(e) => return Err(e.into()),
                }
                #[cfg(test)]
                if let Some(hook) = hooks.and_then(|h| h.after_quarantine) {
                    hook(rel, &quarantine, &target)?;
                }
                let q_sha = read_live_file_sha256_nofollow(&quarantine);
                if !matches!(q_sha.as_ref(), Ok(Some(s)) if s == expected_sha) {
                    return match restore_quarantined_file(&quarantine, &target) {
                        QuarantineRestoreOutcome::Restored => Err(RevertFailure::Conflict {
                            preserved_path: None,
                            reason: "replace_quarantine_digest_drift_restored".to_owned(),
                        }),
                        QuarantineRestoreOutcome::PreservedConflict {
                            preserved_path,
                            reason,
                        } => Err(RevertFailure::Conflict {
                            preserved_path: Some(preserved_path),
                            reason: format!("replace_quarantine_digest_drift_preserved: {reason}"),
                        }),
                    };
                }
                match tmp.persist_noclobber(&target) {
                    Ok(_) => {
                        let _ = std::fs::remove_file(&quarantine);
                        reverted.push(rel.clone());
                    }
                    Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                        drop(e.file);
                        let _ = std::fs::remove_file(&quarantine);
                        return Err(RevertFailure::Conflict {
                            preserved_path: None,
                            reason: "replace_target_recreated_concurrently".to_owned(),
                        });
                    }
                    Err(e) => {
                        let io_err = e.error;
                        drop(e.file);
                        return match restore_quarantined_file(&quarantine, &target) {
                            QuarantineRestoreOutcome::Restored => {
                                Err(RevertFailure::Other(io_err.into()))
                            }
                            QuarantineRestoreOutcome::PreservedConflict {
                                preserved_path,
                                reason,
                            } => Err(RevertFailure::Conflict {
                                preserved_path: Some(preserved_path),
                                reason: format!(
                                    "replace_publish_failed_quarantine_preserved: {io_err}; {reason}"
                                ),
                            }),
                        };
                    }
                }
            }
            (None, Some(expected_sha)) => {
                // Delete path: re-verify live root `dev:ino` + target `O_NOFOLLOW` SHA-256,
                // quarantine via same-dir rename, re-verify quarantined SHA-256, then delete.
                #[cfg(test)]
                if let Some(hook) = hooks.and_then(|h| h.before_publish) {
                    hook(rel)?;
                }
                if workspace::fingerprint(live_root)? != expected_root_identity {
                    return Err(RevertFailure::Conflict {
                        preserved_path: None,
                        reason: "root_identity_drift_before_delete".to_owned(),
                    });
                }
                let target = validate_safe_rel_path(live_root, rel)?;
                if read_live_file_sha256_nofollow(&target)?.as_deref()
                    != Some(expected_sha.as_str())
                {
                    return Err(RevertFailure::Conflict {
                        preserved_path: None,
                        reason: "delete_target_digest_drift".to_owned(),
                    });
                }
                let quarantine = parent.join(format!(
                    ".hex-reconcile-q-{}-{}.tmp",
                    std::process::id(),
                    uid()
                ));
                match std::fs::rename(&target, &quarantine) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(RevertFailure::Conflict {
                            preserved_path: None,
                            reason: "delete_target_vanished".to_owned(),
                        });
                    }
                    Err(e) => return Err(e.into()),
                }
                #[cfg(test)]
                if let Some(hook) = hooks.and_then(|h| h.after_quarantine) {
                    hook(rel, &quarantine, &target)?;
                }
                let q_sha = read_live_file_sha256_nofollow(&quarantine);
                if !matches!(q_sha.as_ref(), Ok(Some(s)) if s == expected_sha) {
                    return match restore_quarantined_file(&quarantine, &target) {
                        QuarantineRestoreOutcome::Restored => Err(RevertFailure::Conflict {
                            preserved_path: None,
                            reason: "delete_quarantine_digest_drift_restored".to_owned(),
                        }),
                        QuarantineRestoreOutcome::PreservedConflict {
                            preserved_path,
                            reason,
                        } => Err(RevertFailure::Conflict {
                            preserved_path: Some(preserved_path),
                            reason: format!("delete_quarantine_digest_drift_preserved: {reason}"),
                        }),
                    };
                }
                std::fs::remove_file(&quarantine)?;
                reverted.push(rel.clone());
            }
            (None, None) => {
                return Err(RevertFailure::Conflict {
                    preserved_path: None,
                    reason: "unexpected_empty_diff_entry".to_owned(),
                });
            }
        }
    }
    reverted.sort();
    Ok(reverted)
}

fn persist_reconcile_conflict(
    store: &Store,
    rec: &InterruptedShadowRecord,
    observed_root_identity: Option<String>,
    observed_generation: Option<String>,
    preserved_path: Option<String>,
    detail: String,
) -> Result<()> {
    let mut conflict = ReconcileConflictRecord {
        session_id: rec.session_id.clone(),
        turn_id: rec.turn_id.clone(),
        stored_root_identity: rec.root_identity.clone(),
        observed_root_identity,
        stored_generation: rec.generation.clone(),
        observed_generation,
        pre_checkpoint_ref: rec.pre_checkpoint_ref.clone(),
        preserved_path,
        detail,
        recorded_at_ms: now()?,
    };
    let tid = rec.turn_id.as_str().to_owned();
    store.db.write(move |db| {
        use rusqlite::OptionalExtension;
        let existing_raw: Option<String> = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
                rusqlite::params![KIND_TURN_SHADOW_RECONCILE_CONFLICT, tid],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(raw) = existing_raw {
            let existing: ReconcileConflictRecord = decode(raw)?;
            if let Some(existing_path) = existing.preserved_path {
                match &conflict.preserved_path {
                    None => {
                        conflict.preserved_path = Some(existing_path.clone());
                        if !conflict.detail.contains(&existing_path) {
                            conflict.detail =
                                format!("{}; preserved_path={existing_path}", conflict.detail);
                        }
                    }
                    Some(new_path) if new_path != &existing_path => {
                        if !conflict.detail.contains(&existing_path) {
                            conflict.detail = format!(
                                "{}; prior_preserved_path={existing_path}",
                                conflict.detail
                            );
                        }
                    }
                    Some(_) => {}
                }
            }
        }
        let body = json(&conflict)?;
        db.execute(
            "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
            rusqlite::params![KIND_TURN_SHADOW_RECONCILE_CONFLICT, tid, body],
        )?;
        Ok(())
    })
}

/// Reconciles persisted `Pending` and `Interrupted` turn shadow records on daemon reopen
/// strictly outside any SQLite write transaction (`INV-ADE-19, 22`) with zero data loss:
/// - Verifies LIVE directory identity (`dev:ino:path_digest`) AND LIVE `workspace_bindings.generation`.
/// - Compares the live working tree read-only against `pre_tree_sha` (never synthesizing Post).
/// - Clean `Pre` match or 100% verified `attributed_post_digests` match -> reverts ONLY verified
///   attributed writes, rolls back turn memories, records LIVE-verified audit, and lifts isolation.
/// - Any root/generation mismatch, unattributed partial write, or external human edit -> preserves
///   all disk content untouched (0 bytes reverted), records explicit `Conflict`, and maintains
///   same-root isolation fail-closed!
pub(in crate::transport::wire) fn reconcile_interrupted_shadow_checkpoints(
    store: &Store,
) -> Result<()> {
    reconcile_interrupted_shadow_checkpoints_with_hooks(
        store,
        #[cfg(test)]
        None,
    )
}

fn reconcile_interrupted_shadow_checkpoints_with_hooks(
    store: &Store,
    #[cfg(test)] hooks: Option<&ReconcileTestHooks<'_>>,
) -> Result<()> {
    let rows: Vec<(String, String)> = store.db.call(|db| {
        let mut stmt = db.prepare("SELECT id, body FROM wire_records WHERE kind=?1")?;
        let out = stmt
            .query_map([KIND_TURN_SHADOW_INTERRUPTED], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(out)
    })?;
    if rows.is_empty() {
        return Ok(());
    }
    let v2_root = crate::upgrade::data_root(&store.root).to_path_buf();
    for (key, raw) in rows {
        let rec: InterruptedShadowRecord = decode(raw)?;
        let ws_path = std::path::Path::new(&rec.workspace_dir);
        let live_canonical = match ws_path.canonicalize() {
            Ok(p) => p,
            Err(err) => {
                persist_reconcile_conflict(
                    store,
                    &rec,
                    None,
                    None,
                    None,
                    format!("workspace_unreadable: {err}"),
                )?;
                continue;
            }
        };
        let live_root_identity = match workspace::fingerprint(&live_canonical) {
            Ok(fp) => fp,
            Err(err) => {
                persist_reconcile_conflict(
                    store,
                    &rec,
                    None,
                    None,
                    None,
                    format!("root_fingerprint_failed: {err:?}"),
                )?;
                continue;
            }
        };
        let scope_for_gen = rec.workspace_scope_id.clone();
        let live_generation: Option<String> = store.db.call(move |db| {
            Ok(scope_for_gen
                .as_ref()
                .and_then(|sc| workspace::generation(db, sc).ok()))
        })?;
        if live_root_identity != rec.root_identity || live_generation != rec.generation {
            persist_reconcile_conflict(
                store,
                &rec,
                Some(live_root_identity),
                live_generation,
                None,
                "root_identity_or_generation_mismatch".to_owned(),
            )?;
            continue;
        }
        let shadow =
            match crate::scm::ShadowCheckpointStore::open_existing(&v2_root, &live_canonical) {
                Ok(Some(s)) => s,
                _ => {
                    persist_reconcile_conflict(
                        store,
                        &rec,
                        Some(live_root_identity),
                        live_generation,
                        None,
                        "shadow_store_missing".to_owned(),
                    )?;
                    continue;
                }
            };
        let (pre_blobs, actual_diffs) = match inspect_workspace_diffs_against_pre(
            shadow.git_dir(),
            &live_canonical,
            &rec.pre_tree_sha,
        ) {
            Ok(pair) => pair,
            Err(err) => {
                persist_reconcile_conflict(
                    store,
                    &rec,
                    Some(live_root_identity),
                    live_generation,
                    None,
                    format!("pre_diff_inspection_failed: {err:?}"),
                )?;
                continue;
            }
        };
        let expected_effective: Option<WorkingTreeDiffs> = if rec.opaque_exec_occurred {
            None
        } else if let Some(ref raw_expected) = rec.attributed_post_digests {
            let mut filtered = WorkingTreeDiffs::new();
            for (rel, post_opt) in raw_expected {
                let pre_sha = match pre_blobs.get(rel) {
                    Some((_, blob_oid)) => {
                        let bytes = run_hardened_git_readonly(
                            shadow.git_dir(),
                            &["cat-file", "blob", blob_oid],
                        )
                        .ok();
                        bytes.map(|b| core::sha256(&b).to_hex())
                    }
                    None => None,
                };
                if post_opt.as_deref() != pre_sha.as_deref() {
                    filtered.insert(rel.clone(), post_opt.clone());
                }
            }
            Some(filtered)
        } else {
            None
        };
        let reverted_files = if actual_diffs.is_empty() {
            Vec::new()
        } else if let Some(ref expected) = expected_effective
            && actual_diffs == *expected
        {
            match revert_verified_attributed_writes(
                shadow.git_dir(),
                &live_canonical,
                &live_root_identity,
                &pre_blobs,
                expected,
                #[cfg(test)]
                hooks,
            ) {
                Ok(files) => {
                    let clean_after = inspect_workspace_diffs_against_pre(
                        shadow.git_dir(),
                        &live_canonical,
                        &rec.pre_tree_sha,
                    )
                    .is_ok_and(|(_, rem)| rem.is_empty());
                    if !clean_after {
                        persist_reconcile_conflict(
                            store,
                            &rec,
                            Some(live_root_identity),
                            live_generation,
                            None,
                            "post_revert_not_clean".to_owned(),
                        )?;
                        continue;
                    }
                    files
                }
                Err(RevertFailure::Conflict {
                    preserved_path,
                    reason,
                }) => {
                    let preserved_str = preserved_path
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned());
                    let detail = match &preserved_str {
                        Some(p) => {
                            format!("publish_time_drift_preserved: {reason} (preserved_path={p})")
                        }
                        None => format!("publish_time_drift_preserved: {reason}"),
                    };
                    persist_reconcile_conflict(
                        store,
                        &rec,
                        Some(live_root_identity),
                        live_generation,
                        preserved_str,
                        detail,
                    )?;
                    continue;
                }
                Err(RevertFailure::Other(err)) => {
                    persist_reconcile_conflict(
                        store,
                        &rec,
                        Some(live_root_identity),
                        live_generation,
                        None,
                        format!("attributed_revert_failed: {err:?}"),
                    )?;
                    continue;
                }
            }
        } else {
            let detail = if expected_effective.is_none() {
                "unattributed_partial_writes_preserved"
            } else {
                "external_edit_drift_preserved"
            };
            persist_reconcile_conflict(
                store,
                &rec,
                Some(live_root_identity),
                live_generation,
                None,
                detail.to_owned(),
            )?;
            continue;
        };

        let audit = ReconciledShadowRecord {
            state: Some(ShadowTurnState::Reconciled),
            session_id: rec.session_id.clone(),
            turn_id: rec.turn_id.clone(),
            workspace_scope_id: rec.workspace_scope_id.clone(),
            root_identity: live_root_identity,
            generation: live_generation,
            pre_checkpoint_ref: rec.pre_checkpoint_ref.clone(),
            pre_tree_sha: rec.pre_tree_sha.clone(),
            reverted_files,
            reconciled_at_ms: now()?,
            decision: Some("auto_verified_reopen".into()),
        };
        let audit_body = json(&audit)?;
        let sid = rec.session_id.clone();
        let tid = rec.turn_id.clone();
        store.db.write(move |db| {
            let _ = notes::rollback_turn_memories(db, &sid, &tid)?;
            db.execute(
                "DELETE FROM wire_records WHERE kind=?1 AND id=?2",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key],
            )?;
            db.execute(
                "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
                rusqlite::params![KIND_TURN_SHADOW_RECONCILED, tid.as_str(), audit_body],
            )?;
            Ok(())
        })?;
    }
    backfill_review_checkpoints_for_interrupted_shadows(store)?;
    Ok(())
}

pub(super) fn settled_receipts_for_turn(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Vec<ToolReceiptSummary>> {
    tools::approval_broker::settled_receipts_for_turn(db, session_id, turn_id)
}

pub(in crate::transport::wire) fn has_interrupted_shadow_for_turn(
    db: &Connection,
    turn_id: &str,
) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM wire_records WHERE kind=?1 AND id=?2)",
        rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, turn_id],
        |r| r.get(0),
    )?)
}

pub(super) fn reconcile_shadow_by_human_decision(
    db: &Connection,
    turn_id: &TurnId,
    confirm: bool,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    let key = turn_id.as_str();
    let existing: Option<String> = db
        .query_row(
            "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
            rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key],
            |r| r.get(0),
        )
        .optional()?;
    let Some(raw) = existing else {
        return Ok(());
    };
    let rec: InterruptedShadowRecord = decode(raw)?;
    let audit = ReconciledShadowRecord {
        state: Some(ShadowTurnState::Reconciled),
        session_id: rec.session_id,
        turn_id: rec.turn_id,
        workspace_scope_id: rec.workspace_scope_id,
        root_identity: rec.root_identity,
        generation: rec.generation,
        pre_checkpoint_ref: rec.pre_checkpoint_ref,
        pre_tree_sha: rec.pre_tree_sha,
        reverted_files: Vec::new(),
        reconciled_at_ms: now()?,
        decision: Some(if confirm { "confirm_resume" } else { "abandon" }.into()),
    };
    let audit_body = json(&audit)?;
    db.execute(
        "DELETE FROM wire_records WHERE kind=?1 AND id=?2",
        rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key],
    )?;
    db.execute(
        "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
        rusqlite::params![KIND_TURN_SHADOW_RECONCILED, key, audit_body],
    )?;
    Ok(())
}

/// Startup self-healing for legacy/zombie `TurnShadowInterrupted` records lacking an active
/// `resume_checkpoints(state='review')` entry so they appear in `ListNeedsYou` and can be
/// unlocked through explicit human Confirm without manual DB surgery.
fn backfill_review_checkpoints_for_interrupted_shadows(store: &Store) -> Result<()> {
    use rusqlite::OptionalExtension;
    store.db.write(|db| {
        let mut stmt = db.prepare("SELECT body FROM wire_records WHERE kind=?1")?;
        let rows = stmt
            .query_map([KIND_TURN_SHADOW_INTERRUPTED], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for raw in rows {
            let Ok(rec) = serde_json::from_str::<InterruptedShadowRecord>(&raw) else {
                continue;
            };
            let Ok(Some(session)) = SessionSummary::find(db, &rec.session_id) else {
                continue;
            };
            let Ok(turn_uuid) = parse::<Uuid>(rec.turn_id.as_str()) else {
                continue;
            };
            let existing_turn: Option<(Uuid, i64)> = db
                .query_row(
                    "SELECT bot_id, attempt_epoch FROM turns WHERE id=?1",
                    [turn_uuid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let (bot_id, epoch) = if let Some((bot_uuid, ep)) = existing_turn {
                (
                    BotId::new(bot_uuid.to_string()),
                    safe(ep.max(1) as u64)?,
                )
            } else {
                let bot_id = match &session.target {
                    SessionTarget::DirectBot { bot_id } => bot_id.clone(),
                    SessionTarget::GroupChat { group_id } => Group::get(db, group_id)
                        .ok()
                        .and_then(|g| g.member_bot_ids.into_iter().next())
                        .or_else(|| {
                            Bot::all(db)
                                .ok()
                                .and_then(|v| v.into_iter().next().map(|b| b.bot_id))
                        })
                        .unwrap_or_else(|| BotId::new(fresh())),
                };
                (bot_id, SafeU64::from_u32(1))
            };
            let backend_id = db
                .query_row(
                    "SELECT backend_id FROM attempts WHERE turn_id=?1 ORDER BY attempt_epoch DESC, rowid DESC LIMIT 1",
                    [turn_uuid],
                    |r| r.get::<_, Uuid>(0),
                )
                .optional()?
                .map(|id| BackendId::new(id.to_string()))
                .or_else(|| {
                    Bot::get(db, &bot_id)
                        .ok()
                        .and_then(|b| FallbackChain::get(db, &b.fallback_chain_id).ok())
                        .and_then(|c| c.slots.into_iter().next().map(|s| s.backend_id))
                })
                .unwrap_or_else(|| BackendId::new(fresh()));
            let _ = ensure_unknown_review_checkpoint(
                db,
                &session,
                &rec.turn_id,
                &bot_id,
                &backend_id,
                epoch,
            );
        }
        Ok(())
    })
}

fn root_has_unreconciled_shadow(
    db: &rusqlite::Connection,
    root_identity: &str,
    workspace_dir: &str,
    workspace_scope_id: Option<&WorkspaceScopeId>,
) -> Result<bool> {
    let mut stmt = db.prepare("SELECT body FROM wire_records WHERE kind=?1")?;
    let rows = stmt
        .query_map([KIND_TURN_SHADOW_INTERRUPTED], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for raw in rows {
        if let Ok(rec) = serde_json::from_str::<InterruptedShadowRecord>(&raw)
            && (rec.root_identity == root_identity
                || rec.workspace_dir == workspace_dir
                || (workspace_scope_id.is_some()
                    && rec.workspace_scope_id.as_ref() == workspace_scope_id))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Unified turn-boundary Shadow Checkpoint holding per-worktree write serialization
/// strictly outside any SQLite transaction (`P0-7`, `INV-ADE-18, 21, 22`).
type SharedBoundary = std::sync::Arc<std::sync::Mutex<TurnShadowBoundary>>;
type DirectEffects =
    std::sync::Arc<std::sync::Mutex<VecDeque<(Option<String>, ToolReceiptSummary)>>>;

struct TurnShadowBoundary {
    lane: Lane,
    db_store: Store,
    cancel: TurnCancel,
    in_flight: DirectEffects,
    // Some(post) holds the last sealed segment throughout the human write window.
    paused_for_human: Option<(
        crate::scm::ShadowPostTurnCapture,
        Option<crate::pty::proc_host::ProcessPause>,
    )>,
    waiters: std::collections::HashSet<ToolApprovalId>,
    write_guard: WorktreeWriteGuard,
    store: crate::scm::ShadowCheckpointStore,
    pre: crate::scm::ShadowPreTurnCapture,
    workspace_scope_id: Option<WorkspaceScopeId>,
    root_identity: String,
    workspace_dir: String,
    generation: Option<String>,
    started_at_ms: SafeU64,
}

struct BeginShadowSpec<'a> {
    logs: Option<&'a Logs>,
    lane: &'a Lane,
    v2_root: &'a std::path::Path,
    canonical: &'a std::path::Path,
    store_db: &'a Store,
    session_id: &'a SessionId,
    turn_id: &'a TurnId,
    workspace_scope_id: Option<WorkspaceScopeId>,
    opaque_exec_occurred: bool,
    cancel: &'a TurnCancel,
}

impl TurnShadowBoundary {
    fn verified_pre(
        guard: &WorktreeWriteGuard,
        dir: &std::path::Path,
        root: &str,
        store: &crate::scm::ShadowCheckpointStore,
        cancel: &TurnCancel,
    ) -> Result<crate::scm::ShadowPreTurnCapture> {
        let check = || {
            if cancel.is_cancelled() {
                return Err(Error::Stale);
            }
            guard.verify(dir, root)
        };
        check()?;
        let pre = store.capture_pre_turn()?;
        check()?;
        Ok(pre)
    }

    fn begin(spec: BeginShadowSpec<'_>) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let meta = spec.canonical.symlink_metadata()?;
        if !meta.is_dir() {
            return Err(Error::Denied);
        }
        // Acquire WorktreeWriteGuard FIRST, then re-check SQLite for any Pending/Interrupted
        // record on this root BEFORE capture_pre_turn (eliminating queued-writer TOCTOU!).
        let wait = spec.logs.filter(|logs| logs.enabled()).map(|logs| {
            logs.turn(
                spec.session_id,
                spec.turn_id,
                Tag::WaitWriteLock,
                None,
                None,
            );
            (logs, Instant::now())
        });
        let write_guard =
            WorktreeWriteRegistry::global().acquire((meta.dev(), meta.ino()), spec.cancel)?;
        if let Some((logs, start)) = wait {
            logs.turn(
                spec.session_id,
                spec.turn_id,
                Tag::LockAcquired,
                None,
                Some(start.elapsed().as_millis() as u64),
            );
        }
        let root_identity = workspace::directory_fingerprint(spec.canonical, &meta)?;
        write_guard.verify(spec.canonical, &root_identity)?;
        let workspace_dir = spec.canonical.to_string_lossy().into_owned();
        let root_check = root_identity.clone();
        let dir_check = workspace_dir.clone();
        let scope_check = spec.workspace_scope_id.clone();
        let lane = spec.lane.clone();
        let (isolated, generation) = spec.store_db.db.call(move |db| {
            lane.check(db)?;
            workspace::check(db, &SessionSummary::get(db, &lane.active.session_id)?)?;
            let iso =
                root_has_unreconciled_shadow(db, &root_check, &dir_check, scope_check.as_ref())?;
            let generation = scope_check
                .as_ref()
                .map(|sc| workspace::generation(db, sc))
                .transpose()?;
            if let (Some(sc), Some(g)) = (&scope_check, &generation) {
                require(workspace::selected(db, sc, g, &root_check)?)?;
            }
            Ok((iso, generation))
        })?;
        if isolated {
            drop(write_guard);
            let ws_name = spec
                .canonical
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty() && crate::memory::validate_workspace_leaf(s).is_ok())
                .unwrap_or("workspace");
            return Err(Error::Protocol(Box::new(ProtocolError::new(
                ErrorCode::Conflict,
                format!(
                    "Workspace \"{ws_name}\" is locked by an unverified interrupted turn. Please review and unlock it in Needs You (待你确认)."
                ),
            ))));
        }

        let shadow_store = crate::scm::ShadowCheckpointStore::open(spec.v2_root, spec.canonical)?;
        let pre = Self::verified_pre(
            &write_guard,
            spec.canonical,
            &root_identity,
            &shadow_store,
            spec.cancel,
        )?;
        SHADOW_PRE_CAPTURES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);

        // Immediately persist durable `Pending` Pre record BEFORE returning (strictly before
        // any tool, `run_shell`, or native CLI write executes) (`INV-ADE-21, 22`).
        let started_at_ms = now()?;
        let pending = InterruptedShadowRecord {
            state: ShadowTurnState::Pending,
            session_id: spec.session_id.clone(),
            turn_id: spec.turn_id.clone(),
            workspace_scope_id: spec.workspace_scope_id.clone(),
            root_identity: root_identity.clone(),
            workspace_dir: workspace_dir.clone(),
            generation: generation.clone(),
            pre_checkpoint_ref: pre.commit_oid.clone(),
            pre_tree_sha: pre.tree_oid.clone(),
            opaque_exec_occurred: spec.opaque_exec_occurred,
            attributed_post_digests: None,
            reason: None,
            started_at_ms,
            interrupted_at_ms: None,
        };
        let key = spec.turn_id.as_str().to_owned();
        let body = json(&pending)?;
        spec.store_db.db.write(move |db| {
            db.execute(
                "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key, body],
            )?;
            Ok(())
        })?;

        Ok(Self {
            lane: spec.lane.clone(),
            db_store: spec.store_db.clone(),
            cancel: spec.cancel.clone(),
            in_flight: Default::default(),
            paused_for_human: None,
            waiters: Default::default(),
            write_guard,
            store: shadow_store,
            pre,
            workspace_scope_id: spec.workspace_scope_id,
            root_identity,
            workspace_dir,
            generation,
            started_at_ms,
        })
    }

    fn pause_for_human(&mut self) -> Result<bool> {
        if self.cancel.is_cancelled() {
            return Err(Error::Stale);
        }
        if self.waiters.is_empty()
            && self.paused_for_human.is_none()
            && self
                .in_flight
                .lock()
                .map_err(|_| Error::Stopped)?
                .is_empty()
        {
            let pause = if let Some(scope) = &self.workspace_scope_id {
                let Some(pause) =
                    crate::pty::proc_host::ManagedProcHost::global().pause_workspace(scope)?
                else {
                    return Ok(false);
                };
                Some(pause)
            } else {
                None
            };
            self.paused_for_human =
                Some((self.seal_segment(self.lane.active.turn_id.as_str())?, pause));
        }
        Ok(self.paused_for_human.is_some())
    }

    fn resume_after_human(&mut self, approval: ToolApprovalId) -> Result<()> {
        require(self.waiters.remove(&approval))?;
        if self.cancel.is_cancelled() {
            return Err(Error::Stale);
        }
        if self.paused_for_human.is_none() {
            return Ok(());
        }
        // Close the entire window before taking a baseline, including sibling tickets.
        let lane = self.lane.clone();
        let root = self.root_identity.clone();
        let generation = self.generation.clone();
        let scope = self.workspace_scope_id.clone();
        let expected = self.pre.commit_oid.clone();
        self.db_store.db.write(move |db| {
            lane.check(db)?;
            if let (Some(sc), Some(g)) = (&scope, &generation) {
                require(workspace::selected(db, sc, g, &root)?)?;
            }
            require(db.execute(
                "UPDATE wire_records SET body=json_set(body,'$.reason',NULL)
                 WHERE kind=?1 AND id=?2 AND json_extract(body,'$.reason')='paused_for_human'
                 AND json_extract(body,'$.state')='Pending' AND json_extract(body,'$.pre_checkpoint_ref')=?4
                 AND NOT EXISTS(SELECT 1 FROM tool_approvals WHERE id=?3 AND
                     (resolution IS NULL OR json_extract(body,'$.turn.turn_id') IS NOT ?2))",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, lane.active.turn_id.as_str(), approval.as_str(), expected],
            )? == 1)
        })?;
        let dir = std::path::Path::new(&self.workspace_dir);
        let pre = Self::verified_pre(
            &self.write_guard,
            dir,
            &self.root_identity,
            &self.store,
            &self.cancel,
        )?;
        let lane = self.lane.clone();
        let old = self.pre.commit_oid.clone();
        let commit = pre.commit_oid.clone();
        let tree = pre.tree_oid.clone();
        self.db_store.db.write(move |db| {
            lane.check(db)?;
            require(
                db.execute(
                    "UPDATE wire_records SET body=json_set(body,'$.pre_checkpoint_ref',?3,
                    '$.pre_tree_sha',?4,'$.attributed_post_digests',NULL)
                 WHERE kind=?1 AND id=?2 AND json_extract(body,'$.state')='Pending'
                    AND json_extract(body,'$.pre_checkpoint_ref')=?5",
                    rusqlite::params![
                        KIND_TURN_SHADOW_INTERRUPTED,
                        lane.active.turn_id.as_str(),
                        commit,
                        tree,
                        old
                    ],
                )? == 1,
            )
        })?;
        if self.cancel.is_cancelled() {
            return Err(Error::Stale);
        }
        self.pre = pre;
        self.paused_for_human = None;
        Ok(())
    }

    fn capture_post(&self, turn_id: &str) -> Result<crate::scm::ShadowPostTurnCapture> {
        if let Some((post, _)) = &self.paused_for_human {
            return Ok(post.clone());
        }
        let post = self.seal_segment(turn_id)?;
        SHADOW_POST_CAPTURES.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(post)
    }

    // Approval segments share the same writer and turn. Like the resumed pre-image,
    // a segment seal is not another turn boundary (INV-ADE-21/22).
    fn seal_segment(&self, turn_id: &str) -> Result<crate::scm::ShadowPostTurnCapture> {
        self.write_guard.verify(
            std::path::Path::new(&self.workspace_dir),
            &self.root_identity,
        )?;
        self.store.capture_post_turn(turn_id, &self.pre)
    }
}

struct Entropy([u8; 32]);
impl core::Entropy for Entropy {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        dest.copy_from_slice(&self.0)
    }
}
pub(super) fn uid() -> core::UuidV7 {
    core::UuidV7::try_from_bytes(*Uuid::now_v7().as_bytes()).unwrap_or_else(|_| unreachable!())
}
impl Host {
    fn new(
        rt: Runtime,
        lane: Lane,
        control: Control,
        unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self::new_with_services(
            rt,
            lane,
            control,
            unknown_side_effect,
            LiveServices::default(),
        )
    }
    fn new_with_services(
        rt: Runtime,
        lane: Lane,
        control: Control,
        unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
        services: LiveServices,
    ) -> Self {
        let token = control
            .token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        use ring::rand::SecureRandom;
        let mut seed = Entropy([0; 32]);
        if ring::rand::SystemRandom::new().fill(&mut seed.0).is_err() {
            token.cancel()
        }
        let (issuer, verifier) = core::PlatformHandlePair::bootstrap(&mut seed);
        Self {
            cwd: None,
            work_root: None,
            mcp_lazy: false,
            emitted_tool_receipts: Default::default(),
            shadow: Default::default(),
            shadow_boundary: None,
            native_failure_notice: None,
            native_spawn_attempted: false,
            round_index: 0,
            direct_call_ids: Default::default(),
            projected_calls: Default::default(),
            images: None,
            rt,
            services,
            lane,
            control,
            token,
            unknown_side_effect,
            coalescer: coalesce::DeltaCoalescer::default(),
            cache_meta: None,
            native_prompt: None,
            extras: Default::default(),
            has_exact_usage: false,
            queue: Default::default(),
            bound: None,
            run: uid(),
            request_id: core::RequestId::from_uuid(uid()),
            dispatched: false,
            lease: None,
            through: SafeU64::ZERO,
            issuer,
            verifier,
            redactor: core::SecretRedactor::new(),
            secret: Default::default(),
            last_guard_error: std::cell::Cell::new(None),
            redaction_blocked: std::cell::Cell::new(false),
            pending_text: Default::default(),
            frame_starts: Vec::new(),
            output: String::new(),
            reasoning: String::new(),
            meter: Generation::new(0),
            projector: Default::default(),
            counts: Default::default(),
            completed: false,
            price: None,
            actual: None,
            imported: None,
        }
    }
    fn execute(&mut self) -> Result<()> {
        let mut runtime = agent::TurnRuntime::new(self.lane.state.clone());
        #[cfg(test)]
        manual::test_barrier_hit(manual::BARRIER_START, &self.lane.active.session_id);
        runtime
            .control(self, Input::Start)
            .map_err(|_| Error::Denied)?;
        let mut prompt = self.prompt(None)?;
        loop {
            self.native_spawn_attempted = false;
            let stop = if self.control.manual_pending() {
                Err(Error::Stale)
            } else {
                match self.request(&mut runtime, prompt.clone()) {
                    Err(err) if !self.native_spawn_attempted => {
                        self.native_failure(&mut runtime, err)
                    }
                    result => result,
                }
            };
            if stop.is_err() {
                self.lease.take();
            }
            let manual = self.manual(&mut runtime)?;
            if manual.is_none() {
                match stop {
                    Ok(agent::Stop::Completed) => {
                        // A transport return cannot authorize completion. Require the
                        // reducer's committed outcome and, for native, the exit proof.
                        require(self.completed)?;
                        return self.complete();
                    }
                    Ok(agent::Stop::Truncated) => {
                        self.preserve_direct_failure_receipts();
                        return Err(Error::Public(
                            ErrorCode::ContextOverflow,
                            "Model output reached max token limit before finishing. Try narrowing the request or continuing in a follow-up turn.",
                        ));
                    }
                    Err(err) => {
                        if matches!(
                            err,
                            Error::Rpc(ErrorCode::AuthExpired | ErrorCode::SecretRedactionBlocked)
                        ) {
                            self.control.block_partial(&self.token);
                        }
                        self.preserve_direct_failure_receipts();
                        return Err(err);
                    }
                    Ok(_) => {}
                }
            }
            let has_emitted_tools = self
                .emitted_tool_receipts
                .lock()
                .is_ok_and(|list| !list.is_empty());
            if !(self.output.is_empty() && !self.lane.has_tool() && !has_emitted_tools) {
                self.preserve_direct_failure_receipts();
                return Err(terminal_stop_error(&stop));
            }
            self.token = self.control.renew()?;
            self.control.steer().reset_for_new_attempt();
            self.cwd = None;
            self.work_root = None;
            self.mcp_lazy = false;
            if let Ok(mut list) = self.emitted_tool_receipts.lock() {
                list.clear();
            }
            self.finish_turn_shadow_checkpoint(false, "attempt_reset")?;
            self.round_index = 0;
            self.images = None;
            self.bound = None;
            self.queue.clear();
            self.run = uid();
            self.request_id = core::RequestId::from_uuid(uid());
            self.dispatched = false;
            self.price = None;
            self.actual = None;
            self.secret = Default::default();
            self.last_guard_error.set(None);
            self.redaction_blocked.set(false);
            self.pending_text = Default::default();
            self.frame_starts.clear();
            self.reasoning.clear();
            self.counts = Default::default();
            self.coalescer.reset();
            self.cache_meta = None;
            self.native_prompt = None;
            self.has_exact_usage = false;
            if let core::RunState::Cooling(deadline) = runtime.state().run_state() {
                // Only the reducer can schedule a retry. The same attempt
                // retains its epoch and receives a fresh transport request.
                while self.now() < *deadline {
                    if self.token.is_cancelled() {
                        return Err(Error::Stale);
                    }
                    thread::sleep(Duration::from_millis(
                        deadline.saturating_sub(self.now()).min(10),
                    ));
                }
                runtime
                    .control(self, Input::Tick)
                    .map_err(|_| Error::Stale)?;
                continue;
            }
            if !(matches!(runtime.state().run_state(), core::RunState::Draining)
                && self.lane.pending.is_some())
            {
                return Err(terminal_stop_error(&stop));
            }
            runtime
                .control(
                    self,
                    Input::CleanupConfirmed {
                        partial_opaque_cleanup: false,
                    },
                )
                .map_err(|_| Error::Stale)?;
            let target = runtime
                .state()
                .pending_target_slot()
                .and_then(|i| runtime.state().chain().slot(i))
                .ok_or(Error::Stale)?;
            let target_id = target.backend_id;
            require(self.lane.active.summary.backend_id.as_str() == target_id.to_string())?;
            let next_route = self
                .rt
                .providers
                .route(&self.lane.active.summary.backend_id)
                .ok_or(Error::Denied)?;
            next_route.dispatch_readiness(next_route.live_probe().is_some_and(|l| l.direct()))?;
            // Activate commits the import, watermark and next Start together.
            runtime
                .control(self, Input::Activate)
                .map_err(|_| Error::Stale)?;
            require(runtime.state().active_backend_id() == Some(target_id))?;
            let mode = if next_route.native().is_some() {
                core::ExecutionMode::Opaque
            } else {
                core::ExecutionMode::HostMediated
            };
            runtime
                .bind_switched_mode(mode)
                .map_err(|_| Error::Denied)?;
            self.lane.state = runtime.state().clone();
            prompt = self.imported.take().ok_or(Error::Stale)?;
            if let Some(reply) = manual {
                self.acknowledge_switch(reply);
            }
        }
    }
    fn prompt(&self, kind: Option<DraftKind>) -> Result<core::HandoffCapsule> {
        let (through, timeline_digest, instruction) = if let Some(kind) = kind {
            (0, String::new(), kind.instruction())
        } else if self.lane.utility.is_some() {
            (0, String::new(), "No tools or file access.")
        } else {
            let a = self.lane.active.clone();
            self.rt.store.db.call(move |db| {
                let s = SessionSummary::get(db, &a.session_id)?;
                Ok((
                    s.last_seq.get(),
                    context::history(db, &s, &a.summary.bot_id)?,
                    handoff::instruction(
                        db,
                        &s,
                        &Bot::get(db, &a.summary.bot_id)?,
                        Some((&a.summary.backend_id, &a.summary.model_id)),
                    )?,
                ))
            })?
        };
        Ok(self.lane.prompt(through, timeline_digest, instruction))
    }
    fn max_tokens(&self) -> Result<u32> {
        let t = self.lane.active.summary.clone();
        self.rt
            .store
            .db
            .call(move |db| context::reserve(db, &t.backend_id, &t.model_id))
    }
    fn assemble_structured(
        &self,
        route: &providers::Route,
        tools: &[agent::ToolDefinition],
        capsule: &core::HandoffCapsule,
    ) -> Result<(context::assemble::AssembledPrompt, NativeTurnMeta)> {
        let a = self.lane.active.clone();
        let api = route.api;
        let endpoint = route.cache_key_endpoint().map(str::to_owned);
        let tools_owned: Vec<agent::ToolDefinition> = tools
            .iter()
            .map(|t| agent::ToolDefinition {
                name: t.name.clone(),
                schema: t.schema.clone(),
            })
            .collect();
        let ws_instr = self.lane.resources.workspace_instructions.clone();
        let diff_tail = self.lane.resources.diff_annotations_l3.clone();
        let goal = self.lane.text.clone();
        let intent = context::assemble::resolve_turn_intent(
            usize::try_from(self.round_index).unwrap_or(1),
            self.lane.draft.is_some() || self.lane.utility.is_some(),
            diff_tail.as_deref().is_some_and(|d| !d.is_empty()),
        );
        let through = capsule.manifest.high_watermark.get();
        let observed_at_ms = now().map_or(0, |n| n.get());
        let extras = self.extras.clone();
        let (mut assembled, native_ctx) = self.rt.store.db.write(move |db| {
            let s = SessionSummary::get(db, &a.session_id)?;
            let b = Bot::get(db, &a.summary.bot_id)?;
            let media = db
                .query_row(
                    "SELECT tokens FROM context_media WHERE session=? AND bot=? AND turn=?",
                    rusqlite::params![
                        a.session_id.as_str(),
                        a.summary.bot_id.as_str(),
                        a.turn_id.as_str()
                    ],
                    |r| r.get::<_, u32>(0),
                )
                .ok()
                .map_or(0, u64::from);
            let out = context::assemble::assemble(
                db,
                context::assemble::AssembleInput {
                    extras: Some(&extras),
                    session: &s,
                    bot: &b,
                    backend_id: &a.summary.backend_id,
                    model_id: &a.summary.model_id,
                    api,
                    endpoint: endpoint.as_deref(),
                    tools: &tools_owned,
                    workspace_instructions: ws_instr.as_deref(),
                    current_user_input: &goal,
                    through_seq: through,
                    observed_at_ms,
                    git_dirty_summary: None,
                    quota_warning: None,
                    citations: Vec::new(),
                    media_tokens: media,
                    diff_annotations_tail: diff_tail.as_deref(),
                    intent,
                },
            )?;
            if out.masked_through_seq.is_some() {
                context::cache::save_masked_through_seq(db, &a.session_id, out.masked_through_seq)?;
            }
            let perm = handoff::instruction(
                db,
                &s,
                &b,
                Some((&a.summary.backend_id, &a.summary.model_id)),
            )?;
            let ctx = NativeTurnMeta {
                workspace_bound: !matches!(s.workspace, WorkspaceScope::Unbound),
                is_group: matches!(s.target, SessionTarget::GroupChat { .. }),
                soul_markdown: b.soul.markdown,
                permission_guidance: (!perm.is_empty()).then(|| perm.to_owned()),
            };
            Ok((out, ctx))
        })?;
        if self.lane.state.epoch() != core::ExecutionEpoch::initial() {
            if !capsule.completed_tool_receipts.is_empty() || !capsule.decisions.is_empty() {
                let mut from_cap = agent::StructuredPrompt::from_capsule(capsule, &self.redactor)
                    .map_err(|_| Error::Denied)?;
                from_cap.prompt_cache_key = assembled.structured.prompt_cache_key;
                assembled.structured = from_cap;
            } else if assembled.structured.l2_compaction_summary.is_none()
                && assembled.structured.l2_turns.is_empty()
                && !capsule.timeline_digest.is_empty()
            {
                assembled.structured.l2_compaction_summary = Some(capsule.timeline_digest.clone());
            }
        }
        Ok((assembled, native_ctx))
    }
    fn native_compile_input(
        &self,
        assembled: &context::assemble::AssembledPrompt,
        meta: NativeTurnMeta,
        capsule: &core::HandoffCapsule,
    ) -> core::PromptCompileInput {
        let NativeTurnMeta {
            workspace_bound,
            is_group,
            soul_markdown,
            permission_guidance,
        } = meta;
        let (memories, plan_anchor, persona_overlay) = &assembled.native_extras;
        let is_custom =
            is_group || !core::is_placeholder_soul(&soul_markdown) || !memories.is_empty();
        let scenario = match (is_custom, workspace_bound) {
            (true, _) => core::PromptScenario::CustomBotOrGroup,
            (false, true) => core::PromptScenario::BoundWorkspace,
            (false, false) => core::PromptScenario::UnboundChat,
        };
        let mut history_parts: Vec<String> = assembled
            .structured
            .l2_compaction_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .into_iter()
            .collect();
        for t in &assembled.structured.l2_turns {
            let role = match t.role {
                agent::PromptTurnRole::User => "User",
                agent::PromptTurnRole::Assistant => "Assistant",
            };
            history_parts.push(format!("{role}: {}", t.content.trim()));
        }
        let timeline_digest = (!history_parts.is_empty())
            .then(|| history_parts.join("\n"))
            .or_else(|| {
                (self.lane.state.epoch() != core::ExecutionEpoch::initial()
                    && !capsule.timeline_digest.trim().is_empty())
                .then(|| capsule.timeline_digest.clone())
            });
        let (decisions, completed_receipts) =
            if self.lane.state.epoch() != core::ExecutionEpoch::initial() {
                (
                    capsule.decisions.clone(),
                    capsule
                        .completed_tool_receipts
                        .iter()
                        .map(|r| (r.tool_name.clone(), r.summary.clone()))
                        .collect(),
                )
            } else {
                (Vec::new(), Vec::new())
            };
        core::PromptCompileInput {
            scenario,
            workspace_bound,
            soul_markdown: Some(soul_markdown),
            memory_snippets: memories.clone(),
            workspace_instructions: self.lane.resources.workspace_instructions.clone(),
            permission_guidance,
            plan_anchor: plan_anchor.clone(),
            persona_overlay: persona_overlay.clone(),
            timeline_digest,
            decisions,
            completed_receipts,
            user_message: self.lane.text.clone(),
            ..Default::default()
        }
    }
    fn dispatch_fence(&self, state: &core::SwitchoverState) -> Result<agent::TurnDispatch> {
        Ok(agent::TurnDispatch {
            token: core::FencingToken::new(
                state.session_id(),
                state.bot_id(),
                state.turn_id(),
                state.epoch(),
            ),
            backend_id: state.active_backend_id().ok_or(Error::Stale)?,
            slot: state.active_slot_index().ok_or(Error::Stale)?,
            request: self.request_id,
            attempt: parse(&self.lane.attempt)?,
            membership_revision: core::MemberVersion::initial(),
        })
    }

    fn prepare(
        &mut self,
        runtime: &agent::TurnRuntime,
        prompt: core::HandoffCapsule,
    ) -> Result<Prepared> {
        #[cfg(test)]
        manual::test_barrier_hit(manual::BARRIER_PREPARE, &self.lane.active.session_id);
        if self.token.is_cancelled() {
            return Err(Error::Stale);
        }
        let state = runtime.state();
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Error::Denied)?;
        self.lane.resources.check(&self.rt.providers, &route.id)?;
        let regular = self.lane.draft.is_none() && self.lane.utility.is_none();
        let mut declarations = 0;
        let mut extra_tool_bytes = 0usize;
        self.extras = if regular && let Some(root) = &self.lane.resources.root {
            let root = root.to_work_root(self.lane.active.session_id.clone())?;
            p2::code_intel::extras(&self.rt.store, &root, &self.lane.text)
        } else {
            Default::default()
        };
        if regular {
            self.rt.providers.for_account(
                &self.rt.store,
                &self.lane.active.session_id,
                &self.lane.active.summary.bot_id,
            );
        }
        let native_agent = route.native();
        self.cache_meta = None;
        self.native_prompt = None;
        self.has_exact_usage = false;
        self.mcp_lazy = false;
        let mut structured_bytes = None;
        let (driver, transport): (Box<dyn agent::AgentDriver>, _) = match native_agent {
            Some(agent) => {
                if regular {
                    let (assembled, native_ctx) = self.assemble_structured(&route, &[], &prompt)?;
                    self.native_prompt =
                        Some(self.native_compile_input(&assembled, native_ctx, &prompt));
                    self.cache_meta = Some(assembled.meta);
                }
                native::driver_for(agent)?
            }
            None => {
                self.work_root = if regular {
                    self.lane
                        .resources
                        .root
                        .as_ref()
                        .map(|r| r.to_work_root(self.lane.active.session_id.clone()))
                        .transpose()?
                } else {
                    None
                };
                let mut driver = direct_for_turn(
                    &route,
                    self.max_tokens()?,
                    regular,
                    self.work_root.is_some(),
                );
                let group = regular
                    && crate::mcp::ade_server::GroupCoordBinding::capture(
                        &self.rt.store,
                        &self.lane.active.session_id,
                        &self.lane.active.summary.bot_id,
                    )?
                    .is_some();
                if group {
                    driver.tools.extend(tools::schema::group_tools());
                }
                let mcp_lazy = regular
                    && self
                        .rt
                        .store
                        .mcp_session_is_lazy(self.lane.active.session_id.as_str());
                self.mcp_lazy = mcp_lazy;
                if mcp_lazy {
                    driver.tools.extend(crate::mcp::exposure::lazy_meta_tools());
                }
                let full_decl = context::declarations(&driver)?;
                declarations = if self.work_root.is_some() || mcp_lazy || group {
                    let base = context::declarations(&direct(&route, self.max_tokens()?, regular))?;
                    extra_tool_bytes = full_decl.saturating_sub(base) as usize * 4;
                    base
                } else {
                    full_decl
                };
                if regular {
                    let (assembled, _) =
                        self.assemble_structured(&route, &driver.tools, &prompt)?;
                    assembled
                        .structured
                        .validate(&self.redactor)
                        .map_err(|e| match e {
                            hex_agent::AgentError::Budget | hex_agent::AgentError::TooLarge => {
                                Error::Rpc(ErrorCode::ContextOverflow)
                            }
                            _ => Error::Denied,
                        })?;
                    structured_bytes = Some(context::assemble::structured_rendered_len(
                        &assembled.structured,
                    ));
                    self.cache_meta = Some(assembled.meta);
                    (
                        Box::new(agent::StructuredDirectLlm {
                            backend: driver,
                            prompt: assembled.structured,
                        }),
                        core::BackendTransport::DirectLlm,
                    )
                } else {
                    (Box::new(driver), core::BackendTransport::DirectLlm)
                }
            }
        };
        if regular {
            let a = self.lane.active.clone();
            let attached = !self.lane.resources.items.is_empty();
            let bytes = match structured_bytes {
                Some(n) => {
                    self.lane
                        .resources
                        .host
                        .as_ref()
                        .ok_or(Error::Denied)?
                        .running()?;
                    n
                }
                None => self.lane.rendered_len(&prompt, &self.redactor)?,
            };
            self.rt.store.db.call(move |db| {
                context::check_rendered(
                    db,
                    &a.session_id,
                    &a.summary,
                    bytes.saturating_add(extra_tool_bytes),
                    attached,
                    Some(declarations),
                )
            })?;
        }
        let native = native_agent.is_some();
        if self.token.is_cancelled() {
            return Err(Error::Stale);
        }
        if let Some(agent) = native_agent {
            self.cwd = Some(NativeDirectory::prepare(
                agent,
                route.live_probe().is_some_and(|v| v.direct()),
                self.lane.resources.root.as_ref(),
                &self.rt.store,
                &self.lane.active.session_id,
            )?);
            self.stage_images()?;
        }
        let host = core::ExecutionHostId::local_host();
        let fence = self.dispatch_fence(state)?;
        let slot = state.chain().slot(fence.slot).ok_or(Error::Stale)?;
        let mut backend = agent::AgentBackend::new(
            fence.backend_id,
            host.clone(),
            "Approved provider",
            transport,
            slot.capabilities,
            if native {
                core::ExecutionMode::Opaque
            } else {
                core::ExecutionMode::HostMediated
            },
            slot.context_window_tokens,
        );
        self.rt
            .ledger
            .refresh_subscription(route.pool.parse().map_err(|_| Error::Invalid)?)?;
        let (mut auth, mut ready, protocol) =
            route.dispatch_readiness(route.live_probe().is_some_and(|l| l.direct()))?;
        if native && matches!(auth, agent::Auth::SignedOut | agent::Auth::Expired) {
            return Err(Error::Rpc(ErrorCode::AuthExpired));
        }
        if route.local_service()
            || (regular
                && route.service_id().is_some()
                && route.service_access_for_turn(false).is_ok()
                && ready != agent::Ready::Ready)
        {
            // This stateless transport is authorized for this reservation only.
            let lane = self.lane.clone();
            let grant = self.grant()?;
            self.rt
                .store
                .db
                .write(move |db| grant.advance(db, &lane, "reserved", "reserved"))?;
            if self
                .rt
                .ledger
                .fresh_subscription(route.pool.parse().map_err(|_| Error::Invalid)?)?
                .is_some_and(|sample| sample.hard_skip)
            {
                return Err(Error::Denied);
            }
            if !route.local_service() {
                auth = agent::Auth::Authenticated;
            }
            ready = agent::Ready::Ready;
        }
        backend.installation = core::InstallationAxis::Available;
        backend.auth = auth;
        backend.session_ready = ready;
        backend.protocol = protocol;
        self.through = safe(prompt.manifest.high_watermark.get())?;
        let spec = agent::OpenSpec {
            fence,
            backend,
            run: self.issuer.mint_run_ref(self.run, host),
            credential_ref: (!native).then(|| self.issuer.mint_secret_handle(&route.pool)),
            deadline_ms: open_deadline(self.now().as_u64(), regular),
            prompt,
        };
        let attr = agent::Attribution {
            record_id: core::UsageRecordId::from_uuid(uid()),
            account: None,
            workspace: None,
            domain: if self.lane.draft.is_some() {
                "draft".into()
            } else {
                "turn".into()
            },
            billing: core::BillingMode::UnknownPricing,
        };
        self.meter = Generation::new(self.now().as_u64());
        if self.token.is_cancelled() {
            return Err(Error::Stale);
        }
        Ok(Prepared {
            spec,
            driver,
            attr,
            native,
        })
    }
    fn refund_unsent(&self, native: bool, observed: &Observation) -> Result<()> {
        if self.dispatched && !native && !observed.submitted {
            let request = self.request_id.to_string();
            self.rt
                .store
                .db
                .write(move |db| spend::settle(db, &request, Some(0)))?;
            self.rt.changes.notify();
        }
        Ok(())
    }
    fn begin_turn_shadow_checkpoint(&mut self, native: bool) -> Result<()> {
        let regular = self.lane.draft.is_none() && self.lane.utility.is_none();
        if !regular {
            return Ok(());
        }
        let workspace_path = if let Some(root) = self.work_root.as_ref() {
            Some(root.path().to_path_buf())
        } else if let Some(root) = self.lane.resources.root.as_ref() {
            Some(
                root.to_work_root(self.lane.active.session_id.clone())?
                    .path()
                    .to_path_buf(),
            )
        } else {
            None
        };
        let Some(ws_path) = workspace_path else {
            return Ok(());
        };
        let sid = self.lane.active.session_id.clone();
        // A host-mediated, read-only specialist without MCP cannot write the
        // worktree. The pinned bot revision is checked again at tool admission.
        let direct = !native && !self.mcp_lazy;
        let turn = self.lane.active.turn_id.clone();
        let (mode, workspace_scope_id) = self.rt.store.db.call(move |db| {
            if direct
                && let Some(wave) = CoordinatorWaveState::find(db, &sid)?
                && let Some(peer) = wave.batch.iter().find(|p| p.turn.as_ref() == Some(&turn))
            {
                let bot = Bot::get(db, &peer.bot)?;
                require(peer.bot_rev == bot.soul.soul_rev)?;
                if bot.tool_permissions == ToolPermissionProfile::ReadOnly {
                    return Ok((core::SessionPermissionMode::ReadOnlyPlan, None));
                }
            }
            let mode = approval::effective_session_permission(db, &sid)?;
            if direct && mode == core::SessionPermissionMode::ReadOnlyPlan {
                return Ok((mode, None));
            }
            let session = SessionSummary::get(db, &sid)?;
            Ok((mode, session.workspace.scope_id().cloned()))
        })?;
        if direct && mode == core::SessionPermissionMode::ReadOnlyPlan {
            return Ok(());
        }
        let canonical = ws_path.canonicalize()?;
        let v2_root = crate::upgrade::data_root(&self.rt.store.root).to_path_buf();
        let boundary = TurnShadowBoundary::begin(BeginShadowSpec {
            logs: self.services.approvals.logs.as_deref(),
            lane: &self.lane,
            v2_root: &v2_root,
            canonical: &canonical,
            store_db: &self.rt.store,
            session_id: &self.lane.active.session_id,
            turn_id: &self.lane.active.turn_id,
            workspace_scope_id,
            opaque_exec_occurred: native,
            cancel: &self.token,
        })?;
        self.shadow.set_host_managed(true);
        let boundary = std::sync::Arc::new(std::sync::Mutex::new(boundary));
        self.services.approvals.shadow = Some(std::sync::Arc::downgrade(&boundary));
        self.shadow_boundary = Some(boundary);
        Ok(())
    }

    fn clear_pending_shadow_record(&self) -> Result<()> {
        let key = self.lane.active.turn_id.as_str().to_owned();
        self.rt.store.db.write(move |db| {
            db.execute(
                "DELETE FROM wire_records WHERE kind=?1 AND id=?2",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key],
            )?;
            Ok(())
        })
    }

    fn record_shadow_interrupted(&self, boundary: &TurnShadowBoundary, reason: &str) -> Result<()> {
        let key = self.lane.active.turn_id.as_str().to_owned();
        let reason_owned = reason.to_owned();
        let interrupted_at_ms = now()?;
        let session_id = self.lane.active.session_id.clone();
        let turn_id = self.lane.active.turn_id.clone();
        let bot_id = self.lane.active.summary.bot_id.clone();
        let backend_id = self.lane.active.summary.backend_id.clone();
        let attempt_epoch = self.lane.active.summary.attempt_epoch;
        let fallback = InterruptedShadowRecord {
            state: ShadowTurnState::Interrupted,
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            workspace_scope_id: boundary.workspace_scope_id.clone(),
            root_identity: boundary.root_identity.clone(),
            workspace_dir: boundary.workspace_dir.clone(),
            generation: boundary.generation.clone(),
            pre_checkpoint_ref: boundary.pre.commit_oid.clone(),
            pre_tree_sha: boundary.pre.tree_oid.clone(),
            opaque_exec_occurred: true,
            attributed_post_digests: None,
            reason: Some(reason_owned.clone()),
            started_at_ms: boundary.started_at_ms,
            interrupted_at_ms: Some(interrupted_at_ms),
        };
        self.rt.store.db.write(move |db| {
            use rusqlite::OptionalExtension;
            let existing: Option<String> = db
                .query_row(
                    "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
                    rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key],
                    |r| r.get(0),
                )
                .optional()?;
            let mut record = existing
                .and_then(|raw| serde_json::from_str::<InterruptedShadowRecord>(&raw).ok())
                .unwrap_or(fallback);
            record.state = ShadowTurnState::Interrupted;
            record.reason = Some(reason_owned);
            record.interrupted_at_ms = Some(interrupted_at_ms);
            let body = json(&record)?;
            db.execute(
                "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, key, body],
            )?;
            if let Ok(Some(session)) = SessionSummary::find(db, &session_id) {
                ensure_unknown_review_checkpoint(
                    db,
                    &session,
                    &turn_id,
                    &bot_id,
                    &backend_id,
                    attempt_epoch,
                )?;
            }
            Ok(())
        })?;
        SHADOW_INTERRUPTED_RECORDS.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.rt.changes.notify();
        Ok(())
    }

    /// Unified turn-boundary checkpoint finalization (`INV-ADE-21, 22`).
    ///
    /// - When `writer_quiesced == true` (all writers / child process groups reaped and write
    ///   authority revoked), captures Post once and clears the `Pending` record strictly BEFORE
    ///   releasing `WorktreeWriteGuard`; if Post fails, transitions `Pending -> Interrupted`
    ///   while still holding `WorktreeWriteGuard` and fails closed (`Error::OutcomeUnknown`).
    /// - When `writer_quiesced == false` (unconfirmed exit, teardown timeout, or error abort),
    ///   NEVER invokes `capture_post_turn`; holds `WorktreeWriteGuard` until the record is
    ///   durably transitioned `Pending -> Interrupted`, then releases it.
    pub(super) fn finish_turn_shadow_checkpoint(
        &mut self,
        writer_quiesced: bool,
        reason: &str,
    ) -> Result<()> {
        self.finish_turn_shadow_checkpoint_with_diff(writer_quiesced, reason)
            .map(drop)
    }

    pub(super) fn finish_turn_shadow_checkpoint_with_diff(
        &mut self,
        writer_quiesced: bool,
        reason: &str,
    ) -> Result<Vec<String>> {
        self.shadow.set_host_managed(false);
        let Some(boundary) = self.shadow_boundary.take() else {
            return Ok(vec![]);
        };
        self.services.approvals.shadow = None;
        let mut boundary = boundary.lock().map_err(|_| Error::Stopped)?;
        if !writer_quiesced {
            self.record_shadow_interrupted(&boundary, reason)?;
            return Ok(vec![]);
        }
        let id = self.lane.active.turn_id.as_str();
        // Questionnaires yield the writer itself. begin() revalidates it on return.
        let post = if reason == "question_wait" {
            boundary.pause_for_human().and_then(|paused| {
                require(paused)?;
                boundary.capture_post(id)
            })
        } else {
            boundary.capture_post(id)
        };
        match post {
            Ok(post) => {
                let mut paths = Vec::new();
                if post.changed && reason == "native_failure" {
                    let shield = self
                        .lane
                        .resources
                        .root
                        .as_ref()
                        .and_then(|r| r.to_work_root(self.lane.active.session_id.clone()).ok())
                        .and_then(|r| r.shield().ok());
                    // A filtered or unparseable diff must still prevent replay.
                    if let Ok(files) = boundary.store.diff_turn(id) {
                        for file in files {
                            let rel = file.entry.relative_path;
                            if !paths.contains(&rel)
                                && !tools::is_protected_workspace_metadata_path(&rel)
                                && w3_work::files::validate_rel_path(&rel).is_ok()
                                && self.guard(&rel).is_ok()
                                && !rel.chars().any(char::is_control)
                                && shield.as_ref().is_some_and(|sh| {
                                    tools::check_ancestors_and_file(sh, &rel, false).is_ok()
                                })
                            {
                                paths.push(rel);
                                if paths.len() == 64 {
                                    break;
                                }
                            }
                        }
                    }
                    if paths.is_empty() {
                        paths.push("[redacted]".into());
                    }
                }
                self.clear_pending_shadow_record()?;
                Ok(paths)
            }
            Err(_) => {
                let persist_res = self.record_shadow_interrupted(&boundary, "post_capture_failed");
                drop(boundary);
                persist_res?;
                Err(Error::OutcomeUnknown)
            }
        }
    }

    fn request(
        &mut self,
        runtime: &mut agent::TurnRuntime,
        prompt: core::HandoffCapsule,
    ) -> Result<agent::Stop> {
        let Prepared {
            spec,
            driver,
            attr,
            native,
        } = self.prepare(runtime, prompt)?;
        let outcome = self.run_request_within_shadow(runtime, spec, driver, attr, native);
        if self.shadow_boundary.is_some() {
            let unknown = self
                .unknown_side_effect
                .load(std::sync::atomic::Ordering::Acquire);
            let pre_launch_abort = native && !self.native_spawn_attempted;
            let direct_quiesced = (!native || pre_launch_abort) && !unknown;
            let reason = if pre_launch_abort {
                "native_pre_launch_aborted"
            } else {
                "early_abort"
            };
            self.finish_turn_shadow_checkpoint(direct_quiesced, reason)
                .map_err(|_| Error::OutcomeUnknown)?;
        }
        outcome
    }

    fn run_request_within_shadow(
        &mut self,
        runtime: &mut agent::TurnRuntime,
        mut spec: agent::OpenSpec,
        driver: Box<dyn agent::AgentDriver>,
        attr: agent::Attribution,
        native: bool,
    ) -> Result<agent::Stop> {
        let token = self.token.clone();
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Error::Denied)?;
        if native
            && !route
                .live_probe()
                .is_some_and(|v| v.direct() && !v.report.legacy_codex)
            && self.lane.draft.is_none()
            && self.lane.utility.is_none()
        {
            let sid = self.lane.active.session_id.clone();
            if self.rt.store.db.call(move |db| {
                Ok(group_tasks::coordinator::group(db, &SessionSummary::get(db, &sid)?)?.is_some())
            })? {
                return Err(Error::Rpc(ErrorCode::Unsupported));
            }
        }
        if let Some(proof) = route.live_probe()
            && self.lane.resources.root.is_none()
            && !proof.direct()
        {
            return Err(Error::Rpc(ErrorCode::BackendBlocked));
        }
        let plan = if native
            && (self.lane.resources.root.is_some()
                || route.live_probe().is_some_and(|v| v.direct()))
        {
            self.native_plan(&route)
        } else {
            Ok(None)
        };
        if let Err(Error::Protocol(e)) = &plan
            && native_shield_refusal(e)
        {
            return Err(Error::Protocol(e.clone()));
        }
        // Other failed plans still need the serialized pre-launch abort checkpoint.
        if self.shadow_boundary.is_none()
            && !matches!(&plan, Ok(Some(p)) if p.sandboxed_read_only())
        {
            self.begin_turn_shadow_checkpoint(native)?;
        }
        // Waiting for the worktree guard does not consume the runtime open budget.
        let regular = self.lane.draft.is_none() && self.lane.utility.is_none();
        spec.deadline_ms = open_deadline(self.now().as_u64(), regular);
        if let Some(plan) = plan? {
            let res = self.request_native(runtime, spec, driver.as_ref(), attr, plan);
            return match res {
                Ok(stop) => {
                    self.finish_turn_shadow_checkpoint(true, "native_completed")?;
                    Ok(stop)
                }
                Err(err) => {
                    let pre_launch_abort = !self.native_spawn_attempted
                        && !self
                            .unknown_side_effect
                            .load(std::sync::atomic::Ordering::Acquire);
                    let reason = if pre_launch_abort {
                        "native_pre_launch_aborted"
                    } else {
                        "native_unconfirmed_or_failed"
                    };
                    if self
                        .finish_turn_shadow_checkpoint(pre_launch_abort, reason)
                        .is_err()
                    {
                        return Err(Error::OutcomeUnknown);
                    }
                    Err(err)
                }
            };
        }
        let mut observed = Observation::default();
        let result = runtime
            .open_live(self, driver.as_ref(), spec, attr, token)
            .map_err(|_| Error::Denied)?
            .run_blocking(&mut observed);
        if native {
            self.native_spawn_attempted = true;
        }
        if observed.redaction_blocked {
            self.mark_redaction_blocked();
        }
        self.coalescer.close();
        self.lease.take();
        self.refund_unsent(native, &observed)?;
        let auth_rejected = is_http_auth_rejection(native, observed.status, &result);
        if auth_rejected {
            self.control.block_partial(&self.token);
        }
        if auth_rejected && let Some(service_id) = route.service_id().cloned() {
            let providers = self.rt.providers.clone();
            let updated = self.rt.store.db.call(move |db| {
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let changed = services::mark_auth_failed(&tx, &service_id, now()?)?;
                if changed {
                    providers.commit(tx)?;
                }
                Ok(changed)
            });
            if matches!(updated, Ok(true)) {
                self.rt.changes.notify();
            }
        }
        if route.local_service() && !matches!(&result, Ok(agent::Stop::Completed)) {
            route.observed(false);
            self.rt.changes.notify();
        }
        let unknown = self
            .unknown_side_effect
            .load(std::sync::atomic::Ordering::Acquire);
        if let Some(audit) = observed.effort
            && audit.requested != audit.encoded
        {
            if self
                .finish_turn_shadow_checkpoint(!native && !unknown, "effort_mismatch")
                .is_err()
            {
                return Err(Error::OutcomeUnknown);
            }
            return Err(Error::Denied);
        }
        let mut native_quiesced = !native && !unknown;
        if native {
            let Some(group) = self.token.group_exit() else {
                self.finish_turn_shadow_checkpoint(false, "native_missing_group_exit")
                    .map_err(|_| Error::OutcomeUnknown)?;
                return Err(Error::OutcomeUnknown);
            };
            if !(group.leader_reaped
                && group.group == agent::live::Cleanup::Confirmed
                && group.code == Some(0))
            {
                if self
                    .finish_turn_shadow_checkpoint(false, "native_cleanup_unconfirmed")
                    .is_err()
                {
                    return Err(Error::OutcomeUnknown);
                }
                return Err(Error::Denied);
            }
            native_quiesced = !unknown;
        }
        match result {
            Ok(stop) => {
                let quiesced = native_quiesced && (!native || stop == agent::Stop::Completed);
                self.finish_turn_shadow_checkpoint(
                    quiesced,
                    if quiesced {
                        "turn_completed"
                    } else {
                        "turn_non_completed"
                    },
                )?;
                Ok(stop)
            }
            Err(agent_err) => {
                if self
                    .finish_turn_shadow_checkpoint(!native && !unknown, "turn_stopped")
                    .is_err()
                {
                    return Err(Error::OutcomeUnknown);
                }
                let explicit_redaction =
                    self.redaction_blocked.replace(false) || observed.redaction_blocked;
                // Session::abort sends Cancel through an already fenced HTTP port.
                // Its Denied must not replace the cancellation with a policy failure.
                if !native
                    && !unknown
                    && self.token.is_cancelled()
                    && agent_err == agent::AgentError::Denied
                    && !explicit_redaction
                    && self.last_guard_error.get().is_none()
                {
                    return Err(Error::Stale);
                }
                Err(self.classify_agent_error(agent_err, explicit_redaction))
            }
        }
    }

    pub(super) fn record_guard_error(&self, code: ErrorCode) {
        self.last_guard_error.set(Some(code));
    }

    pub(super) fn mark_redaction_blocked(&self) {
        self.control.block_partial(&self.token);
        self.redaction_blocked.set(true);
        self.last_guard_error
            .set(Some(ErrorCode::SecretRedactionBlocked));
    }

    fn classify_agent_error(&self, err: agent::AgentError, explicit_redaction: bool) -> Error {
        map_agent_error(err, self.last_guard_error.take(), explicit_redaction)
    }

    /// Atomically preserves completed DirectLlm tool receipts (both `ReadChip` and
    /// `WriteOrCommandCard`) plus any already-generated partial text into `wire_timeline`
    /// BEFORE `fail_with_message` appends the error `SystemNotice` (`INV-D81-06`).
    fn preserve_direct_failure_receipts(&mut self) {
        if !self.dispatched
            || self
                .unknown_side_effect
                .load(std::sync::atomic::Ordering::Acquire)
            || self.token.is_cancelled()
                && !self
                    .services
                    .shutting_down
                    .load(std::sync::atomic::Ordering::Acquire)
            || self.cwd.is_some()
            || self.lane.draft.is_some()
            || self.lane.utility.is_some()
        {
            return;
        }
        let collected = self
            .emitted_tool_receipts
            .lock()
            .map(|list| list.clone())
            .unwrap_or_default();
        let lane_receipt = self.lane.receipt.clone();
        let preserved_output = self.take_visible_output();
        let turn_id = self.lane.active.turn_id.clone();
        let through = self.through;
        let wrote = self.write_failure(preserved_output, None, move |db, output| {
            let Ok(active) = Active::get(db, &turn_id) else {
                return Ok(false);
            };
            recover_failure_projection(
                db,
                &active,
                through,
                collected.clone(),
                lane_receipt.clone(),
                output,
            )
        });
        if matches!(wrote, Ok(true)) {
            self.rt.changes.notify();
        }
    }

    fn write_failure<T: Send + 'static>(
        &self,
        output: project::VisibleOutput,
        lease: Option<&TurnCancel>,
        publish: impl Fn(&Connection, &project::VisibleOutput) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let token = self.token.clone();
        let lease = lease.cloned();
        let unknown = self.unknown_side_effect.clone();
        self.rt.store.db.write_transaction(move |tx| {
            commit_failure(tx, output, &token, lease.as_ref(), &unknown, publish)
        })
    }
}

// A lost publication fence drops only speculative text. Keep independently verified receipts.
fn commit_failure<T>(
    tx: rusqlite::Transaction<'_>,
    mut output: project::VisibleOutput,
    token: &TurnCancel,
    lease: Option<&TurnCancel>,
    unknown: &std::sync::atomic::AtomicBool,
    publish: impl Fn(&Connection, &project::VisibleOutput) -> Result<T>,
) -> Result<T> {
    use zeroize::Zeroize;
    tx.execute_batch("SAVEPOINT failure_partial")?;
    let mut result = publish(&tx, &output)?;
    let guards = TurnCancel::publication_guards(&mut vec![token], &mut lease.into_iter().collect());
    if !output.text.is_empty()
        && (guards.is_none() || unknown.load(std::sync::atomic::Ordering::Acquire))
    {
        tx.execute_batch("ROLLBACK TO failure_partial")?;
        output.text.zeroize();
        result = publish(&tx, &output)?;
    }
    tx.commit()?;
    drop(guards);
    Ok(result)
}

fn recover_failure_projection(
    db: &Connection,
    active: &Active,
    through: SafeU64,
    collected: Vec<ToolReceiptSummary>,
    lane: Option<ToolReceiptSummary>,
    output: &project::VisibleOutput,
) -> Result<bool> {
    let mut emitted = emitted_tool_receipts_for_turn(db, &active.session_id, &active.turn_id)?;
    let seen: std::collections::HashSet<_> = emitted.iter().map(|r| r.call_id.clone()).collect();
    emitted.extend(collected);
    let (content, prior, _) =
        pending_projection(db, active, through, emitted, lane.as_ref(), output, None)?;
    if content.is_empty() {
        return Ok(false);
    }
    let TerminalContent { text, receipts, .. } = content;
    // A standalone failed probe already has its one ToolEvent.
    if prior.is_none()
        && text.trim().is_empty()
        && let [only] = receipts.as_slice()
        && only.tool_name == "count"
        && only.status == ToolExecutionStatus::Failed
        && seen.len() == 1
        && seen.contains(&only.call_id)
    {
        return Ok(false);
    }
    // Publishing a batch would replay events already visible to live subscribers.
    for receipt in &receipts {
        if !seen.contains(&receipt.call_id) {
            active.publish_tool(db, receipt.clone(), None)?;
        }
    }
    let t = &active.summary;
    let mut session = SessionSummary::get(db, &active.session_id)?;
    sessions::append(
        db,
        &mut session,
        TimelineEntryKind::AssistantMessage {
            interrupted: true,
            full_text_bytes: None,
            full_text_sha256: None,
            bot_id: t.bot_id.clone(),
            turn_id: t.turn_id.clone(),
            attempt_epoch: t.attempt_epoch,
            backend_id: t.backend_id.clone(),
            model_id: t.model_id.clone(),
            text,
            reasoning_summary: None,
            tool_receipts: receipts,
            routing_rationale: None,
        },
    )?;
    Ok(true)
}

// Approval cards can commit before the model's terminal frame. Both terminal
// paths subtract durable call IDs and visible text independently, before capping.
fn pending_projection<'a>(
    db: &Connection,
    active: &Active,
    through: SafeU64,
    mut emitted: Vec<ToolReceiptSummary>,
    lane: Option<&ToolReceiptSummary>,
    visible: &'a project::VisibleOutput,
    completion: Option<&Lane>,
) -> Result<(TerminalContent, Option<SafeU64>, &'a str)> {
    // A completion must fail if validation is lost. A recovery must still
    // persist its sibling receipts without including the rejected body.
    let validate = |text: &str| -> Result<bool> {
        match visible.check(text) {
            Ok(()) => Ok(true),
            Err(_) if completion.is_none() => Ok(false),
            Err(e) => Err(e),
        }
    };
    let mut output = if validate(&visible.text)? {
        visible.text.as_str()
    } else {
        ""
    };
    let mut prior = None;
    let mut written = std::collections::HashSet::new();
    let mut stmt =
        db.prepare("SELECT body FROM wire_timeline WHERE session=? AND seq>? ORDER BY seq")?;
    for body in stmt.query_map(
        rusqlite::params![active.session_id.as_str(), through.get() as i64],
        |row| row.get::<_, String>(0),
    )? {
        let entry = sessions::history_entry(db, &active.session_id, body?)?;
        if matches!(&entry.kind,TimelineEntryKind::UserMessage{steered_turn_id:Some(id),..} if id==&active.turn_id)
        {
            output = output.trim_start_matches('\n');
        }
        if let TimelineEntryKind::AssistantMessage {
            turn_id,
            attempt_epoch,
            text,
            tool_receipts,
            ..
        } = entry.kind
            && turn_id == active.turn_id
        {
            if attempt_epoch == active.summary.attempt_epoch
                && (!text.trim().is_empty() || !tool_receipts.is_empty())
            {
                prior = Some(entry.seq);
            }
            written.extend(tool_receipts.into_iter().map(|r| r.call_id));
            if attempt_epoch == active.summary.attempt_epoch && !text.is_empty() {
                if let Some(rest) = output.strip_prefix(&text) {
                    output = rest;
                } else if text
                    .strip_suffix("… [truncated]")
                    .is_some_and(|prefix| output.starts_with(prefix))
                {
                    output = "";
                }
            }
        }
    }
    if output.trim().is_empty() || (output.len() != visible.text.len() && !validate(output)?) {
        output = "";
    }
    // An effect already has durable evidence. Only project its card alongside real text.
    if output.is_empty() {
        written.extend(active.effects(db)?.into_iter().map(|r| r.call_id));
    }
    let mut settled =
        tools::approval_broker::settled_receipts_for_turn(db, &active.session_id, &active.turn_id)?;
    let pending = |r: &ToolReceiptSummary| !written.contains(&r.call_id);
    emitted.retain(pending);
    settled.retain(pending);
    let remaining = MAX_TERMINAL_RECEIPTS.saturating_sub(written.len());
    let lane = lane.filter(|r| pending(r));
    let merged = merge_receipts(emitted, settled, lane.cloned(), remaining);
    let mut content = bound_content(
        active,
        merged,
        output,
        lane.map(|r| r.call_id.as_str()),
        completion,
    )?;
    if let Some(fold) = &content.reasoning
        && (visible.check(&fold.summary_text).is_err()
            || w3_work::inspect(&fold.summary_text).is_err())
    {
        content.reasoning = None;
    }
    Ok((content, prior, output))
}

pub(super) fn emitted_tool_receipts_for_turn(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Vec<ToolReceiptSummary>> {
    let topic = json(&StreamTopic::SessionTimeline {
        session_id: session_id.clone(),
    })?;
    // The topic/seq primary key lets us stop at this turn's start instead
    // of materializing the session's history in the terminal write transaction.
    let mut stmt = db.prepare("SELECT body FROM wire_log WHERE topic=? ORDER BY seq DESC")?;
    let mut events = Vec::new();
    for raw in stmt.query_map([topic], |row| row.get::<_, String>(0))? {
        let Ok(StreamPayload::SessionDelta { delta }) = decode::<StreamPayload>(raw?) else {
            continue;
        };
        match delta {
            StreamDeltaEvent::TurnStarted { turn_id: tid, .. } if tid == *turn_id => break,
            StreamDeltaEvent::ToolEvent {
                turn_id: tid,
                receipt,
                ..
            } if tid == *turn_id => events.push(receipt),
            _ => {}
        }
    }
    let mut out: Vec<ToolReceiptSummary> = Vec::new();
    for receipt in events.into_iter().rev() {
        if let Some(slot) = out.iter_mut().find(|r| r.call_id == receipt.call_id) {
            if slot.status == ToolExecutionStatus::Committed
                && receipt.status == slot.status
                && receipt.tool_name == slot.tool_name
                && slot.digest.is_none()
                && receipt
                    .digest
                    .as_ref()
                    .is_some_and(|d| d.as_str() == "settled")
            {
                slot.digest = receipt.digest;
            } else if !terminal_receipt(slot) {
                // Keep the host approval identity alongside its executor's final status.
                if matches!(
                    (slot.tool_name.as_str(), receipt.tool_name.as_str()),
                    ("native_command", "run_shell") | ("native_write", "apply_patch")
                ) && matches!(
                    slot.payload,
                    Some(ToolReceiptPayload::Approval {
                        resolution: Some(_),
                        ..
                    })
                ) && terminal_receipt(&receipt)
                {
                    slot.status = receipt.status;
                    slot.summary = receipt.summary;
                    slot.digest =
                        (slot.status == ToolExecutionStatus::Committed).then(|| "settled".into());
                } else {
                    *slot = receipt;
                }
            }
        } else {
            out.push(receipt);
        }
    }
    Ok(out)
}

const MAX_TERMINAL_RECEIPTS: usize = 16;

pub(super) fn merge_emitted_and_settled(
    emitted: Vec<ToolReceiptSummary>,
    settled: Vec<ToolReceiptSummary>,
    lane_receipt: Option<ToolReceiptSummary>,
) -> Vec<ToolReceiptSummary> {
    merge_receipts(emitted, settled, lane_receipt, MAX_TERMINAL_RECEIPTS)
}

fn terminal_receipt(r: &ToolReceiptSummary) -> bool {
    r.status == ToolExecutionStatus::Failed
        || r.status == ToolExecutionStatus::Committed
        || r.status == ToolExecutionStatus::OutcomeUnknown
        || r.digest.as_ref().is_some_and(|d| d.as_str() == "settled")
}
// A host-only denial is visible in the timeline but must not evict execution evidence.
fn low_retention(r: &ToolReceiptSummary) -> bool {
    r.tier == ToolExecutionTier::ReadChip
        || (r.tier == ToolExecutionTier::WriteOrCommandCard
            && r.tool_name == "native_permission_denied"
            && r.status == ToolExecutionStatus::Failed
            && r.payload.is_none()
            && r.digest.is_none()
            && r.affected_target.is_none()
            && r.call_id.strip_prefix("denied:").is_some_and(|id| {
                Uuid::parse_str(id).is_ok_and(|v| v.get_version_num() == 7 && v.to_string() == id)
            })
            && matches!(r.summary.split_once(": "),Some(("SchemaRejected"|"ProtectedPathDenied"|"PolicyDenied"|"ReadOnlyPlanDenied",detail)) if !detail.is_empty()))
}

fn merge_receipts(
    emitted: Vec<ToolReceiptSummary>,
    settled: Vec<ToolReceiptSummary>,
    lane_receipt: Option<ToolReceiptSummary>,
    limit: usize,
) -> Vec<ToolReceiptSummary> {
    let mut settled_ids: std::collections::HashSet<String> =
        settled.iter().map(|r| r.call_id.clone()).collect();
    let lane_call_id = lane_receipt.as_ref().map(|r| r.call_id.clone());
    let mut settled = settled;
    // A direct shell decision and its Bash result share a call ID but carry distinct evidence.
    for decision in &mut settled {
        let Some(ToolReceiptPayload::Approval {
            approval_id,
            tool_name,
            resolution:
                Some(ToolApprovalResolution::ApprovedOnce | ToolApprovalResolution::ApprovedSession),
            ..
        }) = &decision.payload
        else {
            continue;
        };
        if decision.tool_name != "run_shell"
            || tool_name != "run_shell"
            || !emitted.iter().any(|r| {
                r.call_id == decision.call_id
                    && r.tool_name == decision.tool_name
                    && matches!(
                        r.status,
                        ToolExecutionStatus::Committed | ToolExecutionStatus::Failed
                    )
                    && matches!(r.payload, Some(ToolReceiptPayload::Bash { .. }))
            })
        {
            continue;
        }
        let mut id = format!("approval:{approval_id}");
        if let Some(prior) = emitted.iter().find(|r| {
            r.payload == decision.payload
                && r.call_id
                    .strip_prefix(&id)
                    .is_some_and(|suffix| suffix.bytes().all(|b| b == b':'))
        }) {
            id.clone_from(&prior.call_id);
        }
        while settled_ids.contains(&id)
            || lane_call_id.as_ref() == Some(&id)
            || emitted
                .iter()
                .any(|r| r.call_id == id && r.payload != decision.payload)
        {
            id.push(':');
        }
        settled_ids.insert(id.clone());
        decision.call_id = id;
    }
    let mut merged: Vec<ToolReceiptSummary> = Vec::with_capacity(emitted.len() + settled.len() + 1);
    // Start with the engine events, then fill missing approvals and the lane.
    for receipt in emitted.into_iter().chain(settled).chain(lane_receipt) {
        if let Some(slot) = merged.iter_mut().find(|r| r.call_id == receipt.call_id) {
            if !terminal_receipt(slot) {
                *slot = receipt;
            }
        } else {
            merged.push(receipt);
        }
    }
    while merged.len() > limit {
        // Evict oldest non-settled ReadChip receipts first so WriteOrCommandCard / approval
        // receipts and lane_receipt are never pushed out by exploration reads.
        if let Some(idx) = merged.iter().position(|r| {
            low_retention(r)
                && !settled_ids.contains(&r.call_id)
                && lane_call_id.as_deref() != Some(r.call_id.as_str())
        }) {
            merged.remove(idx);
        } else if let Some(idx) = merged
            .iter()
            .position(|r| lane_call_id.as_deref() != Some(r.call_id.as_str()))
        {
            merged.remove(idx);
        } else {
            merged.remove(0);
        }
    }
    merged
}

fn truncate_utf8_receipt_field(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    const ELLIPSIS: &str = "…";
    if max_bytes <= ELLIPSIS.len() {
        s.truncate(s.floor_char_boundary(max_bytes));
        return;
    }
    let cut = s.floor_char_boundary(max_bytes - ELLIPSIS.len());
    s.truncate(cut);
    s.push_str(ELLIPSIS);
}

fn truncate_opt_receipt_field(opt: &mut Option<String>, cap: usize, drop: bool) {
    if drop {
        *opt = None;
    } else if let Some(v) = opt {
        truncate_utf8_receipt_field(v, cap);
    }
}

fn shrink_receipt(r: &mut ToolReceiptSummary, cap: usize, drop_optional: bool) {
    truncate_utf8_receipt_field(&mut r.summary, cap);
    if let Some(t) = &mut r.affected_target {
        truncate_utf8_receipt_field(t, cap);
    }
    let Some(payload) = &mut r.payload else {
        return;
    };
    match payload {
        ToolReceiptPayload::Explore {
            op,
            path,
            pattern,
            excerpt,
            ..
        } => {
            truncate_utf8_receipt_field(op, cap);
            truncate_opt_receipt_field(path, cap, false);
            truncate_opt_receipt_field(pattern, cap, false);
            truncate_opt_receipt_field(excerpt, cap, drop_optional);
        }
        ToolReceiptPayload::FileEdit {
            path, diff_excerpt, ..
        } => {
            truncate_utf8_receipt_field(path, cap);
            truncate_opt_receipt_field(diff_excerpt, cap, drop_optional);
        }
        ToolReceiptPayload::Bash {
            command,
            cwd,
            stdout_tail,
            stderr_tail,
            ..
        } => {
            truncate_utf8_receipt_field(command, cap);
            truncate_opt_receipt_field(cwd, cap, false);
            truncate_opt_receipt_field(stdout_tail, cap, drop_optional);
            truncate_opt_receipt_field(stderr_tail, cap, drop_optional);
        }
        ToolReceiptPayload::Mcp {
            server,
            tool,
            input_summary,
            output_summary,
        } => {
            truncate_utf8_receipt_field(server, cap);
            truncate_utf8_receipt_field(tool, cap);
            truncate_opt_receipt_field(input_summary, cap, drop_optional);
            truncate_opt_receipt_field(output_summary, cap, drop_optional);
        }
        ToolReceiptPayload::Approval {
            tool_name,
            target,
            guardian_risk_note,
            ..
        } => {
            truncate_utf8_receipt_field(tool_name, cap);
            truncate_utf8_receipt_field(target, cap);
            truncate_opt_receipt_field(guardian_risk_note, cap, drop_optional);
        }
    }
}

// The receipt cap applies to the merged terminal list. Pending approvals
// already have individually admitted, actionable cards and are never evicted.
struct TerminalContent {
    text: String,
    receipts: Vec<ToolReceiptSummary>,
    reasoning: Option<ReasoningFold>,
}

impl TerminalContent {
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.receipts.is_empty()
    }
}

const ENTRY_LIMIT: usize = 32 * 1024;
const MIN_RECEIPT_BUDGET_BYTES: usize = 4 * 1024;
const ENTRY_SAFETY_MARGIN_BYTES: usize = 1024;
const TRUNCATED: &str = "… [truncated]";

// Count JSON bytes, not Unicode scalar values. Reserve the marker before
// choosing a boundary so the exact string can be checked before indexing.
fn clip_text(text: &str, budget: usize) -> Result<String> {
    if json(&text)?.len() <= budget + 2 {
        return Ok(text.to_owned());
    }
    let Some(mut left) = budget.checked_sub(TRUNCATED.len()) else {
        return Ok(String::new());
    };
    let mut end = 0;
    for c in text.chars() {
        let bytes = match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
            c if c < ' ' => 6,
            _ => c.len_utf8(),
        };
        if bytes > left {
            break;
        }
        left -= bytes;
        end += c.len_utf8();
    }
    Ok(format!("{}{TRUNCATED}", &text[..end]))
}

fn bound_content(
    active: &Active,
    receipts: Vec<ToolReceiptSummary>,
    text: &str,
    lane_call_id: Option<&str>,
    completion: Option<&Lane>,
) -> Result<TerminalContent> {
    let t = &active.summary;
    let mut reasoning = completion.and_then(|lane| lane.reasoning.clone());
    let probe = |fold: Option<ReasoningFold>| -> Result<usize> {
        // Reserve the largest possible sequence and timestamp for the receipt budget.
        Ok(json(&TimelineEntry {
            seq: SafeU64::MAX,
            session_id: active.session_id.clone(),
            timestamp_ms: SafeU64::MAX,
            kind: TimelineEntryKind::AssistantMessage {
                interrupted: false,
                full_text_bytes: None,
                full_text_sha256: None,
                bot_id: t.bot_id.clone(),
                turn_id: t.turn_id.clone(),
                attempt_epoch: t.attempt_epoch,
                backend_id: t.backend_id.clone(),
                model_id: t.model_id.clone(),
                text: String::new(),
                reasoning_summary: fold,
                tool_receipts: Vec::new(),
                routing_rationale: completion.and_then(|lane| lane.rationale.clone()),
            },
        })?
        .len())
    };
    let base = probe(reasoning.clone())?;
    let text_bytes = json(&text)?.len() - 2;
    let mut short = reasoning.clone();
    if let Some(fold) = short.as_mut() {
        // Only the optional public reasoning summary may be shortened.
        // Preserve the opening on a scalar boundary, with room for the full marker.
        let summary = &fold.summary_text;
        let end = summary.ceil_char_boundary(256.min(summary.len()));
        let budget = json(&&summary[..end])?.len() - 2 + TRUNCATED.len();
        fold.summary_text = clip_text(summary, budget)?;
    }
    let receipts = bound_persisted_receipts(
        receipts,
        lane_call_id,
        (base + text_bytes).min(probe(short.clone())? + 160),
        probe(short.clone())? + 160,
    )?;
    let receipt_bytes = json(&receipts)?.len() - 2;
    let excess = (base + text_bytes + receipt_bytes).saturating_sub(ENTRY_LIMIT);
    if excess > 0
        && let (Some(fold), Some(minimum)) = (reasoning.as_mut(), short)
    {
        let minimum_bytes = json(&minimum.summary_text)?.len() - 2;
        let budget = (json(&fold.summary_text)?.len() - 2)
            .saturating_sub(excess)
            .max(minimum_bytes);
        fold.summary_text = clip_text(&fold.summary_text, budget)?;
    }
    // Only sessions::encode_entry may split the answer, after assigning the real sequence.
    Ok(TerminalContent {
        text: text.to_owned(),
        receipts,
        reasoning,
    })
}

fn bound_persisted_receipts(
    mut receipts: Vec<ToolReceiptSummary>,
    lane_call_id: Option<&str>,
    entry_base_bytes: usize,
    entry_min_bytes: usize,
) -> Result<Vec<ToolReceiptSummary>> {
    if receipts.is_empty() {
        return Ok(receipts);
    }
    let hard_ceiling = ENTRY_LIMIT.saturating_sub(entry_min_bytes + ENTRY_SAFETY_MARGIN_BYTES);
    let budget = ENTRY_LIMIT
        .saturating_sub(entry_base_bytes)
        .max(MIN_RECEIPT_BUDGET_BYTES)
        .min(hard_ceiling);
    if json(&receipts)?.len() <= budget {
        return Ok(receipts);
    }
    for &(cap, drop_optional) in &[(512, false), (160, false), (64, true)] {
        for r in &mut receipts {
            shrink_receipt(r, cap, drop_optional);
        }
        if json(&receipts)?.len() <= budget {
            return Ok(receipts);
        }
    }
    while !receipts.is_empty() && json(&receipts)?.len() > budget {
        if let Some(idx) = receipts
            .iter()
            .position(|r| low_retention(r) && lane_call_id != Some(r.call_id.as_str()))
            .or_else(|| {
                receipts
                    .iter()
                    .position(|r| lane_call_id != Some(r.call_id.as_str()))
            })
        {
            receipts.remove(idx);
        } else {
            receipts.pop();
        }
    }
    Ok(receipts)
}

fn open_deadline(admitted_ms: u64, regular: bool) -> u64 {
    admitted_ms.saturating_add(turn_deadline_budget_ms(regular))
}

#[test]
fn inv_v415_sec1_01_open_budget_starts_at_writer_admission() {
    for admitted_ms in [0, 135_000, 200_000, 540_000] {
        assert_eq!(open_deadline(admitted_ms, true) - admitted_ms, 300_000);
    }
    assert_eq!(open_deadline(540_000, false), 600_000);
    assert_eq!(open_deadline(u64::MAX - 1, true), u64::MAX);
}

fn turn_deadline_budget_ms(regular: bool) -> u64 {
    if regular { 300_000 } else { 60_000 }
}

fn is_http_auth_rejection(
    native: bool,
    status: Option<u16>,
    result: &agent::Result<agent::Stop>,
) -> bool {
    !native
        && (matches!(status, Some(401 | 403))
            || matches!(
                result,
                Ok(agent::Stop::Failed(f))
                    if matches!(
                        f.code,
                        core::ProviderErrorCode::AuthUnknown401
                            | core::ProviderErrorCode::PermissionDenied403
                            | core::ProviderErrorCode::InvalidCredential
                            | core::ProviderErrorCode::AuthTokenExpired
                    )
            ))
}

// The reducer has already forbidden further attempts. Preserve the provider's terminal cause.
fn terminal_stop_error(stop: &Result<agent::Stop>) -> Error {
    let Ok(agent::Stop::Failed(signal)) = stop else {
        return Error::Stopped;
    };
    use hex_core::FailureKind as F;
    Error::Rpc(match core::classify_failure(signal).kind {
        F::BackendUnavailable | F::TransientError => ErrorCode::BackendUnavailable,
        F::Ambiguous
            if !signal.has_conflicting_evidence
                && matches!(
                    signal.code,
                    core::ProviderErrorCode::Unmapped {
                        http_status: Some(500..=599)
                    }
                ) =>
        {
            ErrorCode::BackendUnavailable
        }
        F::QuotaExhausted => ErrorCode::QuotaExhausted,
        F::RateLimited => ErrorCode::RateLimited,
        F::ContextOverflow => ErrorCode::ContextOverflow,
        F::AuthExpired => ErrorCode::AuthExpired,
        F::AuthRequired | F::InvalidCredential => ErrorCode::BackendBlocked,
        F::PolicyHardRefusal | F::Denied => ErrorCode::PolicyHardRefusal,
        F::PermissionDeniedByUser => ErrorCode::PermissionDeniedByUser,
        F::UserCancelled => ErrorCode::UserCancelled,
        F::UnknownSideEffectInFlight => ErrorCode::UnknownSideEffectInFlight,
        F::Ambiguous | F::Unverified => ErrorCode::BackendAmbiguous,
    })
}

fn native_shield_refusal(err: &ProtocolError) -> bool {
    err.code == ErrorCode::PolicyHardRefusal
        && err.details.as_deref().is_some_and(|v| {
            v.starts_with("native_hexignore_active:") || v.starts_with("native_hexignore_error:")
        })
}

fn worker_error_code(error: &Error) -> ErrorCode {
    match error {
        Error::Rpc(code) | Error::Public(code, _) => *code,
        Error::Protocol(err) => err.code,
        Error::OutcomeUnknown => ErrorCode::UnknownSideEffectInFlight,
        Error::Denied => ErrorCode::PolicyHardRefusal,
        Error::Stale => ErrorCode::StaleAttemptEpoch,
        Error::Timeout | Error::Eof | Error::Exhausted => ErrorCode::BackendUnavailable,
        Error::Io(_)
        | Error::Database(_)
        | Error::Stopped
        | Error::Invalid
        | Error::KeychainUnavailable
        | Error::CrossVolumeRenameBlocked => ErrorCode::Internal,
    }
}

fn worker_error_message(error: &Error) -> Option<String> {
    match error {
        Error::Protocol(err) if !err.message.trim().is_empty() => Some(err.message.clone()),
        Error::Public(_, msg) if !msg.trim().is_empty() => Some((*msg).to_owned()),
        _ => None,
    }
}

fn map_agent_error(
    err: agent::AgentError,
    guard_error: Option<ErrorCode>,
    explicit_redaction: bool,
) -> Error {
    if let Some(code) = guard_error {
        return Error::Rpc(code);
    }
    match err {
        agent::AgentError::TooLarge => Error::Rpc(ErrorCode::ContextOverflow),
        agent::AgentError::Denied if explicit_redaction => {
            Error::Rpc(ErrorCode::SecretRedactionBlocked)
        }
        agent::AgentError::AuthExpired => Error::Rpc(ErrorCode::AuthExpired),
        agent::AgentError::Denied => Error::Rpc(ErrorCode::PolicyHardRefusal),
        agent::AgentError::Conflict => Error::Rpc(ErrorCode::Conflict),
        agent::AgentError::Budget => Error::Rpc(ErrorCode::QuotaExhausted),
        agent::AgentError::InvalidFrame => Error::Rpc(ErrorCode::InvalidFrame),
        agent::AgentError::UnknownWrite => Error::OutcomeUnknown,
        agent::AgentError::Stale => Error::Stale,
        agent::AgentError::UnsupportedAttachment | agent::AgentError::Incompatible => {
            Error::Rpc(ErrorCode::Unsupported)
        }
        agent::AgentError::Unavailable | agent::AgentError::Timeout => {
            Error::Rpc(ErrorCode::BackendUnavailable)
        }
    }
}

pub(in crate::transport::wire) fn direct(
    route: &providers::Route,
    max_tokens: u32,
    with_tools: bool,
) -> agent::DirectLlmBackend {
    direct_for_turn(route, max_tokens, with_tools, false)
}

pub(in crate::transport::wire) fn direct_for_turn(
    route: &providers::Route,
    max_tokens: u32,
    with_tools: bool,
    with_workspace_coding_tools: bool,
) -> agent::DirectLlmBackend {
    let mut all_tools = if with_tools {
        let mut base = vec![
            agent::ToolDefinition {
                name: "count".into(),
                schema: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
            },
            tool::question_tool(),
            tool::approval_tool(),
        ];
        base.extend(tools::session_control_tools());
        base.extend(tools::schema::collaboration_tools(
            with_workspace_coding_tools,
        ));
        base
    } else {
        vec![]
    };
    if with_tools && with_workspace_coding_tools {
        all_tools.extend(tools::coding_tools());
    }
    agent::DirectLlmBackend {
        api: route.api,
        model: route.model.clone(),
        max_tokens,
        tools: all_tools,
    }
}

struct NativeTurnMeta {
    workspace_bound: bool,
    is_group: bool,
    soul_markdown: String,
    permission_guidance: Option<String>,
}

struct Prepared {
    spec: agent::OpenSpec,
    driver: Box<dyn agent::AgentDriver>,
    attr: agent::Attribution,
    native: bool,
}

#[cfg(test)]
mod shadow_publish_recheck_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn v45_direct_shell_projection_keeps_decision_and_execution() {
        use hex_protocol::{AutonomyTier, ToolApprovalResolution as Resolution};
        for (decision, status, exit) in [
            (Resolution::ApprovedOnce, ToolExecutionStatus::Committed, 0),
            (Resolution::ApprovedSession, ToolExecutionStatus::Failed, 7),
        ] {
            let id = Uuid::now_v7().to_string();
            let shell = ToolReceiptSummary {
                call_id: "direct".into(),
                tool_name: "run_shell".into(),
                tier: ToolExecutionTier::WriteOrCommandCard,
                status,
                summary: format!("exit {exit}"),
                digest: None,
                affected_target: Some("echo test".into()),
                payload: Some(ToolReceiptPayload::Bash {
                    command: "echo test".into(),
                    cwd: None,
                    exit_code: Some(exit),
                    duration_ms: None,
                    stdout_tail: Some("test".into()),
                    stderr_tail: None,
                }),
            };
            let approval = ToolReceiptSummary {
                status: ToolExecutionStatus::Running,
                summary: "approved".into(),
                payload: Some(ToolReceiptPayload::Approval {
                    approval_id: id.clone().into(),
                    tool_name: shell.tool_name.clone(),
                    target: "echo test".into(),
                    tier: AutonomyTier::L2,
                    requires_host_approval_receipt: false,
                    resolution: Some(decision),
                    guardian_verdict: None,
                    guardian_source: None,
                    guardian_risk_note: None,
                }),
                ..shell.clone()
            };
            let merge = |events| merge_emitted_and_settled(events, vec![approval.clone()], None);
            let mut expected = approval.clone();
            expected.call_id = format!("approval:{id}");
            let pair = vec![shell.clone(), expected.clone()];
            assert_eq!(merge(vec![shell.clone()]), pair);
            assert_eq!(merge(vec![approval.clone(), shell.clone()]), pair);
            assert_eq!(merge(vec![shell.clone(), approval.clone()]), pair);
            assert_eq!(merge(pair.clone()), pair);

            let collision = ToolReceiptSummary {
                call_id: expected.call_id.clone(),
                ..shell.clone()
            };
            let mut full = vec![shell.clone(), collision.clone()];
            full.extend((0..15).map(|i| ToolReceiptSummary {
                call_id: format!("read-{i}"),
                tool_name: "read_file".into(),
                tier: ToolExecutionTier::ReadChip,
                payload: None,
                ..shell.clone()
            }));
            let projected = merge(full);
            assert_eq!(projected.len(), MAX_TERMINAL_RECEIPTS);
            assert!(projected.contains(&shell) && projected.contains(&collision));
            assert!(
                projected
                    .iter()
                    .any(|r| r.call_id != collision.call_id && r.payload == approval.payload)
            );
            assert_eq!(merge(projected.clone()), projected);
            let retained: Vec<_> = projected
                .into_iter()
                .filter(|r| r.call_id != collision.call_id)
                .collect();
            assert_eq!(merge(retained.clone()), retained);
            let native = ToolReceiptSummary {
                tool_name: "native_command".into(),
                ..approval.clone()
            };
            assert_eq!(
                merge_emitted_and_settled(vec![shell.clone()], vec![native], None),
                vec![shell]
            );
        }
    }

    fn list_reconcile_leftovers(dir: &std::path::Path) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if name.starts_with(".hex-reconcile-") {
                out.push(name);
            }
        }
        Ok(out)
    }

    #[test]
    fn reopen_publish_time_recheck_aborts_on_concurrent_edit_without_overwriting() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let v2_root = tmp.path().join("v2");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&v2_root)?;
        std::fs::create_dir_all(&ws)?;
        std::fs::set_permissions(&v2_root, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o700))?;
        std::fs::write(ws.join("doc.txt"), "original pre content\n")?;

        let canonical = ws.canonicalize()?;
        let root_identity = workspace::fingerprint(&canonical)?;
        let store = crate::scm::ShadowCheckpointStore::open(&v2_root, &canonical)?;
        let pre = store.capture_pre_turn()?;

        // Attributed write commits to doc.txt
        let attr_bytes = b"attributed write v1\n";
        std::fs::write(canonical.join("doc.txt"), attr_bytes)?;
        let mut expected = WorkingTreeDiffs::new();
        expected.insert(
            "doc.txt".to_owned(),
            Some(core::sha256(attr_bytes).to_hex()),
        );

        let (pre_blobs, actual_diffs) =
            inspect_workspace_diffs_against_pre(store.git_dir(), &canonical, &pre.tree_oid)?;
        assert_eq!(actual_diffs, expected);

        // Concurrent human edit arrives STRICTLY AFTER temp file prepare+sync_all()
        // and BEFORE final verification + publish!
        let ws_for_hook = canonical.clone();
        let saw_staged_tmp = AtomicBool::new(false);
        let hook = |rel: &str| -> Result<()> {
            assert_eq!(rel, "doc.txt");
            let staged = list_reconcile_leftovers(&ws_for_hook)?;
            assert!(
                staged.iter().any(|n| n.starts_with(".hex-reconcile-tmp-")),
                "temp file must already be prepared & synced before hook fires: {staged:?}"
            );
            saw_staged_tmp.store(true, Ordering::Release);
            std::fs::write(ws_for_hook.join("doc.txt"), "concurrent human edit\n")?;
            Ok(())
        };

        let hooks = ReconcileTestHooks {
            before_publish: Some(&hook),
            after_quarantine: None,
        };
        let res = revert_verified_attributed_writes(
            store.git_dir(),
            &canonical,
            &root_identity,
            &pre_blobs,
            &expected,
            Some(&hooks),
        );
        assert!(saw_staged_tmp.load(Ordering::Acquire));
        assert!(matches!(res, Err(RevertFailure::Conflict { .. })));
        assert_eq!(
            std::fs::read_to_string(canonical.join("doc.txt"))?,
            "concurrent human edit\n",
            "publish-time re-verification MUST abort without overwriting concurrent edit"
        );
        assert!(
            list_reconcile_leftovers(&canonical)?.is_empty(),
            "conflict abort must leave 0 temp/quarantine files"
        );
        Ok(())
    }

    #[test]
    fn reopen_publish_time_recheck_aborts_delete_on_concurrent_edit() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let v2_root = tmp.path().join("v2");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&v2_root)?;
        std::fs::create_dir_all(&ws)?;
        std::fs::set_permissions(&v2_root, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o700))?;
        std::fs::write(ws.join("base.txt"), "base\n")?;

        let canonical = ws.canonicalize()?;
        let root_identity = workspace::fingerprint(&canonical)?;
        let store = crate::scm::ShadowCheckpointStore::open(&v2_root, &canonical)?;
        let pre = store.capture_pre_turn()?;

        // Interrupted turn created `created.txt` (absent in Pre)
        let created_bytes = b"created by turn\n";
        std::fs::write(canonical.join("created.txt"), created_bytes)?;
        let mut expected = WorkingTreeDiffs::new();
        expected.insert(
            "created.txt".to_owned(),
            Some(core::sha256(created_bytes).to_hex()),
        );

        let (pre_blobs, actual_diffs) =
            inspect_workspace_diffs_against_pre(store.git_dir(), &canonical, &pre.tree_oid)?;
        assert_eq!(actual_diffs, expected);

        let ws_for_hook = canonical.clone();
        let hook = |rel: &str| -> Result<()> {
            assert_eq!(rel, "created.txt");
            std::fs::write(
                ws_for_hook.join("created.txt"),
                "concurrent human edit on created\n",
            )?;
            Ok(())
        };

        let hooks = ReconcileTestHooks {
            before_publish: Some(&hook),
            after_quarantine: None,
        };
        let res = revert_verified_attributed_writes(
            store.git_dir(),
            &canonical,
            &root_identity,
            &pre_blobs,
            &expected,
            Some(&hooks),
        );
        assert!(matches!(res, Err(RevertFailure::Conflict { .. })));
        assert_eq!(
            std::fs::read_to_string(canonical.join("created.txt"))?,
            "concurrent human edit on created\n",
            "delete path MUST NOT delete concurrently edited file"
        );
        assert!(
            list_reconcile_leftovers(&canonical)?.is_empty(),
            "delete conflict abort must leave 0 temp/quarantine files"
        );
        Ok(())
    }

    #[test]
    fn reopen_publish_time_recheck_aborts_recreate_on_concurrent_file() -> Result<()> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let v2_root = tmp.path().join("v2");
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&v2_root)?;
        std::fs::create_dir_all(&ws)?;
        std::fs::set_permissions(&v2_root, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o700))?;
        std::fs::write(ws.join("deleted.txt"), "pre content\n")?;

        let canonical = ws.canonicalize()?;
        let root_identity = workspace::fingerprint(&canonical)?;
        let store = crate::scm::ShadowCheckpointStore::open(&v2_root, &canonical)?;
        let pre = store.capture_pre_turn()?;

        // Interrupted turn deleted `deleted.txt`
        std::fs::remove_file(canonical.join("deleted.txt"))?;
        let mut expected = WorkingTreeDiffs::new();
        expected.insert("deleted.txt".to_owned(), None);

        let (pre_blobs, actual_diffs) =
            inspect_workspace_diffs_against_pre(store.git_dir(), &canonical, &pre.tree_oid)?;
        assert_eq!(actual_diffs, expected);

        let ws_for_hook = canonical.clone();
        let saw_staged_tmp = AtomicBool::new(false);
        let hook = |rel: &str| -> Result<()> {
            assert_eq!(rel, "deleted.txt");
            let staged = list_reconcile_leftovers(&ws_for_hook)?;
            assert!(staged.iter().any(|n| n.starts_with(".hex-reconcile-tmp-")));
            saw_staged_tmp.store(true, Ordering::Release);
            std::fs::write(ws_for_hook.join("deleted.txt"), "human recreated file\n")?;
            Ok(())
        };

        let hooks = ReconcileTestHooks {
            before_publish: Some(&hook),
            after_quarantine: None,
        };
        let res = revert_verified_attributed_writes(
            store.git_dir(),
            &canonical,
            &root_identity,
            &pre_blobs,
            &expected,
            Some(&hooks),
        );
        assert!(saw_staged_tmp.load(Ordering::Acquire));
        assert!(matches!(res, Err(RevertFailure::Conflict { .. })));
        assert_eq!(
            std::fs::read_to_string(canonical.join("deleted.txt"))?,
            "human recreated file\n",
            "recreate path MUST NOT clobber concurrently created file"
        );
        assert!(
            list_reconcile_leftovers(&canonical)?.is_empty(),
            "recreate conflict abort must leave 0 temp/quarantine files"
        );
        Ok(())
    }

    #[test]
    fn shadow_attribution_and_opaque_exec_fail_closed_on_sqlite_read_and_zero_row_update()
    -> Result<()> {
        let dir = tempfile::tempdir_in("/tmp")?;
        let store = Store::open(dir.path())?;

        let turn_id = TurnId::new("t-failclosed-1");
        let rec = InterruptedShadowRecord {
            state: ShadowTurnState::Pending,
            session_id: SessionId::new("s-failclosed-1"),
            turn_id: turn_id.clone(),
            workspace_scope_id: None,
            root_identity: "1:2:abc".into(),
            workspace_dir: "/tmp/ws".into(),
            generation: Some("g1".into()),
            pre_checkpoint_ref: "a".repeat(40),
            pre_tree_sha: "b".repeat(40),
            opaque_exec_occurred: false,
            attributed_post_digests: None,
            reason: None,
            started_at_ms: SafeU64::new(1).map_err(|_| Error::Invalid)?,
            interrupted_at_ms: None,
        };
        let raw_body = json(&rec)?;
        let tid_key = turn_id.as_str().to_owned();
        store.db.write(move |db| {
            db.execute(
                "INSERT INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, tid_key, raw_body],
            )?;
            // Trigger makes UPDATE silently affect 0 rows while preserving the Pending row.
            db.execute_batch(
                "CREATE TRIGGER test_zero_row_shadow_update \
                 BEFORE UPDATE ON wire_records \
                 BEGIN SELECT RAISE(IGNORE); END;",
            )?;
            Ok(())
        })?;

        // 1. Zero-row UPDATE must fail closed (`Err(Error::OutcomeUnknown)`), NOT `Ok(())`,
        //    and the existing `Pending` row must remain intact!
        let attr_zero = record_turn_shadow_managed_writes(
            &store,
            &turn_id,
            &[("doc.txt".to_owned(), Some("deadbeef".to_owned()))],
        );
        assert!(
            matches!(attr_zero, Err(Error::OutcomeUnknown)),
            "0-row UPDATE on attribution must fail closed, got {attr_zero:?}"
        );
        let opaque_zero = mark_turn_shadow_opaque_exec(&store, &turn_id);
        assert!(
            matches!(opaque_zero, Err(Error::OutcomeUnknown)),
            "0-row UPDATE on opaque exec must fail closed, got {opaque_zero:?}"
        );

        let tid_check = turn_id.as_str().to_owned();
        let still_pending: String = store.db.call(move |db| {
            Ok(db.query_row(
                "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
                rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, tid_check],
                |r| r.get(0),
            )?)
        })?;
        assert!(
            still_pending.contains("\"Pending\""),
            "existing Pending record must remain intact after failed attribution update"
        );

        // 2. Real SQLite read error (`DROP TABLE wire_records`) must propagate as
        //    `Err(Error::Database(_))` (NEVER silently converted to `Ok(())`)!
        store.db.write(|db| {
            db.execute_batch("DROP TABLE wire_records;")?;
            Ok(())
        })?;
        let attr_read_err = record_turn_shadow_managed_writes(
            &store,
            &turn_id,
            &[("doc.txt".to_owned(), Some("deadbeef".to_owned()))],
        );
        assert!(
            matches!(attr_read_err, Err(Error::Database(_))),
            "SQLite read error on attribution must propagate Err, got {attr_read_err:?}"
        );
        let opaque_read_err = mark_turn_shadow_opaque_exec(&store, &turn_id);
        assert!(
            matches!(opaque_read_err, Err(Error::Database(_))),
            "SQLite read error on opaque exec must propagate Err, got {opaque_read_err:?}"
        );
        Ok(())
    }

    #[test]
    fn reopen_quarantine_occupied_target_preserves_both_edits_and_maintains_isolation() -> Result<()>
    {
        // Test BOTH replace AND delete paths end-to-end through real SQLite reopen reconciliation
        // when quarantine receives external edit A AND target is concurrently occupied by edit B.
        for is_delete_path in [false, true] {
            let tmp = tempfile::tempdir_in("/tmp")?;
            let store_root = tmp.path().join("run");
            let ws = tmp.path().join("ws");
            std::fs::create_dir_all(&store_root)?;
            std::fs::create_dir_all(&ws)?;
            std::fs::set_permissions(&store_root, std::fs::Permissions::from_mode(0o700))?;
            std::fs::set_permissions(&ws, std::fs::Permissions::from_mode(0o700))?;
            if is_delete_path {
                std::fs::write(ws.join("base.txt"), "base\n")?;
            } else {
                std::fs::write(ws.join("doc.txt"), "pre content\n")?;
            }
            let store = Store::open(&store_root)?;
            let v2_root = crate::upgrade::data_root(&store.root).to_path_buf();
            let canonical = ws.canonicalize()?;
            let root_identity = workspace::fingerprint(&canonical)?;
            let shadow = crate::scm::ShadowCheckpointStore::open(&v2_root, &canonical)?;
            let pre = shadow.capture_pre_turn()?;

            let rel_name = if is_delete_path {
                "created.txt"
            } else {
                "doc.txt"
            };
            let attr_bytes = b"attributed turn write\n";
            std::fs::write(canonical.join(rel_name), attr_bytes)?;
            let mut attr_map = WorkingTreeDiffs::new();
            attr_map.insert(rel_name.to_owned(), Some(core::sha256(attr_bytes).to_hex()));

            let turn_id = TurnId::new(if is_delete_path { "t-q-del" } else { "t-q-rep" });
            let rec = InterruptedShadowRecord {
                state: ShadowTurnState::Pending,
                session_id: SessionId::new("s-q-lossless"),
                turn_id: turn_id.clone(),
                workspace_scope_id: None,
                root_identity: root_identity.clone(),
                workspace_dir: canonical.to_string_lossy().into_owned(),
                generation: None,
                pre_checkpoint_ref: pre.commit_oid.clone(),
                pre_tree_sha: pre.tree_oid.clone(),
                opaque_exec_occurred: false,
                attributed_post_digests: Some(attr_map),
                reason: None,
                started_at_ms: SafeU64::new(1).map_err(|_| Error::Invalid)?,
                interrupted_at_ms: None,
            };
            let body = json(&rec)?;
            let tid_key = turn_id.as_str().to_owned();
            store.db.write(move |db| {
                db.execute(
                    "INSERT INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
                    rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, tid_key, body],
                )?;
                Ok(())
            })?;

            // After `rename(target, quarantine)` and before post-quarantine hash re-verify:
            // mutate `quarantine` -> external edit A AND recreate `target` -> external edit B!
            let observed_q = std::sync::Mutex::new(None::<std::path::PathBuf>);
            let after_q =
                |rel: &str, quarantine: &std::path::Path, target: &std::path::Path| -> Result<()> {
                    assert_eq!(rel, rel_name);
                    std::fs::write(quarantine, "external edit A (in quarantine)\n")?;
                    std::fs::write(target, "external edit B (at target)\n")?;
                    *observed_q.lock().map_err(|_| Error::Invalid)? =
                        Some(quarantine.to_path_buf());
                    Ok(())
                };
            let hooks = ReconcileTestHooks {
                before_publish: None,
                after_quarantine: Some(&after_q),
            };
            reconcile_interrupted_shadow_checkpoints_with_hooks(&store, Some(&hooks))?;

            let expected_q_path = observed_q
                .lock()
                .map_err(|_| Error::Invalid)?
                .clone()
                .ok_or(Error::Invalid)?;

            // 1. Target STILL holds external edit B byte-for-byte (zero overwrite).
            assert_eq!(
                std::fs::read_to_string(canonical.join(rel_name))?,
                "external edit B (at target)\n"
            );
            // 2. Quarantined file STILL exists at preserved_path with edit A byte-for-byte (zero deletion).
            assert_eq!(
                std::fs::read_to_string(&expected_q_path)?,
                "external edit A (in quarantine)\n"
            );
            // 3. ReconcileConflictRecord surfaces exact preserved_path & reason; 4. isolation maintained!
            let tid_q = turn_id.as_str().to_owned();
            let (int_cnt, conf_raw): (i64, String) = store.db.call(move |db| {
                let int_cnt: i64 = db.query_row(
                    "SELECT count(*) FROM wire_records WHERE kind=?1 AND id=?2",
                    rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, tid_q],
                    |r| r.get(0),
                )?;
                let conf_raw: String = db.query_row(
                    "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
                    rusqlite::params![KIND_TURN_SHADOW_RECONCILE_CONFLICT, tid_q],
                    |r| r.get(0),
                )?;
                Ok((int_cnt, conf_raw))
            })?;
            assert_eq!(
                int_cnt, 1,
                "root isolation must remain active after quarantine restore conflict"
            );
            let conf: ReconcileConflictRecord = decode(conf_raw)?;
            assert_eq!(
                conf.preserved_path.as_deref(),
                Some(expected_q_path.to_string_lossy().as_ref()),
                "conflict record must surface exact recoverable preserved_path"
            );
            assert!(
                conf.detail
                    .contains(expected_q_path.to_string_lossy().as_ref()),
                "conflict detail must include preserved_path: {}",
                conf.detail
            );

            // 5. Repeated reopen (production `reconcile_interrupted_shadow_checkpoints`, NO hooks)
            //    with untouched disk MUST preserve `preserved_path` and its reference in `detail`,
            //    keep BOTH edit A and edit B intact byte-for-byte, and maintain root isolation!
            reconcile_interrupted_shadow_checkpoints(&store)?;
            let tid_q2 = turn_id.as_str().to_owned();
            let (int_cnt2, conf_raw2): (i64, String) = store.db.call(move |db| {
                let int_cnt: i64 = db.query_row(
                    "SELECT count(*) FROM wire_records WHERE kind=?1 AND id=?2",
                    rusqlite::params![KIND_TURN_SHADOW_INTERRUPTED, tid_q2],
                    |r| r.get(0),
                )?;
                let conf_raw: String = db.query_row(
                    "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
                    rusqlite::params![KIND_TURN_SHADOW_RECONCILE_CONFLICT, tid_q2],
                    |r| r.get(0),
                )?;
                Ok((int_cnt, conf_raw))
            })?;
            assert_eq!(
                int_cnt2, 1,
                "root isolation must remain active after 2nd reopen"
            );
            let conf2: ReconcileConflictRecord = decode(conf_raw2)?;
            let persisted_path_a = conf2.preserved_path.as_deref().ok_or(Error::Invalid)?;
            assert_eq!(
                persisted_path_a,
                expected_q_path.to_string_lossy().as_ref(),
                "2nd reopen must NOT erase preserved_path"
            );
            assert!(
                conf2.detail.contains(persisted_path_a),
                "2nd reopen detail must retain preserved_path: {}",
                conf2.detail
            );
            assert_eq!(
                std::fs::read_to_string(persisted_path_a)?,
                "external edit A (in quarantine)\n",
                "edit A at preserved_path must remain intact after 2nd reopen"
            );
            assert_eq!(
                std::fs::read_to_string(canonical.join(rel_name))?,
                "external edit B (at target)\n",
                "edit B at target must remain intact after 2nd reopen"
            );
        }

        // Direct check: non-AlreadyExists error (missing target parent dir) MUST preserve
        // quarantine intact on disk and NEVER fall back to `fs::rename`!
        let tmp = tempfile::tempdir_in("/tmp")?;
        let q = tmp.path().join("q-non-eexist.tmp");
        std::fs::write(&q, "precious quarantined bytes\n")?;
        let missing_parent_target = tmp.path().join("no_such_dir").join("target.txt");
        let outcome = restore_quarantined_file(&q, &missing_parent_target);
        match outcome {
            QuarantineRestoreOutcome::PreservedConflict {
                preserved_path,
                reason,
            } => {
                assert_eq!(preserved_path, q);
                assert!(!reason.is_empty());
            }
            QuarantineRestoreOutcome::Restored => {
                return Err(Error::Invalid);
            }
        }
        assert_eq!(
            std::fs::read_to_string(&q)?,
            "precious quarantined bytes\n",
            "non-AlreadyExists error must leave quarantine file intact on disk"
        );
        assert!(!missing_parent_target.exists());
        Ok(())
    }

    #[test]
    fn agent_stale_and_redaction_errors_preserve_exact_protocol_codes() -> Result<()> {
        // 1. Contrast tests: explicit redaction vs ordinary policy Denied (never guessing from 2xx).
        let stale_err = map_agent_error(agent::AgentError::Stale, None, false);
        assert!(matches!(stale_err, Error::Stale));
        for err in [
            Error::Io(std::io::Error::other("fixture")),
            Error::Stopped,
            Error::Invalid,
        ] {
            assert_eq!(worker_error_code(&err), ErrorCode::Internal);
        }
        assert_eq!(worker_error_code(&stale_err), ErrorCode::StaleAttemptEpoch);
        assert_ne!(worker_error_code(&stale_err), ErrorCode::BackendUnavailable);

        // (i) stream.echo_guard / prompt_rounds explicit redaction signal -> SecretRedactionBlocked
        let echo_obs = Observation {
            submitted: true,
            status: Some(200),
            redaction_blocked: true,
            ..Default::default()
        };
        let stream_redacted =
            map_agent_error(agent::AgentError::Denied, None, echo_obs.redaction_blocked);
        assert_eq!(
            worker_error_code(&stream_redacted),
            ErrorCode::SecretRedactionBlocked
        );

        // (ii) Host::tool explicit redaction signal -> SecretRedactionBlocked
        let tool_redacted = map_agent_error(
            agent::AgentError::Denied,
            Some(ErrorCode::SecretRedactionBlocked),
            true,
        );
        assert_eq!(
            worker_error_code(&tool_redacted),
            ErrorCode::SecretRedactionBlocked
        );

        // (iii) Ordinary non-redaction Denied EVEN during active HTTP 200 -> PolicyHardRefusal
        let active_200_policy_obs = Observation {
            submitted: true,
            status: Some(200),
            redaction_blocked: false,
            ..Default::default()
        };
        let ordinary_denied = map_agent_error(
            agent::AgentError::Denied,
            None,
            active_200_policy_obs.redaction_blocked,
        );
        assert_eq!(
            worker_error_code(&ordinary_denied),
            ErrorCode::PolicyHardRefusal
        );
        assert_ne!(
            worker_error_code(&ordinary_denied),
            ErrorCode::SecretRedactionBlocked
        );
        assert_ne!(
            worker_error_code(&ordinary_denied),
            ErrorCode::BackendUnavailable
        );

        let too_large = map_agent_error(agent::AgentError::TooLarge, None, false);
        assert_eq!(worker_error_code(&too_large), ErrorCode::ContextOverflow);

        let unavailable = map_agent_error(agent::AgentError::Unavailable, None, false);
        assert_eq!(
            worker_error_code(&unavailable),
            ErrorCode::BackendUnavailable
        );

        // 2. Real persisted TurnFailed(StaleAttemptEpoch) + SystemNotice for exact TurnId in SQLite.
        let dir = tempfile::tempdir_in("/tmp")?;
        let store = Store::open(dir.path())?;
        crate::transport::wire::prepare(&store)?;
        let sid = SessionId::new(fresh());
        let tid = TurnId::new(fresh());
        let bid = BotId::new(fresh());
        let back_id = BackendId::new(fresh());
        let chain_id: core::FallbackChainId = parse(&fresh())?;
        let slot = core::FallbackSlot {
            backend_id: parse(back_id.as_str())?,
            model_id: "gpt-4o-mini".into(),
            pool_id: core::PoolId::new(back_id.as_str()),
            effort: None,
            permission_profile: Default::default(),
            context_window_tokens: 128_000,
            allowed_data_egress: core::DataEgressScope::Unrestricted,
            capabilities: core::CapabilityMask::STREAMING,
        };
        let chain = core::FallbackChain::new(
            chain_id,
            core::Revision::initial(),
            vec![slot],
            core::SwitchoverPolicy::default(),
        );
        let state = core::SwitchoverState::new(
            parse(sid.as_str())?,
            parse(bid.as_str())?,
            parse(tid.as_str())?,
            core::ExecutionEpoch::initial(),
            chain,
            core::ExecutionMode::HostMediated,
        );
        let ts = now()?;
        let session = SessionSummary {
            session_id: sid.clone(),
            host_id: ExecutionHostId::local(),
            title: "Stale Turn Persistence".into(),
            target: SessionTarget::DirectBot {
                bot_id: bid.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            last_seq: SafeU64::ZERO,
            is_running: true,
            active_cua_state: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            pinned: false,
            archived: false,
            is_instant: false,
            has_needs_you: false,
            permission_mode: SessionPermissionMode::default(),
            parent_session_id: None,
            forked_from_seq: None,
            avatar_hash: None,
        };
        let active = Active {
            sent_effort: None,
            online: false,
            turn_id: tid.clone(),
            session_id: sid.clone(),
            summary: TurnSummary {
                turn_id: tid.clone(),
                bot_id: bid.clone(),
                attempt_epoch: safe(state.epoch().get())?,
                backend_id: back_id,
                model_id: "gpt-4o-mini".into(),
                state: TurnState::Streaming,
                started_at_ms: ts,
                finished_at_ms: None,
            },
        };
        let identity = core::CapsuleIdentityHeader {
            bot_id: parse(bid.as_str())?,
            soul_rev: core::SoulRev::initial(),
            soul_markdown: "test".into(),
            memory_snippets: Vec::new(),
        };
        let mut lane = Lane::new(
            state,
            active,
            "stale turn".into(),
            identity,
            std::sync::Arc::new(input::Resources::default()),
            fresh(),
        );
        let stale_code = worker_error_code(&map_agent_error(agent::AgentError::Stale, None, false));
        let (sid_chk, tid_chk) = (sid.clone(), tid.clone());
        let (wire_code, notice_code) = store.db.write(move |db| {
            session.save(db)?;
            lane.active.save(db)?;
            lane.failed(db, stale_code)?;
            let mut w_stmt = db.prepare("SELECT body FROM wire_log")?;
            let mut found_wire = None;
            for row in w_stmt.query_map([], |r| r.get::<_, String>(0))? {
                let body = row?;
                if let Ok(StreamPayload::SessionDelta {
                    delta:
                        StreamDeltaEvent::TurnFailed {
                            session_id,
                            turn_id,
                            error,
                            ..
                        },
                }) = serde_json::from_str::<StreamPayload>(&body)
                    && session_id == sid_chk
                    && turn_id == tid_chk
                {
                    found_wire = Some(error.code);
                }
            }
            let mut t_stmt = db.prepare("SELECT body FROM wire_timeline WHERE session=?1")?;
            let mut found_notice = None;
            for row in t_stmt.query_map([sid_chk.as_str()], |r| r.get::<_, String>(0))? {
                let body = row?;
                if let Ok(entry) = serde_json::from_str::<TimelineEntry>(&body)
                    && let TimelineEntryKind::SystemNotice { code, .. } = entry.kind
                {
                    found_notice = code;
                }
            }
            Ok((found_wire, found_notice))
        })?;
        assert_eq!(wire_code, Some(ErrorCode::StaleAttemptEpoch));
        assert_eq!(notice_code, Some(ErrorCode::StaleAttemptEpoch));
        Ok(())
    }

    #[test]
    fn d81_hardening_deadline_auth_rejection_eviction_and_40kib_bounding() -> Result<()> {
        // 1. Deadline helper: regular = 300s, background = 60s.
        assert_eq!(turn_deadline_budget_ms(true), 300_000);
        assert_eq!(turn_deadline_budget_ms(false), 60_000);

        // 2. HTTP 401/403 auth rejection helper (positive & negative controls).
        let mk_fault = |code: core::ProviderErrorCode| {
            agent::Stop::Failed(core::FailureSignal {
                adapter_version: 1,
                origin: core::SignalOrigin::ControlChannel,
                provider: core::ProviderFamily::OpenAi,
                correlated_to_active_request: true,
                code,
                retry_after_ms: None,
                server_forbids_retry: false,
                has_conflicting_evidence: false,
                has_unknown_write_in_flight: false,
                display_locale_hint: None,
            })
        };
        // A real HTTP failure after tool use is distinct from a stopped worker.
        let failed = mk_fault(core::ProviderErrorCode::Unmapped {
            http_status: Some(500),
        });
        assert_eq!(
            worker_error_code(&terminal_stop_error(&Ok(failed.clone()))),
            ErrorCode::BackendUnavailable
        );
        let agent::Stop::Failed(mut signal) = failed else {
            return Err(Error::Invalid);
        };
        signal.has_unknown_write_in_flight = true;
        assert_eq!(
            worker_error_code(&terminal_stop_error(&Ok(agent::Stop::Failed(
                signal.clone()
            )))),
            ErrorCode::UnknownSideEffectInFlight
        );
        signal.has_unknown_write_in_flight = false;
        signal.has_conflicting_evidence = true;
        assert_eq!(
            worker_error_code(&terminal_stop_error(&Ok(agent::Stop::Failed(
                signal.clone()
            )))),
            ErrorCode::BackendAmbiguous
        );
        signal.has_conflicting_evidence = false;
        signal.correlated_to_active_request = false;
        assert_ne!(
            worker_error_code(&terminal_stop_error(&Ok(agent::Stop::Failed(signal)))),
            ErrorCode::BackendUnavailable
        );
        assert_ne!(
            worker_error_code(&terminal_stop_error(&Ok(agent::Stop::Cancelled))),
            ErrorCode::BackendUnavailable
        );
        assert!(is_http_auth_rejection(
            false,
            Some(401),
            &Err(agent::AgentError::Denied)
        ));
        assert!(is_http_auth_rejection(
            false,
            Some(403),
            &Err(agent::AgentError::Unavailable)
        ));
        assert!(is_http_auth_rejection(
            false,
            None,
            &Ok(mk_fault(core::ProviderErrorCode::AuthUnknown401))
        ));
        assert!(is_http_auth_rejection(
            false,
            None,
            &Ok(mk_fault(core::ProviderErrorCode::PermissionDenied403))
        ));
        assert!(!is_http_auth_rejection(
            false,
            Some(429),
            &Ok(mk_fault(core::ProviderErrorCode::RateLimit {
                dimension: None
            }))
        ));
        assert!(!is_http_auth_rejection(
            false,
            Some(500),
            &Err(agent::AgentError::Unavailable)
        ));
        assert!(!is_http_auth_rejection(
            true,
            Some(401),
            &Err(agent::AgentError::Denied)
        ));

        // 3. merge_emitted_and_settled: 16 ReadChip + 2 WriteOrCommandCard (settled) -> caps at 16,
        // evicts oldest ReadChip first, retains BOTH WriteOrCommandCard receipts in order!
        let emitted: Vec<ToolReceiptSummary> = (0..16)
            .map(|i| ToolReceiptSummary {
                call_id: format!("r-{i}"),
                tool_name: "read_file".into(),
                tier: ToolExecutionTier::ReadChip,
                status: ToolExecutionStatus::Committed,
                summary: format!("read f{i}.txt"),
                digest: None,
                affected_target: Some(format!("f{i}.txt")),
                payload: None,
            })
            .collect();
        let settled: Vec<ToolReceiptSummary> = (0..2)
            .map(|i| ToolReceiptSummary {
                call_id: format!("w-{i}"),
                tool_name: "apply_patch".into(),
                tier: ToolExecutionTier::WriteOrCommandCard,
                status: ToolExecutionStatus::Committed,
                summary: format!("patched file{i}.rs"),
                digest: None,
                affected_target: Some(format!("file{i}.rs")),
                payload: None,
            })
            .collect();
        let merged = merge_emitted_and_settled(emitted, settled, None);
        assert_eq!(merged.len(), 16);
        assert!(merged.iter().any(|r| r.call_id == "w-0"));
        assert!(merged.iter().any(|r| r.call_id == "w-1"));
        assert_eq!(merged[0].call_id, "r-2");
        assert_eq!(merged[14].call_id, "w-0");
        assert_eq!(merged[15].call_id, "w-1");

        // 4. bound_content: 40 KiB multibyte UTF-8 output with 0 receipts AND with 10 receipts
        // Preserve all answer bytes while the serialized timeline entry fits 32 KiB.
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        store.db.write(|db| {
            let bot = Bot::all(db)?.into_iter().next().ok_or(Error::Invalid)?;
            let s = sessions::create(
                db,
                SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                WorkspaceScope::Unbound,
                Some("d81-bound-test".into()),
            )?;
            let tid = TurnId::new(fresh());
            let active = Active {
                sent_effort: None,
                online: true,
                turn_id: tid.clone(),
                session_id: s.session_id.clone(),
                summary: TurnSummary {
                    turn_id: tid,
                    bot_id: bot.bot_id,
                    attempt_epoch: SafeU64::from_u32(1),
                    backend_id: BackendId::new(fresh()),
                    model_id: "deepseek-flash".into(),
                    state: TurnState::Streaming,
                    started_at_ms: now()?,
                    finished_at_ms: None,
                },
            };
            let big = "你好世界-d81-40kib-".repeat(2_000);
            assert!(big.len() > 40 * 1024);

            let TerminalContent {
                receipts: r0,
                text: t0,
                ..
            } = bound_content(&active, Vec::new(), &big, None, None)?;
            assert!(r0.is_empty());
            assert_eq!(t0, big);

            let ten: Vec<ToolReceiptSummary> = (0..10)
                .map(|i| ToolReceiptSummary {
                    call_id: format!("c-{i}"),
                    tool_name: "read_file".into(),
                    tier: ToolExecutionTier::ReadChip,
                    status: ToolExecutionStatus::Committed,
                    summary: format!("read_file f{i}.txt"),
                    digest: None,
                    affected_target: Some(format!("f{i}.txt")),
                    payload: None,
                })
                .collect();
            let TerminalContent {
                receipts: r10,
                text: t10,
                ..
            } = bound_content(&active, ten, &big, None, None)?;
            assert_eq!(r10.len(), 10);
            assert_eq!(t10, big);
            let entry = TimelineEntry {
                seq: SafeU64::from_u32(1),
                session_id: s.session_id,
                timestamp_ms: s.updated_at_ms,
                kind: TimelineEntryKind::AssistantMessage {
                    interrupted: false,
                    full_text_bytes: None,
                    full_text_sha256: None,
                    bot_id: active.summary.bot_id,
                    turn_id: active.summary.turn_id,
                    attempt_epoch: active.summary.attempt_epoch,
                    backend_id: active.summary.backend_id,
                    model_id: active.summary.model_id,
                    text: t10,
                    reasoning_summary: None,
                    tool_receipts: r10,
                    routing_rationale: None,
                },
            };
            let mut entry = entry;
            let raw = sessions::encode_entry(db, &mut entry)?;
            assert!(raw.len() <= 32 * 1024);
            let full = sessions::history_entry(db, &entry.session_id, raw)?;
            assert!(
                matches!(full.kind, TimelineEntryKind::AssistantMessage { text, tool_receipts, .. }
                if text == big && tool_receipts.len() == 10)
            );
            Ok(())
        })
    }

    #[test]
    fn r4_recover_missing_projection_is_idempotent() -> Result<()> {
        use proptest::{
            prelude::*,
            test_runner::{RngSeed, TestRunner},
        };
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        store.db.write(|db| {
            let bot = Bot::all(db)?.into_iter().next().ok_or(Error::Invalid)?;
            let s = sessions::create(
                db,
                SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                WorkspaceScope::Unbound,
                None,
            )?;
            let mut runner = TestRunner::new(ProptestConfig {
                cases: 64,
                rng_seed: RngSeed::Fixed(0xd84_0401),
                failure_persistence: None,
                ..Default::default()
            });
            let now = now()?;
            let result = runner.run(
                &(1..24usize, any::<u16>(), any::<bool>()),
                |(count, mask, huge)| {
                    let tid = TurnId::new(fresh());
                    let active = Active {
                        sent_effort: None,
                        online: true,
                        turn_id: tid.clone(),
                        session_id: s.session_id.clone(),
                        summary: TurnSummary {
                            turn_id: tid,
                            bot_id: bot.bot_id.clone(),
                            attempt_epoch: SafeU64::ZERO,
                            backend_id: BackendId::new(fresh()),
                            model_id: "fixture".into(),
                            state: TurnState::Streaming,
                            started_at_ms: now,
                            finished_at_ms: None,
                        },
                    };
                    let exercise = || -> Result<()> {
                        let through = SessionSummary::get(db, &s.session_id)?.last_seq;
                        let receipts: Vec<_> = (0..count)
                            .map(|i| ToolReceiptSummary {
                                call_id: format!("i{i}"),
                                tool_name: "read_file".into(),
                                tier: ToolExecutionTier::ReadChip,
                                status: ToolExecutionStatus::Committed,
                                summary: "read".into(),
                                digest: None,
                                affected_target: None,
                                payload: None,
                            })
                            .collect();
                        let prewritten: Vec<_> = receipts
                            .iter()
                            .take(12)
                            .enumerate()
                            .filter(|(i, _)| mask & (1 << i) != 0)
                            .map(|(_, r)| r.clone())
                            .collect();
                        active.publish_tools_batch(db, prewritten, Some("已有".into()))?;
                        let tail = if huge {
                            "后文".repeat(7000)
                        } else {
                            "后文".into()
                        };
                        let all = format!("已有{tail}");
                        let output = project::VisibleOutput::fixture(&all, &[]);
                        let recover = || {
                            recover_failure_projection(
                                db,
                                &active,
                                through,
                                receipts.clone(),
                                receipts.last().cloned(),
                                &output,
                            )
                        };
                        assert!(recover()?);
                        assert!(!recover()?);
                        assert!(!recover()?);
                        let mut rows = db.prepare(
                            "SELECT body FROM wire_timeline WHERE session=? AND seq>? ORDER BY seq",
                        )?;
                        let mut ids = std::collections::HashSet::new();
                        let mut body = String::new();
                        for raw in rows.query_map(
                            rusqlite::params![s.session_id.as_str(), through.get() as i64],
                            |r| r.get::<_, String>(0),
                        )? {
                            let raw = raw?;
                            assert!(raw.len() <= 32 * 1024);
                            if let TimelineEntryKind::AssistantMessage {
                                tool_receipts,
                                text,
                                ..
                            } = sessions::history_entry(db, &s.session_id, raw)?.kind
                            {
                                for r in tool_receipts {
                                    assert!(ids.insert(r.call_id));
                                }
                                body += &text;
                            }
                        }
                        assert_eq!(ids.len(), count.min(16));
                        assert!(ids.contains(&format!("i{}", count - 1)));
                        assert_eq!(body, all);
                        if count == 1 {
                            // Once the sibling is durable, the probe is still part
                            // of a mixed turn. Only a standalone probe is event-only.
                            let mut probe = receipts[0].clone();
                            probe.call_id = "probe".into();
                            probe.tool_name = "count".into();
                            probe.status = ToolExecutionStatus::Failed;
                            active.publish_tool(db, probe.clone(), None)?;
                            assert!(recover_failure_projection(
                                db,
                                &active,
                                through,
                                vec![],
                                Some(probe.clone()),
                                &output
                            )?);
                            assert!(!recover_failure_projection(
                                db,
                                &active,
                                through,
                                vec![],
                                Some(probe),
                                &output
                            )?);
                        }
                        Ok(())
                    };
                    let run = exercise();
                    prop_assert!(run.is_ok(), "{run:?}");
                    Ok(())
                },
            );
            assert!(result.is_ok(), "{result:?}");
            Ok(())
        })
    }

    #[test]
    fn r5_recheck_after_subtracting_a_prefix_or_clipping_the_body() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        store.db.write(|db| {
            let bot = Bot::all(db)?.into_iter().next().ok_or(Error::Invalid)?;
            let s = sessions::create(
                db,
                SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                WorkspaceScope::Unbound,
                None,
            )?;
            for (mut source, marker) in [
                ("xAKIAIOSFODNN7EXAMPLE".to_owned(), ""),
                ("x".repeat(40 * 1024), "seam-canary"),
            ] {
                let tid = TurnId::new(fresh());
                let active = Active {
                    sent_effort: None,
                    online: true,
                    turn_id: tid.clone(),
                    session_id: s.session_id.clone(),
                    summary: TurnSummary {
                        turn_id: tid,
                        bot_id: bot.bot_id.clone(),
                        attempt_epoch: SafeU64::ZERO,
                        backend_id: BackendId::new(fresh()),
                        model_id: "fixture".into(),
                        state: TurnState::Streaming,
                        started_at_ms: now()?,
                        finished_at_ms: None,
                    },
                };
                // A non-boundary prefix prevents an independent key match.
                let through = SessionSummary::get(db, &s.session_id)?.last_seq;
                active.publish_tools_batch(db, vec![], Some("x".into()))?;
                let receipt = ToolReceiptSummary {
                    call_id: "sibling".into(),
                    tool_name: "read_file".into(),
                    tier: ToolExecutionTier::ReadChip,
                    status: ToolExecutionStatus::Committed,
                    summary: "read".into(),
                    digest: None,
                    affected_target: None,
                    payload: None,
                };
                if !marker.is_empty() {
                    db.execute_batch("SAVEPOINT clean_control")?;
                    let clean = project::VisibleOutput::fixture(&source, &[]);
                    assert!(recover_failure_projection(db, &active, through, vec![receipt.clone()], None, &clean)?);
                    let raw = db.query_row(
                        "SELECT body FROM wire_timeline WHERE session=? ORDER BY seq DESC LIMIT 1",
                        [s.session_id.as_str()], |row| row.get::<_, String>(0),
                    )?;
                    let TimelineEntryKind::AssistantMessage { text, full_text_bytes: Some(_), .. } =
                        decode::<TimelineEntry>(raw)?.kind else { return Err(Error::Invalid) };
                    db.execute_batch("ROLLBACK TO clean_control; RELEASE clean_control")?;
                    let seam = 1 + text.len();
                    let start = seam - marker.len() / 2;
                    source.replace_range(start..start + marker.len(), marker);
                    assert!(start < seam && seam < start + marker.len());
                }
                let output = project::VisibleOutput::fixture(&source, marker.as_bytes());
                assert_eq!(output.check(&source).is_ok(), marker.is_empty());
                let recover = || {
                    recover_failure_projection(
                        db,
                        &active,
                        through,
                        vec![receipt.clone()],
                        None,
                        &output,
                    )
                };
                assert!(recover()?);
                assert!(!recover()?);
                let raw: String = db.query_row(
                    "SELECT body FROM wire_timeline WHERE session=? ORDER BY seq DESC LIMIT 1",
                    [s.session_id.as_str()],
                    |r| r.get(0),
                )?;
                let TimelineEntryKind::AssistantMessage {
                    text,
                    tool_receipts,
                    ..
                } = decode::<TimelineEntry>(raw)?.kind
                else {
                    return Err(Error::Invalid);
                };
                assert!(text.is_empty());
                assert_eq!(tool_receipts, [receipt]);
                if !marker.is_empty() {
                    assert!(!db.prepare("SELECT 1 FROM wire_records WHERE kind='AssistantFullText' AND id LIKE ?")?
                        .exists([format!("{}/%", s.session_id)])?);
                    assert!(!db.prepare("SELECT 1 FROM wire_timeline WHERE session=? AND instr(body,?)>0")?
                        .exists(rusqlite::params![s.session_id.as_str(), marker])?);
                }
            }
            Ok(())
        })
    }

    #[test]
    fn r5_escaped_utf8_text_is_bounded_by_the_final_json_size() {
        use proptest::{
            prelude::*,
            test_runner::{RngSeed, TestRunner},
        };
        let mut runner = TestRunner::new(ProptestConfig {
            cases: 256,
            rng_seed: RngSeed::Fixed(0xd850_0102),
            failure_persistence: None,
            ..Default::default()
        });
        let result = runner.run(
            &("[中🙂a\\n\\t\\r\\\\\"]{0,400}", 0..1300usize),
            |(s, budget)| {
                let output =
                    clip_text(&s, budget).map_err(|_| TestCaseError::fail("clip failed"))?;
                prop_assert!(serde_json::json!(output).to_string().len() <= budget + 2);
                if serde_json::json!(s).to_string().len() <= budget + 2 {
                    prop_assert_eq!(output, s);
                } else if budget >= TRUNCATED.len() {
                    prop_assert!(
                        output
                            .strip_suffix(TRUNCATED)
                            .is_some_and(|prefix| s.starts_with(prefix))
                    );
                } else {
                    prop_assert!(output.is_empty());
                }
                Ok(())
            },
        );
        assert!(result.is_ok(), "{result:?}");
    }
}
