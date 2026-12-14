use crate::{
    Result,
    bridge::{self, Lane},
    busy,
    host::Host,
    unavailable,
};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use hex_protocol::{ClientFrame, ServerFrame};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};
use tokio::sync::Semaphore;

pub fn chord() -> HotKey {
    HotKey::new(Some(Modifiers::SHIFT | Modifiers::META), Code::Period)
}

pub struct Shortcut {
    pub manager: Option<GlobalHotKeyManager>,
    pub registered: AtomicBool,
    pub failed: AtomicBool,
}

impl Shortcut {
    pub fn new() -> Self {
        Self {
            manager: GlobalHotKeyManager::new().ok(),
            registered: AtomicBool::new(false),
            failed: AtomicBool::new(false),
        }
    }

    fn update(&self, app: &AppHandle, active: bool) {
        if active == self.registered.load(Ordering::Acquire) {
            return;
        }
        let changed = self.manager.as_ref().is_some_and(|m| {
            if active {
                m.register(chord())
            } else {
                m.unregister(chord())
            }
            .is_ok()
        });
        if changed {
            self.registered.store(active, Ordering::Release);
        } else {
            self.warn(app);
        }
    }

    fn warn(&self, app: &AppHandle) {
        self.failed.store(true, Ordering::Release);
        if let Some(tray) = app.tray_by_id("main") {
            let _ = tray.set_title(Some("⚠ ⇧⌘."));
        }
    }

    pub fn release(&self, app: &AppHandle) {
        self.update(app, false);
    }
}

pub fn install(app: AppHandle, host: Arc<Host>) {
    // Reserve the native slot even when a button press is still awaiting an ACK.
    let slots = Arc::new(Semaphore::new(1));
    let mut ready = host.ready.subscribe();
    let handle = app.clone();
    let source = host.clone();
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        let started = Instant::now();
        on_key(started, event, &source, &slots, {
            let handle = handle.clone();
            move |_, frame| {
                if matches!(frame, ServerFrame::Error { .. }) {
                    handle.state::<crate::Desktop>().shortcut.warn(&handle);
                }
                let _ = crate::emit(&handle, &frame);
            }
        });
    }));
    drop(tauri::async_runtime::spawn(async move {
        loop {
            tokio::select! {
                result=ready.changed()=>if result.is_err(){break;},
                _=tokio::time::sleep(Duration::from_secs(1))=>{host.reap();continue;},
            }
            let handle = app.clone();
            if app
                .run_on_main_thread(move || {
                    let state = handle.state::<crate::Desktop>();
                    let active = state.host.ready.borrow().is_some();
                    state.shortcut.update(&handle, active);
                })
                .is_err()
            {
                break;
            }
        }
    }));
}

// The same entry point is exercised by the UDS tests. Snapshot the authenticated
// generation before scheduling. Never start a daemon or queue behind a permit.
pub fn on_key(
    started: Instant,
    event: GlobalHotKeyEvent,
    host: &Host,
    slots: &Arc<Semaphore>,
    done: impl FnOnce(Instant, ServerFrame) + Send + 'static,
) {
    if event.id != chord().id() || event.state != HotKeyState::Pressed {
        return;
    }
    let frame = bridge::emergency();
    let peer = host.ready.borrow().clone();
    let permit = slots.clone().try_acquire_owned();
    drop(tauri::async_runtime::spawn(async move {
        let result = async {
            let _permit = permit.map_err(|_| busy())?;
            let peer = peer.ok_or_else(unavailable)?;
            dispatch(&peer, &frame, started).await
        }
        .await;
        let response = match result {
            Ok(r) => r,
            Err(e) => bridge::error_frame(&frame, e),
        };
        done(started, response);
    }));
}

pub async fn dispatch(
    peer: &crate::wire::Peer,
    frame: &ClientFrame,
    started: Instant,
) -> Result<ServerFrame> {
    Lane::Command.call_at(peer, frame, started).await
}
