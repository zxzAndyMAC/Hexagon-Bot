//! Single I/O owner. The host serializes operations via &mut BrowserSession.
//! Dialog replies may overtake the active RPC. No raw event queue exists.
use crate::{
    BrowserError as Error, OpenCancel, Result,
    diagnostics::{Filter, Rings},
};
use base64::prelude::*;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const OPEN: Duration = Duration::from_secs(10);
pub(super) const ACTION: Duration = Duration::from_secs(2);
const DRAIN: Duration = Duration::from_secs(2);
pub(super) type Wake = Arc<dyn Fn() + Send + Sync>;

/// Controlled CDP transport seam for dev-egress sessions (e.g. offline test
/// drivers routing HTTP/WS through `DevProxy`). Never exposed as a raw write
/// method on `BrowserSession`.
pub trait DevCdpTransport: Send + 'static {
    fn send(&mut self, packet: Value) -> Result<()>;
    fn receive(&mut self) -> Result<Option<Value>>;
    fn shutdown(&mut self) -> Result<()>;
}

/// Kept private so a consumer cannot feed a CDP command through the typed API.
/// Implementations bound each read/write, including backpressure and EOF.
pub(super) trait CdpTransport: Send + 'static {
    fn waker(&self) -> Option<Wake> {
        None
    }
    fn receive_timeout(&mut self, _timeout: Option<Duration>) -> Result<Option<Value>> {
        self.receive()
    }
    fn send(&mut self, packet: Value) -> Result<()>;
    fn receive(&mut self) -> Result<Option<Value>>;
    fn shutdown(&mut self) -> Result<()>;
}

impl CdpTransport for Box<dyn DevCdpTransport> {
    fn send(&mut self, packet: Value) -> Result<()> {
        (**self).send(packet)
    }
    fn receive(&mut self) -> Result<Option<Value>> {
        (**self).receive()
    }
    fn shutdown(&mut self) -> Result<()> {
        (**self).shutdown()
    }
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(super) enum Commit {
    #[default]
    Initial,
    Document,
    Restored,
    SameDocument,
}

const MAX_JPEG: usize = 512 * 1024;

pub(super) struct Screencast {
    pub epoch: u64,
    pub on_screencast_frame: Arc<dyn Fn() + Send + Sync>,
    pub next_delivery: Instant,
    pub frame: Option<Vec<u8>>,
    pub scroll: Option<(f64, f64)>,
}

fn jpeg(data: &str) -> Option<Vec<u8>> {
    if data.len() > MAX_JPEG.div_ceil(3) * 4 {
        return None;
    }
    let bytes = BASE64_STANDARD.decode(data).ok()?;
    (bytes.len() <= MAX_JPEG
        && bytes.starts_with(&[0xff, 0xd8, 0xff])
        && bytes.ends_with(&[0xff, 0xd9]))
    .then_some(bytes)
}

#[derive(Default)]
pub(super) struct Events {
    pub cast: Option<Screencast>,
    pub scroll_revision: u64,
    pub epoch: u64,
    pub committed: u64,
    pub resize_epoch: Option<u64>,
    pub resize_armed: bool,
    pub main: Option<String>,
    pub loader: Option<String>,
    pub loaded: bool,
    pub kind: Commit,
    pub navigating: bool,
    pub waiting_for_navigation: bool,
    pub rings: Rings,
    pub styles: std::sync::Weak<Mutex<crate::engine::StyleLedger>>,
    pub dead: bool,
}

pub(super) struct Shared {
    events: Mutex<Events>,
    pub events_cv: Condvar,
    wake: std::sync::OnceLock<Wake>,
    pub filter: Filter,
    stop: AtomicBool,
}

impl Shared {
    pub(super) fn wake(&self) {
        if let Some(wake) = self.wake.get() {
            wake();
        }
    }

    pub fn events(&self) -> Result<MutexGuard<'_, Events>> {
        self.events.lock().map_err(|_| Error::Disconnected)
    }
    pub(super) fn live_events(&self) -> Result<MutexGuard<'_, Events>> {
        let events = self.events()?;
        if self.stop.load(Ordering::Acquire) || events.dead {
            return Err(Error::Disconnected);
        }
        Ok(events)
    }
}

struct Request {
    method: &'static str,
    params: Value,
    guard: Option<u64>,
    answer: SyncSender<Result<Value>>,
    opening: Option<OpenCancel>,
}

impl Request {
    fn respond(self, result: Result<Value>) -> Result<()> {
        let sent = self.answer.send(result);
        if let Some(cancel) = self.opening {
            cancel.notify();
        }
        sent.map_err(|_| Error::Disconnected)
    }
}

/// One monotonic budget from driver entry through target acknowledgement.
#[derive(Clone)]
pub(super) struct Opening {
    pub until: Instant,
    cancel: OpenCancel,
}

impl Opening {
    pub fn new(cancel: &OpenCancel) -> Self {
        Self {
            until: Instant::now() + OPEN,
            cancel: cancel.clone(),
        }
    }

    pub fn check(&self) -> Result<()> {
        if self.cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        if Instant::now() >= self.until {
            return Err(Error::Timeout);
        }
        Ok(())
    }

    // Cancellation either wins before this critical section or observes an
    // already started spawn. No filesystem preparation inside the section.
    pub fn spawn<T>(&self, create: impl FnOnce() -> Result<T>) -> Result<T> {
        let _guard = self.cancel.spawning.lock().map_err(|_| Error::Cancelled)?;
        self.check()?;
        create()
    }
}

type Worker = thread::JoinHandle<Result<()>>;

#[derive(Default)]
enum Slot {
    #[default]
    Idle,
    Active,
    Draining(Worker),
    Failed,
}

/// An open timeout transfers the join handle, never cleanup authority. A new
/// claim must first observe successful shutdown on the previous worker.
#[derive(Default)]
pub(super) struct Gate(Mutex<(Slot, bool)>, Condvar);

struct WorkerExit(Arc<Gate>, OpenCancel);
impl Drop for WorkerExit {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.0.lock() {
            state.1 = true;
            self.0.1.notify_all();
        }
        self.1.notify();
    }
}

impl Gate {
    fn inspect(&self, claim: bool, until: Instant) -> Result<()> {
        let mut state = self.0.lock().map_err(|_| Error::CleanupUnconfirmed)?;
        loop {
            match &state.0 {
                Slot::Idle => {
                    if claim {
                        *state = (Slot::Active, false);
                    }
                    return Ok(());
                }
                Slot::Failed => return Err(Error::CleanupUnconfirmed),
                Slot::Draining(_) if state.1 => {
                    // WorkerExit has released this mutex and will never take it again.
                    if let Slot::Draining(worker) = std::mem::replace(&mut state.0, Slot::Failed)
                        && matches!(worker.join(), Ok(Ok(())))
                    {
                        state.0 = Slot::Idle;
                    }
                    self.1.notify_all();
                }
                _ => {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(Error::Busy);
                    }
                    state = self
                        .1
                        .wait_timeout(state, left)
                        .map_err(|_| Error::CleanupUnconfirmed)?
                        .0;
                }
            }
        }
    }

    fn release(&self, slot: Slot) -> Result<()> {
        self.0.lock().map_err(|_| Error::CleanupUnconfirmed)?.0 = slot;
        self.1.notify_all();
        Ok(())
    }

    pub fn confirm(&self) -> Result<()> {
        self.inspect(false, Instant::now() + DRAIN)
    }

    fn finish(&self, worker: Worker, until: Instant) -> Result<()> {
        self.release(Slot::Draining(worker))?;
        self.inspect(false, until)
            .map_err(|_| Error::CleanupUnconfirmed)
    }
}

pub(super) struct Link {
    pub shared: Arc<Shared>,
    commands: SyncSender<Request>,
    worker: Option<Worker>,
    gate: Arc<Gate>,
    closed: Option<Result<()>>,
    opening: Option<Opening>,
}

impl Link {
    pub fn start<T: CdpTransport>(
        launch: impl FnOnce(&Opening) -> Result<T> + Send + 'static,
        filter: Filter,
        opening: Opening,
        gate: Arc<Gate>,
    ) -> Result<Self> {
        opening.check()?;
        gate.inspect(true, Instant::now())?;
        let shared = Arc::new(Shared {
            events: Mutex::default(),
            events_cv: Condvar::new(),
            wake: Default::default(),
            filter,
            stop: AtomicBool::new(false),
        });
        let state = shared.clone();
        let (commands, requests) = mpsc::sync_channel(1);
        let (notify, ready) = mpsc::sync_channel(1);
        let budget = opening.clone();
        let monitor = gate.clone();
        let worker = thread::Builder::new()
            .name("hex-browser-pipe".into())
            .spawn(move || {
                let _exit = WorkerExit(monitor, budget.cancel.clone());
                match budget.check().and_then(|()| launch(&budget)) {
                    Ok(mut io) => {
                        let mut pull = None;
                        let wake = io.waker().unwrap_or_else(|| {
                            // A private token survives blocking operations in third-party receive().
                            let (tx, rx) = mpsc::sync_channel(1);
                            pull = Some(rx);
                            Arc::new(move || {
                                let _ = tx.try_send(());
                            })
                        });
                        let _ = state.wake.set(wake);
                        let ready = budget.check().is_ok() && notify.send(Ok(())).is_ok();
                        budget.cancel.notify();
                        if ready {
                            let _ = Pump::default().run(&mut io, &state, requests, pull);
                        }
                        if let Ok(mut events) = state.events() {
                            events.dead = true;
                            state.events_cv.notify_all();
                            budget.cancel.notify();
                        }
                        io.shutdown()
                    }
                    Err(error) => {
                        let _ = notify.send(Err(error));
                        budget.cancel.notify();
                        if error == Error::CleanupUnconfirmed {
                            Err(error)
                        } else {
                            Ok(())
                        }
                    }
                }
            });
        let Ok(worker) = worker else {
            gate.release(Slot::Idle)?;
            return Err(Error::Disconnected);
        };
        let until = opening.until;
        let mut link = Self {
            shared,
            commands,
            worker: Some(worker),
            gate,
            closed: None,
            opening: Some(opening),
        };
        if let Err(error) = link.wait(&ready, until) {
            let cleanup = link.close();
            if error != Error::Timeout {
                cleanup?;
            }
            return Err(error);
        }
        Ok(link)
    }

    pub fn ready(&mut self) -> Result<()> {
        self.check()?;
        self.opening = None;
        Ok(())
    }

    pub fn check(&self) -> Result<()> {
        if let Some(opening) = &self.opening {
            opening.check()?;
        }
        self.shared.live_events().map(drop)
    }

    fn wait<T>(&self, answers: &Receiver<Result<T>>, deadline: Instant) -> Result<T> {
        let Some(opening) = &self.opening else {
            let left = deadline.saturating_duration_since(Instant::now());
            return answers.recv_timeout(left).map_err(|e| match e {
                RecvTimeoutError::Timeout => Error::Timeout,
                RecvTimeoutError::Disconnected => Error::Disconnected,
            })?;
        };
        let (lock, cv) = &*opening.cancel.changed;
        let mut guard = lock.lock().map_err(|_| Error::Cancelled)?;
        loop {
            opening.check()?;
            match answers.try_recv() {
                Ok(answer) => return answer,
                Err(mpsc::TryRecvError::Disconnected) => return Err(Error::Disconnected),
                Err(mpsc::TryRecvError::Empty) => {}
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout);
            }
            guard = cv
                .wait_timeout(guard, left)
                .map_err(|_| Error::Cancelled)?
                .0;
        }
    }

    pub fn call(
        &mut self,
        method: &'static str,
        params: Value,
        guard: Option<u64>,
    ) -> Result<Value> {
        self.check()?;
        let (answer, answers) = mpsc::sync_channel(1);
        self.commands
            .try_send(Request {
                method,
                params,
                guard,
                answer,
                opening: self.opening.as_ref().map(|o| o.cancel.clone()),
            })
            .map_err(|_| Error::Disconnected)?;
        self.shared.wake();
        let end = self
            .opening
            .as_ref()
            .map_or_else(|| Instant::now() + ACTION, |opening| opening.until);
        let result = self.wait(&answers, end);
        if matches!(
            result,
            Err(Error::Timeout | Error::Disconnected | Error::Cancelled)
        ) {
            self.shared.stop.store(true, Ordering::Release);
            self.shared.wake();
        }
        result
    }

    pub fn close(&mut self) -> Result<()> {
        if let Some(result) = self.closed {
            return result;
        }
        self.shared.stop.store(true, Ordering::Release);
        let mut until = Instant::now() + DRAIN;
        if let Some(opening) = &self.opening {
            until = until.min(opening.until);
        }
        let worker = self.worker.take().ok_or(Error::CleanupUnconfirmed)?;
        self.shared.wake();
        let result = self.gate.finish(worker, until);
        self.closed = Some(result);
        result
    }
}
impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[derive(Default)]
struct Pump {
    serial: u64,
    session: Option<String>,
    pending: Option<(u64, Request)>,
    acks: std::collections::VecDeque<(u64, Instant)>,
    wake_pending: bool,
    dialog: Option<(u64, Instant)>,
}

impl Pump {
    fn send(&mut self, io: &mut impl CdpTransport, method: &str, params: Value) -> Result<u64> {
        self.serial = self.serial.checked_add(1).ok_or(Error::Protocol)?;
        let mut packet = json!({"id":self.serial,"method":method,"params":params});
        if let Some(id) = &self.session {
            packet["sessionId"] = json!(id);
        }
        io.send(packet)?;
        Ok(self.serial)
    }

    fn run(
        &mut self,
        io: &mut impl CdpTransport,
        shared: &Shared,
        requests: Receiver<Request>,
        pull: Option<Receiver<()>>,
    ) -> Result<()> {
        while !shared.stop.load(Ordering::Acquire) {
            if self
                .acks
                .front()
                .is_some_and(|(_, until)| Instant::now() >= *until)
            {
                return Err(Error::Timeout);
            }
            // Coalesce only damage, including the final frame of a burst.
            if self.wake_pending {
                let events = shared.events()?;
                match &events.cast {
                    Some(cast) if cast.frame.is_some() && Instant::now() < cast.next_delivery => {}
                    Some(cast) if cast.frame.is_some() => {
                        let wake = cast.on_screencast_frame.clone();
                        drop(events);
                        self.wake_pending = false;
                        wake();
                    }
                    _ => self.wake_pending = false,
                }
            }
            if self.dialog.is_some_and(|(_, end)| Instant::now() >= end) {
                return Err(Error::Timeout);
            }
            if self.pending.is_none()
                && let Ok(mut req) = requests.try_recv()
            {
                if let Some(expected) = req.guard
                    && expected != shared.events()?.epoch
                {
                    let _ = req.respond(Err(Error::StaleFrame));
                    continue;
                }
                if req.method == "Emulation.setDeviceMetricsOverride" {
                    shared.events()?.resize_armed = true;
                }
                let id = match self.send(io, req.method, req.params.take()) {
                    // A DOM-only transport may decline optional screenshot observations.
                    Err(Error::Denied) if req.method == "Page.getLayoutMetrics" => {
                        let _ = req.respond(Err(Error::Denied));
                        continue;
                    }
                    sent => sent?,
                };
                self.pending = Some((id, req));
            }
            let delivery = if self.wake_pending {
                shared
                    .events()?
                    .cast
                    .as_ref()
                    .map(|cast| cast.next_delivery)
            } else {
                None
            };
            let deadline = [
                self.acks.front().map(|a| a.1),
                self.dialog.map(|d| d.1),
                delivery,
            ]
            .into_iter()
            .flatten()
            .min();
            let timeout = deadline.map(|end| end.saturating_duration_since(Instant::now()));
            let mut packet = io.receive_timeout(timeout)?;
            if packet.is_none()
                && let Some(rx) = &pull
            {
                // Only pull while an RPC, subscription or navigation is active.
                let active = {
                    let events = shared.events()?;
                    self.pending.is_some()
                        || events.cast.is_some()
                        || events.navigating
                        || events.waiting_for_navigation
                };
                if active || deadline.is_some() {
                    let interval = Duration::from_millis(32);
                    let limit = deadline.map_or(interval, |end| {
                        end.saturating_duration_since(Instant::now()).min(interval)
                    });
                    if matches!(rx.recv_timeout(limit), Err(RecvTimeoutError::Disconnected)) {
                        return Err(Error::Disconnected);
                    }
                } else {
                    rx.recv().map_err(|_| Error::Disconnected)?;
                    // ACK a late frame before dispatching a command or closing.
                    packet = io.receive()?;
                }
            }
            if let Some(packet) = packet {
                if let Some(id) = packet["id"].as_u64() {
                    self.reply(id, packet)?;
                } else if self.session.is_some()
                    && packet["sessionId"].as_str() == self.session.as_deref()
                {
                    self.event(io, shared, packet)?;
                } else if packet["method"] == "Target.detachedFromTarget"
                    && self.session.is_some()
                    && packet["params"]["sessionId"].as_str() == self.session.as_deref()
                {
                    return Err(Error::Disconnected);
                }
            }
        }
        Ok(())
    }

    fn reply(&mut self, id: u64, mut packet: Value) -> Result<()> {
        if self.session.as_deref() != packet["sessionId"].as_str() {
            return Err(Error::Protocol);
        }
        if let Some(index) = self.acks.iter().position(|(ack, _)| *ack == id) {
            self.acks.remove(index);
            return if packet["result"].is_object() && packet.get("error").is_none() {
                Ok(())
            } else {
                Err(Error::Protocol)
            };
        }
        if self.dialog.is_some_and(|(expected, _)| id == expected) {
            self.dialog = None;
            return if packet["result"].is_object() {
                Ok(())
            } else {
                Err(Error::Protocol)
            };
        }
        let (expected, req) = self.pending.take().ok_or(Error::Protocol)?;
        if id != expected {
            return Err(Error::Protocol);
        }
        let mut result = packet["result"].take();
        if !result.is_object() || packet.get("error").is_some() {
            let _ = req.respond(Err(Error::Protocol));
            return Ok(());
        }
        if req.method == "Target.attachToTarget" {
            let id = result["sessionId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or(Error::Protocol)?;
            self.session = Some(id.to_owned());
            result = Value::Null;
        }
        req.respond(Ok(result))
    }

    fn event(&mut self, io: &mut impl CdpTransport, shared: &Shared, packet: Value) -> Result<()> {
        let method = packet["method"].as_str().ok_or(Error::Protocol)?;
        let params = &packet["params"];
        if method == "Page.screencastFrame" {
            let session = params["sessionId"]
                .as_u64()
                .filter(|n| *n <= i32::MAX as u64)
                .ok_or(Error::Protocol)?;
            if self.acks.len() >= 64 {
                return Err(Error::Protocol);
            }
            // ACK even discarded pixels before decoding or touching the host.
            let id = self.send(io, "Page.screencastFrameAck", json!({"sessionId":session}))?;
            self.acks.push_back((id, Instant::now() + ACTION));
            let metadata = &params["metadata"];
            let scroll = metadata["scrollOffsetX"]
                .as_f64()
                .zip(metadata["scrollOffsetY"].as_f64());
            let pixels = params["data"].as_str().and_then(jpeg);
            let mut events = shared.events()?;
            let epoch = events.epoch;
            if !events.navigating
                && let Some(cast) = events.cast.as_mut()
                && cast.epoch == epoch
            {
                // Observe transitions even when the 72 ms delivery window coalesces pixels.
                let changed = scroll != cast.scroll || scroll.is_none();
                cast.scroll = scroll;
                if changed || pixels.is_some() {
                    cast.frame = scroll.and(pixels);
                    self.wake_pending |= cast.frame.is_some();
                }
                if changed {
                    events.scroll_revision = events
                        .scroll_revision
                        .checked_add(1)
                        .ok_or(Error::Protocol)?;
                }
            }
            return Ok(());
        }
        if method == "Page.javascriptDialogOpening" {
            if self.dialog.is_some() {
                return Err(Error::Protocol);
            }
            let id = self.send(io, "Page.handleJavaScriptDialog", json!({"accept":false}))?;
            self.dialog = Some((id, Instant::now() + ACTION));
            return Ok(());
        }
        let mut events = shared.events()?;
        match method {
            "CSS.styleSheetAdded" | "CSS.styleSheetRemoved" => {
                if let Some(ledger) = events.styles.upgrade() {
                    ledger.lock().map_err(|_| Error::Disconnected)?.sheet_event(
                        &shared.filter,
                        method,
                        params,
                    );
                }
            }
            "Inspector.targetCrashed" | "Inspector.detached" => return Err(Error::Disconnected),
            "Page.frameStartedNavigating"
            | "Page.frameNavigated"
            | "Page.frameDetached"
            | "Page.navigatedWithinDocument"
            | "DOM.documentUpdated"
            | "Page.frameResized" => {
                let before = events.epoch;
                events.epoch = before.checked_add(1).ok_or(Error::Protocol)?;
                events.resize_epoch =
                    (method == "Page.frameResized" && events.resize_armed).then_some(before);
                events.resize_armed = false;
                if let Some(cast) = &mut events.cast {
                    cast.frame = None;
                }
                if let Some(ledger) = events.styles.upgrade() {
                    *ledger.lock().map_err(|_| Error::Disconnected)? = Default::default();
                }
                let main =
                    events.main.is_some() && params["frameId"].as_str() == events.main.as_deref();
                match method {
                    "Page.frameStartedNavigating" if main => events.navigating = true,
                    "Page.frameNavigated" if params["frame"].get("parentId").is_none() => {
                        let frame = &params["frame"];
                        events.main = Some(frame["id"].as_str().ok_or(Error::Protocol)?.to_owned());
                        events.committed = events.epoch;
                        events.navigating = false;
                        // BFCache restores a previously loaded document without
                        // necessarily emitting a fresh load lifecycle event.
                        let restored = params["type"] == "BackForwardCacheRestore";
                        events.kind = if restored {
                            Commit::Restored
                        } else {
                            Commit::Document
                        };
                        events.loader = Some(
                            frame["loaderId"]
                                .as_str()
                                .filter(|id| !id.is_empty())
                                .ok_or(Error::Protocol)?
                                .to_owned(),
                        );
                        events.loaded = restored;
                    }
                    "Page.frameDetached" if main => {
                        events.loaded = false;
                        events.loader = None;
                    }
                    "Page.navigatedWithinDocument" if main => {
                        events.kind = Commit::SameDocument;
                        events.committed = events.epoch;
                        events.navigating = false;
                    }
                    _ => {}
                }
                let epoch = events.epoch;
                if !events.navigating
                    && let Some(cast) = &mut events.cast
                {
                    cast.epoch = epoch;
                }
            }
            "Page.frameStoppedLoading" if params["frameId"].as_str() == events.main.as_deref() => {
                events.navigating = false;
            }
            "Page.lifecycleEvent"
                if params["name"] == "load"
                    && events.loader.is_some()
                    && params["frameId"].as_str() == events.main.as_deref()
                    && params["loaderId"].as_str() == events.loader.as_deref() =>
            {
                events.loaded = true;
            }
            _ => events.rings.collect(&shared.filter, method, params),
        }
        shared.events_cv.notify_all();
        Ok(())
    }
}
