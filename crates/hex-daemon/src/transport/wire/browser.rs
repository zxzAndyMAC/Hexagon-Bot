use super::*;
use BrowserSessionLifecycleState as State;
use ProcessCleanupStatus as Cleanup;
use hex_browser::{self as br, BrowserBackend, BrowserError as B};
use resources::Owner;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};
use uuid::Uuid;
const CLOSE_BUDGET: Duration = Duration::from_secs(2);
pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS browser_dispatch(
        key TEXT PRIMARY KEY NOT NULL,epoch INTEGER NOT NULL,state TEXT NOT NULL)",
    )?;
    Ok(())
}
pub(super) fn map(e: B) -> Error {
    match e {
        B::Denied => Error::Denied,
        B::Cancelled => Error::Rpc(ErrorCode::UserCancelled),
        B::StaleFrame | B::Busy => Error::Stale,
        B::InvalidInput => Error::Invalid,
        B::OutcomeUnknown => Error::OutcomeUnknown,
        _ => Error::Rpc(ErrorCode::BrowserUnavailable),
    }
}
// Mirror hex-browser's private Viewport::parameters before reserving a
// dispatch or starting Chromium. Never silently rescale a host's hit map.
fn check_viewport(v: BrowserViewport) -> Result<()> {
    let scale = f64::from(v.dpr_milli) / 1000.;
    let valid_size = (1..=4096).contains(&v.width)
        && (1..=4096).contains(&v.height)
        && (1000..=4000).contains(&v.dpr_milli)
        && f64::from(v.width * v.height) * scale * scale <= 4_000_000.;
    if !valid_size {
        return Err(Error::Public(
            ErrorCode::ValidationFailed,
            "Use a viewport of 1–4096 CSS pixels per side at 1–4× scale, up to 4,000,000 physical pixels.",
        ));
    }
    Ok(())
}
fn viewport(v: BrowserViewport) -> br::Viewport {
    br::Viewport {
        width: v.width,
        height: v.height,
        dpr_milli: v.dpr_milli,
    }
}
pub(super) fn point(p: ImagePoint) -> br::ImagePoint {
    br::ImagePoint {
        x: p.x,
        y: p.y,
        width: p.width,
        height: p.height,
    }
}
fn core(id: &SessionId) -> Result<hex_core::SessionId> {
    let uuid = Uuid::try_parse(id.as_str()).map_err(|_| Error::Invalid)?;
    Ok(hex_core::SessionId::from_uuid(
        hex_core::UuidV7::try_from_bytes(uuid.into_bytes()).map_err(|_| Error::Invalid)?,
    ))
}
fn target(c: &C) -> Option<&SessionId> {
    match c {
        C::OpenBrowserSession { session_id, .. }
        | C::CloseBrowserSession { session_id }
        | C::NavigateBrowser { session_id, .. }
        | C::SetBrowserScreencast { session_id, .. }
        | C::CaptureBrowserFrame { session_id }
        | C::PickBrowserElement { session_id, .. }
        | C::PreviewBrowserCssEdits { session_id, .. }
        | C::RevertBrowserCssEdits { session_id, .. }
        | C::SubmitVisualAnnotationBundle { session_id, .. }
        | C::AnnotateBrowserElement { session_id, .. }
        | C::DispatchBrowserInput { session_id, .. } => Some(session_id),
        _ => None,
    }
}
pub(super) fn handles(c: &C) -> bool {
    target(c).is_some()
}
#[derive(Default)]
pub(in crate::transport) struct Browser {
    // Registration/commit is serialized with cancellation. Never wait for
    // verification, a CDP command or a cleanup receipt under this lock.
    launch: Arc<Launch>,
    slot: SlotLock,
    capture: Mutex<Option<(Owner, CastProbe)>>,
    // Isolated dev-egress session pool (separate from legacy public browser).
    pub(super) dev_sessions: DevSessions,
    // The UI concurrently reads status-driven chunks, summary and diagnostics.
    // These observations share one mutable CDP link. Serialize them with
    // each other, but never queue them behind a page load or a write.
    readers: Mutex<()>,
    // Observers never hold the CDP write lease or wait for a page load.
    view: Mutex<std::collections::HashMap<SessionId, (SafeU64, Owner, BrowserStatusEvent)>>,
}

pub(super) type VisualDelivery = Arc<Mutex<Option<(Arc<br::Snapshot>, String)>>>;

type CastProbe = Box<dyn Fn() -> std::result::Result<bool, B> + Send>;
struct Capturing<'a>(&'a Browser);
impl Drop for Capturing<'_> {
    fn drop(&mut self) {
        self.0
            .capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

impl Browser {
    fn capture_matches(&self, owner: &Owner, active: bool) -> Result<bool> {
        let guard = self.capture.lock().map_err(|_| Error::Stopped)?;
        let Some((bound, probe)) = guard.as_ref() else {
            return Ok(false);
        };
        if bound.session != owner.session {
            return Ok(false);
        }
        require(bound == owner)?;
        // Close holds launch before waiting on the slot. Never wait in reverse order.
        let state = self.launch.state.try_lock().map_err(|_| Error::Stale)?;
        require(!state.stopping && state.opening.is_none())?;
        Ok(probe().map_err(map)? == active)
    }
}

pub(super) type DevSessions = Arc<Mutex<std::collections::HashMap<SessionId, Active>>>;

struct VerifiedDevSocket(std::net::SocketAddr);
impl br::DevSocket for VerifiedDevSocket {
    fn direct_peer(&self) -> Option<std::net::SocketAddr> {
        Some(self.0)
    }
    fn submit(&mut self, _hop: br::DevHop, _url: &str) -> std::result::Result<(), B> {
        Ok(())
    }
}

struct DaemonDevConnector {
    proc_host: Arc<crate::pty::proc_host::ManagedProcHost>,
    control_ports: std::collections::HashSet<u16>,
    human_grants: std::collections::HashMap<(SessionId, u16), u64>,
}

impl br::DevConnector for DaemonDevConnector {
    type Socket = VerifiedDevSocket;
    fn grant(&self, session: hex_core::SessionId, origin: &str) -> Option<br::DevGrant> {
        let port = parse_dev_origin_port(origin)?;
        if self.control_ports.contains(&port) {
            return Some(br::DevGrant::Control);
        }
        let sid = SessionId::new(session.to_string());
        if let Some((_, _, owner_gen)) = self.proc_host.owned_port_grant(&sid, port) {
            return Some(br::DevGrant::Owned(session, owner_gen));
        }
        let human_gen = self.human_grants.get(&(sid, port)).copied()?;
        Some(br::DevGrant::Human(session, human_gen))
    }
    fn resolve_all(&self, host: &str) -> std::result::Result<Vec<std::net::IpAddr>, B> {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        match host {
            "localhost" | "127.0.0.1" => Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            "[::1]" | "::1" => Ok(vec![IpAddr::V6(Ipv6Addr::LOCALHOST)]),
            _ => Err(B::Denied),
        }
    }
    fn connect_direct(
        &mut self,
        address: std::net::SocketAddr,
    ) -> std::result::Result<Self::Socket, B> {
        Ok(VerifiedDevSocket(address))
    }
}

fn parse_dev_origin_port(origin: &str) -> Option<u16> {
    let host_port = origin.split_once("://")?.1.split(['/', '?', '#']).next()?;
    host_port
        .rsplit_once(':')?
        .1
        .parse()
        .ok()
        .filter(|&p| p > 0)
}

fn parse_dev_origins(raw: &str) -> Option<(String, Option<String>)> {
    let (scheme, rest) = raw.split_once("://")?;
    let host_port = rest.split(['/', '?', '#']).next()?;
    let port = parse_dev_origin_port(raw)?;
    let host = host_port.rsplit_once(':')?.0;
    if !matches!(host, "127.0.0.1" | "localhost" | "[::1]")
        || !matches!(scheme, "http" | "https")
        || host_port != format!("{host}:{port}")
        || raw.len() > 4096
        || raw.contains(['@', '\\', '#'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let origin = format!("{scheme}://{host_port}");
    let ws = match scheme {
        "http" => Some(format!("ws://{host_port}")),
        "https" => Some(format!("wss://{host_port}")),
        _ => None,
    };
    Some((origin, ws))
}

fn parse_scroll_delta(text: Option<&str>) -> Result<(f64, f64)> {
    let Some(raw) = text.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((0.0, 240.0));
    };
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw)
        && let (Some(dx), Some(dy)) = (v["dx"].as_f64(), v["dy"].as_f64())
    {
        return Ok((dx, dy));
    }
    let (a, b) = raw.split_once(',').ok_or(Error::Invalid)?;
    let dx = a.trim().parse::<f64>().map_err(|_| Error::Invalid)?;
    let dy = b.trim().parse::<f64>().map_err(|_| Error::Invalid)?;
    Ok((dx, dy))
}
#[derive(Default)]
struct Launch {
    state: Mutex<LaunchState>,
    changed: Condvar,
}
#[derive(Default)]
struct LaunchState {
    verifying: bool,
    stopping: bool,
    opening: Option<Opening>,
}

// OpenCancel::cancel serializes with OS spawn and can itself block.
// Arm one delivery thread before publishing Opening. Close only signals
// it once; the opener retains its join through cleanup, even on timeout.
struct Delivery {
    signal: Option<mpsc::Sender<()>>,
    task: Option<std::thread::JoinHandle<()>>,
}
impl Delivery {
    fn arm(cancel: impl FnOnce() + Send + 'static) -> Result<Self> {
        let (signal, rx) = mpsc::channel();
        let task = std::thread::Builder::new()
            .name("browser-open-cancel".into())
            .spawn(move || {
                if rx.recv().is_ok() {
                    cancel();
                }
            })?;
        Ok(Self {
            signal: Some(signal),
            task: Some(task),
        })
    }
    fn signal(&mut self) {
        if let Some(tx) = self.signal.take() {
            let _ = tx.send(());
        }
    }
    fn finish(&mut self) -> Result<()> {
        self.signal = None;
        if let Some(task) = self.task.take() {
            task.join().map_err(|_| Error::OutcomeUnknown)?;
        }
        Ok(())
    }
}
impl Drop for Delivery {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

struct Opening {
    generation: Uuid,
    owner: Owner,
    delivery: Option<Delivery>,
    closing: bool,
    completion: Arc<Completion>,
}
// One proof per generation. Timed-out callers retain neither a sender
// nor a pending task, and cannot be satisfied by a later generation.
#[derive(Default)]
struct Completion {
    cleanup: Mutex<Option<Cleanup>>,
    changed: Condvar,
}
impl Completion {
    fn wait(&self, deadline: Instant) -> Result<Cleanup> {
        let guard = self.cleanup.lock().map_err(|_| Error::OutcomeUnknown)?;
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or(Error::OutcomeUnknown)?;
        let (value, _) = self
            .changed
            .wait_timeout_while(guard, left, |v| v.is_none())
            .map_err(|_| Error::OutcomeUnknown)?;
        if Instant::now() >= deadline {
            return Err(Error::OutcomeUnknown);
        }
        value.ok_or(Error::OutcomeUnknown)
    }
    fn finish(&self, cleanup: Cleanup) -> Result<()> {
        *self.cleanup.lock().map_err(|_| Error::OutcomeUnknown)? = Some(cleanup);
        self.changed.notify_all();
        Ok(())
    }
}
impl Opening {
    fn signal(&mut self) {
        if let Some(delivery) = &mut self.delivery {
            delivery.signal();
        }
    }
}
impl LaunchState {
    fn current(&self, generation: Uuid) -> Result<&Opening> {
        self.opening
            .as_ref()
            .filter(|o| o.generation == generation)
            .ok_or(Error::Stale)
    }
    // Taking the reservation under the cancellation lock is the resize
    // dispatch point. Never hold this lock across the actual CDP call.
    fn claim_resize(&self, generation: Uuid, key: &mut Option<String>) -> Result<Option<String>> {
        self.check(generation)?;
        Ok(key.take())
    }
    fn check(&self, generation: Uuid) -> Result<()> {
        if !self.current(generation)?.closing && !self.stopping {
            Ok(())
        } else {
            Err(Error::Rpc(ErrorCode::UserCancelled))
        }
    }
}

// A panicking verifier must also wake its waiter. The join still decides
// whether a driver exists. A cancelled waiter leaves that same join intact.
struct Verifying(Arc<Launch>);
impl Drop for Verifying {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.verifying = false;
            self.0.changed.notify_all();
        }
    }
}

#[derive(Default)]
struct SlotLock {
    inner: Mutex<Slot>,
    queue: Mutex<()>,
    available: Condvar,
}

// Field order releases the slot before signalling waiters.
struct SlotGuard<'a> {
    guard: std::sync::MutexGuard<'a, Slot>,
    _wake: WakeSlot<'a>,
}
struct WakeSlot<'a>(&'a SlotLock);
impl Drop for WakeSlot<'_> {
    fn drop(&mut self) {
        let _guard = self.0.queue.lock().unwrap_or_else(|p| p.into_inner());
        self.0.available.notify_all();
    }
}
impl std::ops::Deref for SlotGuard<'_> {
    type Target = Slot;
    fn deref(&self) -> &Slot {
        &self.guard
    }
}
impl std::ops::DerefMut for SlotGuard<'_> {
    fn deref_mut(&mut self) -> &mut Slot {
        &mut self.guard
    }
}
impl SlotLock {
    fn lock(&self) -> Result<SlotGuard<'_>> {
        Ok(SlotGuard {
            guard: self.inner.lock().map_err(|_| Error::Stopped)?,
            _wake: WakeSlot(self),
        })
    }
    fn try_lock(&self) -> Result<SlotGuard<'_>> {
        Ok(SlotGuard {
            guard: self.inner.try_lock().map_err(|_| Error::Stale)?,
            _wake: WakeSlot(self),
        })
    }
}

#[derive(Default)]
struct Slot {
    root: Option<std::path::PathBuf>,
    verification: Option<std::thread::JoinHandle<Option<br::BrowserDriver>>>,
    driver: Option<br::BrowserDriver>,
    active: Option<Active>,
    quarantined: bool,
}
impl Slot {
    fn reconcile_quarantine(&mut self) -> Result<()> {
        if self.quarantined {
            if !self
                .driver
                .as_ref()
                .is_some_and(|driver| driver.wait_for_cleanup().is_ok())
            {
                return Err(Error::Public(
                    ErrorCode::BrowserUnavailable,
                    "Previous browser process cleanup is still in progress; retry shortly.",
                ));
            }
            self.quarantined = false;
        }
        Ok(())
    }

    // Called only by the generation that owned (and returned from)
    // driver.open, or the single live owner. A cancelled pre-verification
    // attempt has no worker to drain and retains its verifier for reuse.
    fn drain(&mut self) -> Cleanup {
        let had_engine = self.active.is_some();
        let closed = self
            .active
            .take()
            .is_none_or(|mut a| a.engine.close().is_ok());
        let retired = match &self.driver {
            Some(driver) => driver.wait_for_cleanup().is_ok(),
            None => !had_engine,
        };
        self.quarantined = !(closed && retired);
        if self.quarantined {
            Cleanup::Unknown
        } else {
            Cleanup::Confirmed
        }
    }
    fn driver(&mut self, controls: &[u16]) -> Result<br::BrowserDriver> {
        self.finish_verification();
        if let Some(driver) = self.driver.as_mut() {
            match driver.refresh() {
                Ok(()) => return Ok(driver.clone().with_control_ports(controls)),
                Err(B::Unverified) => self.driver = None,
                Err(e) => return Err(map(e)),
            }
        }
        if let Some(root) = &self.root {
            self.driver = br::BrowserDriver::discover(crate::upgrade::data_root(root), root);
        }
        self.driver
            .clone()
            .map(|d| d.with_control_ports(controls))
            .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))
    }
    fn finish_verification(&mut self) {
        if let Some(worker) = self.verification.take() {
            // Failed verification or a failed worker disables only browsing.
            self.driver = worker.join().ok().flatten();
        }
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.finish_verification();
    }
}
pub(super) struct Active {
    owner: Owner,
    id: SessionId,
    engine: br::BrowserSession,
    viewport: BrowserViewport,
    visual: p2::visual_workspace::Visual,
    human_origin: Option<String>,
}
impl Active {
    fn frame_for_input(&self, id: &FrameId) -> Result<br::FrameId> {
        self.visual.resolve_live_input(id).ok_or(Error::Stale)
    }

    fn frame(&self, id: &FrameId) -> Result<br::FrameId> {
        self.visual
            .latest
            .as_ref()
            .filter(|(_, v)| v.frame_id == *id)
            .map(|(shot, _)| shot.id)
            .ok_or(Error::Stale)
    }
    // Only the engine can invalidate the matching current frame. A
    // delayed wire ID fails frame() first, and Busy is transient.
    fn observed(&mut self, error: B) -> Error {
        if matches!(error, B::StaleFrame) {
            self.visual.clear_frames();
        }
        map(error)
    }
    fn summary(&self) -> Option<BrowserFrameSummary> {
        self.visual.latest.as_ref().map(|(_, f)| f.clone())
    }
}
impl Browser {
    // A short-lived socket is a view, never the lifetime of a managed
    // browser. Only the operation holds the exclusive slot. Launcher death,
    // explicit close, revocation and shutdown release the process.
    pub(in crate::transport) fn prepare(&self, root: &std::path::Path) -> Result<()> {
        let root = root.canonicalize()?;
        self.launch
            .state
            .lock()
            .map_err(|_| Error::Stopped)?
            .verifying = true;
        let guard = Verifying(self.launch.clone());
        let mut slot = self.slot.lock().map_err(|_| Error::Stopped)?;
        slot.root = Some(root.clone());
        slot.verification = std::thread::Builder::new()
            .name("browser-verify".into())
            .spawn(move || {
                let _guard = guard;
                br::BrowserDriver::discover(crate::upgrade::data_root(&root), &root)
            })
            .ok();
        Ok(())
    }
    fn publish(
        &self,
        owner: &Owner,
        state: State,
        latest_frame: Option<BrowserFrameSummary>,
        casting: bool,
        cleanup: Option<Cleanup>,
        reason: Option<&str>,
    ) -> Result<()> {
        let session_id = owner.session.clone().ok_or(Error::Invalid)?;
        let mut v = self.view.lock().map_err(|_| Error::Stopped)?;
        let seq = v.get(&session_id).map_or(1, |(n, _, _)| n.get()) + 1;
        let previous = v
            .get(&session_id)
            .map_or(0, |(_, _, e)| e.updated_at_ms.get());
        let updated_at_ms = safe(now()?.get().max(previous.saturating_add(1)))?;
        v.insert(
            session_id.clone(),
            (
                safe(seq)?,
                owner.clone(),
                BrowserStatusEvent {
                    screencast_active: Some(casting),
                    session_id,
                    state,
                    latest_frame,
                    cleanup,
                    reason: reason.map(str::to_owned),
                    updated_at_ms,
                },
            ),
        );
        Ok(())
    }
    fn command_slot(&self) -> Result<SlotGuard<'_>> {
        self.wait_slot(Duration::from_millis(300))
    }
    fn ready_slot(&self) -> Result<SlotGuard<'_>> {
        self.wait_slot(Duration::from_millis(1000))
    }
    fn wait_slot(&self, timeout: Duration) -> Result<SlotGuard<'_>> {
        let end = Instant::now() + timeout;
        let mut wait = self.slot.queue.lock().map_err(|_| Error::Stopped)?;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Error::Stale);
            }
            match self.slot.inner.try_lock() {
                Ok(slot) => {
                    return Ok(SlotGuard {
                        guard: slot,
                        _wake: WakeSlot(&self.slot),
                    });
                }
                Err(std::sync::TryLockError::Poisoned(_)) => return Err(Error::Stopped),
                Err(std::sync::TryLockError::WouldBlock) => {
                    wait = self
                        .slot
                        .available
                        .wait_timeout(wait, left)
                        .map_err(|_| Error::Stopped)?
                        .0;
                }
            }
        }
    }
    fn publish_cleanup(&self, owner: &Owner, cleanup: Cleanup) -> Result<()> {
        let state = if cleanup == Cleanup::Confirmed {
            State::Closed
        } else {
            State::QuarantinedCleanupUnconfirmed
        };
        self.publish(owner, state, None, false, Some(cleanup), None)
    }
    fn close(&self, slot: &mut Slot) -> Result<Cleanup> {
        let owner = slot.active.as_ref().ok_or(Error::Stale)?.owner.clone();
        // Even if publication fails, a live engine is still ours to drain.
        let closing = self.publish(&owner, State::Closing, None, false, None, None);
        let cleanup = slot.drain();
        self.publish_cleanup(&owner, cleanup)?;
        closing.map(|_| cleanup)
    }
    // Only the opener knows that driver.open has actually returned. An
    // early wait_for_cleanup could observe Idle before the worker claims it.
    fn cancel_opening(
        &self,
        mut state: std::sync::MutexGuard<'_, LaunchState>,
        deadline: Instant,
    ) -> Result<Cleanup> {
        let opening = state.opening.as_mut().ok_or(Error::Stale)?;
        if !opening.closing {
            opening.closing = true;
            // Registration and publication share the commit lock. Even a
            // waiter that times out leaves cancellation latched.
            let _ = self.publish(&opening.owner, State::Closing, None, false, None, None);
        }
        let completion = opening.completion.clone();
        opening.signal();
        self.launch.changed.notify_all();
        drop(state);
        completion.wait(deadline)
    }
    fn retire_opening(&self, generation: Uuid, mut slot: Slot) -> Result<Cleanup> {
        let cleanup = slot.drain();
        let mut state = self.launch.state.lock().map_err(|_| Error::Stopped)?;
        state.current(generation)?;
        *self.slot.lock().map_err(|_| Error::Stopped)? = slot;
        let opening = state.opening.take().ok_or(Error::Stopped)?;
        self.publish_cleanup(&opening.owner, cleanup)?;
        opening.completion.finish(cleanup)?;
        Ok(cleanup)
    }
    fn finish_delivery(&self, generation: Uuid) -> Result<()> {
        let mut state = self.launch.state.lock().map_err(|_| Error::Stopped)?;
        state.current(generation)?;
        let mut delivery = state
            .opening
            .as_mut()
            .and_then(|o| o.delivery.take())
            .ok_or(Error::Stale)?;
        drop(state);
        delivery.finish()
    }
    pub(in crate::transport) fn stop_opening(&self) {
        if let Ok(mut state) = self.launch.state.lock() {
            state.stopping = true;
            if let Some(opening) = state.opening.as_mut() {
                opening.signal();
            }
            self.launch.changed.notify_all();
        }
    }
    pub(super) fn revoke_dev_session(&self, session_id: &SessionId) {
        let removed = self
            .dev_sessions
            .lock()
            .ok()
            .and_then(|mut map| map.remove(session_id));
        if let Some(entry) = removed {
            self.retire_dev(entry);
        }
    }
    fn retire_dev(&self, mut entry: Active) -> Cleanup {
        let _ = self.publish(&entry.owner, State::Closing, None, false, None, None);
        let cleanup = if entry.engine.close().is_ok() {
            Cleanup::Confirmed
        } else {
            Cleanup::Unknown
        };
        let _ = self.publish_cleanup(&entry.owner, cleanup);
        cleanup
    }
    pub(super) fn revoke_dev_workspace(&self, id: &WorkspaceScopeId, generation: &str) {
        let to_close: Vec<Active> = self
            .dev_sessions
            .lock()
            .ok()
            .map(|mut map| {
                let keys: Vec<SessionId> = map
                    .iter()
                    .filter(|(_, v)| {
                        v.owner.scope.as_ref() == Some(id)
                            && v.owner.generation.as_deref() == Some(generation)
                    })
                    .map(|(k, _)| k.clone())
                    .collect();
                keys.into_iter().filter_map(|k| map.remove(&k)).collect()
            })
            .unwrap_or_default();
        for entry in to_close {
            self.retire_dev(entry);
        }
    }
    pub(super) fn revoke_all_dev_sessions(&self) {
        let to_close: Vec<Active> = self
            .dev_sessions
            .lock()
            .ok()
            .map(|mut map| map.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for entry in to_close {
            self.retire_dev(entry);
        }
    }
    pub(super) fn revoke(&self, id: &WorkspaceScopeId, generation: &str) -> Result<()> {
        self.revoke_dev_workspace(id, generation);
        let deadline = Instant::now() + CLOSE_BUDGET;
        let state = self.launch.state.lock().map_err(|_| Error::Stopped)?;
        if let Some(o) = &state.opening {
            if o.owner.scope.as_ref() == Some(id)
                && o.owner.generation.as_deref() == Some(generation)
                && self.cancel_opening(state, deadline)? != Cleanup::Confirmed
            {
                return Err(Error::OutcomeUnknown);
            }
            return Ok(());
        }
        let mut slot = self.slot.lock().map_err(|_| Error::Stopped)?;
        drop(state);
        if slot.active.as_ref().is_some_and(|a| {
            a.owner.scope.as_ref() == Some(id) && a.owner.generation.as_deref() == Some(generation)
        }) && self.close(&mut slot)? != Cleanup::Confirmed
        {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        self.revoke_all_dev_sessions();
        if let Ok(mut slot) = self.slot.lock()
            && slot.active.is_some()
        {
            let _ = self.close(&mut slot);
        }
    }
}
impl Kernel {
    fn browser_owner(&self, s: &Session, id: &SessionId) -> Result<Owner> {
        let key = Uuid::try_parse(id.as_str()).map_err(|_| Error::Invalid)?;
        self.authorize(s, key, Op::Cdp)?;
        let id = id.clone();
        let app = self.gate.application(s)?;
        self.store.db.call(move |db| {
            let session = SessionSummary::get(db, &id)?;
            require(!session.archived)?;
            workspace::check(db, &session)?;
            let scope = session.workspace.scope_id().cloned();
            let generation = scope
                .as_ref()
                .map(|scope| workspace::generation(db, scope))
                .transpose()?;
            Ok(Owner {
                app,
                session: Some(id),
                scope,
                generation,
            })
        })
    }
    pub(super) fn visual_delivery(
        &self,
        s: &Session,
        id: &SessionId,
    ) -> Result<Option<VisualDelivery>> {
        self.resources
            .browser
            .pending_visual(id, || self.browser_owner(s, id))
    }
}

impl Browser {
    fn pending_visual(
        &self,
        id: &SessionId,
        owner_now: impl Fn() -> Result<Owner>,
    ) -> Result<Option<VisualDelivery>> {
        let slot = self.slot.lock()?;
        let sessions = self.dev_sessions.lock().map_err(|_| Error::Stopped)?;
        let Some(active) = sessions
            .get(id)
            .or(slot.active.as_ref().filter(|a| &a.id == id))
        else {
            return Ok(None);
        };
        let Some(delivery) = &active.visual.pending else {
            return Ok(None);
        };
        require(&active.id == id && active.owner == owner_now()?)?;
        let mut pending = delivery.try_lock().map_err(|_| Error::Stale)?;
        let Some((shot, _)) = pending.as_ref() else {
            return Ok(None);
        };
        active.engine.check_ready(&core(id)?).map_err(map)?;
        if let Err(error) = active.engine.validate_frame_epoch(shot.id) {
            if error == B::StaleFrame {
                *pending = None;
            }
            return Err(map(error));
        }
        let (owner, ticket) = (active.owner.clone(), delivery.clone());
        drop(pending);
        drop(sessions);
        drop(slot);
        require(owner == owner_now()?)?;
        Ok(Some(ticket))
    }
}

impl Kernel {
    pub(super) fn browser_status(
        &self,
        s: &Session,
        id: &SessionId,
    ) -> Result<(SafeU64, BrowserStatusEvent)> {
        let owner = self.browser_owner(s, id)?;
        // Pump callbacks only wake listeners. Drain under the same owner and write
        // lease as commands, so queued damage cannot revive a closed generation.
        let browser = &self.resources.browser;
        {
            let _reads = browser.readers.lock().map_err(|_| Error::Stopped)?;
            if let Ok(mut slot) = browser.slot.try_lock()
                && let Ok(mut sessions) = browser.dev_sessions.try_lock()
                && let Some(a) = sessions
                    .get_mut(id)
                    .or(slot.active.as_mut())
                    .filter(|a| a.owner == owner)
                && let Ok(Some(shot)) = a.engine.take_latest_screencast()
            {
                match a.visual.install(&self.store, id.clone(), shot) {
                    Ok(frame) => browser.publish(
                        &owner,
                        State::Ready,
                        Some(frame),
                        a.engine.is_screencast_active(),
                        None,
                        None,
                    )?,
                    Err(_) => {
                        a.visual.clear_frames();
                        browser.publish(
                            &owner,
                            State::Ready,
                            None,
                            a.engine.is_screencast_active(),
                            None,
                            Some("capture_failed"),
                        )?;
                    }
                }
            }
        }
        let view = self
            .resources
            .browser
            .view
            .lock()
            .map_err(|_| Error::Stopped)?;
        if let Some((seq, target, event)) = view.get(id)
            && target == &owner
        {
            return Ok((*seq, event.clone()));
        }
        Ok((
            safe(1)?,
            BrowserStatusEvent {
                screencast_active: Some(false),
                session_id: id.clone(),
                state: State::Closed,
                latest_frame: None,
                cleanup: None,
                reason: None,
                updated_at_ms: self.epoch,
            },
        ))
    }
}
impl Store {
    fn claim_browser_request(
        &self,
        epoch: SafeU64,
        id: &SessionId,
        request: &RequestId,
        state: &'static str,
    ) -> Result<String> {
        let key = hex_core::sha256(json(&(id, request))?.as_bytes()).to_hex();
        let hash = key.clone();
        let epoch = epoch.get() as i64;
        self.db.write(move |db| {
            require(
                db.execute(
                    "INSERT OR IGNORE INTO browser_dispatch VALUES(?,?,?)",
                    rusqlite::params![hash, epoch, state],
                )? == 1,
            )
        })?;
        Ok(key)
    }
    fn record_browser_write<T>(&self, key: String, result: &Result<T>) -> Result<()> {
        let state = match result {
            Ok(_) => "dispatched",
            Err(Error::OutcomeUnknown) => "unknown",
            Err(_) => "rejected",
        };
        self.db
            .write(move |db| {
                require(
                    db.execute(
                        "UPDATE browser_dispatch SET state=? WHERE key=? AND state='dispatching'",
                        [state, &key],
                    )? == 1,
                )
            })
            .map_err(|_| Error::OutcomeUnknown)
    }
    fn prepare_browser_open(
        &self,
        epoch: SafeU64,
        id: &SessionId,
        request: &RequestId,
        requested: BrowserViewport,
        arm: impl FnOnce() -> Result<Delivery>,
    ) -> Result<(Option<String>, Delivery)> {
        // Fence exact replays even when cancellation wins before verify
        // or no resize is required. Invalid viewports spend no reservation.
        let resize = if requested == BrowserViewport::default() {
            self.claim_browser_request(epoch, id, request, "open_requested")?;
            None
        } else {
            Some(self.claim_browser_request(epoch, id, request, "dispatching")?)
        };
        match arm() {
            Ok(delivery) => Ok((resize, delivery)),
            Err(error) => {
                self.reject_unsent_resize(resize);
                Err(error)
            }
        }
    }
    // Only a reservation not yet claimed for set_viewport can be rejected
    // here. Keep the original error and the replay fence even if UPDATE fails.
    fn reject_unsent_resize(&self, resize: Option<String>) {
        if let Some(key) = resize {
            let _ = self.record_browser_write::<()>(key, &Err(Error::Invalid));
        }
    }
}
impl Kernel {
    fn open_browser(
        &self,
        s: &Session,
        id: SessionId,
        owner: Owner,
        request: &RequestId,
        requested: BrowserViewport,
    ) -> Result<A> {
        let browser = &self.resources.browser;
        let launch = &browser.launch;
        let generation = Uuid::now_v7();
        let cancel = br::OpenCancel::default();
        let mut state = launch.state.lock().map_err(|_| Error::Stopped)?;
        require(!state.stopping && state.opening.is_none())?;
        let mut shared = browser.command_slot()?;
        check_viewport(requested)?;
        require(self.browser_owner(s, &id)? == owner)?;
        shared.reconcile_quarantine()?;
        let mut sessions = browser.dev_sessions.lock().map_err(|_| Error::Stopped)?;
        require(self.browser_owner(s, &id)? == owner)?;
        let conflict = || {
            Error::Public(
                ErrorCode::Conflict,
                "Built-in browser is currently in use by another session.",
            )
        };
        if let Some(active) = sessions.get(&id).or(shared.active.as_ref())
            && active.id == id
            && active.owner == owner
            && active.engine.check_ready(&core(&id)?).is_ok()
        {
            self.store
                .claim_browser_request(self.epoch, &id, request, "open_requested")?;
            browser.publish(
                &owner,
                State::Ready,
                active.summary(),
                active.engine.is_screencast_active(),
                None,
                None,
            )?;
            self.changes.notify();
            return Ok(A::BrowserSessionOpened {
                session_id: id,
                state: State::Ready,
                viewport: active.viewport,
            });
        }
        if sessions.values().any(|a| {
            a.owner.app != owner.app
                || (a.human_origin.is_none() && (a.id != id || a.owner != owner))
        }) || shared
            .active
            .as_ref()
            .is_some_and(|a| a.owner.app != owner.app)
        {
            return Err(conflict());
        }
        let (mut resize, delivery) =
            self.store
                .prepare_browser_open(self.epoch, &id, request, requested, || {
                    require(self.browser_owner(s, &id)? == owner)?;
                    for (_, entry) in sessions.drain() {
                        if browser.retire_dev(entry) != Cleanup::Confirmed {
                            shared.quarantined = true;
                            return Err(Error::OutcomeUnknown);
                        }
                    }
                    if shared.active.is_some() && browser.close(&mut shared)? != Cleanup::Confirmed
                    {
                        return Err(Error::OutcomeUnknown);
                    }
                    let token = cancel.clone();
                    let delivery = Delivery::arm(move || token.cancel())?;
                    browser.publish(&owner, State::Opening, None, false, None, None)?;
                    Ok(delivery)
                })?;
        drop(sessions);
        state.opening = Some(Opening {
            generation,
            owner: owner.clone(),
            delivery: Some(delivery),
            closing: false,
            completion: Arc::default(),
        });
        // This generation alone owns the driver through commit or checked
        // drain. No other open can take its place, even if Close times out.
        let mut slot = std::mem::take(&mut *shared);
        drop(shared);
        self.changes.notify();
        let state = launch
            .changed
            .wait_while(state, |st| st.verifying && st.check(generation).is_ok())
            .map_err(|_| Error::Stopped)?;
        let ready = state.check(generation);
        drop(state);
        let opened = (|| {
            ready?;
            let driver = slot.driver(&self.host.dev_browser_control_ports)?;
            require(self.browser_owner(s, &id)? == owner)?;
            // Verification and authorization can race a Close. Claim the
            // launch only after both, even if token delivery is blocked.
            launch
                .state
                .lock()
                .map_err(|_| Error::Stopped)?
                .check(generation)?;
            let engine = driver
                .open(core(&id)?, hex_core::SecretRedactor::new(), &cancel)
                .map_err(map)?;
            // Take ownership before any fallible setup, including a late
            // cancellation after the engine has already consumed its token.
            slot.active = Some(Active {
                owner: owner.clone(),
                id: id.clone(),
                engine,
                viewport: requested,
                visual: Default::default(),
                human_origin: None,
            });
            launch
                .state
                .lock()
                .map_err(|_| Error::Stopped)?
                .check(generation)?;
            let engine = &mut slot.active.as_mut().ok_or(Error::Stopped)?.engine;
            engine.check_ready(&core(&id)?).map_err(map)?;
            require(self.browser_owner(s, &id)? == owner)?;
            let claimed = launch
                .state
                .lock()
                .map_err(|_| Error::Stopped)?
                .claim_resize(generation, &mut resize)?;
            if let Some(key) = claimed {
                let result = engine.set_viewport(viewport(requested)).map_err(map);
                self.store.record_browser_write(key, &result)?;
                result?;
            }
            require(self.browser_owner(s, &id)? == owner)?;
            Ok(())
        })();
        let delivery = browser.finish_delivery(generation);
        let mut state = launch.state.lock().map_err(|_| Error::Stopped)?;
        let opening = state.current(generation)?;
        let mut shared = browser.slot.lock().map_err(|_| Error::Stopped)?;
        let result = opened
            .and(delivery)
            .and_then(|()| state.check(generation))
            .and_then(|()| browser.publish(&owner, State::Ready, None, false, None, None));
        if let Err(error) = result {
            drop(shared);
            if slot.active.is_some() && !opening.closing {
                let _ = browser.publish(&owner, State::Closing, None, false, None, None);
            }
            drop(state);
            self.store.reject_unsent_resize(resize);
            let cleanup = browser.retire_opening(generation, slot)?;
            self.changes.notify();
            return Err(if cleanup == Cleanup::Confirmed {
                error
            } else {
                Error::OutcomeUnknown
            });
        }
        *shared = slot;
        drop(shared);
        state.opening = None;
        self.changes.notify();
        Ok(A::BrowserSessionOpened {
            session_id: id,
            state: State::Ready,
            viewport: requested,
        })
    }

    pub(super) fn browser(&self, s: &Session, request: &RequestId, c: C) -> Result<A> {
        let deadline = Instant::now() + CLOSE_BUDGET;
        let id = target(&c).ok_or(Error::Invalid)?.clone();
        let browser = &self.resources.browser;
        let owner = self.browser_owner(s, &id)?;
        if let C::OpenBrowserSession { viewport, .. } = c {
            return self.open_browser(s, id, owner, request, viewport.unwrap_or_default());
        }
        if let C::SetBrowserScreencast { active, .. } = &c
            && browser.capture_matches(&owner, *active)?
        {
            require(self.browser_owner(s, &id)? == owner)?;
            return Ok(A::BrowserScreencastUpdated {
                session_id: id,
                active: *active,
            });
        }
        if matches!(c, C::CloseBrowserSession { .. }) {
            let state = browser.launch.state.lock().map_err(|_| Error::Stopped)?;
            let cleanup = if let Some(o) = &state.opening {
                if o.owner != owner {
                    return Err(Error::Denied);
                }
                // A Close is a one-shot request, not permission to close
                // the same owner's next generation. This marker proves
                // admission only, never successful cleanup.
                self.store
                    .claim_browser_request(self.epoch, &id, request, "close_requested")?;
                browser.cancel_opening(state, deadline)?
            } else {
                let mut slot = browser.ready_slot()?;
                require(self.browser_owner(s, &id)? == owner)?;
                drop(state);
                let mut sessions = browser.dev_sessions.lock().map_err(|_| Error::Stopped)?;
                let a = sessions
                    .get(&id)
                    .or(slot.active.as_ref())
                    .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))?;
                if a.owner != owner {
                    return Err(Error::Denied);
                }
                self.store
                    .claim_browser_request(self.epoch, &id, request, "close_requested")?;
                if let Some(dev) = sessions.remove(&id) {
                    browser.retire_dev(dev)
                } else {
                    browser.close(&mut slot)?
                }
            };
            self.changes.notify();
            if cleanup != Cleanup::Confirmed {
                return Err(Error::OutcomeUnknown);
            }
            return Ok(A::BrowserSessionClosed {
                session_id: id,
                state: State::Closed,
                cleanup,
            });
        }
        // Check the engine under its ownership lock. A published view can outlive
        // the renderer or a navigation, so it cannot acknowledge a no-op.
        let mut slot = if matches!(c, C::SetBrowserScreencast { .. }) {
            match browser.slot.try_lock() {
                Ok(slot) => slot,
                Err(Error::Stale) => browser.ready_slot()?,
                Err(e) => return Err(e),
            }
        } else {
            browser.ready_slot()?
        };
        let mut sessions = browser.dev_sessions.lock().map_err(|_| Error::Stopped)?;
        require(self.browser_owner(s, &id)? == owner)?;
        let a = sessions
            .get(&id)
            .or(slot.active.as_ref())
            .ok_or(Error::Public(
                ErrorCode::BrowserUnavailable,
                "Open a browser session first.",
            ))?;
        if a.owner != owner {
            return Err(Error::Denied);
        }
        if let C::NavigateBrowser {
            action: BrowserNavigationAction::SetViewport { viewport },
            ..
        } = &c
        {
            check_viewport(*viewport)?;
        }
        a.engine.check_ready(&core(&id)?).map_err(map)?;
        if let C::SetBrowserScreencast { active, .. } = &c {
            let probe = a.engine.screencast_probe(&core(&id)?).map_err(map)?;
            if *active == probe().map_err(map)? {
                require(a.id == id && self.browser_owner(s, &id)? == owner)?;
                return Ok(A::BrowserScreencastUpdated {
                    session_id: id,
                    active: *active,
                });
            }
        }
        if let C::NavigateBrowser {
            action: BrowserNavigationAction::Navigate { url },
            ..
        } = &c
            && url
                .trim_start()
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("file://"))
        {
            return Err(Error::Public(
                ErrorCode::ValidationFailed,
                "file:// URLs are blocked in the built-in browser for security; serve the page over http://127.0.0.1:<port>.",
            ));
        }
        if let C::NavigateBrowser {
            action: BrowserNavigationAction::Navigate { url },
            ..
        } = &c
            && parse_dev_origin_port(url)
                .is_some_and(|port| self.host.dev_browser_control_ports.contains(&port))
        {
            return Err(Error::Denied);
        }
        let mut transition = None;
        if let C::NavigateBrowser {
            action: BrowserNavigationAction::Navigate { url },
            ..
        } = &c
            && let Some((origin, ws)) = parse_dev_origins(url)
            && a.human_origin.as_ref() != Some(&origin)
        {
            let grant = self
                .gate
                .local_generation(s)?
                .checked_add(1)
                .ok_or(Error::Denied)?;
            let port = parse_dev_origin_port(&origin).ok_or(Error::Denied)?;
            let mut connector = self.dev_connector();
            connector.human_grants.clear();
            connector.human_grants.insert((id.clone(), port), grant);
            let proxy = br::DevProxy::start(core(&id)?, connector).map_err(map)?;
            if proxy.port() == port {
                return Err(Error::Denied);
            }
            proxy.register_origin(&origin).map_err(map)?;
            if let Some(ws) = ws {
                proxy.register_origin(&ws).map_err(map)?;
            }
            transition = Some((origin, proxy, a.viewport));
        }
        let dev = sessions.contains_key(&id);
        if let C::SetBrowserScreencast { active, .. } = c {
            let a = sessions
                .get_mut(&id)
                .or(slot.active.as_mut())
                .ok_or(Error::Stale)?;
            let changes = self.changes.clone();
            let result = if active && !a.engine.is_screencast_active() {
                a.engine.start_screencast(move || changes.notify())
            } else if !active {
                a.engine.stop_screencast()
            } else {
                Ok(())
            };
            let actual = a.engine.is_screencast_active();
            require(self.browser_owner(s, &id)? == owner)?;
            browser.publish(
                &owner,
                State::Ready,
                a.summary(),
                actual,
                None,
                result.is_err().then_some("screencast_failed"),
            )?;
            drop(sessions);
            drop(slot);
            self.changes.notify();
            result.map_err(map)?;
            require(actual == active)?;
            return Ok(A::BrowserScreencastUpdated {
                session_id: id,
                active: actual,
            });
        }
        let key = if dev
            || matches!(
                c,
                C::NavigateBrowser { .. } | C::DispatchBrowserInput { .. }
            ) {
            Some(
                self.store
                    .claim_browser_request(self.epoch, &id, request, "dispatching")?,
            )
        } else {
            None
        };
        if let Some((origin, proxy, v)) = transition {
            // Keep the exclusive slot and replay fence across renderer replacement.
            let switched = (|| {
                let mut active = if dev {
                    sessions.remove(&id)
                } else {
                    slot.active.take()
                }
                .ok_or(Error::Stale)?;
                active.engine.close().map_err(|_| Error::OutcomeUnknown)?;
                let driver = slot.driver(&self.host.dev_browser_control_ports)?;
                driver
                    .wait_for_cleanup()
                    .map_err(|_| Error::OutcomeUnknown)?;
                require(self.browser_owner(s, &id)? == owner)?;
                active.engine = driver
                    .open_dev(
                        core(&id)?,
                        proxy,
                        hex_core::SecretRedactor::new(),
                        &br::OpenCancel::default(),
                    )
                    .map_err(map)?;
                if v != BrowserViewport::default() {
                    active.engine.set_viewport(viewport(v)).map_err(map)?;
                }
                require(self.browser_owner(s, &id)? == owner)?;
                active.visual = Default::default();
                active.human_origin = Some(origin);
                sessions.insert(id.clone(), active);
                Ok(())
            })();
            if let Err(e) = switched {
                let cleanup = slot.drain();
                browser.publish_cleanup(&owner, cleanup)?;
                self.changes.notify();
                let result = Err(if cleanup == Cleanup::Confirmed {
                    e
                } else {
                    Error::OutcomeUnknown
                });
                if let Some(key) = key {
                    self.store.record_browser_write(key, &result)?;
                }
                return result;
            }
        }
        let a = sessions
            .get_mut(&id)
            .or(slot.active.as_mut())
            .ok_or(Error::Stale)?;
        let had_frame = a.visual.latest.is_some();
        let casting = a.engine.is_screencast_active();
        let input = matches!(c, C::DispatchBrowserInput { .. });
        let diagnostic = if self.logs.enabled()
            && let C::DispatchBrowserInput { action, .. } = &c
        {
            use BrowserInputAction::*;
            let (kind, id, points) = match action {
                Click { frame_id, .. } => (Tag::Click, frame_id, None),
                Drag { frame_id, points } => (Tag::Drag, frame_id, Some(points.len())),
                KeyPress { frame_id, .. } => (Tag::KeyPress, frame_id, None),
                InsertText { frame_id, .. } => (Tag::InsertText, frame_id, None),
                Scroll { frame_id, .. } => (Tag::Scroll, frame_id, None),
            };
            Some((
                kind,
                id.sequence,
                a.visual.latest.as_ref().map(|(_, f)| f.frame_id.sequence),
                points,
            ))
        } else {
            None
        };
        let freeze = matches!(
            c,
            C::PickBrowserElement { .. } | C::AnnotateBrowserElement { .. }
        );
        let capture = if matches!(c, C::CaptureBrowserFrame { .. }) {
            let probe = a.engine.screencast_probe(&core(&id)?).map_err(map)?;
            *browser.capture.lock().map_err(|_| Error::Stopped)? = Some((owner.clone(), probe));
            Some(Capturing(browser))
        } else {
            None
        };
        let result = a.apply(c, &self.store);
        drop(capture);
        let result = result.and_then(|response| {
            if freeze {
                a.freeze(&self.store)?;
            }
            Ok(response)
        });
        // Commit the write before its optional observation. A lost write
        // receipt is unknown and drains the target. A failed screenshot
        // cannot change a known navigation or authorize redispatch.
        if let Some(key) = key
            && let Err(e) = self.store.record_browser_write(key, &result)
        {
            if let Some(dev) = sessions.remove(&id) {
                browser.retire_dev(dev);
            } else {
                browser.close(&mut slot)?;
            }
            self.changes.notify();
            return Err(e);
        }
        let stale_input = input && matches!(result, Err(Error::Stale));
        let live = input || matches!(result, Ok(A::BrowserNavigated { .. }));
        let refresh = stale_input
            || matches!(
                result,
                Ok(A::BrowserNavigated { .. }
                    | A::BrowserInputDispatched { .. }
                    | A::BrowserCssEditsPreviewed { .. }
                    | A::BrowserCssEditsReverted { .. })
            );
        let authorized = || self.browser_owner(s, &id).is_ok_and(|o| o == owner);
        let mut current = authorized();
        let mut reason = None;
        if refresh && current {
            reason = self.refresh_browser(a, live);
            current = authorized();
        }
        // A stream subscriber may read before the command socket sees
        // its ack. Publish only after the receipt, release before notifying.
        if matches!(result, Err(Error::OutcomeUnknown)) || !current {
            if let Some(dev) = sessions.remove(&id) {
                browser.retire_dev(dev);
            } else {
                browser.close(&mut slot)?;
            }
        } else if casting != a.engine.is_screencast_active()
            || result.is_ok()
            || stale_input
            || (had_frame && a.visual.latest.is_none())
        {
            browser.publish(
                &owner,
                State::Ready,
                a.summary(),
                a.engine.is_screencast_active(),
                None,
                reason,
            )?;
        }
        drop(sessions);
        drop(slot);
        if let Some((action_kind, req_seq, latest_seq, points)) = diagnostic {
            self.logs.event(|| {
                Some(DebugEvent::BrowserInput {
                    action_kind,
                    req_seq,
                    latest_seq,
                    points,
                    result: match &result {
                        _ if !current => Tag::Denied,
                        Ok(_) if latest_seq != Some(req_seq) => Tag::ResolvedLive,
                        Ok(_) => Tag::Ok,
                        Err(Error::Stale | Error::Rpc(ErrorCode::Conflict)) => Tag::Conflict,
                        Err(Error::OutcomeUnknown) => Tag::OutcomeUnknown,
                        Err(Error::Denied) => Tag::Denied,
                        Err(_) => Tag::Invalid,
                    },
                })
            });
        }
        self.changes.notify();
        if !current {
            return Err(Error::Denied);
        }
        result
    }
    fn refresh_browser(&self, a: &mut Active, live: bool) -> Option<&'static str> {
        if a.capture_settled(&self.store).is_err() {
            a.visual.clear_frames();
            return Some("capture_failed");
        }
        if live {
            let changes = self.changes.clone();
            if a.engine.start_screencast(move || changes.notify()).is_err() {
                return Some("screencast_failed");
            }
        }
        None
    }

    pub(super) fn frame_summary(&self, s: &Session, id: SessionId) -> Result<R> {
        let (_, mut event) = self.browser_status(s, &id)?;
        if event.latest_frame.is_some() {
            let owner = self.browser_owner(s, &id)?;
            let browser = &self.resources.browser;
            let _reads = browser.readers.lock().map_err(|_| Error::Stopped)?;
            let mut slot = browser.slot.try_lock().map_err(|_| Error::Stale)?;
            let mut sessions = browser.dev_sessions.lock().map_err(|_| Error::Stopped)?;
            let active = sessions
                .get_mut(&id)
                .or(slot.active.as_mut())
                .filter(|a| a.owner == owner)
                .ok_or(Error::Stale)?;
            active.engine.check_ready(&core(&id)?).map_err(map)?;
            if let Some((shot, _)) = &active.visual.latest {
                let result = match shot.format {
                    br::FrameFormat::Jpeg => active.engine.validate_frame_epoch(shot.id),
                    br::FrameFormat::Png => active.engine.validate_frame(shot.id),
                };
                match result {
                    Ok(()) => {}
                    Err(B::StaleFrame) => {
                        active.visual.clear_frames();
                        browser.publish(
                            &owner,
                            State::Ready,
                            None,
                            active.engine.is_screencast_active(),
                            None,
                            None,
                        )?;
                        self.changes.notify();
                    }
                    Err(e) => return Err(map(e)),
                }
            }
            event.latest_frame = active.summary();
            require(self.browser_owner(s, &id)? == owner)?;
        }
        Ok(R::BrowserFrameSummary {
            session_id: id,
            state: event.state,
            frame: event.latest_frame,
        })
    }
    pub(super) fn frame_chunk(
        &self,
        s: &Session,
        id: SessionId,
        sequence: SafeU64,
        offset: SafeU64,
        max: SafeU64,
    ) -> Result<R> {
        let owner = self.browser_owner(s, &id)?;
        valid((1..=MAX_BROWSER_FRAME_CHUNK_BYTES).contains(&max.get()))?;
        let browser = &self.resources.browser;
        let _reads = browser.readers.lock().map_err(|_| Error::Stopped)?;
        let slot = browser.slot.try_lock().map_err(|_| Error::Stale)?;
        let sessions = browser.dev_sessions.lock().map_err(|_| Error::Stopped)?;
        let missing = || {
            Error::Public(
                ErrorCode::NotFound,
                "Frame unavailable. Check the current frame summary.",
            )
        };
        if !sessions.contains_key(&id) && slot.driver.is_none() && slot.verification.is_none() {
            return Err(Error::Rpc(ErrorCode::BrowserUnavailable));
        }
        let active = sessions
            .get(&id)
            .or(slot.active.as_ref())
            .filter(|a| a.owner == owner)
            .ok_or_else(missing)?;
        let (shot, frame) = active.visual.read(sequence).ok_or_else(missing)?;
        active.engine.check_ready(&core(&id)?).map_err(map)?;
        active
            .engine
            .validate_frame_epoch(shot.id)
            .map_err(|error| match error {
                B::StaleFrame => missing(),
                other => map(other),
            })?;
        require(self.browser_owner(s, &id)? == owner)?;
        Self::chunk(shot, frame, offset, max)
    }
    fn chunk(
        shot: &br::Snapshot,
        frame: &BrowserFrameSummary,
        offset: SafeU64,
        max: SafeU64,
    ) -> Result<R> {
        let id = frame.frame_id.session_id.clone();
        let sequence = frame.frame_id.sequence;
        valid(offset.get() <= frame.png_byte_len.get())?;
        let start = offset.get() as usize;
        let bytes = shot.host_bytes();
        let end = bytes.len().min(start + max.get() as usize);
        let done = end == bytes.len();
        let data_base64 = if start == end {
            String::new()
        } else {
            crate::assets::chunks::base64(&bytes[start..end])?
        };

        Ok(R::BrowserFrameChunk {
            session_id: id,
            sequence,
            mime_type: shot.mime_type().into(),
            total_bytes: frame.png_byte_len,
            offset,
            data_base64,
            next_offset: (!done).then(|| safe(end as u64)).transpose()?,
            done,
        })
    }
    pub(super) fn diagnostics(&self, s: &Session, id: SessionId, limit: Option<u32>) -> Result<R> {
        let owner = self.browser_owner(s, &id)?;
        let _reads = self
            .resources
            .browser
            .readers
            .lock()
            .map_err(|_| Error::Stopped)?;
        let slot = self
            .resources
            .browser
            .slot
            .try_lock()
            .map_err(|_| Error::Stale)?;
        let sessions = self
            .resources
            .browser
            .dev_sessions
            .lock()
            .map_err(|_| Error::Stopped)?;
        let a = sessions
            .get(&id)
            .or(slot.active.as_ref())
            .filter(|a| a.owner == owner)
            .ok_or(Error::Denied)?;
        a.engine.check_ready(&core(&id)?).map_err(map)?;
        let d = a.engine.diagnostics().map_err(map)?;
        require(self.browser_owner(s, &id)? == owner)?;
        let n = limit.unwrap_or(128).min(128) as usize;
        let trust = ContentTrust::UntrustedWebContent;
        let mut console = vec![];
        let mut network = vec![];
        for e in d.console.into_iter().rev().take(n) {
            console.push(BrowserConsoleEntry {
                trust,
                level: e.level,
                text: e.text,
                source: match e.source {
                    br::ConsoleSource::BrowserLog => BrowserConsoleSource::BrowserLog,
                    br::ConsoleSource::ConsoleApi => BrowserConsoleSource::ConsoleApi,
                },
                category: e.category,
                timestamp_ms: safe(e.timestamp_ms)?,
            });
        }
        for e in d.network.into_iter().rev().take(n) {
            network.push(BrowserNetworkEntry {
                trust,
                request_id: e.request_id,
                method: e.method,
                origin: e.url,
                status: e.status,
                mime: e.mime,
                elapsed_ms: e.elapsed_ms.map(safe).transpose()?,
                failed_error: e.failed_error,
            });
        }
        console.reverse();
        network.reverse();
        let mut diagnostics = BrowserDiagnosticsSnapshot {
            session_id: id,
            console,
            network,
            console_capacity: 128,
            network_capacity: 128,
        };
        while json(&diagnostics)?.len() > MAX_FRAME - 1024 {
            if diagnostics.console.len() >= diagnostics.network.len() {
                diagnostics.console.remove(0);
            } else {
                diagnostics.network.remove(0);
            }
        }
        Ok(R::BrowserDiagnostics { diagnostics })
    }

    fn dev_session_binding(&self, session_id: &SessionId) -> Result<(WorkspaceScopeId, String)> {
        let sid = session_id.clone();
        self.store.db.call(move |db| {
            let summary = SessionSummary::get(db, &sid)?;
            require(!summary.archived)?;
            workspace::check(db, &summary)?;
            let scope = summary.workspace.scope_id().cloned().ok_or(Error::Denied)?;
            let generation = workspace::generation(db, &scope)?;
            Ok((scope, generation))
        })
    }

    fn dev_connector(&self) -> DaemonDevConnector {
        DaemonDevConnector {
            proc_host: Arc::clone(crate::pty::proc_host::ManagedProcHost::global()),
            control_ports: self
                .host
                .dev_browser_control_ports
                .iter()
                .copied()
                .collect(),
            human_grants: self
                .host
                .dev_browser_human_grants
                .iter()
                .map(|(s, p, g)| ((s.clone(), *p), *g))
                .collect(),
        }
    }

    fn publish_dev(&self, entry: &mut Active, refresh: Option<bool>) -> Result<()> {
        let reason = refresh.and_then(|live| self.refresh_browser(entry, live));
        self.resources.browser.publish(
            &entry.owner,
            State::Ready,
            entry.summary(),
            entry.engine.is_screencast_active(),
            None,
            reason,
        )?;
        self.changes.notify();
        Ok(())
    }

    pub(super) fn dev_browser_open(&self, session_id: &SessionId, url: &str) -> Result<()> {
        let (scope, generation) = self.dev_session_binding(session_id)?;
        let (origin, ws_origin) = parse_dev_origins(url).ok_or(Error::Denied)?;
        let stale = {
            let mut sessions = self
                .resources
                .browser
                .dev_sessions
                .lock()
                .map_err(|_| Error::Stopped)?;
            require(
                sessions
                    .get(session_id)
                    .is_none_or(|a| a.human_origin.is_none()),
            )?;
            let mismatch = sessions.get(session_id).is_some_and(|e| {
                e.owner.scope.as_ref() != Some(&scope)
                    || e.owner.generation.as_ref() != Some(&generation)
            });
            if mismatch {
                sessions.remove(session_id)
            } else {
                if let Some(entry) = sessions.get_mut(session_id) {
                    entry.engine.register_dev_origin(&origin).map_err(map)?;
                    if let Some(ref ws) = ws_origin {
                        let _ = entry.engine.register_dev_origin(ws);
                    }
                    entry.engine.navigate_dev(url).map_err(map)?;
                    entry.visual = Default::default();
                    return self.publish_dev(entry, Some(true));
                }
                None
            }
        };
        if let Some(old) = stale {
            self.resources.browser.retire_dev(old);
            self.changes.notify();
        }
        let connector = self.dev_connector();
        let core_sid = core(session_id)?;
        let proxy = br::DevProxy::start(core_sid, connector).map_err(map)?;
        proxy.register_origin(&origin).map_err(map)?;
        if let Some(ref ws) = ws_origin {
            let _ = proxy.register_origin(ws);
        }
        let mut session = if let Some(factory) = &self.host.dev_browser_transport {
            let transport = factory(proxy.port()).map_err(map)?;
            br::BrowserSession::open_dev_with_transport(
                core_sid,
                proxy,
                transport,
                hex_core::SecretRedactor::new(),
                &br::OpenCancel::default(),
            )
            .map_err(map)?
        } else {
            let driver = {
                let mut slot = self
                    .resources
                    .browser
                    .slot
                    .lock()
                    .map_err(|_| Error::Stopped)?;
                slot.reconcile_quarantine()?;
                let app = self
                    .gate
                    .application(self.resources.principal.get().ok_or(Error::Denied)?)?;
                if self
                    .resources
                    .browser
                    .dev_sessions
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .values()
                    .any(|a| a.id != *session_id && a.human_origin.is_none())
                {
                    return Err(Error::Public(
                        ErrorCode::Conflict,
                        "Built-in browser is currently in use by another session.",
                    ));
                }
                if slot.active.as_ref().is_some_and(|a| a.owner.app != app) {
                    return Err(Error::Denied);
                }
                if slot.active.is_some()
                    && self.resources.browser.close(&mut slot)? != Cleanup::Confirmed
                {
                    return Err(Error::OutcomeUnknown);
                }
                slot.driver(&self.host.dev_browser_control_ports)?
            };
            driver
                .open_dev(
                    core_sid,
                    proxy,
                    hex_core::SecretRedactor::new(),
                    &br::OpenCancel::default(),
                )
                .map_err(map)?
        };
        session.navigate_dev(url).map_err(map)?;
        let mut sessions = self
            .resources
            .browser
            .dev_sessions
            .lock()
            .map_err(|_| Error::Stopped)?;
        require(
            !sessions.contains_key(session_id)
                && self.dev_session_binding(session_id)? == (scope.clone(), generation.clone()),
        )?;
        let entry = sessions.entry(session_id.clone()).or_insert(Active {
            visual: Default::default(),
            owner: Owner {
                app: self
                    .gate
                    .application(self.resources.principal.get().ok_or(Error::Denied)?)?,
                session: Some(session_id.clone()),
                scope: Some(scope),
                generation: Some(generation),
            },
            id: session_id.clone(),
            viewport: BrowserViewport::default(),
            engine: session,
            human_origin: None,
        });
        self.publish_dev(entry, Some(true))
    }

    // A local gesture must never authorize an ADE tool to drive the same tab.
    fn tool_sessions(
        &self,
        session_id: &SessionId,
    ) -> Result<std::sync::MutexGuard<'_, std::collections::HashMap<SessionId, Active>>> {
        let (scope, generation) = self.dev_session_binding(session_id)?;
        let mut sessions = self
            .resources
            .browser
            .dev_sessions
            .lock()
            .map_err(|_| Error::Stopped)?;
        require(
            sessions
                .get(session_id)
                .is_none_or(|a| a.human_origin.is_none()),
        )?;
        if sessions.get(session_id).is_some_and(|e| {
            e.owner.scope.as_ref() != Some(&scope)
                || e.owner.generation.as_ref() != Some(&generation)
        }) {
            if let Some(old) = sessions.remove(session_id) {
                self.resources.browser.retire_dev(old);
                self.changes.notify();
            }
            return Err(Error::Denied);
        }
        Ok(sessions)
    }

    pub(super) fn dev_browser_navigate(
        &self,
        session_id: &SessionId,
        action: &str,
        url: Option<&str>,
    ) -> Result<()> {
        let mut sessions = self.tool_sessions(session_id)?;
        let entry = sessions
            .get_mut(session_id)
            .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))?;
        match action {
            "goto" => {
                let target = url.ok_or(Error::Invalid)?;
                let (origin, ws_origin) = parse_dev_origins(target).ok_or(Error::Denied)?;
                entry.engine.register_dev_origin(&origin).map_err(map)?;
                if let Some(ref ws) = ws_origin {
                    let _ = entry.engine.register_dev_origin(ws);
                }
                entry.engine.navigate_dev(target).map_err(map)
            }
            "back" => entry.engine.go_back().map_err(map),
            "forward" => entry.engine.go_forward().map_err(map),
            "reload" => entry.engine.reload().map_err(map),
            _ => Err(Error::Invalid),
        }?;
        entry.visual = Default::default();
        self.publish_dev(entry, Some(true))
    }

    pub(super) fn dev_browser_snapshot(
        &self,
        session_id: &SessionId,
    ) -> Result<turns::live::tools::browser_tools::BrowserSnapshotSummary> {
        let mut sessions = self.tool_sessions(session_id)?;
        let entry = sessions
            .get_mut(session_id)
            .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))?;
        let snap = entry.engine.dom_snapshot().map_err(map)?;
        let dom_summary = snap.to_json_string().map_err(map)?;
        let element_refs = snap.nodes.iter().map(|n| n.ref_id.clone()).collect();
        self.publish_dev(entry, None)?;
        Ok(turns::live::tools::browser_tools::BrowserSnapshotSummary {
            url: snap.url,
            title: snap.title,
            dom_summary,
            element_refs,
        })
    }

    pub(super) fn dev_browser_interact(
        &self,
        session_id: &SessionId,
        action: &str,
        element_ref: Option<&str>,
        text: Option<&str>,
    ) -> Result<turns::live::tools::browser_tools::BrowserInteractResult> {
        let mut sessions = self.tool_sessions(session_id)?;
        let entry = sessions
            .get_mut(session_id)
            .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))?;
        let draft_annotation = match action {
            "click" => {
                let r = element_ref.ok_or(Error::Invalid)?;
                entry.engine.click_ref(r).map_err(map)?;
                None
            }
            "type" => {
                let r = element_ref.ok_or(Error::Invalid)?;
                let t = text.ok_or(Error::Invalid)?;
                entry.engine.type_ref(r, t).map_err(map)?;
                None
            }
            "scroll" => {
                let (dx, dy) = parse_scroll_delta(text)?;
                entry.engine.scroll_by(dx, dy).map_err(map)?;
                None
            }
            "annotate_draft" => {
                if let Some(r) = element_ref {
                    entry.engine.validate_ref(r).map_err(map)?;
                }
                Some(text.unwrap_or_default().to_owned())
            }
            _ => return Err(Error::Invalid),
        };
        self.publish_dev(entry, Some(action != "annotate_draft"))?;
        Ok(turns::live::tools::browser_tools::BrowserInteractResult {
            action: action.to_owned(),
            element_ref: element_ref.map(str::to_owned),
            draft_annotation,
        })
    }

    pub(super) fn dev_browser_diagnostics(
        &self,
        session_id: &SessionId,
    ) -> Result<Option<serde_json::Value>> {
        let mut sessions = self.tool_sessions(session_id)?;
        let Some(entry) = sessions.get_mut(session_id) else {
            return Ok(None);
        };
        entry.engine.check_ready(&core(session_id)?).map_err(map)?;
        let d = entry.engine.diagnostics().map_err(map)?;
        let trust = ContentTrust::UntrustedWebContent;
        let console = d
            .console
            .into_iter()
            .map(|e| -> Result<BrowserConsoleEntry> {
                Ok(BrowserConsoleEntry {
                    trust,
                    level: e.level,
                    text: e.text,
                    source: match e.source {
                        br::ConsoleSource::BrowserLog => BrowserConsoleSource::BrowserLog,
                        br::ConsoleSource::ConsoleApi => BrowserConsoleSource::ConsoleApi,
                    },
                    category: e.category,
                    timestamp_ms: safe(e.timestamp_ms)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let network = d
            .network
            .into_iter()
            .map(|e| -> Result<BrowserNetworkEntry> {
                Ok(BrowserNetworkEntry {
                    trust,
                    request_id: e.request_id,
                    method: e.method,
                    origin: e.url,
                    status: e.status,
                    mime: e.mime,
                    elapsed_ms: e.elapsed_ms.map(safe).transpose()?,
                    failed_error: e.failed_error,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let diagnostics = BrowserDiagnosticsSnapshot {
            session_id: session_id.clone(),
            console,
            network,
            console_capacity: 128,
            network_capacity: 128,
        };
        self.publish_dev(entry, None)?;
        Ok(Some(
            serde_json::to_value(diagnostics).map_err(|_| Error::Invalid)?,
        ))
    }
}
pub(super) fn summary(
    store: &Store,
    session_id: SessionId,
    shot: &br::Snapshot,
    sequences: &mut std::ops::Range<u64>,
) -> Result<BrowserFrameSummary> {
    // Reserve disjoint live sequence ranges so a FULL WAL sync per JPEG cannot
    // stall a chunk read. Unused IDs are burned on document change or restart.
    if sequences.is_empty() {
        let count = if shot.format == br::FrameFormat::Jpeg {
            256_i64
        } else {
            1
        };
        let end = store
            .db
            .write(move |db| {
                let n: i64 = db.query_row(
                    "INSERT INTO wire_records VALUES('BrowserFrameCounter','singleton',?1)
                 ON CONFLICT(kind,id) DO UPDATE SET body=body+?1
                 RETURNING CAST(body AS INTEGER)",
                    [count],
                    |r| r.get(0),
                )?;
                valid(n >= count)?;
                safe(n as u64)
            })?
            .get();
        *sequences = (end + 1 - count as u64)..(end + 1);
    }
    let key = shot.id;
    let frame_id = FrameId {
        session_id,
        target_generation: safe(key.target_generation())?,
        document_epoch: safe(key.document_epoch())?,
        sequence: safe(sequences.next().ok_or(Error::Invalid)?)?,
    };
    let viewport_box = ViewportBbox {
        x: shot.scroll_offset.0,
        y: shot.scroll_offset.1,
        width: f64::from(shot.viewport.width),
        height: f64::from(shot.viewport.height),
    };
    let frame = BrowserFrameSummary {
        frame_id,
        viewport: BrowserViewport {
            width: shot.viewport.width,
            height: shot.viewport.height,
            dpr_milli: shot.viewport.dpr_milli,
        },
        viewport_box,
        origin: shot.origin.clone(),
        png_byte_len: safe(shot.host_bytes().len() as u64)?,
        captured_at_ms: now()?,
    };
    Ok(frame)
}
impl Active {
    fn freeze(&mut self, store: &Store) -> Result<()> {
        self.engine.stop_screencast().map_err(map)?;
        let (shot, _) = self.visual.latest.as_ref().ok_or(Error::Stale)?;
        if shot.format == br::FrameFormat::Jpeg || shot.viewport != shot.viewport.frozen() {
            let frozen = self
                .engine
                .freeze_frame(shot.id)
                .map_err(|e| self.observed(e))?;
            self.visual.install(store, self.id.clone(), frozen)?;
        }
        Ok(())
    }

    fn capture_settled(&mut self, store: &Store) -> Result<()> {
        self.engine.stop_screencast().map_err(map)?;
        let mut retries = 3;
        loop {
            // A CDP input acknowledgement can precede the next compositor paint.
            std::thread::sleep(Duration::from_millis(40));
            // Publish an annotation-ready PNG so the first pick keeps its frame ID.
            match self.engine.capture_frozen() {
                Err(B::StaleFrame) if retries > 0 => retries -= 1,
                result => {
                    self.visual
                        .install(store, self.id.clone(), result.map_err(map)?)?;
                    return Ok(());
                }
            }
        }
    }

    fn apply(&mut self, c: C, store: &Store) -> Result<A> {
        let session_id = self.id.clone();
        match c {
            C::NavigateBrowser { action, .. } => {
                self.engine.stop_screencast().map_err(map)?;
                use BrowserNavigationAction::*;
                match action {
                    Navigate { url } => self.engine.navigate(&url),
                    Reload => self.engine.reload(),
                    Back => self.engine.back(),
                    Forward => self.engine.forward(),
                    SetViewport { viewport: v } => {
                        self.engine.set_viewport(viewport(v)).map_err(map)?;
                        self.viewport = v;
                        Ok(())
                    }
                }
                .map_err(|error| self.observed(error))?;
                self.visual = Default::default();
                Ok(A::BrowserNavigated {
                    session_id,
                    viewport: self.viewport,
                    outcome_unknown: false,
                })
            }
            C::CaptureBrowserFrame { .. }
            | C::PickBrowserElement { .. }
            | C::PreviewBrowserCssEdits { .. }
            | C::RevertBrowserCssEdits { .. }
            | C::SubmitVisualAnnotationBundle { .. } => {
                self.visual.command(&mut self.engine, store, c)
            }
            C::AnnotateBrowserElement {
                frame_id,
                point: p,
                user_note,
                ..
            } => {
                if !user_note.is_empty() {
                    clean(&user_note)?;
                }
                let a = self
                    .engine
                    .annotate(self.frame(&frame_id)?, point(p), &user_note)
                    .map_err(|error| self.observed(error))?;
                let v = a.core;
                let b = v.bbox;
                let bbox = ViewportBbox {
                    x: b.x_milli_px as f64 / 1000.,
                    y: b.y_milli_px as f64 / 1000.,
                    width: b.width_milli_px as f64 / 1000.,
                    height: b.height_milli_px as f64 / 1000.,
                };
                let annotation = ElementAnnotation::untrusted(
                    v.url,
                    v.css_selector,
                    v.fallback_locator,
                    v.dom_snippet,
                    bbox,
                    f64::from(v.viewport_dpr_milli) / 1000.,
                    None,
                    v.user_note,
                    frame_id.document_epoch,
                    frame_id.sequence,
                );
                let draft = Box::new(BrowserAnnotationDraft {
                    trust: ContentTrust::UntrustedWebContent,
                    annotation,
                    frame_id,
                    timestamp_ms: safe(a.timestamp_ms)?,
                    page_x: a.page_x.try_into().map_err(|_| Error::Invalid)?,
                    page_y: a.page_y.try_into().map_err(|_| Error::Invalid)?,
                    tag: a.tag,
                    attributes: a
                        .attributes
                        .into_iter()
                        .map(|(name, value)| BrowserAttributePair { name, value })
                        .collect(),
                    role: a.role,
                    name: a.name,
                    requires_human_confirmation: true,
                });
                Ok(A::BrowserElementAnnotated { draft })
            }
            C::DispatchBrowserInput { action, .. } => {
                use BrowserInputAction::*;
                let id = match &action {
                    Click { frame_id, .. }
                    | Drag { frame_id, .. }
                    | KeyPress { frame_id, .. }
                    | InsertText { frame_id, .. }
                    | Scroll { frame_id, .. } => frame_id.clone(),
                };
                let key = self.frame_for_input(&id)?;
                match action {
                    Click { point: p, .. } => self.engine.click(key, point(p)),
                    Drag { points, .. } => {
                        require((2..=MAX_BROWSER_DRAG_POINTS).contains(&points.len()))?;
                        self.engine
                            .drag(key, &points.into_iter().map(point).collect::<Vec<_>>())
                    }
                    Scroll {
                        point: p,
                        delta_x,
                        delta_y,
                        ..
                    } => self.engine.scroll(key, point(p), delta_x, delta_y),
                    KeyPress { key: nav, .. } => {
                        use BrowserNavKey::*;
                        let nav = match nav {
                            ArrowDown => br::NavKey::ArrowDown,
                            ArrowUp => br::NavKey::ArrowUp,
                            ArrowLeft => br::NavKey::ArrowLeft,
                            ArrowRight => br::NavKey::ArrowRight,
                            Enter => br::NavKey::Enter,
                            Escape => br::NavKey::Escape,
                            Tab => br::NavKey::Tab,
                            Space => br::NavKey::Space,
                            Backspace => br::NavKey::Backspace,
                        };
                        self.engine.key_press(key, nav)
                    }
                    InsertText { text, .. } => {
                        self.engine.insert_text(key, br::TextInput::new(text))
                    }
                }
                .map_err(|error| self.observed(error))?;
                Ok(A::BrowserInputDispatched {
                    session_id,
                    frame_id: id,
                    dispatched: true,
                    outcome_unknown: false,
                })
            }
            _ => Err(Error::Invalid),
        }
    }
}

pub(super) fn incremental(
    store: &Store,
    sid: &SessionId,
    scope: &WorkspaceScopeId,
    seq: u64,
) -> Result<Option<(u64, br::Diagnostics)>> {
    let Some(dev) = store.p2.dev.get() else {
        return Ok(None);
    };
    let sessions = dev.lock().map_err(|_| Error::Stopped)?;
    let Some(entry) = sessions
        .get(sid)
        .filter(|v| v.owner.scope.as_ref() == Some(scope))
    else {
        return Ok(None);
    };
    entry.engine.export_since(seq).map(Some).map_err(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn failed_delivery_arm_rejects_only_the_unsent_viewport() -> Result<()> {
        let home = tempfile::tempdir()?;
        let store = Store::open(home.path())?;
        let id = SessionId::from(Uuid::now_v7().to_string());
        let view = BrowserViewport {
            width: 1280,
            height: 750,
            dpr_milli: 2000,
        };
        let epoch = safe(1)?;
        let request = RequestId::from("arm-failed");
        // Simulate thread creation failure without exhausting host resources.
        let failed = store.prepare_browser_open(epoch, &id, &request, view, || {
            Err(std::io::Error::from(std::io::ErrorKind::WouldBlock).into())
        });
        assert!(matches!(failed, Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock));
        let state: String = store.db.call(|db| {
            Ok(db.query_row("SELECT state FROM browser_dispatch", [], |row| row.get(0))?)
        })?;
        assert_eq!(state, "rejected");
        let arm = || Delivery::arm(|| {});
        assert!(matches!(
            store.prepare_browser_open(epoch, &id, &request, view, arm),
            Err(Error::Stale)
        ));
        let (next, mut delivery) =
            store.prepare_browser_open(epoch, &id, &"fresh".into(), view, arm)?;
        assert!(next.is_some());
        delivery.finish()?;
        store.reject_unsent_resize(next);
        Ok(())
    }

    #[test]
    fn blocked_delivery_is_inside_both_close_deadlines() -> Result<()> {
        let browser = Arc::new(Browser::default());
        let generation = Uuid::now_v7();
        let owner = Owner {
            app: Uuid::now_v7(),
            session: Some(Uuid::now_v7().to_string().into()),
            scope: None,
            generation: None,
        };
        let (entered, entry) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let delivery = Delivery::arm(move || {
            let _ = entered.send(());
            let _ = held.recv();
        })?;
        let completion = Arc::<Completion>::default();
        let opening = Opening {
            owner: owner.clone(),
            generation,
            delivery: Some(delivery),
            closing: false,
            completion: completion.clone(),
        };
        browser
            .launch
            .state
            .lock()
            .map_err(|_| Error::Stopped)?
            .opening = Some(opening);
        let (answer, results) = mpsc::channel();
        let close = || {
            let b = browser.clone();
            let reply = answer.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                let outcome = b
                    .launch
                    .state
                    .lock()
                    .map_err(|_| Error::Stopped)
                    .and_then(|state| b.cancel_opening(state, started + CLOSE_BUDGET));
                let _ = reply.send((outcome, started.elapsed()));
            })
        };
        let first = close();
        entry
            .recv_timeout(Duration::from_secs(1))
            .map_err(|_| Error::Timeout)?;
        let second = close();
        // Keep the simulated OS spawn lock until both Close budgets expire.
        // Neither caller may need this release to report uncertainty.
        let until = Instant::now() + Duration::from_secs(3);
        let responses =
            [0, 1].map(|_| results.recv_timeout(until.saturating_duration_since(Instant::now())));
        // Even a third observer cannot treat an empty shared slot as
        // proof of cleanup. A claimed resize may finish; a later claim may not.
        let mut resize = Some("unsent".to_owned());
        {
            let state = browser.launch.state.lock().map_err(|_| Error::Stopped)?;
            assert!(state.current(generation)?.closing);
            assert!(state.claim_resize(generation, &mut resize).is_err());
            assert!(resize.is_some());
            assert!(
                completion
                    .cleanup
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .is_none()
            );
        }
        drop(release);
        first.join().map_err(|_| Error::Stopped)?;
        second.join().map_err(|_| Error::Stopped)?;
        writeln!(std::io::stderr(), "blocked delivery replies={responses:?}")?;
        for response in responses {
            let (outcome, elapsed) = response.map_err(|_| Error::Timeout)?;
            assert!(matches!(outcome, Err(Error::OutcomeUnknown)));
            assert!(elapsed >= CLOSE_BUDGET && elapsed < Duration::from_secs(3));
        }
        browser.finish_delivery(generation)?;
        assert!(entry.try_recv().is_err());
        assert_eq!(
            browser.retire_opening(generation, Slot::default())?,
            Cleanup::Confirmed
        );
        assert_eq!(
            completion.wait(Instant::now() + CLOSE_BUDGET)?,
            Cleanup::Confirmed
        );
        let mut state = browser.launch.state.lock().map_err(|_| Error::Stopped)?;
        assert!(state.opening.is_none());
        let next = Uuid::now_v7();
        state.opening = Some(Opening {
            owner,
            generation: next,
            delivery: None,
            closing: false,
            completion: Arc::default(),
        });
        assert!(state.claim_resize(generation, &mut resize).is_err());
        assert_eq!(
            state.claim_resize(next, &mut resize)?.as_deref(),
            Some("unsent")
        );
        assert!(resize.is_none());
        state.opening.as_mut().ok_or(Error::Stopped)?.closing = true;
        assert!(state.check(next).is_err());
        Ok(())
    }
}

#[test]
fn inv_v46_static_page_resume_publishes_without_damage() -> Result<()> {
    let browser = Browser::default();
    let id = SessionId::new(fresh());
    let owner = Owner {
        app: Uuid::now_v7(),
        session: Some(id.clone()),
        scope: None,
        generation: None,
    };
    let started = Instant::now();
    let mut previous = (0, 0);
    for casting in [true, false, true] {
        browser.publish(&owner, State::Ready, None, casting, None, None)?;
        let view = browser.view.lock().map_err(|_| Error::Stopped)?;
        let (seq, _, event) = view.get(&id).ok_or(Error::Invalid)?;
        assert_eq!(event.screencast_active, Some(casting));
        assert!(seq.get() > previous.0 && event.updated_at_ms.get() > previous.1);
        previous = (seq.get(), event.updated_at_ms.get());
    }
    assert!(started.elapsed() < Duration::from_millis(200));
    Ok(())
}

#[test]
fn inv_v46_sec4b_command_wait_is_bounded() -> Result<()> {
    let browser = Browser::default();
    let held = browser.command_slot()?;
    let start = Instant::now();
    assert!(matches!(browser.command_slot(), Err(Error::Stale)));
    assert!((Duration::from_millis(285)..Duration::from_millis(450)).contains(&start.elapsed()));
    drop(held);
    std::thread::scope(|scope| {
        let held = browser.command_slot()?;
        let next = scope.spawn(|| browser.command_slot().map(drop));
        std::thread::sleep(Duration::from_millis(20));
        drop(held);
        next.join().map_err(|_| Error::Stopped)?
    })
}

#[cfg(test)]
pub(super) fn check_visual_sources(
    id: SessionId,
    engine: br::BrowserSession,
    visual: p2::visual_workspace::Visual,
) -> Result<(br::BrowserSession, p2::visual_workspace::Visual)> {
    let browser = Browser::default();
    let owner = Owner {
        app: Uuid::now_v7(),
        session: Some(id.clone()),
        scope: None,
        generation: None,
    };
    let wrong = Owner {
        app: Uuid::now_v7(),
        ..owner.clone()
    };
    let ticket = visual.pending.clone().ok_or(Error::Invalid)?;
    let mut entry = Active {
        owner: owner.clone(),
        id: id.clone(),
        engine,
        visual,
        viewport: BrowserViewport::default(),
        human_origin: None,
    };
    for dev in [true, false] {
        if dev {
            browser
                .dev_sessions
                .lock()
                .map_err(|_| Error::Stopped)?
                .insert(id.clone(), entry);
        } else {
            browser.slot.lock()?.active = Some(entry);
        }
        assert!(browser.pending_visual(&id, || Ok(wrong.clone())).is_err());
        assert!(
            browser
                .pending_visual(&SessionId::new(fresh()), || Ok(owner.clone()))?
                .is_none()
        );
        let actual = browser
            .pending_visual(&id, || Ok(owner.clone()))?
            .ok_or(Error::Invalid)?;
        assert!(Arc::ptr_eq(&ticket, &actual));
        entry = if dev {
            browser
                .dev_sessions
                .lock()
                .map_err(|_| Error::Stopped)?
                .remove(&id)
        } else {
            browser.slot.lock()?.active.take()
        }
        .ok_or(Error::Invalid)?;
    }
    Ok((entry.engine, entry.visual))
}

#[test]
fn inv_v46_sec4_quarantine_needs_cleanup_evidence() {
    let mut slot = Slot::default();
    assert!(slot.reconcile_quarantine().is_ok());
    slot.quarantined = true;
    assert!(matches!(
        slot.reconcile_quarantine(),
        Err(Error::Public(ErrorCode::BrowserUnavailable, _))
    ));
    assert!(slot.quarantined);
}
