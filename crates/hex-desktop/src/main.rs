#![forbid(unsafe_code)]

mod bridge;
mod host;
mod streams;
#[cfg(test)]
mod tests;
mod wire;

use bridge::Lane;
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};
use hex_protocol::{
    ClientFrame, CommandRequest, ErrorCode, ProtocolError, SafeU64, ServerFrame, StreamTopic,
    SubscriptionId,
};
use host::Host;
use serde::Serialize;
use std::sync::Arc;
use tauri::{
    AppHandle, Emitter, Manager, RunEvent, State,
    tray::{TrayIconBuilder, TrayIconEvent},
    webview::PageLoadEvent,
};
use tokio::sync::{Semaphore, SemaphorePermit};

type Result<T> = std::result::Result<T, ProtocolError>;

fn denied() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::Unauthorized,
        "Untrusted daemon endpoint or proof",
    )
}
fn invalid() -> ProtocolError {
    ProtocolError::new(ErrorCode::InvalidFrame, "Unexpected protocol frame")
}
fn unavailable() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::BackendUnavailable,
        "Daemon connection unavailable",
    )
}

struct Desktop {
    host: Arc<Host>,
    streams: streams::Streams,
    shortcut: Option<GlobalHotKeyManager>,
    queries: Semaphore,
    commands: Semaphore,
    emergencies: Semaphore,
}

fn busy() -> ProtocolError {
    ProtocolError::new(ErrorCode::RateLimited, "Desktop channel at capacity")
}

impl Desktop {
    fn new(host: Arc<Host>, shortcut: Option<GlobalHotKeyManager>) -> Self {
        Self {
            host,
            shortcut,
            streams: Default::default(),
            // W1A accepts 32 connections. Leave space for 12 streams,
            // two urgent calls, shutdown and one draining connection.
            queries: Semaphore::new(8),
            commands: Semaphore::new(8),
            emergencies: Semaphore::new(2),
        }
    }

    fn permit(&self, frame: &ClientFrame) -> Result<SemaphorePermit<'_>> {
        match frame {
            ClientFrame::Query { .. } => &self.queries,
            ClientFrame::Command {
                command: CommandRequest::EmergencyStopCua { .. },
                ..
            } => &self.emergencies,
            ClientFrame::Command { .. } => &self.commands,
            _ => return Err(invalid()),
        }
        .try_acquire()
        .map_err(|_| busy())
    }

    async fn request(&self, lane: Lane, frame: ClientFrame) -> Result<ServerFrame> {
        lane.validate(&frame)?;
        let _permit = self.permit(&frame)?;
        let peer = self.host.peer().await?;
        lane.call(&peer, &frame).await
    }
}

#[tauri::command]
fn protocol_version() -> u32 {
    hex_protocol::PROTOCOL_VERSION
}

#[tauri::command]
async fn hex_query(state: State<'_, Desktop>, frame: ClientFrame) -> Result<ServerFrame> {
    state.request(Lane::Query, frame).await
}

#[tauri::command]
async fn hex_command(state: State<'_, Desktop>, frame: ClientFrame) -> Result<ServerFrame> {
    state.request(Lane::Command, frame).await
}

fn emit(app: &AppHandle, frame: &ServerFrame) -> Result<()> {
    app.get_webview_window("main")
        .ok_or_else(unavailable)?
        .emit_to("main", "hex://server-frame", frame)
        .map_err(|_| unavailable())
}

#[tauri::command]
async fn hex_stream_subscribe(
    app: AppHandle,
    state: State<'_, Desktop>,
    topic: Option<StreamTopic>,
    since_seq: Option<SafeU64>,
    subscription_id: Option<SubscriptionId>,
) -> Result<SubscriptionId> {
    state
        .streams
        .subscribe(
            state.host.clone(),
            Arc::new(move |frame| emit(&app, frame)),
            topic,
            since_seq,
            subscription_id,
        )
        .await
}

#[tauri::command]
async fn hex_stream_unsubscribe(
    state: State<'_, Desktop>,
    subscription_id: Option<SubscriptionId>,
) -> Result<()> {
    state.streams.unsubscribe(subscription_id).await
}

#[derive(Serialize)]
struct Status {
    state: &'static str,
    daemon_pid: Option<u32>,
    rtt_ms: Option<f64>,
    shortcut_registered: bool,
    error: Option<ProtocolError>,
}

#[tauri::command]
async fn hex_connection_status(state: State<'_, Desktop>) -> Result<Status> {
    let _permit = state.queries.try_acquire().map_err(|_| busy())?;
    let mut status = Status {
        state: "disconnected",
        daemon_pid: None,
        rtt_ms: None,
        shortcut_registered: state.shortcut.is_some(),
        error: None,
    };
    match state.host.peer().await {
        Err(e) => status.error = Some(e),
        Ok(peer) => match host::ping(&peer).await {
            Err(e) => status.error = Some(e),
            Ok(elapsed) => {
                status.state = "connected";
                status.daemon_pid = Some(peer.pid);
                status.rtt_ms = Some(elapsed.as_secs_f64() * 1000.);
            }
        },
    }
    Ok(status)
}

fn shortcut() -> HotKey {
    HotKey::new(Some(Modifiers::SHIFT | Modifiers::META), Code::Period)
}

fn register(app: AppHandle) -> global_hotkey::Result<GlobalHotKeyManager> {
    let manager = GlobalHotKeyManager::new()?;
    manager.register(shortcut())?;
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.id == shortcut().id() && event.state == HotKeyState::Pressed {
            let app = app.clone();
            drop(tauri::async_runtime::spawn(async move {
                let request = bridge::emergency();
                let response = app
                    .state::<Desktop>()
                    .request(Lane::Command, request.clone())
                    .await;
                if response.is_err()
                    && let Some(tray) = app.tray_by_id("main")
                {
                    let _ = tray.set_title(Some("⚠ ⇧⌘."));
                }
                let frame = match response {
                    Ok(reply) => reply,
                    Err(e) => bridge::error_frame(&request, e),
                };
                let _ = emit(&app, &frame);
            }));
        }
    }));
    Ok(manager)
}

fn main() -> tauri::Result<()> {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            protocol_version,
            hex_query,
            hex_command,
            hex_stream_subscribe,
            hex_stream_unsubscribe,
            hex_connection_status
        ])
        .setup(|app| {
            let binary = std::env::current_exe()?.with_file_name("hex-daemon");
            let host = Arc::new(Host::new(app.path().home_dir()?, binary));
            let shortcut = register(app.handle().clone()).ok();
            let mut tray = TrayIconBuilder::with_id("main");
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            if shortcut.is_none() {
                tray = tray.title("⚠ ⇧⌘.");
            }
            tray.on_tray_icon_event(|tray, event| {
                if matches!(event, TrayIconEvent::Click { .. })
                    && let Some(window) = tray.app_handle().get_webview_window("main")
                {
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            })
            .build(app)?;
            app.manage(Desktop::new(host.clone(), shortcut));
            drop(tauri::async_runtime::spawn(async move {
                let _ = host.peer().await;
            }));
            Ok(())
        })
        .on_page_load(|view, payload| {
            if view.label() == "main" && payload.event() == PageLoadEvent::Finished {
                let _ = view.window().show();
            }
        })
        .build(tauri::generate_context!())?
        .run(|app, event| {
            if let RunEvent::Exit = event {
                let state = app.state::<Desktop>();
                if let Some(manager) = &state.shortcut {
                    let _ = manager.unregister(shortcut());
                }
                tauri::async_runtime::block_on(async {
                    state.streams.close().await;
                    let _ = state.host.stop().await;
                });
            }
        });
    Ok(())
}
