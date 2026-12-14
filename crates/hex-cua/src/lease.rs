//! One process-wide admission lock. AX, cleanup and callbacks never run under it.
//! The watchdog owns no platform handles. A hung adapter cannot veto revocation.
use crate::{Action, AxPlatform, Denial, Observation, StepResult};
use hex_core::{ActionId, CuaRunId, SecretRedactor, SessionId};
use std::{
    collections::HashSet,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunKey {
    pub session: SessionId,
    pub run: CuaRunId,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Generation(u64);
impl Generation {
    pub fn get(self) -> u64 {
        self.0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Running,
    Draining,
    Stopped,
    Quarantined,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Injected,
    OwnedMac,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub source: Option<Source>,
    pub generation: Generation,
    pub key: Option<RunKey>,
    pub phase: Phase,
    pub in_flight: bool,
    /// Native command has crossed the IPC boundary without proof of delivery.
    /// Treat as a possible write for stop, disconnect and replay purposes.
    pub dispatch_pending: bool,
    pub issued: bool,
}
impl Snapshot {
    pub fn active_count(&self) -> u32 {
        u32::from(matches!(
            self.phase,
            Phase::Running | Phase::Draining | Phase::Quarantined
        ))
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopOutcome {
    Draining,
    Stopped,
    Quarantined,
    Rejected,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopAck {
    pub snapshot: Snapshot,
    pub outcome: StopOutcome,
    pub affected: u32,
    pub frozen_within: Duration,
}
pub struct StopTicket {
    pub accepted: StopAck,
    terminal: Option<mpsc::Receiver<StopAck>>,
}
impl StopTicket {
    /// Timeout is not a successful stop. Terminal events also reach subscribers.
    pub fn wait(self, limit: Duration) -> Result<StopAck, Denial> {
        match self.terminal {
            Some(rx) => rx.recv_timeout(limit).map_err(|_| Denial::Timeout),
            None => Ok(self.accepted),
        }
    }
}

struct Work {
    id: ActionId,
    action: Action,
}
struct State {
    view: Snapshot,
    work: Option<Work>,
    reply: Option<mpsc::Sender<StepResult>>,
    // IDs are never forgotten during the lifetime of this process. The daemon
    // owns durable ActionKey deduplication across IDs, attempts and restarts.
    issued: HashSet<ActionId>,
    deadline: Option<Instant>,
    frozen: Duration,
    listeners: Vec<mpsc::Sender<Snapshot>>,
    waiters: Vec<mpsc::Sender<StopAck>>,
}
impl State {
    fn publish(&mut self) {
        self.listeners.retain(|tx| tx.send(self.view).is_ok());
    }
    fn ack(&self, outcome: StopOutcome) -> StopAck {
        StopAck {
            snapshot: self.view,
            outcome,
            affected: u32::from(outcome != StopOutcome::Rejected),
            frozen_within: self.frozen,
        }
    }
    fn fail_pending(&mut self, reason: Denial) {
        if let Some(tx) = self.reply.take() {
            let result = if self.view.issued || self.view.dispatch_pending {
                StepResult::OutcomeUnknown(reason)
            } else {
                StepResult::Rejected(reason)
            };
            let _ = tx.send(result);
        }
    }
    fn drain(&mut self, started: Instant, budget: Duration) {
        if self.view.phase != Phase::Running {
            return;
        }
        self.view.phase = Phase::Draining;
        self.frozen = started.elapsed();
        self.deadline = Some(Instant::now() + budget);
        self.work = None;
        self.publish();
    }
    fn terminal(&mut self, clean: bool) {
        let confirmed = clean && !self.view.in_flight && !self.overdue();
        self.view.phase = if confirmed {
            Phase::Stopped
        } else {
            Phase::Quarantined
        };
        self.deadline = None;
        self.publish();
        let ack = self.ack(if confirmed {
            StopOutcome::Stopped
        } else {
            StopOutcome::Quarantined
        });
        for tx in self.waiters.drain(..) {
            let _ = tx.send(ack);
        }
    }
    fn overdue(&self) -> bool {
        self.deadline.is_some_and(|t| Instant::now() >= t)
    }
    fn check(&self, g: Generation) -> Result<(), Denial> {
        if self.view.generation != g || self.view.phase != Phase::Running {
            Err(Denial::Expired)
        } else if self.overdue() {
            Err(Denial::Timeout)
        } else {
            Ok(())
        }
    }
}

struct Registry {
    state: Mutex<State>,
    changed: Condvar,
    stage: Duration,
    drain: Duration,
}
impl Registry {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn wake(&self) {
        self.changed.notify_all()
    }
    fn stage(&self, g: Generation) -> Result<(), Denial> {
        let mut s = self.lock();
        s.check(g)?;
        s.deadline = Some(Instant::now() + self.stage);
        self.wake();
        Ok(())
    }
    fn watch(&self, g: Generation) {
        let mut s = self.lock();
        while s.view.generation == g && matches!(s.view.phase, Phase::Running | Phase::Draining) {
            if let Some(end) = s.deadline {
                if s.overdue() {
                    s.fail_pending(Denial::Timeout);
                    if s.view.phase == Phase::Draining {
                        s.terminal(false)
                    } else {
                        s.drain(Instant::now(), self.drain)
                    }
                    self.wake();
                    continue;
                }
                s = self
                    .changed
                    .wait_timeout(s, end.saturating_duration_since(Instant::now()))
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            } else {
                s = self.changed.wait(s).unwrap_or_else(|p| p.into_inner());
            }
        }
    }
    fn next(&self, g: Generation) -> Option<Work> {
        let mut s = self.lock();
        while s.view.generation == g && s.view.phase == Phase::Running {
            if let Some(job) = s.work.take() {
                return Some(job);
            }
            s = self.changed.wait(s).unwrap_or_else(|p| p.into_inner());
        }
        None
    }
    fn finish(&self, g: Generation, result: Result<(), Denial>) {
        let mut s = self.lock();
        if s.view.generation != g || s.view.phase == Phase::Quarantined {
            return;
        }
        let result = s.check(g).and(result);
        match result {
            Ok(()) => {
                if let Some(tx) = s.reply.take() {
                    let _ = tx.send(StepResult::Verified);
                }
                s.deadline = None;
            }
            Err(reason) => {
                s.fail_pending(reason);
                s.drain(Instant::now(), self.drain);
            }
        }
        s.view.in_flight = false;
        s.view.dispatch_pending = false;
        s.view.issued = false;
        s.publish();
        self.wake();
    }
    fn run(&self, g: Generation, mut platform: Box<dyn AxPlatform>) {
        let mut pins = Vec::new();
        while let Some(job) = self.next(g) {
            let result = catch_unwind(AssertUnwindSafe(|| {
                self.step(g, &job, &mut *platform, &mut pins)
            }))
            .unwrap_or(Err(Denial::PlatformFault));
            self.finish(g, result);
        }
        let clean =
            catch_unwind(AssertUnwindSafe(move || platform.cleanup())).is_ok_and(|r| r.is_ok());
        let mut s = self.lock();
        if s.view.generation == g && s.view.phase == Phase::Draining {
            s.view.in_flight = false;
            s.view.dispatch_pending = false;
            s.view.issued = false;
            s.terminal(clean);
            self.wake();
        }
    }

    fn step(
        &self,
        g: Generation,
        job: &Work,
        p: &mut dyn AxPlatform,
        pins: &mut Vec<Observation>,
    ) -> Result<(), Denial> {
        let a = &job.action;
        let observe = |p: &mut dyn AxPlatform| {
            self.lock().check(g)?;
            let o = p.observe(a.role)?;
            o.check(a)?;
            for prior in pins.iter() {
                if prior.foreground_pid != o.foreground_pid
                    || prior.cursor != o.cursor
                    || prior.system_focus != o.system_focus
                {
                    return Err(Denial::Disturbed);
                }
                let (b, c) = (prior.binding, o.binding);
                if (b.app, b.pid, b.launch, b.window) != (c.app, c.pid, c.launch, c.window)
                    || (prior.role == o.role && *prior != o)
                {
                    return Err(Denial::Drift);
                }
            }
            self.lock().check(g)?;
            Ok(o)
        };
        let first = observe(p)?;
        let before = p.effect(a)?;
        before.validate_before(a.kind)?;
        self.stage(g)?;
        if observe(p)? != first || p.effect(a)? != before {
            return Err(Denial::Drift);
        }
        self.lock().check(g)?;
        let mut dispatch = Dispatch {
            registry: self,
            g,
            id: job.id,
        };
        let result = p.act(a, &mut dispatch);
        if !self.lock().view.issued {
            return result.and(Err(Denial::PlatformFault));
        }
        self.stage(g)?;
        if observe(p)? != first {
            return Err(Denial::Drift);
        }
        let after = p.effect(a)?;
        result?;
        if !before.verified(after) {
            return Err(Denial::Unconfirmed);
        }
        if !pins.iter().any(|o| o.role == first.role) {
            pins.push(first)
        }
        Ok(())
    }
}

/// Non-constructible, single-use dispatch boundary. Revocation and issue
/// linearize on the same lock. After issue even a lost response is ambiguous.
pub struct Dispatch<'a> {
    registry: &'a Registry,
    g: Generation,
    id: ActionId,
}
impl Dispatch<'_> {
    pub fn issue(&mut self) -> Result<(), Denial> {
        self.begin(false)
    }
    fn begin(&mut self, pending: bool) -> Result<(), Denial> {
        let mut s = self.registry.lock();
        s.check(self.g)?;
        if s.view.issued || s.view.dispatch_pending || !s.issued.insert(self.id) {
            return Err(Denial::Replay);
        }
        s.view.dispatch_pending = pending;
        s.view.issued = !pending;
        s.publish();
        Ok(())
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn reserve_native(&mut self) -> Result<(), Denial> {
        self.begin(true)
    }

    // Only a sequenced reply on the private pipe may settle the reservation.
    // If the watchdog or stop already decided Unknown, never retract it.
    #[cfg(target_os = "macos")]
    pub(crate) fn settle_native(&mut self, issued: bool) -> Result<(), Denial> {
        let mut s = self.registry.lock();
        s.check(self.g)?;
        if !s.view.dispatch_pending || s.reply.is_none() {
            return Err(Denial::PlatformFault);
        }
        if !issued {
            s.issued.remove(&self.id);
        }
        s.view.dispatch_pending = false;
        s.view.issued = issued;
        s.publish();
        Ok(())
    }
}

#[derive(Clone)]
pub struct Controller(Arc<Registry>);
impl Default for Controller {
    fn default() -> Self {
        static GLOBAL: OnceLock<Controller> = OnceLock::new();
        GLOBAL
            .get_or_init(|| Self::isolated(Duration::from_secs(1), Duration::from_secs(2)))
            .clone()
    }
}
impl Controller {
    fn isolated(stage: Duration, drain: Duration) -> Self {
        Self(Arc::new(Registry {
            state: Mutex::new(State {
                view: Snapshot {
                    generation: Generation(0),
                    source: None,
                    key: None,
                    phase: Phase::Idle,
                    in_flight: false,
                    dispatch_pending: false,
                    issued: false,
                },
                work: None,
                reply: None,
                issued: HashSet::new(),
                deadline: None,
                frozen: Duration::ZERO,
                listeners: Vec::new(),
                waiters: Vec::new(),
            }),
            changed: Condvar::new(),
            stage,
            drain,
        }))
    }
    #[cfg(test)]
    pub(crate) fn testing(stage: Duration, drain: Duration) -> Self {
        Self::isolated(stage, drain)
    }

    pub fn snapshot(&self) -> Snapshot {
        self.0.lock().view
    }
    /// Atomic initial snapshot then FIFO changes. Return false to unsubscribe.
    pub fn subscribe(
        &self,
        mut callback: impl FnMut(Snapshot) -> bool + Send + 'static,
    ) -> std::io::Result<()> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new().spawn(move || {
            for event in rx {
                if !callback(event) {
                    break;
                }
            }
        })?;
        let mut s = self.0.lock();
        let _ = tx.send(s.view);
        s.listeners.push(tx);
        Ok(())
    }
    pub fn acquire(
        &self,
        key: RunKey,
        platform: impl AxPlatform,
        redactor: SecretRedactor,
    ) -> Result<CuaLeaseGuard, Denial> {
        self.acquire_from(key, platform, redactor, Source::Injected)
    }
    pub(crate) fn acquire_from(
        &self,
        key: RunKey,
        platform: impl AxPlatform,
        redactor: SecretRedactor,
        source: Source,
    ) -> Result<CuaLeaseGuard, Denial> {
        let mut s = self.0.lock();
        match s.view.phase {
            Phase::Idle | Phase::Stopped => (),
            Phase::Quarantined => return Err(Denial::Quarantined),
            _ => return Err(Denial::Busy),
        }
        let g = Generation(s.view.generation.0.checked_add(1).ok_or(Denial::Expired)?);
        let monitor = self.0.clone();
        thread::Builder::new()
            .spawn(move || monitor.watch(g))
            .map_err(|_| Denial::PlatformFault)?;
        let worker = self.0.clone();
        let _worker_thread = thread::Builder::new()
            .spawn(move || worker.run(g, Box::new(platform)))
            .map_err(|_| Denial::PlatformFault)?;
        s.view = Snapshot {
            generation: g,
            source: Some(source),
            key: Some(key),
            phase: Phase::Running,
            in_flight: false,
            dispatch_pending: false,
            issued: false,
        };
        s.frozen = Duration::ZERO;
        s.publish();
        Ok(CuaLeaseGuard {
            #[cfg(test)]
            worker_thread: Some(_worker_thread),
            controller: self.clone(),
            generation: g,
            redactor,
        })
    }
    pub fn emergency_stop(&self) -> StopTicket {
        self.stop(None)
    }
    /// Use this form in callbacks, never emergency_stop with a stale event.
    pub fn stop_generation(&self, g: Generation) -> StopTicket {
        self.stop(Some(g))
    }
    fn stop(&self, g: Option<Generation>) -> StopTicket {
        let started = Instant::now();
        let mut s = self.0.lock();
        let outcome = if g.is_some_and(|g| g != s.view.generation) {
            StopOutcome::Rejected
        } else {
            match s.view.phase {
                Phase::Running | Phase::Draining => {
                    s.drain(started, self.0.drain);
                    s.fail_pending(Denial::Expired);
                    self.0.wake();
                    StopOutcome::Draining
                }
                Phase::Quarantined => StopOutcome::Quarantined,
                _ => StopOutcome::Rejected,
            }
        };
        let terminal = (outcome == StopOutcome::Draining).then(|| {
            let (tx, rx) = mpsc::channel();
            s.waiters.push(tx);
            rx
        });
        let mut accepted = s.ack(outcome);
        if outcome == StopOutcome::Rejected {
            accepted.frozen_within = started.elapsed()
        }
        StopTicket { accepted, terminal }
    }
}

/// The sole admission capability. No Clone, Default, public fields or serde.
#[must_use = "dropping the lease revokes the generation"]
pub struct CuaLeaseGuard {
    #[cfg(test)]
    worker_thread: Option<thread::JoinHandle<()>>,
    controller: Controller,
    generation: Generation,
    redactor: SecretRedactor,
}
impl CuaLeaseGuard {
    #[cfg(test)]
    pub(crate) fn join_worker(&mut self) -> Result<(), Denial> {
        self.worker_thread
            .take()
            .ok_or(Denial::Offline)?
            .join()
            .map_err(|_| Denial::PlatformFault)
    }
    pub fn generation(&self) -> Generation {
        self.generation
    }
    pub fn stop(&self) -> StopTicket {
        self.controller.stop_generation(self.generation)
    }
    /// One outstanding step, no backlog. The receiver confers no write authority.
    pub fn submit(
        &self,
        id: ActionId,
        action: Action,
    ) -> Result<mpsc::Receiver<StepResult>, Denial> {
        action.validate(&self.redactor)?;
        let reg = &self.controller.0;
        let mut s = reg.lock();
        s.check(self.generation)?;
        if s.issued.contains(&id) {
            return Err(Denial::Replay);
        }
        if s.view.in_flight {
            return Err(Denial::Busy);
        }
        let (tx, rx) = mpsc::channel();
        s.work = Some(Work { id, action });
        s.reply = Some(tx);
        s.deadline = Some(Instant::now() + reg.stage);
        s.view.in_flight = true;
        s.publish();
        reg.wake();
        Ok(rx)
    }
    pub fn execute(&self, id: ActionId, action: Action) -> StepResult {
        match self.submit(id, action) {
            Ok(rx) => rx
                .recv()
                .unwrap_or(StepResult::OutcomeUnknown(Denial::PlatformFault)),
            Err(reason) => StepResult::Rejected(reason),
        }
    }
}
impl Drop for CuaLeaseGuard {
    fn drop(&mut self) {
        self.stop();
    }
}
