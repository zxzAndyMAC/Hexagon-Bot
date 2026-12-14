#![forbid(unsafe_code)]

mod bridge;
mod composer;
mod events;
mod host;
mod links;
mod monitor;
pub mod onboard;
mod pair;
mod shortcut;
mod streams;
#[cfg(test)]
mod tests;
mod trust;
mod wire;
mod workspace;

use bridge::Lane;
use hex_protocol::{
    ClientFrame, CommandRequest, ErrorCode, ProtocolError, SafeU64, ServerFrame, StreamTopic,
    SubscriptionId,
};
use host::Host;
use serde::Serialize;
use shortcut::Shortcut;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};
use tauri::{
    AppHandle, Manager, RunEvent, State,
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
    shortcut: Shortcut,
    loaded: AtomicBool,
    page: AtomicU64,
    listeners: events::Listeners,
    selection: Semaphore,
    cancellations: Semaphore,
    queries: Semaphore,
    commands: Semaphore,
    emergencies: Semaphore,
}

fn busy() -> ProtocolError {
    ProtocolError::new(ErrorCode::RateLimited, "Desktop channel at capacity")
}

impl Desktop {
    fn new(host: Arc<Host>, shortcut: Shortcut) -> Self {
        Self {
            host,
            shortcut,
            loaded: AtomicBool::new(false),
            page: AtomicU64::new(0),
            listeners: Default::default(),
            selection: Semaphore::new(1),
            cancellations: Semaphore::new(1),
            streams: Default::default(),
            // W1A accepts 32 connections. Leave space for 12 streams,
            // two urgent calls, the internal watch and shutdown.
            // Admit two full startup/recovery batches. Links limits sockets separately.
            queries: Semaphore::new(24),
            commands: Semaphore::new(8),
            emergencies: Semaphore::new(1),
        }
    }

    fn permit(&self, frame: &ClientFrame) -> Result<SemaphorePermit<'_>> {
        match frame {
            ClientFrame::Query { .. } => &self.queries,
            ClientFrame::Command {
                command: CommandRequest::EmergencyStopCua { .. },
                ..
            } => &self.emergencies,
            ClientFrame::Command {
                command: CommandRequest::CancelComposerDraft { .. },
                ..
            } => &self.cancellations,
            ClientFrame::Command { .. } => &self.commands,
            _ => return Err(invalid()),
        }
        .try_acquire()
        .map_err(|_| busy())
    }

    async fn request(&self, lane: Lane, mut frame: ClientFrame) -> Result<ServerFrame> {
        let started = Instant::now();
        lane.validate(&frame)?;
        let _permit = self.permit(&frame)?;
        if bridge::urgent(&frame) {
            let peer = self.host.current()?;
            return shortcut::dispatch(&peer, &frame, started).await;
        }
        let peer = self.host.bound().await?;
        // A renderer-supplied session scope is only a reference to a
        // previously issued grant. The daemon rechecks at commit as well.
        if let ClientFrame::Command {
            command:
                CommandRequest::CreateSession { workspace, .. }
                | CommandRequest::BindWorkspace { workspace, .. }
                | CommandRequest::SwitchWorkspace { workspace, .. },
            ..
        } = &mut frame
            && !workspace.is_unbound()
        {
            *workspace = bridge::verify_grant(&peer, workspace).await?;
        }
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
    submit(app, frame, None).map(|_| ())
}

fn submit(
    app: &AppHandle,
    frame: &ServerFrame,
    stream_page: Option<u64>,
) -> Result<Option<streams::Receipt>> {
    let window = app.get_webview_window("main").ok_or_else(unavailable)?;
    let state = app.state::<Desktop>();
    let audience = state.listeners.audience(
        stream_page.unwrap_or_else(|| state.page.load(Ordering::Acquire)),
        events::SERVER,
    )?;
    let page = state.page.load(Ordering::Acquire);
    if stream_page.is_some() && matches!(frame, ServerFrame::StreamEvent { .. }) {
        state
            .listeners
            .submit(&window, page, &audience, frame)
            .map(Some)
    } else {
        state
            .listeners
            .emit(&window, page, &audience, frame)
            .map(|()| None)
    }
}

#[tauri::command]
async fn hex_stream_subscribe(
    app: AppHandle,
    state: State<'_, Desktop>,
    topic: Option<StreamTopic>,
    since_seq: Option<SafeU64>,
    subscription_id: Option<SubscriptionId>,
) -> Result<SubscriptionId> {
    // W15-W2A: bind paced streams to the subscribing document. A
    // navigation must not route a late frame to a new page's listeners.
    let stream_page = match topic {
        Some(StreamTopic::BrowserStatus { .. } | StreamTopic::PtyOutput { .. }) => {
            Some(state.page.load(Ordering::Acquire))
        }
        None
        | Some(
            StreamTopic::SessionTimeline { .. }
            | StreamTopic::ComposeDraft { .. }
            | StreamTopic::BackendStatus
            | StreamTopic::UsageMicroCard
            | StreamTopic::CuaStatus { .. }
            | StreamTopic::CuaGlobalStatus,
        ) => None,
    };
    state
        .streams
        .subscribe_with_receipt(
            state.host.clone(),
            Arc::new(move |frame| submit(&app, frame, stream_page)),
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
    daemon_instance_epoch: Option<SafeU64>,
    rtt_ms: Option<f64>,
    shortcut_registered: bool,
    shortcut_warning: bool,
    error: Option<ProtocolError>,
}

#[tauri::command]
async fn hex_connection_status(state: State<'_, Desktop>) -> Result<Status> {
    let _permit = state.queries.try_acquire().map_err(|_| busy())?;
    let mut status = Status {
        state: "disconnected",
        daemon_pid: None,
        daemon_instance_epoch: None,
        rtt_ms: None,
        shortcut_registered: false,
        shortcut_warning: false,
        error: None,
    };
    match state.host.peer().await {
        Err(e) => status.error = Some(e),
        Ok(peer) => match host::ping(&peer).await {
            Err(e) if e.code == ErrorCode::RateLimited => return Err(e),
            Err(e) => status.error = Some(e),
            Ok(elapsed) => {
                status.state = "connected";
                status.daemon_pid = Some(peer.pid);
                status.daemon_instance_epoch = Some(peer.epoch);
                status.shortcut_registered = state
                    .shortcut
                    .bound()
                    .is_some_and(|p| Arc::ptr_eq(&p.peer, &peer));
                status.rtt_ms = Some(elapsed.as_secs_f64() * 1000.);
            }
        },
    }
    status.shortcut_warning = state.shortcut.failed.load(Ordering::Acquire);
    Ok(status)
}

fn reveal(app: &AppHandle, focus: bool) {
    if let Some(state) = app.try_state::<Desktop>()
        && state.loaded.load(Ordering::Acquire)
        && let Some(window) = app.get_webview_window("main")
        && trust::trusted(window.as_ref())
    {
        if focus {
            let _ = window.unminimize();
        }
        let _ = window.show();
        if focus {
            let _ = window.set_focus();
        }
    }
}

fn commands() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool {
    tauri::generate_handler![
        protocol_version,
        workspace::pick_and_bind_workspace,
        hex_query,
        hex_command,
        hex_stream_subscribe,
        hex_stream_unsubscribe,
        hex_connection_status
    ]
}
fn main() -> tauri::Result<()> {
    let handler = commands();
    let app = tauri::Builder::default()
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("main-origin")
                .on_navigation(trust::navigation)
                .build(),
        )
        .invoke_handler(move |invoke| {
            if !trust::trusted(invoke.message.webview_ref()) {
                invoke.resolver.reject(denied());
                return true;
            }
            handler(invoke)
        })
        .setup(|app| {
            let binary = std::env::current_exe()?.with_file_name("hex-daemon");
            let host = Arc::new(Host::with_driver(
                app.path().home_dir()?,
                binary,
                shortcut::driver(app.handle().clone()),
            ));
            let shortcut = Shortcut::new();
            let mut tray = TrayIconBuilder::with_id("main");
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.on_tray_icon_event(|tray, event| {
                if matches!(event, TrayIconEvent::Click { .. }) {
                    reveal(tray.app_handle(), true);
                }
            })
            .build(app)?;
            let state = Desktop::new(host.clone(), shortcut);
            app.manage(state);
            shortcut::install(app.handle().clone(), host);
            Ok(())
        })
        .on_window_event(workspace::native_event)
        .on_page_load(|view, payload| {
            if let Some(state) = view.try_state::<Desktop>()
                && view.label() == "main"
            {
                let ready = payload.event() == PageLoadEvent::Finished
                    && trust::navigation(view, payload.url());
                state.loaded.store(ready, Ordering::Release);
                if !ready {
                    state.page.fetch_add(1, Ordering::AcqRel);
                    state.listeners.clear();
                }
                if ready {
                    reveal(view.app_handle(), false);
                }
            }
        })
        .build(tauri::generate_context!())?;
    events::install(&app)?;
    app.run(|app, event| {
        if let RunEvent::Exit = event {
            let state = app.state::<Desktop>();
            state.host.begin_close();
            state.shortcut.release(app);
            tauri::async_runtime::block_on(async {
                // Never wait indefinitely for a WebView callback while exiting AppKit.
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(250),
                    state.streams.close(),
                )
                .await;
                let _ = state.host.stop().await;
            });
        }
    });
    Ok(())
}
