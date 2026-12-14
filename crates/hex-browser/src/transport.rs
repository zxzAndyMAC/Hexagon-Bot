//! Single I/O owner. The host serializes operations via &mut BrowserSession.
//! Dialog replies may overtake the active RPC. No raw event queue exists.
use crate::{
    BrowserError as Error, OpenCancel, Result,
    diagnostics::{Filter, Rings},
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

pub(super) const OPEN: Duration = Duration::from_secs(10);
pub(super) const ACTION: Duration = Duration::from_secs(2);
const DRAIN: Duration = Duration::from_secs(2);
const TICK: Duration = Duration::from_millis(5);

/// Kept private so a consumer cannot feed a CDP command through the typed API.
/// Implementations bound each read/write, including backpressure and EOF.
pub(super) trait CdpTransport: Send + 'static {
    fn send(&mut self, packet: Value) -> Result<()>;
    fn receive(&mut self) -> Result<Option<Value>>;
    fn shutdown(&mut self) -> Result<()>;
}

#[derive(Default)]
pub(super) struct Events {
    pub epoch: u64,
    pub committed: u64,
    pub main: Option<String>,
    pub loaded: Option<String>,
    pub navigating: bool,
    pub rings: Rings,
    pub dead: bool,
}

pub(super) struct Shared {
    events: Mutex<Events>,
    pub filter: Filter,
    stop: AtomicBool,
}

impl Shared {
    pub fn events(&self) -> Result<MutexGuard<'_, Events>> {
        self.events.lock().map_err(|_| Error::Disconnected)
    }
}

struct Request {
    method: &'static str,
    params: Value,
    guard: Option<u64>,
    answer: SyncSender<Result<Value>>,
}

pub(super) struct Link {
    pub shared: Arc<Shared>,
    commands: SyncSender<Request>,
    done: Receiver<Result<()>>,
    closed: Option<Result<()>>,
    opening: Option<(Instant, OpenCancel)>,
}

impl Link {
    pub fn start<T: CdpTransport>(
        launch: impl FnOnce() -> Result<T> + Send + 'static,
        filter: Filter,
        cancel: &OpenCancel,
        busy: Arc<AtomicBool>,
    ) -> Result<Self> {
        let until = Instant::now() + OPEN;
        if cancel.cancelled() {
            return Err(Error::Cancelled);
        }
        if busy.swap(true, Ordering::AcqRel) {
            return Err(Error::Busy);
        }
        let shared = Arc::new(Shared {
            events: Mutex::default(),
            filter,
            stop: AtomicBool::new(false),
        });
        let state = shared.clone();
        let (commands, requests) = mpsc::sync_channel(1);
        let (finish, done) = mpsc::sync_channel(1);
        let (notify, ready) = mpsc::sync_channel(1);
        let gate = busy.clone();
        let worker = thread::Builder::new()
            .name("hex-browser-pipe".into())
            .spawn(move || {
                let cleanup = match launch() {
                    Ok(mut io) => {
                        if notify.send(Ok(())).is_ok() {
                            let _ = Pump::default().run(&mut io, &state, requests);
                        }
                        if let Ok(mut events) = state.events() {
                            events.dead = true;
                        }
                        io.shutdown()
                    }
                    Err(error) => {
                        let _ = notify.send(Err(error));
                        if error == Error::CleanupUnconfirmed {
                            Err(error)
                        } else {
                            Ok(())
                        }
                    }
                };
                // A timeout never grants write authority to a new controller.
                if cleanup.is_ok() {
                    gate.store(false, Ordering::Release);
                }
                let _ = finish.send(cleanup);
            });
        if worker.is_err() {
            busy.store(false, Ordering::Release);
            return Err(Error::Disconnected);
        }
        let link = Self {
            shared,
            commands,
            done,
            closed: None,
            opening: Some((until, cancel.clone())),
        };
        link.wait(&ready, until)?;
        Ok(link)
    }

    pub fn ready(&mut self) -> Result<()> {
        self.check()?;
        self.opening = None;
        Ok(())
    }

    pub fn check(&self) -> Result<()> {
        if let Some((until, cancel)) = &self.opening {
            if cancel.cancelled() {
                return Err(Error::Cancelled);
            }
            if Instant::now() >= *until {
                return Err(Error::Timeout);
            }
        }
        if self.shared.stop.load(Ordering::Acquire) || self.shared.events()?.dead {
            return Err(Error::Disconnected);
        }
        Ok(())
    }

    fn wait<T>(&self, answers: &Receiver<Result<T>>, deadline: Instant) -> Result<T> {
        loop {
            self.check()?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Timeout);
            }
            match answers.recv_timeout(TICK.min(left)) {
                Ok(answer) => return answer,
                Err(RecvTimeoutError::Disconnected) => return Err(Error::Disconnected),
                Err(RecvTimeoutError::Timeout) => {}
            }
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
            })
            .map_err(|_| Error::Disconnected)?;
        let end = self
            .opening
            .as_ref()
            .map_or_else(|| Instant::now() + ACTION, |(until, _)| *until);
        let result = self.wait(&answers, end);
        if matches!(
            result,
            Err(Error::Timeout | Error::Disconnected | Error::Cancelled)
        ) {
            self.shared.stop.store(true, Ordering::Release);
        }
        result
    }

    pub fn close(&mut self) -> Result<()> {
        if let Some(result) = self.closed {
            return result;
        }
        self.shared.stop.store(true, Ordering::Release);
        let result = self
            .done
            .recv_timeout(DRAIN)
            .unwrap_or(Err(Error::CleanupUnconfirmed));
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
    ) -> Result<()> {
        while !shared.stop.load(Ordering::Acquire) {
            if self.dialog.is_some_and(|(_, end)| Instant::now() >= end) {
                return Err(Error::Timeout);
            }
            if self.pending.is_none()
                && let Ok(mut req) = requests.try_recv()
            {
                if let Some(expected) = req.guard
                    && expected != shared.events()?.epoch
                {
                    let _ = req.answer.send(Err(Error::StaleFrame));
                    continue;
                }
                let id = self.send(io, req.method, req.params.take())?;
                self.pending = Some((id, req));
            }
            if let Some(packet) = io.receive()? {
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
            let _ = req.answer.send(Err(Error::Protocol));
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
        req.answer.send(Ok(result)).map_err(|_| Error::Disconnected)
    }

    fn event(&mut self, io: &mut impl CdpTransport, shared: &Shared, packet: Value) -> Result<()> {
        let method = packet["method"].as_str().ok_or(Error::Protocol)?;
        let params = &packet["params"];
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
            "Inspector.targetCrashed" | "Inspector.detached" => return Err(Error::Disconnected),
            "Page.frameStartedNavigating"
            | "Page.frameNavigated"
            | "Page.frameDetached"
            | "Page.navigatedWithinDocument"
            | "DOM.documentUpdated"
            | "Page.frameResized" => {
                events.epoch = events.epoch.checked_add(1).ok_or(Error::Protocol)?;
                let main = params["frameId"].as_str() == events.main.as_deref();
                match method {
                    "Page.frameStartedNavigating" if main => events.navigating = true,
                    "Page.frameNavigated" if params["frame"].get("parentId").is_none() => {
                        let frame = &params["frame"];
                        events.main = Some(frame["id"].as_str().ok_or(Error::Protocol)?.to_owned());
                        events.committed = events.epoch;
                        events.navigating = false;
                        // BFCache restores a previously loaded document without
                        // necessarily emitting a fresh load lifecycle event.
                        events.loaded = if params["type"] == "BackForwardCacheRestore" {
                            frame["loaderId"].as_str().map(str::to_owned)
                        } else {
                            None
                        };
                    }
                    "Page.navigatedWithinDocument" if main => {
                        events.committed = events.epoch;
                        events.navigating = false;
                    }
                    _ => {}
                }
            }
            "Page.frameStoppedLoading" if params["frameId"].as_str() == events.main.as_deref() => {
                events.navigating = false;
            }
            "Page.lifecycleEvent"
                if params["name"] == "load"
                    && params["frameId"].as_str() == events.main.as_deref() =>
            {
                events.loaded = params["loaderId"].as_str().map(str::to_owned);
            }
            _ => events.rings.collect(&shared.filter, method, params),
        }
        Ok(())
    }
}
