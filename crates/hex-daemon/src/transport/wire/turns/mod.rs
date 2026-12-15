//! Only the scheduler owns live FSMs. A transition works on a copy, published
//! after the writer commits. Driver ticks never run under a socket lock.
use super::*;
use crate::transport::logs::{Component, Logs};
use hex_core::{self as core, DecisionInput as Input, DomainEffect as Effect, LogicalTime};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
pub(in crate::transport::wire) mod admission;
mod driver;
pub(in crate::transport::wire) mod live;
pub(in crate::transport) mod providers;
pub(in crate::transport::wire) mod selection;
use hex_agent::live::TurnCancel;
pub(in crate::transport::wire) mod handoff;
// The speed meter resolves milliseconds. Separate dispatch, the committed
// tool result and visible generation by one real clock tick each.
const TICK: Duration = Duration::from_millis(1);
type Lanes = HashMap<TurnId, Lane>;
enum Job {
    Command(Box<C>, mpsc::SyncSender<Result<A>>),
    Revoke(Vec<TurnId>),
}
pub(in crate::transport) struct Engine {
    queue: Option<mpsc::SyncSender<Job>>,
    worker: Option<thread::JoinHandle<()>>,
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
    ) -> Result<Self> {
        usage::retire(&store, &ledger, None)?;
        let available = providers.clone();
        store
            .db
            .write(move |db| prune_choices(db, Some(&available)))?;
        let (tx, rx) = mpsc::sync_channel::<Job>(64);
        let worker = thread::Builder::new()
            .name("offline-driver".into())
            .spawn(move || {
                let mut lanes = Lanes::new();
                let mut running = live::Workers::default();
                let runtime = live::Runtime {
                    store: store.clone(),
                    changes: changes.clone(),
                    ledger: ledger.clone(),
                    providers,
                };
                loop {
                    let deadline = lanes.values().map(|l| l.due).min();
                    let msg = match deadline {
                        Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
                        None => rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                    };
                    match msg {
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Ok(Job::Revoke(ids)) => {
                            for id in ids {
                                running.interrupt(&id);
                                lanes.remove(&id);
                            }
                            continue;
                        }
                        Ok(Job::Command(cmd, response)) => {
                            let cmd = *cmd;
                            // Acquire outside the SQLite actor. A checkout mutation
                            // may itself be waiting on a read from that actor.
                            let _admission = if matches!(cmd, C::SendMessage { .. }) {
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
                                    let ack = apply(db, &mut staged, cmd, &providers)?;
                                    Ok((ack, staged))
                                })
                                .map(|(ack, next)| {
                                    lanes = next;
                                    lanes.retain(|_, lane| {
                                        lane.power.get_or_insert_with(|| {
                                            runtime_state
                                                .turn(lane.state.turn_id(), changes.clone())
                                        });
                                        if lane.online {
                                            running.start(runtime.clone(), lane.clone());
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
                                    lanes.remove(&id);
                                } else {
                                    lanes.insert(id, lane);
                                }
                                changes.notify();
                            }
                            Err(error) => {
                                // Never repeat a driver step after a failed commit. If even
                                // the failure cannot be recorded, restart recovery owns it.
                                if let Some(mut lane) = lanes.remove(&id) {
                                    let failed = store.db.write(move |db| {
                                        let saved = Active::get(db, &id)?;
                                        require(
                                            saved.session_id == lane.active.session_id
                                                && saved.summary == lane.active.summary,
                                        )?;
                                        lane.failed(db, code(error))
                                    });
                                    if failed.is_ok() {
                                        changes.notify();
                                    }
                                }
                            }
                        }
                    }
                }
            })?;
        Ok(Self {
            queue: Some(tx),
            worker: Some(worker),
        })
    }
    pub(super) fn interrupt(&self, ids: Vec<TurnId>) -> Result<()> {
        self.queue
            .as_ref()
            .ok_or(Error::Stopped)?
            .send(Job::Revoke(ids))
            .map_err(|_| Error::Stopped)
    }
    pub(super) fn command(&self, c: C) -> Result<A> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.queue
            .as_ref()
            .ok_or(Error::Stopped)?
            .send(Job::Command(Box::new(c), tx))
            .map_err(|_| Error::Stopped)?;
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
// Only a paused native observation may close a live turn this way.
// No general running fence or provider execution right is granted.
pub(super) fn resolve_live(db: &Connection, f: crate::store::Fence, confirm: bool) -> Result<()> {
    let a = Active::get(db, &f.turn.to_string().into())?;
    require(
        a.online
            && a.summary.state == TurnState::PausedUnknownSideEffect
            && a.turn_id == a.summary.turn_id
            && a.session_id.as_str() == f.session.to_string()
            && a.summary.bot_id.as_str() == f.bot.to_string()
            && a.summary.backend_id.as_str() == f.backend.to_string()
            && a.summary.attempt_epoch.get() as i64 == f.epoch,
    )?;
    let mut session = a.finish(db)?;
    require(
        db.execute(
            "UPDATE turns SET status=?,attempt_epoch=attempt_epoch+1
        WHERE id=? AND status='closed' AND attempt_epoch=? AND session_id=? AND bot_id=?",
            rusqlite::params![
                if confirm { "closed" } else { "cancelled" },
                f.turn,
                f.epoch,
                f.session,
                f.bot
            ],
        )? == 1,
    )?;
    sessions::append(
        db,
        &mut session,
        TimelineEntryKind::SystemNotice {
            code: Some(ErrorCode::UnknownSideEffectInFlight),
            message: if confirm {
                "Human review sealed the unknown write. Continue with fresh input."
            } else {
                "Human review cancelled the turn. The write outcome remains unknown."
            }
            .into(),
            severity: NoticeSeverity::Warning,
        },
    )?;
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
        if self.online {
            live::journal::finish(db, self)?;
            admission::release(db, &admission::owner_key(&self.turn_id, false))?;
        }
        usage::stop(db, &self.turn_id)?;
        Active::remove(db, &self.turn_id)?;
        selection::refresh(db, self)?;
        let mut s = SessionSummary::get(db, &self.session_id)?;
        s.is_running = !active(db, &self.session_id)?.is_empty();
        s.save(db)?;
        Ok(s)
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
            usage::stop(db, &self.turn_id)?;
            admission::release(db, &admission::owner_key(&self.turn_id, false))?;
            self.pause_unknown(db)?;
            return Ok(true);
        }
        Ok(false)
    }
    fn cancelled(&self, db: &Connection) -> Result<()> {
        if self.clone().preserve_terminal(db)? {
            return Ok(());
        }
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
    db.execute(
        "UPDATE live_grants SET phase='closed' WHERE phase IN ('reserved','claimed','dispatched')",
        [],
    )?;
    // The offline driver owns no OS processes. Never resend an interrupted
    // message or turn a persisted unknown action into successful cleanup.
    for a in Active::all(db)? {
        if a.summary.state == TurnState::PausedUnknownSideEffect {
            continue;
        }
        a.cancelled(db)?;
    }
    Ok(())
}
fn parse<T: std::str::FromStr>(id: &str) -> Result<T> {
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
fn apply(db: &Connection, lanes: &mut Lanes, c: C, providers: &Providers) -> Result<A> {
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
        )?;
        return selection::ack(db, session_id, bot_id);
    }
    match c {
        C::SendMessage {
            session_id,
            text,
            attachments,
            mentions,
            override_backend_id,
            override_model_id,
            reply_to,
            attachment_tokens: _,
            reply_target: _,
        } => {
            valid(!text.trim().is_empty() && text.len() <= 16384)?;
            let mut s = SessionSummary::get(db, &session_id)?;
            workspace::check(db, &s)?;
            if let Some(scope) = s.workspace.scope_id() {
                admission::check_bind(db, scope)?;
            }
            if active(db, &session_id)?
                .iter()
                .any(|t| t.state == TurnState::PausedUnknownSideEffect)
            {
                return Err(Error::OutcomeUnknown);
            }
            require(!s.is_running && lanes.len() < 64)?;
            let bots = handoff::route(db, &s.target, &mentions)?;
            valid(!bots.is_empty() && lanes.len() + bots.len() <= 64)?;
            s.is_running = true;
            let reply_to = w3_work::reply(db, &s, reply_to)?;
            let user_entry_seq = sessions::append(
                db,
                &mut s,
                TimelineEntryKind::UserMessage {
                    text: text.clone(),
                    attachments,
                    mentions,
                    reply_to,
                },
            )?;
            let mut dispatched_turn_ids = vec![];
            for (i, bot_id) in bots.iter().enumerate() {
                let bot = Bot::get(db, bot_id)?;
                let mut lane = Lane::start(
                    db,
                    &s,
                    bot,
                    text.clone(),
                    override_backend_id.clone(),
                    override_model_id.clone(),
                    providers,
                )?;
                lane.fault = i == 0 && text.trim() == "/demo 429";
                let id = lane.active.turn_id.clone();
                lanes.insert(id.clone(), lane);
                dispatched_turn_ids.push(id);
            }
            Ok(A::MessageAccepted {
                session_id,
                user_entry_seq,
                dispatched_turn_ids,
            })
        }
        C::CancelTurn {
            session_id,
            turn_id,
        } => {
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
                        target_input_budget: 128000,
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
    power: Option<std::sync::Arc<w3_runtime::Lease>>,
    manual_effort: Option<(usize, Option<String>)>,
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
    identity: core::CapsuleIdentityHeader,
    fault: bool,
    pending: Option<handoff::Pending>,
}
impl Lane {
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
    fn start(
        db: &Connection,
        s: &SessionSummary,
        bot: Bot,
        text: String,
        b: Option<BackendId>,
        m: Option<String>,
        providers: &Providers,
    ) -> Result<Self> {
        w3_bots::check_turn(db, s, &bot)?;
        let identity = handoff::context(db, s, &bot)?;
        let mut chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
        let demo = catalog::demo_slots(db)?;
        let ts = now()?;
        let demo_command = matches!(
            text.trim(),
            "/demo code" | "/demo 429" | "/demo unknown" | "/demo estimate"
        );
        let has_live = providers.live_chain(&chain);
        let online = !demo_command && has_live;
        let local_demo = demo_command && has_live;
        if local_demo {
            chain.slots = demo.clone();
        }
        chain.slots.retain(|slot| {
            providers.selectable(slot, online, &demo)
                && match slot.health {
                    FallbackSlotHealth::Ready => true,
                    FallbackSlotHealth::CoolingDown { until_ms } => until_ms <= ts,
                    _ => false,
                }
        });
        let key = format!("{}/{}", s.session_id, bot.bot_id);
        // A deliberate local demo neither bills nor consumes a pending live model selection.
        let mut chosen = None;
        let (b, m) = if local_demo {
            (None, None)
        } else if let Some(choice) = Choice::find(db, &key)? {
            Choice::remove(db, &key)?;
            if b.is_none() && m.is_none() {
                if choice.rev.is_some() {
                    require(choice.rev == Some(chain.updated_at_ms))?;
                    chosen = Some(choice.effort);
                }
                (Some(choice.backend), Some(choice.model))
            } else {
                (b, m)
            }
        } else {
            (b, m)
        };
        let index = chain
            .slots
            .iter()
            .position(|x| {
                b.as_ref().is_none_or(|b| *b == x.backend_id)
                    && m.as_ref().is_none_or(|m| *m == x.model_id)
            })
            .ok_or(Error::Exhausted)?;
        let mut primary = chain.slots.remove(index);
        if let Some(effort) = chosen {
            primary.effort = effort;
        }
        if online {
            providers
                .route(&primary.backend_id)
                .ok_or(Error::Denied)?
                .effort(primary.effort.as_deref())?;
        }
        chain.slots.insert(0, primary.clone());
        let slots = chain
            .slots
            .iter()
            .map(|x| {
                Ok(core::FallbackSlot {
                    backend_id: parse(x.backend_id.as_str())?,
                    model_id: x.model_id.clone(),
                    pool_id: core::PoolId::new(
                        providers
                            .route(&x.backend_id)
                            .map_or_else(|| x.backend_id.to_string(), |r| r.pool.clone()),
                    ),
                    effort: x.effort.clone(),
                    permission_profile: x.permission_profile.clone(),
                    context_window_tokens: 128000,
                    allowed_data_egress: if online {
                        core::DataEgressScope::Unrestricted
                    } else {
                        core::DataEgressScope::LocalOnly
                    },
                    capabilities: core::CapabilityMask::STREAMING,
                })
            })
            .collect::<Result<_>>()?;
        let chain = core::FallbackChain::new(
            parse(chain.chain_id.as_str())?,
            core::Revision::initial(),
            slots,
            core::SwitchoverPolicy::default(),
        );
        let turn_id = TurnId::new(fresh());
        let state = core::SwitchoverState::new(
            parse(s.session_id.as_str())?,
            parse(bot.bot_id.as_str())?,
            parse(turn_id.as_str())?,
            core::ExecutionEpoch::initial(),
            chain,
            if providers
                .route(&primary.backend_id)
                .is_some_and(|r| r.native().is_some())
            {
                core::ExecutionMode::Opaque
            } else {
                core::ExecutionMode::HostMediated
            },
        );
        let summary = TurnSummary {
            turn_id: turn_id.clone(),
            bot_id: bot.bot_id,
            attempt_epoch: safe(state.epoch().get())?,
            backend_id: primary.backend_id,
            model_id: primary.model_id,
            state: TurnState::Streaming,
            started_at_ms: ts,
            finished_at_ms: None,
        };
        let active = Active {
            sent_effort: None,
            online,
            turn_id,
            session_id: s.session_id.clone(),
            summary,
        };
        let start = Instant::now();
        let mut lane = Self {
            power: None,
            manual_effort: None,
            draft: None,
            online,
            sent: None,
            attempt: fresh(),
            state,
            active,
            text,
            due: start + TICK,
            start,
            meter: core::SpeedMeter::new(LogicalTime::new(0)),
            receipt: None,
            identity,
            fault: false,
            pending: None,
        };
        if online {
            require(Active::all(db)?.len() < 64)?;
            lane.active.save(db)?;
            live::journal::begin(db, &lane, s)?;
            return Ok(lane);
        }
        let effects = lane.step(Input::Start);
        lane.open(db, effects)?;
        Ok(lane)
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
            routing_rationale: None,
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
            self.route(&slot.backend_id)
                .is_some_and(|r| r.model == slot.model_id && r.service_access().is_ok())
        } else {
            demo.iter()
                .any(|d| d.backend_id == slot.backend_id && d.model_id == slot.model_id)
        }
    }
}
