//! macOS sleep/wake observer and 150ms wake-racing reconnect coordinator (P1-6A).
//!
//! Bridges `NSWorkspaceWillSleepNotification` / `NSWorkspaceDidWakeNotification` (observed
//! in `native.m` with atomic `wake_epoch`) to:
//! 1. `Host::reconnect_loop` (`Arc<tokio::sync::Notify>`) so backoff sleep wakes immediately
//!    and enters a `150ms` concurrent probe-vs-redial race window.
//! 2. Trusted main WebView event `hex://system-wake` carrying `{ wake_epoch }`.

use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tokio::sync::Notify;

/// Tauri event emitted to the trusted main window whenever macOS wakes from sleep.
pub use crate::events::SYSTEM_WAKE as SYSTEM_WAKE_EVENT;

/// Concurrent probe-old vs dial-fresh race window after system wake (`150ms`).
pub const WAKE_RACE_WINDOW: Duration = Duration::from_millis(150);

/// Polling cadence for syncing atomic `HexagonNative.wakeEpoch` into the Tokio runtime.
pub(crate) const NATIVE_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Payload emitted on [`SYSTEM_WAKE_EVENT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SystemWakeEvent {
    pub wake_epoch: u64,
}

/// Shared atomic sleep/wake state + Tokio wake notifier owned by [`crate::host::Host`].
#[derive(Debug)]
pub struct WakeMonitor {
    epoch: AtomicU64,
    sleeping: AtomicBool,
    notify: Arc<Notify>,
}

impl Default for WakeMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl WakeMonitor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            epoch: AtomicU64::new(0),
            sleeping: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
        }
    }

    #[must_use]
    pub fn current_epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    #[cfg(test)]
    #[must_use]
    pub fn is_sleeping(&self) -> bool {
        self.sleeping.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    #[cfg(test)]
    pub fn mark_will_sleep(&self) {
        self.sleeping.store(true, Ordering::Release);
    }

    /// Atomically increments `wake_epoch`, clears `sleeping`, and wakes all waiters.
    #[cfg(test)]
    pub fn record_wake(&self) -> u64 {
        self.sleeping.store(false, Ordering::Release);
        let next = self.epoch.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        self.notify.notify_waiters();
        next
    }

    /// Monotonically advances `wake_epoch` from native `HexagonNative.wakeEpoch`.
    /// Returns `Some(new_epoch)` if a strictly newer wake epoch was observed.
    pub fn sync_native_state(&self, native_epoch: u64, native_sleeping: bool) -> Option<u64> {
        self.sleeping.store(native_sleeping, Ordering::Release);
        let mut current = self.epoch.load(Ordering::Acquire);
        loop {
            if native_epoch <= current {
                return None;
            }
            match self.epoch.compare_exchange_weak(
                current,
                native_epoch,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.sleeping.store(false, Ordering::Release);
                    self.notify.notify_waiters();
                    return Some(native_epoch);
                }
                Err(observed) => current = observed,
            }
        }
    }
}

/// Outcome of a bounded `150ms` wake-racing reconnect window.
#[derive(Debug, PartialEq, Eq)]
pub enum WakeRaceOutcome<T> {
    /// Existing UDS connection answered liveness probe within `window`; kept without churn.
    KeptExisting,
    /// Existing connection failed or exceeded `window`; replaced atomically with a fresh socket.
    Replaced(T),
    /// Both the existing probe and fresh dial failed; caller enters normal backoff.
    BothFailed,
}

/// Concurrently probes the existing connection and dials a fresh replacement within `window`.
///
/// - If `probe_old` returns `true` before `window` elapses, keeps the existing connection.
/// - If `probe_old` returns `false` OR `window` elapses first, awaits `dial_fresh` and returns
///   `Replaced(fresh)` so dead post-sleep sockets are replaced immediately without waiting on
///   a full TCP/UDS timeout.
pub async fn race_wake_reconnect<T, FProbe, FDial>(
    probe_old: FProbe,
    dial_fresh: FDial,
    window: Duration,
) -> WakeRaceOutcome<T>
where
    FProbe: Future<Output = bool>,
    FDial: Future<Output = Option<T>>,
{
    let probe_fut = probe_old;
    let dial_fut = dial_fresh;
    tokio::pin!(probe_fut);
    tokio::pin!(dial_fut);

    let timer = tokio::time::sleep(window);
    tokio::pin!(timer);

    let mut fresh_ready: Option<Option<T>> = None;

    loop {
        tokio::select! {
            biased;
            alive = &mut probe_fut => {
                if alive {
                    return WakeRaceOutcome::KeptExisting;
                }
                if let Some(fresh) = fresh_ready.take() {
                    return match fresh {
                        Some(conn) => WakeRaceOutcome::Replaced(conn),
                        None => WakeRaceOutcome::BothFailed,
                    };
                }
                break;
            }
            fresh = &mut dial_fut, if fresh_ready.is_none() => {
                fresh_ready = Some(fresh);
            }
            _ = &mut timer => {
                if let Some(fresh) = fresh_ready.take() {
                    return match fresh {
                        Some(conn) => WakeRaceOutcome::Replaced(conn),
                        None => WakeRaceOutcome::BothFailed,
                    };
                }
                break;
            }
        }
    }

    match dial_fut.await {
        Some(conn) => WakeRaceOutcome::Replaced(conn),
        None => WakeRaceOutcome::BothFailed,
    }
}

/// Emits `hex://system-wake` with `{ wake_epoch }` to the trusted main window's active document.
pub fn emit_system_wake(app: &AppHandle, wake_epoch: u64) {
    let Some(state) = app.try_state::<crate::Desktop>() else {
        return;
    };
    let page = state.page();
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let payload = SystemWakeEvent { wake_epoch };
    if let Ok(audience) = state.listeners.audience(page, SYSTEM_WAKE_EVENT) {
        let _ = state.listeners.emit(&window, page, &audience, &payload);
    }
}

/// Spawns the lightweight background observer synchronizing macOS `NSWorkspace` sleep/wake
/// notifications from `native.m` into `Host::wake` and emitting `hex://system-wake`.
pub fn spawn_observer(app: AppHandle, host: Arc<crate::host::Host>) {
    drop(tauri::async_runtime::spawn(async move {
        observe_wakes(&host, native_state, |epoch| emit_system_wake(&app, epoch)).await;
    }));
}

pub(crate) fn native_state() -> (u64, bool) {
    (crate::native::wake_epoch(), crate::native::is_sleeping())
}
pub(crate) async fn observe_wakes(
    host: &crate::host::Host,
    mut poll: impl FnMut() -> (u64, bool),
    emit: impl Fn(u64),
) {
    let mut closing = host.closing_receiver();
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + NATIVE_POLL_INTERVAL,
        NATIVE_POLL_INTERVAL,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            res = closing.wait_for(|c| *c) => {
                let _ = res;
                break;
            }
            _ = interval.tick() => {
                let (native_epoch,native_sleeping) = poll();
                if let Some(wake_epoch) = host
                    .wake_monitor()
                    .sync_native_state(native_epoch, native_sleeping)
                {
                    emit(wake_epoch);
                }
            }
        }
    }
}
