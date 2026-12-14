use crate::{
    Result,
    bridge::{self, Lane},
    busy,
    host::Host,
    monitor::{self, Action, Driver, Lease},
    unavailable,
    wire::Peer,
};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use hex_protocol::{ClientFrame, CommandResponse, CuaStopOutcome, ServerFrame};
use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};
use tauri::{AppHandle, Manager};
use tokio::sync::Semaphore;

pub fn chord() -> HotKey {
    HotKey::new(Some(Modifiers::SHIFT | Modifiers::META), Code::Period)
}

trait Native: Send + Sync {
    fn change(&self, register: bool) -> bool;
}
impl Native for GlobalHotKeyManager {
    fn change(&self, register: bool) -> bool {
        if register {
            self.register(chord())
        } else {
            self.unregister(chord())
        }
        .is_ok()
    }
}

#[derive(Default)]
pub struct Shortcut {
    manager: Option<Box<dyn Native>>,
    owner: RwLock<Option<Arc<Lease>>>,
    pub failed: AtomicBool,
    // global-hotkey removes its Carbon handle before returning an unregister
    // error. A second "successful" no-op cannot establish release.
    release_failed: AtomicBool,
}

impl Shortcut {
    pub fn new() -> Self {
        Self {
            manager: GlobalHotKeyManager::new()
                .ok()
                .map(|m| Box::new(m) as Box<dyn Native>),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn mock(change: impl Fn(bool) -> bool + Send + Sync + 'static) -> Self {
        struct Fake<F>(F);
        impl<F: Fn(bool) -> bool + Send + Sync> Native for Fake<F> {
            fn change(&self, v: bool) -> bool {
                (self.0)(v)
            }
        }
        Self {
            manager: Some(Box::new(Fake(change))),
            ..Self::default()
        }
    }

    // Status and the Carbon callback are both readers. Read contention
    // must never turn a registered key into a missed press.
    pub fn bound(&self) -> Option<Arc<Lease>> {
        self.owner
            .read()
            .ok()?
            .as_ref()
            .filter(|l| l.active())
            .cloned()
    }

    #[cfg(test)]
    pub fn hold_status_read(&self) -> Option<std::sync::RwLockReadGuard<'_, Option<Arc<Lease>>>> {
        self.owner.read().ok()
    }

    pub fn on_event(
        &self,
        started: Instant,
        event: GlobalHotKeyEvent,
        slots: &Arc<Semaphore>,
        done: impl FnOnce(Instant, ServerFrame) + Send + 'static,
    ) {
        if let Some(lease) = self.bound() {
            on_key(started, event, Some(lease), slots, done);
        }
    }

    pub fn suppress_stale_warning(&self, action: &Action, host: &Host) -> bool {
        if let Action::Warning(lease, _) = action {
            self.failed.store(true, Ordering::Release);
            return host
                .current()
                .is_ok_and(|peer| !Arc::ptr_eq(&peer, &lease.peer));
        }
        false
    }

    fn unregister(&self, lease: Arc<Lease>) -> Option<ServerFrame> {
        if self.manager.as_ref().is_some_and(|m| m.change(false)) {
            return None;
        }
        self.release_failed.store(true, Ordering::Release);
        self.failed.store(true, Ordering::Release);
        Some(monitor::warning(
            lease.id.clone(),
            "Shortcut release unconfirmed",
        ))
    }

    // Only called on AppKit's main thread. Never hold the owner lock across
    // a WebView emit or UDS operation.
    pub fn apply(&self, action: Action) -> Option<ServerFrame> {
        match action {
            Action::Warning(lease, message) => Some(monitor::warning(lease.id.clone(), message)),
            Action::Release(lease) => {
                let mut owner = self.owner.write().ok()?;
                if owner
                    .as_ref()
                    .is_some_and(|o| Arc::ptr_eq(&o.cycle, &lease.cycle))
                {
                    return self.unregister(owner.take()?);
                }
                None
            }
            Action::Register(lease, tx) => {
                if !lease.valid() {
                    return None;
                }
                let mut owner = self.owner.write().ok()?;
                let mut warning = None;
                if owner
                    .as_ref()
                    .is_some_and(|o| !Arc::ptr_eq(&o.cycle, &lease.cycle))
                {
                    warning = self.unregister(owner.take()?);
                }
                let ok = lease.valid()
                    && !self.release_failed.load(Ordering::Acquire)
                    && (owner.is_some() || self.manager.as_ref().is_some_and(|m| m.change(true)));
                if ok {
                    *owner = Some(lease.clone());
                }
                let _ = tx.send(ok && lease.valid());
                warning
            }
        }
    }

    fn warn(&self, app: &AppHandle) {
        self.failed.store(true, Ordering::Release);
        if let Some(tray) = app.tray_by_id("main") {
            let _ = tray.set_title(Some("⚠ ⇧⌘."));
        }
    }

    pub fn release(&self, app: &AppHandle) {
        let lease = self.owner.write().ok().and_then(|mut o| o.take());
        if let Some(lease) = lease
            && let Some(frame) = self.unregister(lease)
        {
            self.warn(app);
            let _ = crate::emit(app, &frame);
        }
    }
}

pub fn driver(app: AppHandle) -> Driver {
    Arc::new(move |action| {
        let handle = app.clone();
        let warning = match &action {
            Action::Release(lease) => {
                Some((lease.id.clone(), "Shortcut release could not be scheduled"))
            }
            Action::Warning(lease, message) => Some((lease.id.clone(), *message)),
            Action::Register(..) => None, // Dropped sender causes a negative ACK.
        };
        if app
            .run_on_main_thread(move || {
                let state = handle.state::<crate::Desktop>();
                if state.shortcut.suppress_stale_warning(&action, &state.host) {
                    return;
                }
                if let Some(frame) = state.shortcut.apply(action) {
                    state.shortcut.warn(&handle);
                    let _ = crate::emit(&handle, &frame);
                }
            })
            .is_err()
        {
            app.state::<crate::Desktop>()
                .shortcut
                .failed
                .store(true, Ordering::Release);
            if let Some((id, message)) = warning {
                let _ = crate::emit(&app, &monitor::warning(id, message));
            }
        }
    })
}

pub fn stopped(frame: &ServerFrame) -> bool {
    matches!(frame,ServerFrame::CommandAck{result:CommandResponse::CuaEmergencyStopped{ack},..}
        if ack.outcome==CuaStopOutcome::Stopped)
}

pub fn install(app: AppHandle, host: Arc<Host>) {
    let slots = Arc::new(Semaphore::new(1));
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        let started = Instant::now();
        app.state::<crate::Desktop>()
            .shortcut
            .on_event(started, event, &slots, {
                let handle = app.clone();
                move |_, frame| {
                    if !stopped(&frame) {
                        handle.state::<crate::Desktop>().shortcut.warn(&handle);
                    }
                    let _ = crate::emit(&handle, &frame);
                }
            });
    }));
    drop(tauri::async_runtime::spawn(async move {
        host.supervise().await;
    }));
}

// The same entry point is exercised by the UDS tests. Snapshot the authenticated
// generation before scheduling. Never start a daemon or queue behind a permit.
pub fn on_key(
    started: Instant,
    event: GlobalHotKeyEvent,
    lease: Option<Arc<Lease>>,
    slots: &Arc<Semaphore>,
    done: impl FnOnce(Instant, ServerFrame) + Send + 'static,
) {
    if event.id != chord().id() || event.state != HotKeyState::Pressed {
        return;
    }
    let frame = bridge::emergency();
    let permit = slots.clone().try_acquire_owned();
    drop(tauri::async_runtime::spawn(async move {
        let result = async {
            let _permit = permit.map_err(|_| busy())?;
            let lease = lease.as_ref().ok_or_else(unavailable)?;
            Lane::Command
                .call_at(&lease.peer, &frame, started, Some(&lease.cycle))
                .await
        }
        .await;
        let response = match result {
            Ok(r) if lease.is_some_and(|l| l.active()) => r,
            Ok(_) => bridge::error_frame(&frame, bridge::unconfirmed()),
            Err(e) => bridge::error_frame(&frame, e),
        };
        done(started, response);
    }));
}

pub async fn dispatch(peer: &Peer, frame: &ClientFrame, started: Instant) -> Result<ServerFrame> {
    Lane::Command.call_at(peer, frame, started, None).await
}
