#![forbid(unsafe_code)]

mod approval;
mod bridge;
mod composer;
mod enrollment;
mod events;
mod host;
mod links;
mod monitor;
mod native;
pub mod onboard;
mod pair;
mod shortcut;
mod streams;
#[cfg(test)]
mod tests;
mod trust;
mod v3;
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
        atomic::{AtomicBool, Ordering},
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
    listeners: events::Listeners,
    pending_listeners: Semaphore,
    selection: Semaphore,
    cli: Semaphore,
    notifications: native::Notifications,
    cancellations: Semaphore,
    execution: Semaphore,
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
            listeners: Default::default(),
            pending_listeners: Semaphore::new(events::MAX_LISTENERS),
            selection: Semaphore::new(1),
            cli: Semaphore::new(1),
            notifications: Default::default(),
            cancellations: Semaphore::new(1),
            streams: Default::default(),
            // W1A accepts 32 connections. Leave space for 12 streams,
            // two urgent calls, the internal watch and shutdown.
            // Admit two full startup/recovery batches. Links limits sockets separately.
            execution: Semaphore::new(3),
            queries: Semaphore::new(24),
            commands: Semaphore::new(8),
            emergencies: Semaphore::new(1),
        }
    }

    fn page(&self) -> u64 {
        self.streams.page()
    }

    fn permit(&self, frame: &ClientFrame) -> Result<SemaphorePermit<'_>> {
        match frame {
            _ if bridge::execution(frame) => &self.execution,
            ClientFrame::Query { .. } => &self.queries,
            ClientFrame::Command {
                command: CommandRequest::EmergencyStopCua { .. },
                ..
            } => &self.emergencies,
            ClientFrame::Command {
                command:
                    CommandRequest::CancelComposerDraft { .. } | CommandRequest::CancelTurn { .. },
                ..
            } => &self.cancellations,
            ClientFrame::Command { .. } => &self.commands,
            _ => return Err(invalid()),
        }
        .try_acquire()
        .map_err(|_| busy())
    }

    #[cfg(test)]
    async fn request(&self, lane: Lane, frame: ClientFrame) -> Result<ServerFrame> {
        self.request_on(Instant::now(), self.page(), lane, frame)
            .await
    }

    async fn request_on(
        &self,
        started: Instant,
        page: u64,
        lane: Lane,
        mut frame: ClientFrame,
    ) -> Result<ServerFrame> {
        if page != self.page() {
            return Err(denied());
        }
        if let ClientFrame::Command { command, .. } = &frame {
            bridge::renderer_command(command)?;
        }
        lane.validate(&frame)?;
        if matches!(
            &frame,
            ClientFrame::Command {
                command: CommandRequest::CompleteConnectorAuth { .. },
                ..
            }
        ) {
            return enrollment::local(self, self.host.current()?.as_ref(), page, frame).await;
        }
        let deadline = bridge::probe_deadline(&frame, started);
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(unavailable());
        }
        let _permit = self.permit(&frame)?;
        if bridge::urgent(&frame) {
            let peer = self.host.current()?;
            return shortcut::dispatch(&peer, &frame, started).await;
        }
        let peer = match deadline {
            Some(end) => tokio::time::timeout_at(end.into(), self.host.bound())
                .await
                .map_err(|_| unavailable())??,
            None => self.host.bound().await?,
        };
        if let ClientFrame::Command {
            command:
                CommandRequest::ResolveNeedsYou {
                    item_id, decision, ..
                },
            ..
        } = &frame
        {
            let item = approval::entry(&peer, item_id).await?;
            if item.requires_host_approval_receipt
                || matches!(
                    item.detail,
                    hex_protocol::NeedsYouDetail::HookApproval { .. }
                        | hex_protocol::NeedsYouDetail::RecoveryCheckpoint { .. }
                )
                || matches!(
                    decision,
                    hex_protocol::NeedsYouDecision::ConfirmRecovery { .. }
                )
            {
                return Err(denied());
            }
        }
        // A renderer-supplied session scope is only a reference to a
        // previously issued grant. The daemon rechecks at commit as well.
        if let ClientFrame::Command {
            command:
                CommandRequest::CreateSession { workspace, .. }
                | CommandRequest::AddProject { workspace, .. }
                | CommandRequest::BindWorkspace { workspace, .. }
                | CommandRequest::SwitchWorkspace { workspace, .. },
            ..
        } = &mut frame
            && !workspace.is_unbound()
        {
            *workspace = bridge::verify_grant(&peer, workspace).await?;
        }
        if let ClientFrame::Command { command, .. } = &frame {
            use CommandRequest::*;
            use enrollment::Binding;
            use hex_protocol::CommandResponse as A;
            if let CreateService { draft_id, .. } | UpdateService { draft_id, .. } = command {
                let grant = peer.grants.take(page, draft_id.as_str())?;
                if !grant.matches(command) {
                    return Err(denied());
                }
                let ack = lane
                    .authorized(&peer, &frame, &|| grant.valid(self.page()))
                    .await?;
                return grant
                    .confirms(&ack)
                    .then_some(ack)
                    .ok_or_else(bridge::unconfirmed);
            }
            let reply = lane.call_at(&peer, &frame, started, None).await?;
            if let ServerFrame::CommandAck { result, .. } = &reply {
                match (command, result) {
                    (PrepareBackendUpdate { .. }, A::BackendUpdatePrepared { plan }) => {
                        peer.remember_plan(page, plan)?
                    }
                    (
                        PrepareService {
                            expected_rev,
                            target_service_id,
                            ..
                        },
                        A::ServicePrepared { prepared },
                    ) => {
                        peer.grants.remember(
                            page,
                            Binding::Draft {
                                prepared: prepared.clone(),
                                target: target_service_id.clone(),
                                revision: *expected_rev,
                                stored: None,
                            },
                        )?;
                    }
                    (PrepareConnectorAuth { .. }, A::ConnectorAuthPrepared { plan }) => peer
                        .grants
                        .remember(page, Binding::Connector(plan.clone()))?,
                    _ => {}
                }
            }
            return Ok(reply);
        }
        lane.call_at(&peer, &frame, started, None).await
    }
}

#[tauri::command]
fn protocol_version() -> u32 {
    hex_protocol::PROTOCOL_VERSION
}

#[derive(serde::Deserialize)]
struct QueryArgs {
    frame: ClientFrame,
}

async fn hex_query(
    state: &Desktop,
    started: Instant,
    page: u64,
    frame: ClientFrame,
) -> Result<ServerFrame> {
    let inbox = matches!(
        &frame,
        ClientFrame::Query {
            query: hex_protocol::QueryRequest::ListNeedsYou {
                include_resolved: false,
                ..
            },
            ..
        }
    );
    let result = state.request_on(started, page, Lane::Query, frame).await?;
    if inbox {
        state.notifications.observe(&result);
    }
    Ok(result)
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
    let audience = state
        .listeners
        .audience(stream_page.unwrap_or_else(|| state.page()), events::SERVER)?;
    let page = state.page();
    if matches!(
        frame,
        ServerFrame::StreamEvent {
            payload: hex_protocol::StreamPayload::BrowserStatus { .. }
                | hex_protocol::StreamPayload::PtyOutput { .. },
            ..
        }
    ) {
        state
            .listeners
            .submit(&window, page, &audience, frame)
            .map(Some)
    } else {
        state.listeners.emit(&window, page, &audience, frame)?;
        if stream_page == Some(page) {
            state.notifications.observe(frame);
        }
        Ok(None)
    }
}

// Same camelCase arguments as the original two Tauri commands. W15-W2A
// review: an async command's body (even its first line) runs after scheduling.
// Capture the document in the trusted invoke handler, never from JS arguments.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubscribeArgs {
    topic: Option<StreamTopic>,
    since_seq: Option<SafeU64>,
    subscription_id: Option<SubscriptionId>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct UnsubscribeArgs {
    subscription_id: Option<SubscriptionId>,
}

fn invoke_args<'a, T: serde::Deserialize<'a>>(body: &'a tauri::ipc::InvokeBody) -> Result<T> {
    let tauri::ipc::InvokeBody::Json(value) = body else {
        return Err(invalid());
    };
    if !value.is_object() {
        return Err(invalid());
    }
    T::deserialize(value).map_err(|_| invalid())
}

async fn hex_stream_subscribe(
    app: AppHandle,
    page: u64,
    args: SubscribeArgs,
) -> Result<SubscriptionId> {
    let state = app.state::<Desktop>();
    let handle = app.clone();
    state
        .streams
        .subscribe_with_receipt(
            page,
            state.host.clone(),
            Arc::new(move |frame| submit(&handle, frame, Some(page))),
            args.topic,
            args.since_seq,
            args.subscription_id,
        )
        .await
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
            let started = Instant::now();
            let view = invoke.message.webview_ref();
            let Some(page) = view.try_state::<Desktop>().map(|state| state.page()) else {
                invoke.resolver.reject(unavailable());
                return true;
            };
            if !trust::trusted(view) {
                invoke.resolver.reject(denied());
                return true;
            }
            match invoke.message.command() {
                "hex_query" => invoke.resolver.respond_async(async move {
                    let args: QueryArgs = invoke_args(invoke.message.payload())?;
                    let state = invoke.message.webview_ref().state::<Desktop>();
                    Ok(hex_query(&state, started, page, args.frame).await?)
                }),
                "hex_command" => invoke.resolver.respond_async(async move {
                    let frame=approval::native_frame(invoke.message.payload())?;
                    let state=invoke.message.webview_ref().state::<Desktop>();
                    Ok(state.request_on(started,page,Lane::Command,frame).await?)
                }),
                "hex_native_command" | "hex_confirm_backend_update" => {
                    let epoch=native::epoch();
                    let peer=view.state::<Desktop>().host.current();
                    invoke.resolver.respond_async(async move {
                        let view=invoke.message.webview_ref().get_webview_window("main").ok_or_else(denied)?;
                        let intent=approval::intent(invoke.message.command(),invoke.message.payload())?;
                        Ok(approval::run(view,page,epoch,peer?,intent).await?)
                    })
                }
                "hex_cli_status" | "hex_install_cli" | "hex_enable_notifications" => {
                    if !matches!(invoke.message.payload(),tauri::ipc::InvokeBody::Json(v) if v.as_object().is_some_and(|a|a.is_empty())) {
                        invoke.resolver.reject(denied());
                        return true;
                    }
                    let Some(window)=view.get_webview_window("main") else {invoke.resolver.reject(denied());return true;};
                    if invoke.message.command()=="hex_enable_notifications" {
                        invoke.resolver.respond_async(async move {
                            let state=window.state::<Desktop>();
                            Ok(state.notifications.enable(window.clone(),page).await?)
                        })
                    } else {
                        let write=invoke.message.command()=="hex_install_cli";
                        invoke.resolver.respond_async(async move {Ok(native::install(window,page,write).await?)})
                    }
                }
                "hex_stream_subscribe" => invoke.resolver.respond_async(async move {
                    let args = invoke_args(invoke.message.payload())?;
                    let app = invoke.message.webview_ref().app_handle().clone();
                    Ok(hex_stream_subscribe(app, page, args).await?)
                }),
                "hex_stream_unsubscribe" => invoke.resolver.respond_async(async move {
                    let args: UnsubscribeArgs = invoke_args(invoke.message.payload())?;
                    let state = invoke.message.webview_ref().state::<Desktop>();
                    Ok(state
                        .streams
                        .unsubscribe_on(page, args.subscription_id)
                        .await?)
                }),
                _ => return handler(invoke),
            }
            true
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
                    state.navigate();
                }
                #[cfg(target_os = "macos")]
                native::bind_main(view.app_handle());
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
