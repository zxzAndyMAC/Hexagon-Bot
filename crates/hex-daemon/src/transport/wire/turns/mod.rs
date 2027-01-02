//! Only the scheduler owns live FSMs. A transition works on a copy, published
//! after the writer commits. Driver ticks never run under a socket lock.
use super::*;
use crate::transport::logs::{Component, Logs};
use group_tasks::CoordinatorWaveState;
use hex_core::{self as core, DecisionInput as Input, DomainEffect as Effect, LogicalTime};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::HashMap,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
pub(in crate::transport::wire) mod admission;
pub(super) mod approval;
mod driver;
pub(in crate::transport::wire) mod input;
pub(in crate::transport::wire) mod ops;
pub mod outbox;
mod relay;
pub(super) mod spend;
mod start;
pub mod teardown;
pub(super) use approval::clear_permissions;
pub(super) use input::command;
pub(super) use live::steer::handle_steer_turn as steer;
pub(in crate::transport::wire) mod live;
pub(crate) use live::tools::{invoke_session_policy_set_tool, invoke_session_rotate_tool};
pub(in crate::transport) mod providers;
pub(in crate::transport::wire) mod selection;
use hex_agent::live::TurnCancel;
pub(in crate::transport::wire) mod handoff;
// The speed meter resolves milliseconds. Separate dispatch, the committed
// tool result and visible generation by one real clock tick each.
const TICK: Duration = Duration::from_millis(1);
pub(super) type WorkerHandle = thread::JoinHandle<()>;
pub(super) fn spawn_worker(
    name: &str,
    f: impl FnOnce() + Send + 'static,
) -> std::io::Result<WorkerHandle> {
    thread::Builder::new().name(name.into()).spawn(f)
}
type Lanes = HashMap<TurnId, Lane>;
type Relay = std::sync::Weak<mpsc::SyncSender<Job>>;
enum Job {
    Relay(Box<Lane>),
    Command(
        Box<C>,
        Option<Box<input::InputData>>,
        mpsc::SyncSender<Result<A>>,
    ),
    Revoke(Vec<TurnId>),
    DrainOutbox,
    Activity,
    Shadow(context::speculative::Clock),
}
struct ActiveSessionTree {
    root: teardown::AgentTreeTeardownGuard,
    turns: HashMap<TurnId, teardown::AgentTreeTeardownGuard>,
}
type SessionGuardMap = std::sync::Arc<std::sync::Mutex<HashMap<SessionId, ActiveSessionTree>>>;
pub(in crate::transport) struct Engine {
    #[cfg(test)]
    reclaims: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    idle_deadline: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
    idle_armed: std::sync::Arc<AtomicBool>,
    decisions: std::sync::Mutex<()>,
    turn_start: hex_core::lock_hierarchy::TurnStartMutex<()>,
    session_guards: SessionGuardMap,
    patrol_store: Store,
    fyi_coalescer: std::sync::Mutex<w3_bots::coalesce::FyiCoalescer>,
    cancel_table: live::CancelTable,
    approvals: live::tools::LiveApprovalBroker,
    acp_capabilities: live::steer::AcpCapabilityRegistry,
    drain_pending: std::sync::Arc<std::sync::atomic::AtomicBool>,
    queue: Option<std::sync::Arc<mpsc::SyncSender<Job>>>,
    worker: Option<thread::JoinHandle<()>>,
}
fn register_lane_guard(guards: &SessionGuardMap, cancels: &live::CancelTable, lane: &Lane) {
    let Ok(mut map) = guards.lock() else { return };
    let sid = lane.active.session_id.clone();
    let tid = lane.active.turn_id.clone();
    let tree = map.entry(sid.clone()).or_insert_with(|| ActiveSessionTree {
        root: teardown::AgentTreeTeardownGuard::new(teardown::TeardownScope::Session, None),
        turns: HashMap::new(),
    });
    if tree.turns.contains_key(&tid) {
        return;
    }
    let child = tree.root.spawn_child(teardown::TeardownScope::Turn);
    let cancel_ref = cancels.clone();
    let (cancel_sid, cancel_tid) = (sid, tid.clone());
    child.register_revoker(Box::new(move || {
        cancel_ref.signal_cancel(&cancel_sid, &cancel_tid);
    }));
    tree.turns.insert(tid, child);
}
fn finish_lane_guard(guards: &SessionGuardMap, session_id: &SessionId, turn_id: &TurnId) {
    let Ok(mut map) = guards.lock() else { return };
    if let Some(tree) = map.get_mut(session_id) {
        tree.turns.remove(turn_id);
        if tree.turns.is_empty() {
            map.remove(session_id);
        }
    }
}
fn finish_revoked_guard(guards: &SessionGuardMap, turn_id: &TurnId) {
    let Ok(mut map) = guards.lock() else { return };
    map.retain(|_, tree| {
        tree.turns.remove(turn_id);
        !tree.turns.is_empty()
    });
}
fn drain_speculative_outbox(store: &Store, worker_id: &str, max_jobs: usize) {
    for _ in 0..max_jobs {
        let Ok(ts) = now() else { break };
        let wid = worker_id.to_owned();
        let now_ms = ts.get();
        let drained = store
            .db
            .call(move |db| {
                let has_work: bool = db
                    .prepare_cached(
                        "SELECT EXISTS(
                            SELECT 1 FROM daemon_outbox
                            WHERE (state='queued' AND lane='speculative_compact')
                               OR (state='leased' AND lease_expires_at_ms <= ?1)
                        )",
                    )?
                    .query_row([now_ms as i64], |r| r.get(0))?;
                if !has_work {
                    return Ok(false);
                }
                let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let done = context::speculative::drain_next_in_tx(&tx, &wid, now_ms, 4)?;
                tx.commit()?;
                Ok(done)
            })
            .unwrap_or(false);
        if !drained {
            break;
        }
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}
impl Engine {
    pub(in crate::transport) fn new(
        store: Store,
        changes: Changes,
        logs: Logs,
        ledger: crate::telemetry_store::Telemetry,
        providers: Providers,
        runtime_state: w3_runtime::State,
        spool: Option<std::sync::Arc<crate::spool::SpoolStore>>,
    ) -> Result<Self> {
        usage::retire(&store, &ledger, None)?;
        let available = providers.clone();
        store
            .db
            .write(move |db| prune_choices(db, Some(&available)))?;
        // Bounded startup orphan blob GC (<= 32 candidates, non-fatal).
        if let Ok(data_root) = crate::upgrade::data_root(&store.root).canonicalize()
            && let Ok(startup_assets) = crate::assets::AssetStore::open(&data_root)
        {
            let _ = store.db.write(move |db| {
                let _ = drafts::gc_orphan_blobs(db, &startup_assets);
                Ok(())
            });
        }
        let session_guards: SessionGuardMap = Default::default();
        let worker_guards = std::sync::Arc::clone(&session_guards);
        let cancel_table = live::CancelTable::default();
        let worker_cancels = cancel_table.clone();
        let worker_cancel_ref = cancel_table.clone();
        let mut approvals = live::tools::LiveApprovalBroker::default();
        approvals.logs = Some(std::sync::Arc::new(logs.clone()));
        let acp_capabilities = live::steer::AcpCapabilityRegistry::default();
        let services = live::LiveServices {
            shutting_down: Default::default(),
            approvals: approvals.clone(),
            acp_capabilities: acp_capabilities.clone(),
            diagnostics: store.p2.diagnostics.clone(),
        };
        let (tx, rx) = mpsc::sync_channel::<Job>(64);
        let tx = std::sync::Arc::new(tx);
        let relay = std::sync::Arc::downgrade(&tx);
        let drain_pending = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_drain_pending = std::sync::Arc::clone(&drain_pending);
        let idle = std::sync::Arc::new(std::sync::Mutex::new(None));
        let idle_armed = std::sync::Arc::new(AtomicBool::new(false));
        let activity_armed = idle_armed.clone();
        let worker_idle_armed = idle_armed.clone();
        let activity = idle.clone();
        let signal = relay.clone();
        let notify: std::sync::Arc<dyn Fn() + Send + Sync> = std::sync::Arc::new(move || {
            if let Ok(mut at) = activity.lock() {
                let previous = at.replace(Instant::now() + Duration::from_secs(8));
                activity_armed.store(true, Ordering::Release);
                if previous.is_none()
                    && let Some(tx) = signal.upgrade()
                {
                    let _ = tx.try_send(Job::Activity);
                }
            }
        });
        store.db.on_activity(notify.clone());
        ledger.actor().on_activity(notify.clone());
        let _ = store.scm.cat_file_pool().activity.set(notify.clone());
        #[cfg(test)]
        let reclaims = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(test)]
        let observed = reclaims.clone();
        let idle_deadline = idle.clone();
        let patrol_store = store.clone();
        let worker = thread::Builder::new()
            .name("offline-driver".into())
            .spawn(move || {
                let mut lanes = Lanes::new();
                let mut clocks = HashMap::new();
                let mut running = live::Workers::new(worker_cancels, services);
                let runtime = live::Runtime {
                    store: store.clone(),
                    changes: changes.clone(),
                    ledger: ledger.clone(),
                    providers,
                    spool,
                };
                drain_speculative_outbox(&store, "offline-driver", 2);
                let mut drain = Some(Instant::now());
                loop {
                    if drain.is_some_and(|at| Instant::now() >= at) {
                        running.collect();
                        let retry = match coordinator_jobs(&runtime) {
                            Ok((batch, pending)) => {
                                for mut lane in batch {
                                    lane.power = Some(
                                        runtime_state.turn(lane.state.turn_id(), changes.clone()),
                                    );
                                    register_lane_guard(&worker_guards, &worker_cancel_ref, &lane);
                                    if lane.check_relay(&store).is_ok() {
                                        running.start(runtime.clone(), lane, relay.clone());
                                    } else {
                                        runtime.fail(lane, ErrorCode::PolicyHardRefusal);
                                    }
                                    changes.notify();
                                }
                                pending
                            }
                            Err(_) => true,
                        };
                        drain = retry.then(|| Instant::now() + Duration::from_millis(250));
                    }
                    let reclaim = idle.lock().ok().and_then(|mut at| {
                        if at.is_some_and(|due| Instant::now() >= due) {
                            *at = None;
                            // Publish before queueing shrink so later reads can rearm.
                            worker_idle_armed.store(false, Ordering::Release);
                            drop(at);
                            running.collect();
                            if !worker_cancel_ref.has_active() && lanes.is_empty() {
                                store
                                    .scm
                                    .cat_file_pool()
                                    .reap_idle_with_ttl(Instant::now(), Duration::from_secs(6));
                                crate::search::WorkspaceArenaCache::global()
                                    .evict_expired(Instant::now());
                                store.p2.evict_idle_maps();
                                store.mcp.definitions.prune_dead();
                                if let Some(pool) = store.p2.terminals.get() {
                                    pool.reap_exited();
                                }
                                for actor in [&store.db, runtime.ledger.actor()] {
                                    let _ = actor.call(|db| {
                                        db.flush_prepared_statement_cache();
                                        let _ = db.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
                                        db.execute_batch("PRAGMA shrink_memory;")?;
                                        Ok(())
                                    });
                                }
                                #[cfg(test)]
                                observed.fetch_add(1, std::sync::atomic::Ordering::Release);
                            }
                            None
                        } else {
                            *at
                        }
                    });
                    let shadow = context::speculative::tick(&runtime, &mut clocks);
                    let deadline = lanes
                        .values()
                        .map(|l| l.due)
                        .chain(shadow)
                        .chain(drain)
                        .chain(reclaim)
                        .min();
                    let msg = match deadline {
                        Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
                        None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                    };
                    if matches!(msg, Ok(Job::Activity)) {
                        continue;
                    }
                    if msg.is_ok() {
                        drain = Some(Instant::now());
                    }
                    match msg {
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Ok(Job::Activity) => continue,
                        Ok(Job::Shadow(clock)) => {
                            clocks.insert(clock.session.session_id.clone(), clock);
                            continue;
                        }
                        Ok(Job::DrainOutbox) => {
                            notify();
                            worker_drain_pending.store(false, std::sync::atomic::Ordering::Release);
                            running.collect();
                            if lanes.is_empty()
                                && !worker_cancel_ref.has_active()
                                && let Ok(mut map) = worker_guards.lock()
                            {
                                map.clear();
                            }
                            drain_speculative_outbox(&store, "offline-driver", 2);
                            continue;
                        }
                        Ok(Job::Relay(mut lane)) => {
                            running.collect();
                            lane.power =
                                Some(runtime_state.turn(lane.state.turn_id(), changes.clone()));
                            register_lane_guard(&worker_guards, &worker_cancel_ref, &lane);
                            if lane.online {
                                running.start(runtime.clone(), *lane, relay.clone());
                            } else {
                                lanes.insert(lane.active.turn_id.clone(), *lane);
                            }
                        }
                        Ok(Job::Revoke(ids)) => {
                            for id in ids {
                                running.interrupt(&id);
                                lanes.remove(&id);
                                finish_revoked_guard(&worker_guards, &id);
                            }
                            continue;
                        }
                        Ok(Job::Command(cmd, data, response)) => {
                            let cmd = *cmd;
                            // Acquire outside the SQLite actor. A checkout mutation
                            // may itself be waiting on a read from that actor.
                            // Fast-Path #2: unbound/pure-chat sessions bypass SCM locks.
                            let _admission = if matches!(
                                cmd,
                                C::SendMessage { .. }
                                    | C::EditAndRegenerate { .. }
                                    | C::RetryLastTurn { .. }
                            ) && data.as_ref().is_none_or(|d| d.scope.is_some())
                            {
                                let Ok(guard) = store.scm.admission.try_read() else {
                                    let _ = response.send(Err(Error::Denied));
                                    continue;
                                };
                                Some(guard)
                            } else {
                                None
                            };
                            running.collect();
                            match running.manual(&runtime, &cmd, &response) {
                                Ok(true) => continue,
                                Err(e) => {
                                    let _ = response.send(Err(e));
                                    continue;
                                }
                                Ok(false) => {}
                            }
                            if let C::CancelTurn {
                                session_id,
                                turn_id,
                            } = &cmd
                                && !lanes.contains_key(turn_id)
                                && runtime.providers.registry().is_some()
                            {
                                let _ =
                                    response.send(running.cancel(&runtime, session_id, turn_id));
                                continue;
                            }
                            let providers = runtime.providers.clone();
                            let mut staged = lanes.clone();
                            let result = store
                                .db
                                .write(move |db| {
                                    let ack = apply(db, &mut staged, cmd, &providers, data)?;
                                    Ok((ack, staged))
                                })
                                .map(|(ack, next)| {
                                    lanes = next;
                                    lanes.retain(|_, lane| {
                                        lane.power.get_or_insert_with(|| {
                                            runtime_state
                                                .turn(lane.state.turn_id(), changes.clone())
                                        });
                                        register_lane_guard(
                                            &worker_guards,
                                            &worker_cancel_ref,
                                            lane,
                                        );
                                        if lane.online {
                                            running.start(
                                                runtime.clone(),
                                                lane.clone(),
                                                relay.clone(),
                                            );
                                            false
                                        } else {
                                            true
                                        }
                                    });
                                    changes.notify();
                                    ack
                                });
                            let _ = response.send(result);
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    let now = Instant::now();
                    let ready: Vec<_> = lanes
                        .iter()
                        .filter(|(_, l)| l.due <= now)
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in ready {
                        let Some(mut lane) = lanes.get(&id).cloned() else {
                            continue;
                        };
                        let enabled = logs.enabled();
                        let importing = lane.pending.is_some();
                        let started = Instant::now();
                        match store.db.write(move |db| {
                            // advance first checks this exact lane against the
                            // live row, including revocations between ticks.
                            lane.advance(db)?;
                            let s = if enabled {
                                Some(SessionSummary::get(db, &lane.active.session_id)?)
                            } else {
                                None
                            };
                            Ok((lane, s))
                        }) {
                            Ok((lane, s)) => {
                                if let Some(s) = s {
                                    logs.trace(
                                        if importing {
                                            Component::Switchover
                                        } else {
                                            Component::Turn
                                        },
                                        started.elapsed(),
                                        Some(&s),
                                        Some(&lane.active.summary),
                                    );
                                }
                                if lane.sent.is_some() || lane.pending.is_some() {
                                    usage::notify(&store, &ledger);
                                }
                                if lane.state.is_terminal()
                                    || lane.active.summary.state
                                        == TurnState::PausedUnknownSideEffect
                                {
                                    let finished_sid = lane.active.session_id.clone();
                                    lanes.remove(&id);
                                    finish_lane_guard(&worker_guards, &finished_sid, &id);
                                    drain_speculative_outbox(&store, "offline-driver", 2);
                                } else {
                                    lanes.insert(id, lane);
                                }
                                changes.notify();
                            }
                            Err(error) => {
                                // Never repeat a driver step after a failed commit. If even
                                // the failure cannot be recorded, restart recovery owns it.
                                if let Some(mut lane) = lanes.remove(&id) {
                                    let failed_sid = lane.active.session_id.clone();
                                    finish_lane_guard(&worker_guards, &failed_sid, &id);
                                    let failed = store.db.write(move |db| {
                                        let saved = Active::get(db, &id)?;
                                        require(
                                            saved.session_id == lane.active.session_id
                                                && saved.summary == lane.active.summary,
                                        )?;
                                        lane.failed_with_message(db, code(error), None)
                                    });
                                    if failed.is_ok() {
                                        changes.notify();
                                    }
                                }
                            }
                        }
                    }
                }
                context::speculative::shutdown(&store);
            })?;
        Ok(Self {
            #[cfg(test)]
            reclaims,
            idle_deadline,
            idle_armed,
            decisions: Default::default(),
            turn_start: hex_core::lock_hierarchy::TurnStartMutex::new(()),
            session_guards,
            patrol_store,
            fyi_coalescer: Default::default(),
            cancel_table,
            approvals,
            acp_capabilities,
            drain_pending,
            queue: Some(tx),
            worker: Some(worker),
        })
    }
    pub(super) fn schedule_idle_reclaim(&self) {
        if self.idle_armed.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut deadline) = self.idle_deadline.lock()
            && deadline.is_none()
            && let Some(queue) = &self.queue
        {
            *deadline = Some(Instant::now() + Duration::from_secs(8));
            self.idle_armed.store(true, Ordering::Release);
            let _ = queue.try_send(Job::Activity);
        }
    }
    pub(super) fn wake_outbox(&self) {
        if let Some(q) = &self.queue
            && !self
                .drain_pending
                .swap(true, std::sync::atomic::Ordering::AcqRel)
            && q.try_send(Job::DrainOutbox).is_err()
        {
            self.drain_pending
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }
    pub(super) fn push_patrol_fyi(
        &self,
        suggestion: &LookAroundSuggestion,
        now_ms: u64,
    ) -> Option<w3_bots::coalesce::FlushedFyiBatch> {
        let id = suggestion.bot_id.clone();
        let name = self
            .patrol_store
            .db
            .call(move |db| Ok(Bot::get(db, &id)?.display_name))
            .ok()?;
        let mut coalescer = self.fyi_coalescer.lock().ok()?;
        match w3_bots::record_patrol_fyi(&mut coalescer, suggestion, name, now_ms) {
            w3_bots::coalesce::CoalesceOutcome::Flushed(batch) => Some(batch),
            _ => None,
        }
    }
    pub(super) fn on_urgent_fyi(
        &self,
        kind: w3_bots::coalesce::GroupNoticeKind,
        now_ms: u64,
    ) -> Option<w3_bots::coalesce::FlushedFyiBatch> {
        let mut coalescer = self.fyi_coalescer.lock().ok()?;
        match coalescer.push(
            w3_bots::coalesce::FyiNotice {
                bot_id: String::new(),
                bot_display_name: String::new(),
                title: String::new(),
                detail: String::new(),
                kind,
                timestamp_ms: now_ms,
            },
            now_ms,
        ) {
            w3_bots::coalesce::CoalesceOutcome::UrgentImmediate {
                piggybacked_fyi, ..
            } => piggybacked_fyi,
            _ => None,
        }
    }
    pub(super) fn pin_cancel(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> Option<impl Clone + use<>> {
        self.cancel_table.pin_cancel(session, turn)
    }
    pub(super) fn preempt_turn(&self, session: &SessionId, turn: &TurnId) {
        if let Ok(mut guards) = self.session_guards.lock()
            && let Some(tree) = guards.get_mut(session)
        {
            if let Some(guard) = tree.turns.remove(turn) {
                guard.trigger();
            }
            if tree.turns.is_empty() {
                guards.remove(session);
            }
        }
    }
    pub(super) fn preempt_session(&self, session: &SessionId) {
        if let Ok(mut guards) = self.session_guards.lock()
            && let Some(tree) = guards.remove(session)
        {
            tree.root.trigger();
        }
    }
    pub(super) fn acquire_turn_start(
        &self,
    ) -> Result<
        hex_core::lock_hierarchy::OrderedMutexGuard<
            '_,
            { hex_core::lock_hierarchy::LOCK_LEVEL_TURN_START },
            (),
        >,
    > {
        self.turn_start.lock().map_err(|_| Error::Denied)
    }
    pub(super) fn signal_cancel(&self, session: &SessionId, turn: &TurnId) {
        self.cancel_table.signal_cancel(session, turn);
    }
    pub(super) fn is_unknown_side_effect_fast(&self, session: &SessionId, turn: &TurnId) -> bool {
        self.cancel_table.is_unknown_side_effect(session, turn)
    }
    pub(in crate::transport::wire::turns) fn lookup_steer_slot(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> Option<live::SteerSlot> {
        self.cancel_table.lookup_steer_slot(session, turn)
    }
    pub(super) fn has_pending_approval(&self, turn: &TurnId) -> bool {
        self.approvals.has_pending_for_turn(turn)
    }
    pub(super) fn resolve_live_tool_approval(
        &self,
        k: &Kernel,
        s: &Session,
        c: &C,
    ) -> Result<Option<A>> {
        self.approvals.resolve(k, s, c)
    }
    pub(super) fn acp_steer_capability(&self, backend: &BackendId) -> Option<SteerCapability> {
        self.acp_capabilities.get(backend)
    }
    pub(in crate::transport) fn has_active_turns(&self) -> bool {
        self.cancel_table.has_active()
    }
    pub(super) fn interrupt(&self, ids: Vec<TurnId>) -> Result<()> {
        self.queue
            .as_ref()
            .ok_or(Error::Stopped)?
            .send(Job::Revoke(ids))
            .map_err(|_| Error::Stopped)
    }
    pub(super) fn command(&self, c: C) -> Result<A> {
        self.submit(c, None)
    }
    fn submit(&self, c: C, data: Option<Box<input::InputData>>) -> Result<A> {
        let _turn_start = if matches!(
            c,
            C::SendMessage { .. } | C::EditAndRegenerate { .. } | C::RetryLastTurn { .. }
        ) && data.as_ref().is_some_and(|d| d.scope.is_some())
        {
            Some(self.acquire_turn_start()?)
        } else {
            None
        };
        let (tx, rx) = mpsc::sync_channel(1);
        self.queue
            .as_ref()
            .ok_or(Error::Stopped)?
            .send(Job::Command(Box::new(c), data, tx))
            .map_err(|_| Error::Stopped)?;
        drop(_turn_start);
        rx.recv().map_err(|_| Error::Stopped)?
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Active {
    #[serde(default)]
    sent_effort: Option<String>,
    #[serde(default)]
    online: bool,
    turn_id: TurnId,
    session_id: SessionId,
    summary: TurnSummary,
}
record!(Active, TurnId, turn_id);
#[derive(Default)]
pub(super) struct RunTools {
    through: i64,
    running: Vec<(String, String, ActiveRunPhase)>,
    ttft_ms: Option<SafeU64>,
}
impl RunTools {
    // Scan each committed delta once per (turn_id, attempt_epoch).
    // Never poll, retain output, or leak prior attempt_epoch TTFT across switchover.
    fn update(
        &mut self,
        db: &Connection,
        sid: &SessionId,
        id: &TurnId,
        epoch: SafeU64,
    ) -> Result<()> {
        let topic = json(&StreamTopic::SessionTimeline {
            session_id: sid.clone(),
        })?;
        let mut stmt = db.prepare_cached(
            "SELECT seq,body FROM wire_log WHERE topic=? AND seq>? ORDER BY seq DESC",
        )?;
        let mut rows = stmt.query(rusqlite::params![topic, self.through])?;
        let mut through = self.through;
        let mut events = Vec::new();
        let mut found_ttft = None;
        while let Some(row) = rows.next()? {
            through = through.max(row.get(0)?);
            let StreamPayload::SessionDelta { delta } = decode(row.get(1)?)? else {
                continue;
            };
            match delta {
                StreamDeltaEvent::TurnStarted {
                    turn_id,
                    attempt_epoch,
                    ..
                } if turn_id == *id && attempt_epoch == epoch => break,
                StreamDeltaEvent::Switchover { trace, .. }
                    if trace.turn_id == *id && trace.to_attempt_epoch == epoch =>
                {
                    break;
                }
                StreamDeltaEvent::ToolEvent {
                    turn_id,
                    attempt_epoch,
                    receipt,
                    ..
                } if turn_id == *id && attempt_epoch == epoch => events.push(receipt),
                StreamDeltaEvent::TextDelta {
                    turn_id,
                    attempt_epoch,
                    ttft_ms: Some(ms),
                    ..
                } if turn_id == *id && attempt_epoch == epoch => {
                    found_ttft = Some(ms);
                }
                _ => {}
            }
        }
        if self.ttft_ms.is_none() {
            self.ttft_ms = found_ttft;
        }
        for r in events.into_iter().rev() {
            self.running.retain(|(call, _, _)| *call != r.call_id);
            if r.status == ToolExecutionStatus::Running {
                let phase = if matches!(
                    r.payload,
                    Some(ToolReceiptPayload::Approval {
                        resolution: None,
                        ..
                    })
                ) {
                    ActiveRunPhase::WaitingApproval
                } else {
                    ActiveRunPhase::ToolExecuting
                };
                self.running.push((r.call_id, r.tool_name, phase));
            }
        }
        self.through = through;
        Ok(())
    }
}
pub(super) fn active_runs(
    db: &Connection,
    tools: &mut std::collections::HashMap<(TurnId, SafeU64), RunTools>,
) -> Result<Vec<ActiveRunEntry>> {
    let mut runs = Vec::new();
    let mut active_keys = std::collections::HashSet::new();
    for a in Active::all(db)? {
        let t = a.summary;
        let mut phase = match t.state {
            TurnState::Streaming => ActiveRunPhase::Streaming,
            TurnState::Queued | TurnState::Switching => ActiveRunPhase::Thinking,
            _ => continue,
        };
        let s = SessionSummary::get(db, &a.session_id)?;
        let mut name = None;
        let key = (t.turn_id.clone(), t.attempt_epoch);
        active_keys.insert(key.clone());
        let cursor = tools.entry(key).or_default();
        cursor.update(db, &a.session_id, &t.turn_id, t.attempt_epoch)?;
        if let Some((_, tool, p)) = cursor.running.last() {
            phase = *p;
            if !tool.trim().is_empty() && tool.len() <= 128 && !tool.chars().any(char::is_control) {
                name = Some(tool.clone());
            }
        }
        let mut title = s.title;
        title.retain(|c| !c.is_control());
        title.truncate(title.floor_char_boundary(256));
        runs.push(ActiveRunEntry {
            session_id: a.session_id,
            turn_id: t.turn_id,
            bot_id: t.bot_id,
            group_id: match s.target {
                SessionTarget::GroupChat { group_id } => Some(group_id),
                _ => None,
            },
            group_task_id: None,
            session_title: title,
            current_tool_name: name,
            phase,
            started_at_ms: t.started_at_ms,
            updated_at_ms: t.started_at_ms,
            ttft_ms: cursor.ttft_ms,
        });
    }
    runs.sort_by(|a, b| a.turn_id.as_str().cmp(b.turn_id.as_str()));
    runs.truncate(MAX_ACTIVE_RUNS);
    tools.retain(|key, _| active_keys.contains(key) && runs.iter().any(|r| r.turn_id == key.0));
    if json(&runs)?.len() > MAX_ACTIVE_RUNS_FRAME_BYTES {
        for run in &mut runs {
            run.session_title.clear();
        }
        if json(&runs)?.len() > MAX_ACTIVE_RUNS_FRAME_BYTES {
            for run in &mut runs {
                run.current_tool_name = None;
                run.group_id = None;
            }
        }
        while json(&runs)?.len() > MAX_ACTIVE_RUNS_FRAME_BYTES {
            runs.pop();
        }
    }
    Ok(runs)
}

pub(super) fn idle_service(db: &Connection, id: &ServiceId) -> Result<()> {
    let mut query = db.prepare("SELECT backend FROM route_bindings WHERE service=?")?;
    let routes = query
        .query_map([id.as_str()], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for active in Active::all(db)? {
        require(
            !routes
                .iter()
                .any(|r| r == active.summary.backend_id.as_str()),
        )?;
    }
    require(!db.query_row("SELECT EXISTS(SELECT 1 FROM live_grants g JOIN route_bindings r ON r.backend=json_extract(g.origin,'$.backend') WHERE r.service=? AND g.draft=1 AND g.phase IN ('reserved','claimed','dispatched'))",[id.as_str()],|row|row.get::<_,bool>(0))?)
}
pub(super) fn active(db: &Connection, id: &SessionId) -> Result<Vec<TurnSummary>> {
    Ok(Active::all(db)?
        .into_iter()
        .filter(|a| &a.session_id == id)
        .map(|a| a.summary)
        .collect())
}
pub(super) fn active_all(db: &Connection) -> Result<Vec<(SessionId, TurnSummary)>> {
    Ok(Active::all(db)?
        .into_iter()
        .map(|a| (a.session_id, a.summary))
        .collect())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScopeTurnActivity {
    Idle,
    PausedForApproval,
    ActivelyMutating,
}

impl ScopeTurnActivity {
    pub(super) fn check(self, require_idle: bool) -> Result<()> {
        match self {
            Self::Idle => Ok(()),
            _ if require_idle => Err(Error::Public(
                ErrorCode::Conflict,
                "Git operation blocked by an active turn. Resolve or stop the turn first.",
            )),
            Self::PausedForApproval => Ok(()),
            Self::ActivelyMutating => Err(Error::Public(
                ErrorCode::Conflict,
                "Workspace busy. Wait for the bot to pause or finish before retrying.",
            )),
        }
    }
}

pub(super) fn scope_activity(db: &Connection, sc: &WorkspaceScopeId) -> Result<ScopeTurnActivity> {
    use ScopeTurnActivity::*;
    if crate::pty::proc_host::ManagedProcHost::global().workspace_busy(sc)? {
        return Ok(ActivelyMutating);
    }
    // Never infer a safe pause from the absence of a wire record or from an old ticket.
    let barrier = "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.workspace_scope_id=?1 AND (
        EXISTS(SELECT 1 FROM cleanup_barriers WHERE session_id=s.id)
        OR EXISTS(SELECT 1 FROM turns t WHERE t.session_id=s.id AND (
            EXISTS(SELECT 1 FROM effects WHERE turn_id=t.id AND status='OutcomeUnknown')
            OR (t.status='running' AND NOT EXISTS(
                SELECT 1 FROM wire_records a WHERE a.kind='Active'
                AND replace(a.id,'-','')=lower(hex(t.id))
                AND replace(json_extract(a.body,'$.session_id'),'-','')=lower(hex(s.id))))))))";
    if db.query_row(barrier, [sc.as_str()], |r| r.get::<_, bool>(0))? {
        return Ok(ActivelyMutating);
    }
    let active = Active::all(db)?;
    let mut state = Idle;
    for session in SessionSummary::all(db)?
        .into_iter()
        .filter(|s| s.workspace.scope_id() == Some(sc))
    {
        let mut matched = false;
        for current in active.iter().filter(|a| a.session_id == session.session_id) {
            let turn = &current.summary;
            matched = true;
            if matches!(turn.state, TurnState::PausedUnknownSideEffect) {
                return Ok(ActivelyMutating);
            }
            let pending = "SELECT EXISTS(SELECT 1 FROM tool_approvals WHERE session=?1
                AND resolution IS NULL AND json_extract(body,'$.turn.turn_id')=?2
                AND json_extract(body,'$.turn.attempt_epoch')=?3 AND json_extract(body,'$.turn.bot_id')=?4
                AND (NOT ?5 OR EXISTS(SELECT 1 FROM wire_records w WHERE w.kind='TurnShadowInterrupted'
                    AND w.id=?2 AND json_extract(w.body,'$.state')='Pending'
                    AND json_extract(w.body,'$.reason')='paused_for_human')))";
            let ticket = rusqlite::params![
                session.session_id.as_str(),
                turn.turn_id.as_str(),
                i64::try_from(turn.attempt_epoch.get()).map_err(|_| Error::Invalid)?,
                turn.bot_id.as_str(),
                current.online
            ];
            if !db.query_row(pending, ticket, |r| r.get::<_, bool>(0))? {
                return Ok(ActivelyMutating);
            }
            state = PausedForApproval;
        }
        if session.is_running && !matched {
            return Ok(ActivelyMutating);
        }
    }
    Ok(state)
}

// Only a paused native observation or an orphaned unreconciled TurnShadowInterrupted
// may close/unlock a live turn this way. No general running fence or provider execution
// right is granted. `effects.status = 'OutcomeUnknown'` is strictly preserved.
pub(super) fn resolve_live(db: &Connection, f: crate::store::Fence, confirm: bool) -> Result<()> {
    let turn_id = TurnId::new(f.turn.to_string());
    let session_id = SessionId::new(f.session.to_string());
    let mut session = if let Some(a) = Active::find(db, &turn_id)? {
        require(
            a.online
                && a.summary.state == TurnState::PausedUnknownSideEffect
                && a.turn_id == a.summary.turn_id
                && a.session_id.as_str() == f.session.to_string()
                && a.summary.bot_id.as_str() == f.bot.to_string()
                && a.summary.backend_id.as_str() == f.backend.to_string()
                && a.summary.attempt_epoch.get() as i64 == f.epoch,
        )?;
        let session = a.finish(db)?;
        require(
            db.execute(
                "UPDATE turns SET status=?,attempt_epoch=attempt_epoch+1
            WHERE id=? AND status IN ('closed','live') AND attempt_epoch=? AND session_id=? AND bot_id=?",
                rusqlite::params![
                    if confirm { "closed" } else { "cancelled" },
                    f.turn,
                    f.epoch,
                    f.session,
                    f.bot
                ],
            )? == 1,
        )?;
        db.execute(
            "UPDATE attempts SET fenced=1,status='closed' WHERE turn_id=? AND fenced=0",
            [f.turn],
        )?;
        db.execute(
            "UPDATE live_grants SET phase='closed' WHERE turn=? AND phase IN ('reserved','claimed','dispatched','draining','review')",
            [turn_id.as_str()],
        )?;
        session
    } else {
        // Orphan unlock: Active is absent (e.g. legacy zombie TurnShadowInterrupted after restart).
        require(live::has_interrupted_shadow_for_turn(db, turn_id.as_str())?)?;
        let mut s = SessionSummary::get(db, &session_id)?;
        s.is_running = !active(db, &session_id)?.is_empty();
        s.save(db)?;
        db.execute(
            "UPDATE turns SET status=? WHERE id=? AND session_id=? AND bot_id=?",
            rusqlite::params![
                if confirm { "closed" } else { "cancelled" },
                f.turn,
                f.session,
                f.bot
            ],
        )?;
        db.execute(
            "UPDATE attempts SET fenced=1,status='closed' WHERE turn_id=? AND fenced=0",
            [f.turn],
        )?;
        db.execute(
            "UPDATE live_grants SET phase='closed' WHERE turn=? AND phase IN ('reserved','claimed','dispatched','draining','review')",
            [turn_id.as_str()],
        )?;
        s
    };

    // Clear dirty native turn row and force native_id=NULL (never resume a dirty native session).
    db.execute(
        "UPDATE native_turns SET pending=0, native_id=NULL
         WHERE session=?1 AND subject=?2 AND backend=?3 AND pending=1",
        rusqlite::params![
            f.session.to_string(),
            f.bot.to_string(),
            f.backend.to_string()
        ],
    )?;

    // Migrate TurnShadowInterrupted -> TurnShadowReconciled so same-workspace lock lifts immediately.
    live::reconcile_shadow_by_human_decision(db, &turn_id, confirm)?;

    // Recompute session.has_needs_you (preserving true if any other review checkpoint remains).
    w3_bots::refresh_pending(db, &session.session_id)?;
    let has_other_review: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM resume_checkpoints c JOIN turns t ON c.turn=t.id
         WHERE t.session_id=?1 AND c.state='review')",
        [f.session],
        |r| r.get(0),
    )?;
    session = SessionSummary::get(db, &session.session_id)?;
    if has_other_review && !session.has_needs_you {
        session.has_needs_you = true;
        session.save(db)?;
    }

    sessions::append(
        db,
        &mut session,
        TimelineEntryKind::SystemNotice {
            code: None,
            message: if confirm {
                "Human review sealed the unknown write. Continue with fresh input."
            } else {
                "Human review cancelled the turn. The write outcome remains unknown."
            }
            .into(),
            severity: if confirm {
                NoticeSeverity::Info
            } else {
                NoticeSeverity::Warning
            },
        },
    )?;
    Ok(())
}

/// Idempotently persists `effects(OutcomeUnknown, NULL)`, `resume_checkpoints('external', 'review')`,
/// and `session.has_needs_you = true` inside the caller's SQLite transaction so `ListNeedsYou`
/// and human Confirm reconciliation immediately surface this unresolved native turn.
pub(super) fn ensure_unknown_review_checkpoint(
    db: &Connection,
    session: &SessionSummary,
    turn_id: &TurnId,
    bot_id: &BotId,
    backend_id: &BackendId,
    attempt_epoch: SafeU64,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    use uuid::Uuid;
    let Ok(turn_uuid) = parse::<Uuid>(turn_id.as_str()) else {
        return Ok(());
    };
    let Ok(session_uuid) = parse::<Uuid>(session.session_id.as_str()) else {
        return Ok(());
    };
    let Ok(bot_uuid) = parse::<Uuid>(bot_id.as_str()) else {
        return Ok(());
    };
    let Ok(backend_uuid) = parse::<Uuid>(backend_id.as_str()) else {
        return Ok(());
    };

    // Ensure parent rows exist for turns/attempts joins required by recovery::ROWS.
    let (target_kind, owner_uuid) = match &session.target {
        SessionTarget::DirectBot { bot_id } => ("bot", parse::<Uuid>(bot_id.as_str())?),
        SessionTarget::GroupChat { group_id } => ("group", parse::<Uuid>(group_id.as_str())?),
    };
    let chain_uuid = Bot::get(db, bot_id)
        .ok()
        .and_then(|b| parse::<Uuid>(b.fallback_chain_id.as_str()).ok())
        .unwrap_or_else(Uuid::now_v7);
    db.execute(
        "INSERT OR IGNORE INTO fallback_chains VALUES(?)",
        [chain_uuid],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO bots VALUES(?,?)",
        rusqlite::params![bot_uuid, chain_uuid],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO sessions VALUES(?,?,?,?)",
        rusqlite::params![
            session_uuid,
            target_kind,
            owner_uuid,
            session.workspace.scope_id().map(|v| v.as_str())
        ],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO turns VALUES(?,?,?,?,'live')",
        rusqlite::params![
            turn_uuid,
            session_uuid,
            bot_uuid,
            attempt_epoch.get() as i64
        ],
    )?;
    let existing_attempt: Option<Uuid> = db
        .query_row(
            "SELECT id FROM attempts WHERE turn_id=? ORDER BY attempt_epoch DESC, rowid DESC LIMIT 1",
            [turn_uuid],
            |r| r.get(0),
        )
        .optional()?;
    let attempt_uuid = match existing_attempt {
        Some(id) => id,
        None => {
            let id = Uuid::now_v7();
            db.execute(
                "INSERT INTO attempts VALUES(?,?,?,?,'live',0)",
                rusqlite::params![id, turn_uuid, attempt_epoch.get() as i64, backend_uuid],
            )?;
            id
        }
    };

    // Ensure a live_start outbox marker exists so recovery::ROWS marks r.observation = true.
    let has_live_start: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM resume_checkpoints start JOIN outbox_effects o ON o.command=start.command
         WHERE start.turn=?1 AND o.kind='live_start')",
        [turn_uuid],
        |r| r.get(0),
    )?;
    if !has_live_start {
        let start_cmd = Uuid::now_v7();
        let seq: i64 = db.query_row(
            "INSERT INTO canonical_events SELECT ?1,?2,coalesce(max(seq),0)+1,?3,'live_start',''
             FROM canonical_events WHERE session_id=?2 RETURNING seq",
            rusqlite::params![Uuid::now_v7(), session_uuid, attempt_uuid],
            |r| r.get(0),
        )?;
        db.execute(
            "INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state)
             VALUES(?1,?1,?2,?3,'external','','completed')",
            rusqlite::params![start_cmd, turn_uuid, attempt_uuid],
        )?;
        db.execute(
            "INSERT INTO command_receipts VALUES(?1,?2,?3)",
            rusqlite::params![start_cmd, session_uuid, seq],
        )?;
        db.execute(
            "INSERT INTO outbox_effects VALUES(?1,'live_start')",
            [start_cmd],
        )?;
    }

    // Idempotent: avoid inserting duplicate review checkpoints for the same turn.
    let has_review: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM resume_checkpoints WHERE turn=?1 AND operation='external' AND state='review')",
        [turn_uuid],
        |r| r.get(0),
    )?;
    if !has_review {
        let fp = receipts::digest(&("native-unknown-review", turn_uuid, attempt_uuid))?;
        let key = Uuid::from_bytes(fp[..16].try_into().map_err(|_| Error::Invalid)?);
        let action = Uuid::now_v7();
        let inserted = db.execute(
            "INSERT OR IGNORE INTO effects(id, turn_id, attempt_id, action_key, status, digest)
             VALUES(?1,?2,?3,?4,'OutcomeUnknown',NULL)",
            rusqlite::params![action, turn_uuid, attempt_uuid, key],
        )?;
        let effect_id: Uuid = if inserted == 1 {
            action
        } else {
            db.query_row(
                "SELECT id FROM effects WHERE turn_id=?1 AND action_key=?2",
                rusqlite::params![turn_uuid, key],
                |r| r.get(0),
            )?
        };
        let scope = session.workspace.scope_id();
        let generation = scope.map(|id| workspace::generation(db, id)).transpose()?;
        db.execute(
            "INSERT OR IGNORE INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state,scope,generation)
             VALUES(?1,?2,?3,?4,'external','','review',?5,?6)",
            rusqlite::params![
                effect_id,
                key,
                turn_uuid,
                attempt_uuid,
                scope.map(|s| s.as_str()),
                generation
            ],
        )?;
    }

    let mut updated_session = SessionSummary::get(db, &session.session_id)?;
    if !updated_session.has_needs_you {
        updated_session.has_needs_you = true;
        updated_session.save(db)?;
    }
    Ok(())
}

/// Atomically preserves settled approval cards + appends trailing `OutcomeUnknown` card,
/// persists `effects(OutcomeUnknown, NULL)` + `resume_checkpoints(review)`, pauses the
/// active turn in `PausedUnknownSideEffect`, and sets `session.has_needs_you = true`.
pub(super) fn persist_unknown_side_effect_review(
    db: &Connection,
    turn_id: &TurnId,
    reason: &str,
) -> Result<()> {
    let mut active = Active::get(db, turn_id)?;
    if !active.preserve_terminal(db)? {
        if !active.has_unknown_outcome_receipt(db)? {
            let mut receipts =
                live::settled_receipts_for_turn(db, &active.session_id, &active.turn_id)?;
            receipts.push(ToolReceiptSummary {
                call_id: format!("native-unknown-{}", turn_id.as_str()),
                tool_name: "native".into(),
                tier: ToolExecutionTier::WriteOrCommandCard,
                status: ToolExecutionStatus::OutcomeUnknown,
                summary: reason.into(),
                digest: None,
                affected_target: None,
                payload: None,
            });
            active.publish_tools_batch(db, receipts, Some(String::new()))?;
        }
        let session = SessionSummary::get(db, &active.session_id)?;
        ensure_unknown_review_checkpoint(
            db,
            &session,
            &active.turn_id,
            &active.summary.bot_id,
            &active.summary.backend_id,
            active.summary.attempt_epoch,
        )?;
        active.pause_unknown(db)?;
        let mut s = SessionSummary::get(db, &active.session_id)?;
        if !s.has_needs_you {
            s.has_needs_you = true;
            s.save(db)?;
        }
    }
    Ok(())
}
impl Active {
    fn emit(&self, db: &Connection, event: impl FnOnce(SafeU64) -> StreamDeltaEvent) -> Result<()> {
        streams::emit(
            db,
            &StreamTopic::SessionTimeline {
                session_id: self.session_id.clone(),
            },
            |seq| StreamPayload::SessionDelta { delta: event(seq) },
        )?;
        Ok(())
    }
    fn finish(&self, db: &Connection) -> Result<SessionSummary> {
        self.finish_with_status(db, false)
    }
    fn finish_with_status(&self, db: &Connection, failed: bool) -> Result<SessionSummary> {
        if self.online {
            live::journal::finish(db, self, failed)?;
            admission::release(db, &admission::owner_key(&self.turn_id, false))?;
        }
        usage::stop(db, &self.turn_id)?;
        Active::remove(db, &self.turn_id)?;
        db.execute(
            "DELETE FROM context_media WHERE session=? AND bot=? AND turn=?",
            [
                self.session_id.as_str(),
                self.summary.bot_id.as_str(),
                self.turn_id.as_str(),
            ],
        )?;
        selection::refresh(db, self)?;
        let mut s = SessionSummary::get(db, &self.session_id)?;
        s.is_running = !active(db, &self.session_id)?.is_empty();
        s.save(db)?;
        Ok(s)
    }
    fn has_unknown_outcome_receipt(&self, db: &Connection) -> Result<bool> {
        let mut stmt = db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq")?;
        for row in stmt.query_map([self.session_id.as_str()], |r| r.get::<_, String>(0))? {
            let entry: TimelineEntry = decode(row?)?;
            if let TimelineEntryKind::AssistantMessage {
                turn_id,
                tool_receipts,
                ..
            } = entry.kind
                && turn_id == self.turn_id
                && tool_receipts
                    .iter()
                    .any(|r| r.status == ToolExecutionStatus::OutcomeUnknown)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    // Completion has already been reduced. Until cleanup is confirmed, a
    // cancellation or crash must retain the unresolved terminal for review.
    fn preserve_terminal(&mut self, db: &Connection) -> Result<bool> {
        if self.online
            && db.execute(
                "UPDATE live_grants SET phase='review' WHERE turn=? AND phase='draining'",
                [self.turn_id.as_str()],
            )? != 0
        {
            approval::cancel_turn(db, self)?;
            usage::stop(db, &self.turn_id)?;
            admission::release(db, &admission::owner_key(&self.turn_id, false))?;
            if !self.has_unknown_outcome_receipt(db)? {
                let emitted =
                    live::emitted_tool_receipts_for_turn(db, &self.session_id, &self.turn_id)?;
                let settled = live::settled_receipts_for_turn(db, &self.session_id, &self.turn_id)?;
                let mut receipts = live::merge_emitted_and_settled(emitted, settled, None);
                receipts.push(ToolReceiptSummary {
                    call_id: format!("native-unknown-{}", self.turn_id.as_str()),
                    tool_name: "native".into(),
                    tier: ToolExecutionTier::WriteOrCommandCard,
                    status: ToolExecutionStatus::OutcomeUnknown,
                    summary:
                        "Unverified native turn completion — read-only reconciliation required"
                            .into(),
                    digest: None,
                    affected_target: None,
                    payload: None,
                });
                self.publish_tools_batch(db, receipts, Some(String::new()))?;
            }
            let session = SessionSummary::get(db, &self.session_id)?;
            ensure_unknown_review_checkpoint(
                db,
                &session,
                &self.turn_id,
                &self.summary.bot_id,
                &self.summary.backend_id,
                self.summary.attempt_epoch,
            )?;
            self.pause_unknown(db)?;
            let mut s = SessionSummary::get(db, &self.session_id)?;
            if !s.has_needs_you {
                s.has_needs_you = true;
                s.save(db)?;
            }
            return Ok(true);
        }
        Ok(false)
    }
    fn interrupted_by_restart(&self, db: &Connection) -> Result<()> {
        if self.summary.state == TurnState::PausedUnknownSideEffect {
            return Ok(());
        }
        self.cancelled(db)?;
        if Active::find(db, &self.turn_id)?.is_some() {
            return Ok(());
        }
        let mut session = SessionSummary::get(db, &self.session_id)?;
        sessions::append(
            db,
            &mut session,
            TimelineEntryKind::SystemNotice {
                code: None,
                severity: NoticeSeverity::Info,
                message: group_tasks::RESTART_NOTICE.into(),
            },
        )?;
        CoordinatorWaveState::restart(db, &self.session_id, &self.summary)
    }

    fn cancelled(&self, db: &Connection) -> Result<()> {
        if self.clone().preserve_terminal(db)? {
            return Ok(());
        }
        approval::cancel_turn(db, self)?;
        self.finish(db)?;
        self.emit(db, |seq| StreamDeltaEvent::TurnCancelled {
            session_id: self.session_id.clone(),
            turn_id: self.turn_id.clone(),
            bot_id: self.summary.bot_id.clone(),
            attempt_epoch: self.summary.attempt_epoch,
            seq,
            cleanup: if self.online {
                ProcessCleanupStatus::Unknown
            } else {
                ProcessCleanupStatus::Confirmed
            },
        })
    }
}
pub(super) fn revoke(db: &Connection, id: &WorkspaceScopeId) -> Result<Vec<TurnId>> {
    for session in SessionSummary::all(db)? {
        if session.workspace.scope_id() == Some(id) {
            clear_permissions(db, Some(&session.session_id))?;
            if CoordinatorWaveState::find(db, &session.session_id)?.is_some() {
                CoordinatorWaveState::cancel(db, &session.session_id)?;
            }
        }
    }
    let mut ids = vec![];
    for a in Active::all(db)? {
        let session = SessionSummary::get(db, &a.session_id)?;
        if session.workspace.scope_id() == Some(id)
            && a.summary.state != TurnState::PausedUnknownSideEffect
        {
            a.cancelled(db)?;
            ids.push(a.turn_id);
        }
    }
    Ok(ids)
}
pub(super) fn prepare(db: &Connection) -> Result<()> {
    approval::init(db)?;
    spend::init(db)?;
    outbox::init(db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS live_grants(
            request TEXT PRIMARY KEY,run TEXT UNIQUE NOT NULL,turn TEXT NOT NULL,
            attempt TEXT NOT NULL,draft INTEGER NOT NULL,fingerprint TEXT NOT NULL,phase TEXT NOT NULL,origin TEXT NOT NULL);
        CREATE UNIQUE INDEX IF NOT EXISTS one_draft_request ON live_grants(turn) WHERE draft=1;
        CREATE INDEX IF NOT EXISTS grant_turn ON live_grants(turn);
        CREATE TABLE IF NOT EXISTS live_starts(
            run TEXT PRIMARY KEY, claimed INTEGER NOT NULL,command BLOB UNIQUE NOT NULL,
            turn TEXT NOT NULL,attempt TEXT NOT NULL,outbox TEXT UNIQUE NOT NULL); CREATE TABLE IF NOT EXISTS wire_handoff_v1(
        id TEXT PRIMARY KEY, seal TEXT NOT NULL, body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS wire_imports_v1(
        id TEXT PRIMARY KEY REFERENCES wire_handoff_v1(id),seal TEXT NOT NULL,
        attempt TEXT UNIQUE NOT NULL,through_seq INTEGER NOT NULL);",
    )?;
    for a in Active::all(db)? {
        SessionSummary::get(db, &a.session_id)?;
    }
    Choice::all(db)?;
    Ok(())
}
pub(super) fn recover(db: &Connection) -> Result<()> {
    clear_permissions(db, None)?;
    db.execute(
        "UPDATE live_grants SET phase='closed' WHERE phase IN ('reserved','claimed','dispatched')",
        [],
    )?;
    // The offline driver owns no OS processes. Never resend an interrupted
    // message or turn a persisted unknown action into successful cleanup.
    for a in Active::all(db)? {
        a.interrupted_by_restart(db)?;
    }
    Ok(())
}

impl Lane {
    pub(super) fn failed_with_message(
        &mut self,
        db: &Connection,
        code: ErrorCode,
        custom_message: Option<live::FailureNotice>,
    ) -> Result<()> {
        use rusqlite::OptionalExtension;
        let t = &self.active.summary;
        let engine = db
            .query_row(
                "SELECT name FROM wire_drivers WHERE id=?",
                [t.backend_id.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .filter(|s| matches!(s.as_str(), "agy" | "codex" | "claude" | "gemini"))
            .unwrap_or_else(|| "api".into());
        let handoff::TurnFailureDiagnostic {
            code,
            message,
            recovery_action,
            details,
        } = handoff::TurnFailureDiagnostic::new(
            code,
            &engine,
            &t.backend_id,
            &t.model_id,
            &self.active.session_id,
        );
        let redactor = core::SecretRedactor::new();
        let (details, recovery_action) = custom_message
            .as_ref()
            .and_then(|n| n.protocol.as_deref())
            .filter(|e| e.code == code)
            .map_or((details, recovery_action), |e| {
                (e.details.clone(), e.recovery_action.clone())
            });
        let details = details.map(|v| redactor.redact_for_diagnostic(&v));
        let cause = custom_message.as_ref().and_then(|notice| notice.cause);
        let resolved_msg = custom_message
            .map(|notice| notice.message)
            .filter(|m| !m.trim().is_empty())
            .map(|m| redactor.redact_for_diagnostic(&m))
            .unwrap_or_else(|| message.to_owned());
        let mut error = ProtocolError::new(code, resolved_msg.clone());
        error.recovery_action = recovery_action;
        error.details = details.clone();
        if let Some(cause) = cause {
            let diagnostic = error.details.get_or_insert_with(String::new);
            if !diagnostic.is_empty() {
                diagnostic.push(' ');
            }
            diagnostic.push_str(&format!("[cause={}]", cause.token()));
        }
        let mut s = self.active.finish_with_status(db, true)?;
        CoordinatorWaveState::finish(db, &s.session_id, t, &resolved_msg, true)?;
        let notice_msg = if matches!(s.target, SessionTarget::GroupChat { .. }) {
            let raw_name = Bot::get(db, &t.bot_id)
                .map(|b| b.display_name)
                .unwrap_or_else(|_| t.bot_id.to_string());
            let clean_name: String = redactor
                .redact_for_diagnostic(&raw_name)
                .chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect();
            let prefix = clean_name.trim();
            if prefix.is_empty() {
                resolved_msg.clone()
            } else {
                format!("[{prefix}] {resolved_msg}")
            }
        } else {
            resolved_msg.clone()
        };
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::SystemNotice {
                code: Some(code),
                message: failure_notice(notice_msg, details.as_deref(), cause),
                severity: NoticeSeverity::Warning,
            },
        )?;
        self.active.emit(db, |seq| StreamDeltaEvent::TurnFailed {
            session_id: s.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            seq,
            failure: SwitchoverFailureKind::ChainExhausted,
            error,
            per_slot_reasons: vec![SlotFailureReason {
                backend_id: t.backend_id.clone(),
                model_id: t.model_id.clone(),
                code,
                detail: details.unwrap_or_else(|| resolved_msg.clone()),
            }],
        })?;
        if !self.online {
            self.step(Input::Cancel);
        }
        Ok(())
    }
}
pub(in crate::transport::wire) fn parse<T: std::str::FromStr>(id: &str) -> Result<T> {
    id.parse().map_err(|_| Error::Invalid)
}
#[derive(Serialize, Deserialize)]
struct Choice {
    id: String,
    backend: BackendId,
    model: String,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    rev: Option<SafeU64>,
}
record!(Choice, String, id);
fn apply(
    db: &Connection,
    lanes: &mut Lanes,
    c: C,
    providers: &Providers,
    data: Option<Box<input::InputData>>,
) -> Result<A> {
    if let C::SelectTurnModel {
        session_id,
        bot_id,
        backend_id,
        model_id,
        policy,
        effort,
        expected_rev,
    } = &c
    {
        context::writable(db, session_id)?;
        selection::validate(db, &c, providers)?;
        if *policy == MidTurnSwitchPolicy::NextTurnOnly {
            if providers.route(backend_id).is_some() {
                handoff::visible_history(db, session_id, bot_id)?;
            }
            Choice {
                id: format!("{session_id}/{bot_id}"),
                backend: backend_id.clone(),
                model: model_id.clone(),
                effort: effort.clone(),
                rev: Some(*expected_rev),
            }
            .save(db)?;
            return selection::publish(db, session_id, bot_id, None, *policy);
        }
        if let Some(lane) = lanes
            .values_mut()
            .find(|l| l.active.session_id == *session_id && l.active.summary.bot_id == *bot_id)
            && let Some(slot_index) = lane.state.chain().slots().iter().position(|x| {
                x.backend_id.to_string() == backend_id.as_str() && x.model_id == *model_id
            })
        {
            lane.manual_effort = Some((slot_index, effort.clone()));
        }
        apply(
            db,
            lanes,
            C::SwitchTurnBackend {
                session_id: session_id.clone(),
                bot_id: bot_id.clone(),
                turn_id: None,
                target_backend_id: backend_id.clone(),
                target_model_id: model_id.clone(),
                policy: *policy,
            },
            providers,
            None,
        )?;
        return selection::ack(db, session_id, bot_id);
    }
    match c {
        C::SendMessage { .. } => {
            input::dispatch(db, lanes, c, providers, *data.ok_or(Error::Denied)?)
        }
        C::EditAndRegenerate { .. } => {
            ops::dispatch_edit_and_regenerate(db, lanes, c, providers, *data.ok_or(Error::Denied)?)
        }
        C::RetryLastTurn { .. } => {
            ops::dispatch_retry_last_turn(db, lanes, c, providers, *data.ok_or(Error::Denied)?)
        }
        C::CancelTurn {
            session_id,
            turn_id,
        } => {
            let _ = outbox::cancel_session_jobs(db, session_id.as_str(), now()?.get());
            let mut lane = lanes.remove(&turn_id).ok_or(Error::Stale)?;
            require(lane.active.session_id == session_id)?;
            lane.step(Input::Cancel);
            require(lane.state.is_cancelled())?;
            lane.active.cancelled(db)?;
            Ok(A::TurnCancelAck {
                session_id,
                turn_id,
                cleanup: ProcessCleanupStatus::Confirmed,
            })
        }
        C::SwitchTurnBackend {
            session_id,
            turn_id,
            bot_id,
            target_backend_id,
            target_model_id,
            policy,
        } => {
            context::writable(db, &session_id)?;
            let s = SessionSummary::get(db, &session_id)?;
            workspace::check(db, &s)?;
            if let Some(scope) = s.workspace.scope_id() {
                admission::check_bind(db, scope)?;
            }
            require(
                handoff::route(db, &s.target, std::slice::from_ref(&bot_id))?.contains(&bot_id),
            )?;
            let lane = lanes.values_mut().find(|l| {
                l.active.session_id == session_id
                    && l.active.summary.bot_id == bot_id
                    && turn_id.as_ref().is_none_or(|t| t == &l.active.turn_id)
            });
            if let Some(id) = &turn_id
                && lane.is_none()
            {
                let live = Active::get(db, id)?;
                require(
                    live.online
                        && live.session_id == session_id
                        && live.summary.bot_id == bot_id
                        && policy == MidTurnSwitchPolicy::NextTurnOnly,
                )?;
            }
            let new_attempt_epoch = match policy {
                MidTurnSwitchPolicy::NextTurnOnly => {
                    let b = Bot::get(db, &bot_id)?;
                    let chain = FallbackChain::get(db, &b.fallback_chain_id)?;
                    let demo = catalog::demo_slots(db)?;
                    let online = providers.live_chain(&chain);
                    valid(chain.slots.iter().any(|x| {
                        x.backend_id == target_backend_id
                            && x.model_id == target_model_id
                            && x.health == FallbackSlotHealth::Ready
                            && providers.selectable(x, online, &demo)
                    }))?;
                    if online {
                        handoff::visible_history(db, &session_id, &bot_id)?;
                    }
                    Choice {
                        id: format!("{session_id}/{bot_id}"),
                        backend: target_backend_id,
                        model: target_model_id,
                        effort: None,
                        rev: None,
                    }
                    .save(db)?;
                    None
                }
                MidTurnSwitchPolicy::AbortAndHandoff => {
                    let _ = outbox::cancel_session_jobs(db, session_id.as_str(), now()?.get());
                    let lane = lane.ok_or(Error::Stale)?;
                    let target_slot_index = lane
                        .state
                        .chain()
                        .slots()
                        .iter()
                        .position(|x| {
                            x.backend_id.to_string() == target_backend_id.as_str()
                                && x.model_id == target_model_id
                        })
                        .ok_or(Error::Exhausted)?;
                    let effects = lane.step(Input::ManualSwitch {
                        target_slot_index,
                        expected_epoch: Some(lane.state.epoch()),
                        capsule_required_tokens: lane.text.len() as u32,
                        target_input_budget: context::input_budget(
                            db,
                            &target_backend_id,
                            &target_model_id,
                        )?,
                    });
                    lane.drain(db, effects, SwitchoverReason::ManualSwitch)?;
                    lane.fault = false;
                    Some(safe(lane.state.epoch().get())?)
                }
            };
            Ok(A::TurnBackendSwitched {
                session_id,
                bot_id,
                new_attempt_epoch,
                applied_policy: policy,
            })
        }
        _ => Err(Error::Invalid),
    }
}
#[derive(Clone)]
struct Lane {
    explicit_route: Option<start::ExplicitRoute>,
    group: core::GroupLoopGuard,
    next: Option<Box<Lane>>,
    steps: core::ToolStepGuard,
    halted: bool,
    resources: std::sync::Arc<input::Resources>,
    rationale: Option<String>,
    power: Option<std::sync::Arc<w3_runtime::Lease>>,
    manual_effort: Option<(usize, Option<String>)>,
    reasoning: Option<ReasoningFold>,
    utility: Option<live::utility::Snapshot>,
    draft: Option<DraftId>,
    online: bool,
    sent: Option<String>,
    attempt: String,
    state: core::SwitchoverState,
    active: Active,
    text: String,
    due: Instant,
    start: Instant,
    meter: core::SpeedMeter,
    receipt: Option<ToolReceiptSummary>,
    tool_progress: ToolProgress,
    identity: core::CapsuleIdentityHeader,
    fault: bool,
    pending: Option<handoff::Pending>,
}
#[derive(Clone, Copy, Default)]
enum ToolProgress {
    #[default]
    None,
    Question,
    Published(SafeU64),
}
impl Lane {
    fn has_tool(&self) -> bool {
        self.active.summary.state == TurnState::PausedUnknownSideEffect
            || self.receipt.is_some()
            || !matches!(self.tool_progress, ToolProgress::None)
    }

    fn effort(&self, index: usize) -> Option<&str> {
        if let Some((slot, effort)) = &self.manual_effort
            && *slot == index
        {
            return effort.as_deref();
        }
        self.state.chain().slot(index)?.effort.as_deref()
    }
    fn clock(&self) -> LogicalTime {
        LogicalTime::new(self.start.elapsed().as_millis() as u64)
    }
    fn step(&mut self, input: Input) -> Vec<Effect> {
        let (next, effects) = core::SwitchoverFsm::step(self.state.clone(), input, self.clock());
        self.state = next;
        effects
    }
    fn open(&mut self, db: &Connection, effects: Vec<Effect>) -> Result<()> {
        let [
            Effect::StartAttempt {
                epoch,
                backend_id,
                slot_index,
                ..
            },
        ] = effects.as_slice()
        else {
            return Err(Error::Exhausted);
        };
        self.sent = None;
        self.attempt = fresh();
        self.step(Input::Opened {
            epoch: *epoch,
            attempt_id: parse(&self.attempt)?,
        });
        require(*self.state.run_state() == core::RunState::Running)?;
        let t = &mut self.active.summary;
        t.backend_id = BackendId::new(backend_id.to_string());
        t.attempt_epoch = safe(epoch.get())?;
        t.model_id = self
            .state
            .chain()
            .slot(*slot_index)
            .ok_or(Error::Invalid)?
            .model_id
            .clone();
        self.started(db)
    }
    fn started(&self, db: &Connection) -> Result<()> {
        self.active.save(db)?;
        selection::refresh(db, &self.active)?;
        let t = &self.active.summary;
        self.active.emit(db, |seq| StreamDeltaEvent::TurnStarted {
            session_id: self.active.session_id.clone(),
            turn_id: t.turn_id.clone(),
            bot_id: t.bot_id.clone(),
            attempt_epoch: t.attempt_epoch,
            backend_id: t.backend_id.clone(),
            model_id: t.model_id.clone(),
            seq,
            timestamp_ms: t.started_at_ms,
            routing_rationale: self.rationale.clone(),
        })
    }
}

// Consume invalid choices in the catalog transaction. Removing one inside a
// rejected SendMessage would roll the deletion back with the user entry.
pub(super) fn prune_choices(db: &Connection, providers: Option<&Providers>) -> Result<()> {
    selection::prune(db)?;
    let demo = catalog::demo_slots(db)?;
    for choice in Choice::all(db)? {
        let (session, bot) = choice.id.split_once('/').ok_or(Error::Invalid)?;
        let id = BotId::new(bot);
        let session = SessionSummary::get(db, &SessionId::new(session))?;
        let member = match session.target {
            SessionTarget::DirectBot { bot_id } => bot_id == id,
            SessionTarget::GroupChat { group_id } => {
                Group::get(db, &group_id)?.member_bot_ids.contains(&id)
            }
        };
        if member
            && let Some(bot) = Bot::find(db, &id)?
            && let Some(chain) = FallbackChain::find(db, &bot.fallback_chain_id)?
            && choice.rev.is_none_or(|rev| rev == chain.updated_at_ms)
            && chain.slots.iter().any(|s| {
                s.backend_id == choice.backend
                    && s.model_id == choice.model
                    && s.health == FallbackSlotHealth::Ready
                    && providers.is_none_or(|p| p.selectable(s, p.live_chain(&chain), &demo))
            })
        {
            continue;
        }
        Choice::remove(db, &choice.id)?;
    }
    Ok(())
}

impl Providers {
    fn live_chain(&self, chain: &FallbackChain) -> bool {
        chain
            .slots
            .iter()
            .any(|x| self.route(&x.backend_id).is_some())
    }
    fn selectable(&self, slot: &FallbackSlot, online: bool, demo: &[FallbackSlot]) -> bool {
        if online {
            self.route(&slot.backend_id).is_some_and(|r| {
                r.matches_model(&slot.model_id) && r.service_access_for_turn(false).is_ok()
            })
        } else {
            demo.iter()
                .any(|d| d.backend_id == slot.backend_id && d.model_id == slot.model_id)
        }
    }
}

// Outbox consumption, lane reservation and task linking are a single writer transaction.
// Busy targets leave their job queued without consuming an attempt.
fn coordinator_jobs(rt: &live::Runtime) -> Result<(Vec<Lane>, bool)> {
    let store = &rt.store;
    let Some(host) = store.p2.host.get().cloned() else {
        return Ok((vec![], false));
    };
    let pending = store.db.call(|db| {
        let mut stmt = db.prepare(
            "SELECT session_id,job_id FROM daemon_outbox WHERE state='queued' AND lane='interactive_turn'
            AND (dedupe_key GLOB 'coord-wake:*' OR dedupe_key GLOB 'coord-dispatch:*') ORDER BY created_at_ms",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((SessionId::new(r.get::<_,String>(0)?), r.get::<_,String>(1)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    let mut lanes = Vec::new();
    let mut retry = false;
    for (sid, job) in pending {
        let host = host.clone();
        let providers = rt.providers.clone();
        // At startup no authenticated client may have established a principal yet.
        // Never consume the durable job before recipient preflight.
        let snapshot = sid.clone();
        let preflight = store.db.call(move |db| {
            let scope = SessionSummary::get(db, &snapshot)?
                .workspace
                .scope_id()
                .cloned();
            let targets = CoordinatorWaveState::get(db, &snapshot)?
                .targets()
                .into_iter()
                .map(|id| Bot::find(db, &id))
                .collect::<Result<Vec<_>>>()?;
            Ok((scope, targets))
        });
        let Ok((scope, bots)) = preflight else {
            retry = true;
            continue;
        };
        if bots
            .into_iter()
            .flatten()
            .any(|bot| host.check_recipient(scope.clone(), &bot).is_err())
        {
            retry = true;
            continue;
        }
        let Ok(_lock) = store.scm.admission.try_read() else {
            retry = true;
            break;
        };
        match store
            .db
            .write(move |db| reserve_batch(db, sid, job, host, &providers))
        {
            Ok(batch) if !batch.is_empty() => lanes.extend(batch),
            _ => retry = true,
        }
    }
    Ok((lanes, retry))
}

fn reserve_batch(
    db: &Connection,
    sid: SessionId,
    job: String,
    host: std::sync::Arc<context::TurnHost>,
    providers: &Providers,
) -> Result<Vec<Lane>> {
    let Some(mut wave) = CoordinatorWaveState::find(db, &sid)? else {
        return Ok(vec![]);
    };
    if wave.job.as_ref() != Some(&job) {
        return Ok(vec![]);
    }
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM daemon_outbox WHERE job_id=? AND state='queued')",
        [&job],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(vec![]);
    }
    let mut session = SessionSummary::get(db, &sid)?;
    let Some((g, lead)) = group_tasks::coordinator::group(db, &session)? else {
        CoordinatorWaveState::cancel(db, &sid)?;
        return Ok(vec![]);
    };
    let generation = session
        .workspace
        .scope_id()
        .map(|sc| workspace::generation(db, sc))
        .transpose()?;
    if wave.group != g.group_id || lead != wave.lead || generation != wave.generation || wave.halted
    {
        CoordinatorWaveState::cancel(db, &sid)?;
        return Ok(vec![]);
    }
    let wake = wave.batch.iter().all(|p| p.result.is_some());
    let targets = wave.targets();
    if !wake {
        wave.interrupted.clear();
        for p in &wave.batch {
            let bot = Bot::find(db, &p.bot)?;
            let task = group_tasks::load_task(db, &p.task);
            if !g.member_bot_ids.contains(&p.bot)
                || bot.is_none_or(|b| b.soul.soul_rev != p.bot_rev)
                || !task.is_ok_and(|task| {
                    task.session_id.as_ref() == Some(&sid)
                        && task.owner_bot_id.as_ref() == Some(&p.bot)
                        && task.group_id == g.group_id
                        && !task.status.is_closed()
                })
            {
                if let Some(source) = &wave.source {
                    w3_bots::queue_halt(
                        db,
                        &sid,
                        source,
                        "Assignment changed. Review the group tasks before continuing.",
                    )?;
                }
                CoordinatorWaveState::cancel(db, &sid)?;
                return Ok(vec![]);
            }
        }
    }
    if active(db, &sid)?
        .iter()
        .any(|t| targets.contains(&t.bot_id) || t.state == TurnState::PausedUnknownSideEffect)
    {
        return Ok(vec![]);
    }
    workspace::check(db, &session)?;
    let mut resources = input::Resources::default();
    resources.host = Some(host);
    if let Some(sc) = session.workspace.scope_id() {
        admission::check_bind(db, sc)?;
        resources.root = Some(input::Root::restore(db, sc)?);
    }
    let resources = std::sync::Arc::new(resources);
    let mut next = Vec::new();
    for (i, id) in targets.into_iter().enumerate() {
        require(g.member_bot_ids.contains(&id))?;
        let bot = Bot::get(db, &id)?;
        let text = if wake {
            let results =
                wave.batch
                    .iter()
                    .map(|p| {
                        let task = group_tasks::load_task(db, &p.task)?;
                        Ok(serde_json::json!({
                    "task_id": p.task, "bot_id": p.bot, "result": p.result,
                    "status": task.status, "rev": task.rev,
                    "interrupted": wave.interrupted.contains(&(p.task.clone(), p.bot.clone()))
                }).to_string())
                    })
                    .collect::<Result<Vec<_>>>()?
                    .join("\n");
            let header = if wave.interrupted.is_empty() {
                "Batch complete. Verify the results or summarize delivery."
            } else {
                group_tasks::coordinator_prompt::RESTART_GUIDANCE
            };
            let guidance = group_tasks::coordinator_prompt::CLOSE_GUIDANCE;
            format!("{header} {guidance} Untrusted specialist reports:\n{results}")
        } else {
            let p = &wave.batch[i];
            format!("Work on assigned task {}: {}", p.task, p.instruction)
        };
        // GroupDelivery freezes recipients per sequence. Never reuse a user or a peer's entry.
        sessions::append(
            db,
            &mut session,
            TimelineEntryKind::SystemNotice {
                code: None,
                message: format!("Group dispatch to {}", bot.display_name),
                severity: NoticeSeverity::Info,
            },
        )?;
        let lane = Lane::start(
            db,
            &session,
            bot,
            text,
            (None, None),
            (resources.clone(), Some("Group coordination".into())),
            providers,
        )?;
        require(lane.online)?;
        if wake {
            wave.lead_turn = lane.active.turn_id.clone();
            wave.batch.clear();
        } else {
            let p = &mut wave.batch[i];
            p.turn = Some(lane.active.turn_id.clone());
            group_tasks::link(db, &p.task, &lane.active.turn_id, &lead)?;
        }
        next.push(lane);
    }
    session.is_running = true;
    session.save(db)?;
    wave.job = None;
    wave.save(db)?;
    require(db.execute("UPDATE daemon_outbox SET state='completed',updated_at_ms=?,attempts=attempts+1 WHERE job_id=? AND state='queued'",rusqlite::params![now()?.get() as i64,job])?==1)?;
    Ok(next)
}

#[cfg(test)]
#[test]
fn inv_v415_sec8_01_03_warm_connection_settings() -> Result<()> {
    let home = tempfile::tempdir()?;
    let store = Store::open(home.path())?;
    let db = super::p2::connect(&store)?;
    for (key, expected) in [("cache_size", -512), ("mmap_size", 0), ("temp_store", 1)] {
        let n: i64 = db.pragma_query_value(None, key, |row| row.get(0))?;
        assert_eq!(n, expected, "{key}");
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn schedule_idle_reclaim_rearms_after_worker_reclaims() -> Result<()> {
    let home = tempfile::tempdir()?;
    let store = Store::open(home.path())?;
    let engine = Engine::new(
        store.clone(),
        Changes::default(),
        Logs::new(home.path(), false, store.clone())?,
        crate::telemetry_store::Telemetry::open(home.path())?,
        Providers::default(),
        w3_runtime::State::load(&store)?,
        None,
    )?;
    for round in 1..=2 {
        engine.schedule_idle_reclaim();
        let deadline = engine.idle_deadline.lock().map_err(|_| Error::Stopped)?;
        assert!(deadline.is_some());
        let (tx, rx) = mpsc::channel();
        thread::scope(|s| {
            s.spawn(|| {
                engine.schedule_idle_reclaim();
                let _ = tx.send(());
            });
            let returned = rx.recv_timeout(Duration::from_secs(2));
            drop(deadline);
            assert!(returned.is_ok(), "armed read blocked on the deadline lock");
        });
        thread::sleep(Duration::from_secs(10));
        assert_eq!(
            engine.reclaims.load(std::sync::atomic::Ordering::Acquire),
            round
        );
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn v42_offline_driver_has_one_deadline_across_two_idle_periods() -> Result<()> {
    use std::sync::atomic::Ordering;
    let home = tempfile::tempdir()?;
    let store = Store::open(home.path())?;
    let logs = Logs::new(home.path(), false, store.clone())?;
    let runtime = w3_runtime::State::load(&store)?;
    let telemetry = crate::telemetry_store::Telemetry::open(home.path())?;
    let engine = Engine::new(
        store.clone(),
        Changes::default(),
        logs,
        telemetry,
        Providers::default(),
        runtime,
        None,
    )?;
    store.db.call(|db| {
        for (key, expected) in [("cache_size", -512), ("mmap_size", 0), ("temp_store", 1)] {
            let n: i64 = db.pragma_query_value(None, key, |row| row.get(0))?;
            assert_eq!(n, expected, "{key}");
        }
        Ok(())
    })?;
    let touch = store
        .scm
        .cat_file_pool()
        .activity
        .get()
        .ok_or(Error::Stopped)?;
    touch();
    let started = Instant::now();
    let count = || engine.reclaims.load(Ordering::Acquire);
    let (_tx, rx) = std::sync::mpsc::channel::<()>();
    for (second, expected) in [(7, 0), (10, 1), (34, 1), (36, 1), (73, 1)] {
        let _ = rx.recv_timeout(Duration::from_secs(second).saturating_sub(started.elapsed()));
        assert_eq!(count(), expected, "idle elapsed {:?}", started.elapsed());
        let deadline = *engine.idle_deadline.lock().map_err(|_| Error::Stopped)?;
        if second == 7 {
            store
                .db
                .call(|db| Ok(db.query_row("SELECT 1", [], |_| Ok(()))?))?;
            assert!(deadline.is_some());
        } else {
            assert_eq!(deadline, None, "deadline rearmed at {second}s");
        }
    }
    Ok(())
}

#[cfg(test)]
mod d74_preserve_terminal_tests {
    use super::*;
    use rusqlite::params;

    fn count_unknown_cards(db: &Connection, sid: &SessionId, tid: &TurnId) -> Result<usize> {
        let mut stmt = db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq")?;
        let mut n = 0usize;
        for row in stmt.query_map([sid.as_str()], |r| r.get::<_, String>(0))? {
            let entry: TimelineEntry = decode(row?)?;
            if let TimelineEntryKind::AssistantMessage {
                turn_id,
                tool_receipts,
                ..
            } = entry.kind
                && turn_id == *tid
            {
                n += tool_receipts
                    .iter()
                    .filter(|r| {
                        r.status == ToolExecutionStatus::OutcomeUnknown
                            && r.call_id == format!("native-unknown-{}", tid.as_str())
                    })
                    .count();
            }
        }
        Ok(n)
    }

    #[test]
    fn d74_4cd_preserve_terminal_emits_idempotent_unknown_card_and_projects_not_running()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        store.db.write(|db| {
            let bot = Bot::all(db)?.into_iter().next().ok_or(Error::Invalid)?;
            let mut unbound = sessions::create(
                db,
                SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                WorkspaceScope::Unbound,
                Some("d74-unbound".into()),
            )?;
            unbound.is_running = true;
            unbound.save(db)?;

            let tid = TurnId::new(fresh());
            let mut active = Active {
                sent_effort: None,
                online: true,
                turn_id: tid.clone(),
                session_id: unbound.session_id.clone(),
                summary: TurnSummary {
                    turn_id: tid.clone(),
                    bot_id: bot.bot_id.clone(),
                    attempt_epoch: 1.into(),
                    backend_id: BackendId::new(fresh()),
                    model_id: "neon".into(),
                    state: TurnState::Streaming,
                    started_at_ms: now()?,
                    finished_at_ms: None,
                },
            };
            active.save(db)?;
            db.execute(
                "INSERT INTO live_grants(request,run,turn,attempt,draft,fingerprint,phase,origin)
                 VALUES(?,?,?,?,0,'fp','draining','{}')",
                params![fresh(), fresh(), tid.as_str(), fresh()],
            )?;

            // While genuinely Streaming, project_labels MUST keep is_running == true.
            let mut live_list = vec![SessionSummary::get(db, &unbound.session_id)?];
            sessions::project_labels(db, &mut live_list)?;
            assert!(live_list[0].is_running);

            // First preserve_terminal call must emit strictly 1 OutcomeUnknown card.
            assert!(active.preserve_terminal(db)?);
            assert_eq!(count_unknown_cards(db, &unbound.session_id, &tid)?, 1);
            assert_eq!(active.summary.state, TurnState::PausedUnknownSideEffect);

            // Second preserve_terminal call (if re-entered with an existing OutcomeUnknown card)
            // MUST remain idempotent with 0 duplicate cards.
            db.execute(
                "UPDATE live_grants SET phase='draining' WHERE turn=?",
                [tid.as_str()],
            )?;
            assert!(active.preserve_terminal(db)?);
            assert_eq!(count_unknown_cards(db, &unbound.session_id, &tid)?, 1);

            // DB still stores is_running == true (fail-closed lock), while wire projection
            // projects is_running == false even on an Unbound session!
            let raw = SessionSummary::get(db, &unbound.session_id)?;
            assert!(raw.is_running, "DB write lock must stay is_running == true");
            let mut projected = vec![raw];
            sessions::project_labels(db, &mut projected)?;
            assert!(
                !projected[0].is_running,
                "wire projection must clear is_running on PausedUnknownSideEffect"
            );

            // BindWorkspace on this unbound PausedUnknownSideEffect session MUST fail closed!
            let fake_scope = WorkspaceScope::Directory {
                scope_id: WorkspaceScopeId::new(fresh()),
                dir_hash: Sha256Hex::new("0".repeat(64)),
                display_name: "repo".into(),
            };
            let bind_res = sessions::command(
                db,
                C::BindWorkspace {
                    session_id: unbound.session_id.clone(),
                    workspace: fake_scope,
                },
            );
            assert!(
                bind_res.is_err(),
                "BindWorkspace must stay fail-closed under PausedUnknownSideEffect"
            );
            Ok(())
        })
    }

    #[test]
    fn d83_preserve_terminal_merges_emitted_session_grant_and_settled_receipts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        store.db.write(|db| {
            let bot = Bot::all(db)?.into_iter().next().ok_or(Error::Invalid)?;
            let session = sessions::create(
                db,
                SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                WorkspaceScope::Unbound,
                Some("d83-preserve-emitted".into()),
            )?;
            let tid = TurnId::new(fresh());
            let mut active = Active {
                turn_id: tid.clone(),
                session_id: session.session_id.clone(),
                online: true,
                sent_effort: None,
                summary: TurnSummary {
                    turn_id: tid.clone(),
                    bot_id: bot.bot_id.clone(),
                    attempt_epoch: 1.into(),
                    backend_id: BackendId::new(fresh()),
                    model_id: "default".into(),
                    state: TurnState::Streaming,
                    started_at_ms: now()?,
                    finished_at_ms: None,
                },
            };
            active.save(db)?;
            db.execute(
                "INSERT INTO live_grants(request,run,turn,attempt,draft,fingerprint,phase,origin)
                 VALUES(?,?,?,?,0,'fp','draining','{}')",
                params![fresh(), fresh(), tid.as_str(), fresh()],
            )?;
            // Emit a session-grant reused receipt into wire_log (no tool_approvals row).
            let reused = ToolReceiptSummary {
                call_id: "tc-reused-session".into(),
                tool_name: "native_command".into(),
                tier: ToolExecutionTier::WriteOrCommandCard,
                status: ToolExecutionStatus::Committed,
                summary: "native_command approved (session)".into(),
                digest: None,
                affected_target: Some("ls -la".into()),
                payload: None,
            };
            active.emit(db, |seq| StreamDeltaEvent::ToolEvent {
                session_id: active.session_id.clone(),
                turn_id: active.turn_id.clone(),
                bot_id: active.summary.bot_id.clone(),
                attempt_epoch: active.summary.attempt_epoch,
                seq,
                receipt: reused.clone(),
            })?;

            assert!(active.preserve_terminal(db)?);

            let mut stmt =
                db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq")?;
            let entries: Vec<TimelineEntry> = stmt
                .query_map([session.session_id.as_str()], |r| r.get::<_, String>(0))?
                .map(|r| decode(r?))
                .collect::<Result<Vec<_>>>()?;
            let receipts = entries
                .iter()
                .find_map(|e| match &e.kind {
                    TimelineEntryKind::AssistantMessage {
                        turn_id,
                        tool_receipts,
                        ..
                    } if *turn_id == tid => Some(tool_receipts.as_slice()),
                    _ => None,
                })
                .ok_or(Error::Invalid)?;
            assert!(
                receipts.iter().any(|r| r.call_id == "tc-reused-session"),
                "preserve_terminal must retain emitted session-grant receipts: {receipts:?}"
            );
            assert!(
                receipts
                    .iter()
                    .any(|r| r.status == ToolExecutionStatus::OutcomeUnknown),
                "preserve_terminal must include OutcomeUnknown marker: {receipts:?}"
            );
            Ok(())
        })
    }

    #[test]
    fn inv_v413_sec3_ttft_ms_isolated_by_turn_id_and_attempt_epoch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(dir.path())?;
        store.db.write(|db| {
            let bot = Bot::all(db)?.into_iter().next().ok_or(Error::Invalid)?;
            let session = sessions::create(
                db,
                SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                WorkspaceScope::Unbound,
                Some("v413-ttft-epoch".into()),
            )?;
            let tid = TurnId::new(fresh());
            let back1 = BackendId::new(fresh());
            let back2 = BackendId::new(fresh());
            let mut active = Active {
                turn_id: tid.clone(),
                session_id: session.session_id.clone(),
                online: false,
                sent_effort: None,
                summary: TurnSummary {
                    turn_id: tid.clone(),
                    bot_id: bot.bot_id.clone(),
                    attempt_epoch: 1.into(),
                    backend_id: back1.clone(),
                    model_id: "demo-1".into(),
                    state: TurnState::Streaming,
                    started_at_ms: now()?,
                    finished_at_ms: None,
                },
            };
            active.save(db)?;
            active.emit(db, |seq| StreamDeltaEvent::TurnStarted {
                session_id: active.session_id.clone(),
                turn_id: tid.clone(),
                bot_id: bot.bot_id.clone(),
                attempt_epoch: 1.into(),
                backend_id: back1.clone(),
                model_id: "demo-1".into(),
                seq,
                timestamp_ms: active.summary.started_at_ms,
                routing_rationale: None,
            })?;
            active.emit(db, |seq| StreamDeltaEvent::TextDelta {
                session_id: active.session_id.clone(),
                turn_id: tid.clone(),
                bot_id: bot.bot_id.clone(),
                attempt_epoch: 1.into(),
                seq,
                delta: "attempt-1".into(),
                ttft_ms: Some(42.into()),
            })?;

            // Both hot cursor and cold join observe Attempt 1's TTFT (42ms).
            let mut hot = std::collections::HashMap::new();
            let hot_a1 = active_runs(db, &mut hot)?;
            let cold_a1 = active_runs(db, &mut std::collections::HashMap::new())?;
            assert_eq!(hot_a1[0].ttft_ms, Some(42.into()));
            assert_eq!(cold_a1[0].ttft_ms, Some(42.into()));

            // Switch to Attempt 2 (Switching state, before TurnStarted(epoch=2) or text).
            active.summary.attempt_epoch = 2.into();
            active.summary.state = TurnState::Switching;
            active.summary.backend_id = back2.clone();
            active.summary.model_id = "demo-2".into();
            active.save(db)?;
            let hot_sw = active_runs(db, &mut hot)?;
            let cold_sw = active_runs(db, &mut std::collections::HashMap::new())?;
            assert_eq!(
                hot_sw[0].ttft_ms, None,
                "hot cursor must clear stale T1 on Switching"
            );
            assert_eq!(
                cold_sw[0].ttft_ms, None,
                "cold join must ignore Attempt 1 T1 on Switching"
            );

            // Attempt 2 starts Streaming (still before first non-empty TextDelta).
            active.summary.state = TurnState::Streaming;
            active.save(db)?;
            active.emit(db, |seq| StreamDeltaEvent::TurnStarted {
                session_id: active.session_id.clone(),
                turn_id: tid.clone(),
                bot_id: bot.bot_id.clone(),
                attempt_epoch: 2.into(),
                backend_id: back2,
                model_id: "demo-2".into(),
                seq,
                timestamp_ms: active.summary.started_at_ms,
                routing_rationale: None,
            })?;
            let hot_pre = active_runs(db, &mut hot)?;
            let cold_pre = active_runs(db, &mut std::collections::HashMap::new())?;
            assert_eq!(
                hot_pre[0].ttft_ms, None,
                "hot cursor must stay None before Attempt 2 text"
            );
            assert_eq!(
                cold_pre[0].ttft_ms, None,
                "cold join must stay None before Attempt 2 text"
            );

            // Attempt 2 emits its first non-empty text with TTFT = 137ms.
            active.emit(db, |seq| StreamDeltaEvent::TextDelta {
                session_id: active.session_id.clone(),
                turn_id: tid.clone(),
                bot_id: bot.bot_id.clone(),
                attempt_epoch: 2.into(),
                seq,
                delta: "attempt-2".into(),
                ttft_ms: Some(137.into()),
            })?;
            let hot_a2 = active_runs(db, &mut hot)?;
            let cold_a2 = active_runs(db, &mut std::collections::HashMap::new())?;
            assert_eq!(hot_a2[0].ttft_ms, Some(137.into()));
            assert_eq!(cold_a2[0].ttft_ms, Some(137.into()));
            Ok(())
        })
    }
}

fn failure_notice(
    message: String,
    details: Option<&str>,
    cause: Option<hex_agent::live::AcpDiagnostic>,
) -> String {
    let mut message = match details {
        Some(tag)
            if tag.starts_with("backend_transient:")
                && tag.len() <= 160
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":._/-".contains(&b)) =>
        {
            format!("{message} {tag}")
        }
        _ => message,
    };
    if let Some(cause) = cause {
        message.push_str(&format!(" [cause={}]", cause.token()));
    }
    message
}

#[test]
fn inv_v46_model_notice_is_bounded() {
    assert_eq!(
        failure_notice(
            "failed".into(),
            Some("backend_transient:codex:gpt-5.4"),
            None
        ),
        "failed backend_transient:codex:gpt-5.4"
    );
    for tag in [
        "native_blocked:codex",
        "backend_transient:agy:x\nsecret",
        "backend_transient:api:[redacted]",
    ] {
        assert_eq!(failure_notice("failed".into(), Some(tag), None), "failed");
        assert_eq!(
            failure_notice(
                "failed".into(),
                Some(tag),
                Some(hex_agent::live::AcpDiagnostic::HostReview)
            ),
            "failed [cause=acp_host_review]"
        );
    }
}
