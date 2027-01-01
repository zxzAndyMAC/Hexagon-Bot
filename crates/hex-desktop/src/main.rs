#![forbid(unsafe_code)]

mod approval;
mod artifact_preview;
mod audio;
mod bridge;
mod composer;
mod enrollment;
mod events;
mod files;
mod guide_session;
mod host;
mod invoke;
mod links;
mod local_preview;
mod media;
mod monitor;
mod native;
mod notices;
mod notifications;
mod oauth_callback;
pub mod onboard;
#[cfg(test)]
#[path = "tests/p1bc_desktop.rs"]
mod p1bc_desktop;
mod pair;
mod permissions;
mod rpc;
mod settings;
mod shell_env;
mod shortcut;
mod speech_out;
mod streams;
#[cfg(test)]
mod tests;
mod tray;
mod trust;
mod upgrade_launcher;
mod v3;
#[cfg(test)]
#[path = "tests/v38_ide_git.rs"]
mod v38_ide_git;
#[cfg(test)]
#[path = "tests/v38_session_rotation.rs"]
mod v38_session_rotation;
mod voice;
mod wake_monitor;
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
use tauri::{AppHandle, Manager, RunEvent, webview::PageLoadEvent};
use tokio::sync::Semaphore;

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
    trusted_origin: AtomicBool,
    listeners: events::Listeners,
    pending_listeners: Arc<Semaphore>,
    batch_notice: events::Gate,
    selection: Arc<Semaphore>,
    permission_settings: permissions::Cooldown,
    pending: invoke::Pending,
    notifications: native::Notifications,
    tray: tray::Tray,
    voice: voice::VoiceState,
    guide: guide_session::GuideSessionManager,
    cancellations: Arc<Semaphore>,
    execution: Arc<Semaphore>,
    queries: Arc<Semaphore>,
    commands: Arc<Semaphore>,
    emergencies: Arc<Semaphore>,
    prepared_upgrade: std::sync::Mutex<Option<(u64, SafeU64, upgrade_launcher::PreparedUpgrade)>>,
    artifact_previews: artifact_preview::ArtifactPreviewStore,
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
            trusted_origin: AtomicBool::new(false),
            listeners: Default::default(),
            pending_listeners: Arc::new(Semaphore::new(events::MAX_LISTENERS)),
            batch_notice: Default::default(),
            selection: Arc::new(Semaphore::new(1)),
            permission_settings: Default::default(),
            pending: Default::default(),
            notifications: Default::default(),
            tray: Default::default(),
            voice: Default::default(),
            guide: Default::default(),
            cancellations: Arc::new(Semaphore::new(1)),
            streams: Default::default(),
            // W1A accepts 32 connections. Leave space for 20 streams,
            // two urgent calls, the internal watch and shutdown.
            // Admit two full startup/recovery batches. Links limits sockets separately.
            execution: Arc::new(Semaphore::new(3)),
            queries: Arc::new(Semaphore::new(24)),
            commands: Arc::new(Semaphore::new(8)),
            emergencies: Arc::new(Semaphore::new(1)),
            prepared_upgrade: std::sync::Mutex::new(None),
            artifact_previews: Default::default(),
        }
    }

    pub(crate) fn record_prepared_upgrade(
        &self,
        page: u64,
        peer_epoch: SafeU64,
        prepared: upgrade_launcher::PreparedUpgrade,
    ) {
        let mut guard = match self.prepared_upgrade.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = Some((page, peer_epoch, prepared));
    }

    pub(crate) fn take_prepared_upgrade(
        &self,
        page: u64,
        peer_epoch: SafeU64,
    ) -> Option<upgrade_launcher::PreparedUpgrade> {
        let mut guard = match self.prepared_upgrade.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.take() {
            Some((p, e, prepared)) if p == page && e == peer_epoch => Some(prepared),
            _ => None,
        }
    }

    pub(crate) fn clear_prepared_upgrade(&self) {
        let mut guard = match self.prepared_upgrade.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        *guard = None;
    }

    fn page(&self) -> u64 {
        self.streams.page()
    }

    pub(crate) fn record_page_load(&self, event: PageLoadEvent, trusted_nav: bool) -> bool {
        let ready = event == PageLoadEvent::Finished && trusted_nav;
        if ready {
            // Publish trusted_origin before loaded so Acquire readers seeing loaded==true
            // always observe trusted_origin==true (`INV-D83-03`).
            self.trusted_origin.store(true, Ordering::Release);
            self.loaded.store(true, Ordering::Release);
        } else {
            self.trusted_origin.store(false, Ordering::Release);
            self.loaded.store(false, Ordering::Release);
        }
        ready
    }

    pub(crate) fn reset_trusted_origin(&self) {
        self.trusted_origin.store(false, Ordering::Release);
        self.loaded.store(false, Ordering::Release);
    }

    fn permit(&self, frame: &ClientFrame) -> Result<events::Hold> {
        events::acquire(match frame {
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
        })
    }

    async fn admitted_request(
        &self,
        started: Instant,
        page: u64,
        lane: Lane,
        mut frame: ClientFrame,
    ) -> Result<ServerFrame> {
        if page != self.page() {
            return Err(denied());
        }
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
        if matches!(
            &frame,
            ClientFrame::Command {
                command: CommandRequest::SwitchSessionAccount {
                    host_approval_receipt_id: None,
                    ..
                },
                ..
            }
        ) {
            let app = self
                .host
                .app
                .get()
                .and_then(std::sync::Weak::upgrade)
                .ok_or_else(unavailable)?;
            let window = app.get_webview_window("main").ok_or_else(unavailable)?;
            return approval::run(
                window,
                page,
                native::epoch(),
                self.host.current()?,
                approval::Intent::Command(Box::new(frame)),
                started,
            )
            .await;
        }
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
                    hex_protocol::NeedsYouDetail::ToolApproval { .. }
                        | hex_protocol::NeedsYouDetail::HookApproval { .. }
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
                    .authorized(&peer, &frame, None, &|| grant.valid(self.page()))
                    .await?;
                return grant
                    .confirms(&ack)
                    .then_some(ack)
                    .ok_or_else(bridge::unconfirmed);
            }
            let expected = approval::review::ordinary(&peer, command).await?;
            approval::ordinary_w34a(&peer, command).await?;
            let deadline = peer.tokens.claim(page, command)?;
            let reply = if deadline.is_some() || approval::review::handles(command) {
                lane.authorized(&peer, &frame, None, &|| {
                    self.page() == page && deadline.is_none_or(|t| Instant::now() < t)
                })
                .await
                .inspect_err(|error| {
                    if deadline.is_some() {
                        peer.tokens.rejected(page, command, error);
                    }
                })?
            } else {
                lane.call_at(&peer, &frame, started, None).await?
            };
            approval::review::applied(
                self,
                &reply,
                expected,
                None,
                self.page() == page && peer.live(),
            )
            .await?;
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
                    (PrepareSpeechCredential { .. }, A::SpeechCredentialPrepared { challenge }) => {
                        peer.grants.remember_speech(page, challenge.clone())?
                    }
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

pub(crate) fn register_session_draft_tokens(state: &Desktop, page: u64, frame: &ServerFrame) {
    let ServerFrame::QueryResult {
        result: hex_protocol::QueryResponse::SessionDraft { draft: Some(draft) },
        ..
    } = frame
    else {
        return;
    };
    if page != state.page() {
        return;
    }
    let Ok(peer) = state.host.current() else {
        return;
    };
    for att in &draft.attachments {
        if att.missing {
            continue;
        }
        if let Some(token) = att.resend_token.as_ref() {
            let _ = peer.tokens.register_draft_token(
                page,
                &draft.session_id,
                att.asset_kind,
                token,
                media::DRAFT_RESEND_TOKEN_TTL,
            );
        }
    }
}

async fn hex_query(
    app: &AppHandle,
    state: &Desktop,
    started: Instant,
    page: u64,
    frame: ClientFrame,
) -> Result<ServerFrame> {
    let sessions = matches!(
        &frame,
        ClientFrame::Query {
            query: hex_protocol::QueryRequest::ListSessions {
                search: None,
                limit: None,
                include_archived: false
            },
            ..
        }
    );
    let inbox = matches!(
        &frame,
        ClientFrame::Query {
            query: hex_protocol::QueryRequest::ListNeedsYou {
                include_resolved: false,
                workspace_scope_id: None,
            },
            ..
        }
    );
    let active_runs = matches!(
        &frame,
        ClientFrame::Query {
            query: hex_protocol::QueryRequest::ListActiveRuns,
            ..
        }
    );
    let result = state
        .admitted_request(started, page, Lane::Query, frame)
        .await?;
    register_session_draft_tokens(state, page, &result);
    if let ServerFrame::QueryResult {
        result: hex_protocol::QueryResponse::AppSettings { settings },
        ..
    } = &result
        && page == state.page()
    {
        settings::apply(state, settings);
    }
    if inbox && page == state.page() {
        state.notifications.post(app, &result, page);
    }
    if (inbox || sessions || active_runs) && page == state.page() {
        state.tray.update(&result);
    }
    Ok(result)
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
            state.notifications.post(app, frame, page);
            if matches!(
                frame,
                ServerFrame::StreamEvent {
                    payload: hex_protocol::StreamPayload::ActiveRunsChanged { .. },
                    ..
                }
            ) {
                state.tray.update(frame);
            }
            if let ServerFrame::StreamEvent {
                payload:
                    hex_protocol::StreamPayload::HiringEvent {
                        event:
                            hex_protocol::HiringStreamEvent::TtsStateChanged {
                                hiring_id,
                                state:
                                    hex_protocol::TtsStreamState::FallbackLocal {
                                        utterance_seq,
                                        fallback_text: Some(text),
                                        ..
                                    },
                                ..
                            },
                    },
                ..
            } = frame
                && let Ok(ev) = speech_out::global().speak_local_fallback(
                    hiring_id.as_str(),
                    *utterance_seq,
                    text,
                    Instant::now(),
                )
            {
                voice::emit_tts_state(&window, page, &ev);
                voice::spawn_idle_reaper_if_needed(window.clone(), page);
            }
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
    let is_hiring = matches!(args.topic, Some(StreamTopic::Hiring { .. }));
    let handle = app.clone();
    let sub_id = state
        .streams
        .subscribe_with_receipt(
            page,
            state.host.clone(),
            Arc::new(move |frame| submit(&handle, frame, Some(page))),
            args.topic,
            args.since_seq,
            args.subscription_id,
        )
        .await?;
    if is_hiring
        && let Some(window) = app.get_webview_window("main")
        && let Ok(peer) = state.host.current()
        && peer.live()
    {
        voice::ensure_tts_downlink(window, page, peer);
    }
    Ok(sub_id)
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

async fn hex_connection_status(state: &Desktop) -> Result<Status> {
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

fn main() -> tauri::Result<()> {
    let app = tauri::Builder::default()
        .register_uri_scheme_protocol(artifact_preview::SCHEME, |ctx, req| {
            let mut dest_iter = req.headers().get_all("sec-fetch-dest").iter();
            let sec_fetch_dest = dest_iter.next().map(|v| {
                if dest_iter.next().is_some() {
                    ""
                } else {
                    v.to_str().unwrap_or_default()
                }
            });
            match ctx.app_handle().try_state::<Desktop>() {
                Some(state) => {
                    state
                        .artifact_previews
                        .build_response(req.method(), req.uri(), sec_fetch_dest)
                }
                None => artifact_preview::status_response(tauri::http::StatusCode::NOT_FOUND),
            }
        })
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("main-origin")
                .on_navigation(|view, url| {
                    trust::navigation(view, url) || trust::artifact_frame(view, url)
                })
                .build(),
        )
        .invoke_handler(invoke::handler())
        .setup(|app| {
            let binary = std::env::current_exe()?.with_file_name("hex-daemon");
            let host = Arc::new(Host::with_driver(
                app.path().home_dir()?,
                binary,
                shortcut::driver(app.handle().clone()),
            ));
            let shortcut = Shortcut::new();
            let state = Desktop::new(host.clone(), shortcut);
            app.manage(state);
            let main = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .ok_or("Missing main window")?;
            // Downloads must go through the host save panel, never WebKit's default destination.
            tauri::WebviewWindowBuilder::from_config(app.handle(), main)?
                .on_download(|_, _| false)
                .build()?;
            tray::install(app)?;
            wake_monitor::spawn_observer(app.handle().clone(), host.clone());
            shortcut::install(app.handle().clone(), host);
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && matches!(event, tauri::WindowEvent::Destroyed)
                && let Some(state) = window.try_state::<Desktop>()
            {
                state.reset_trusted_origin();
            }
            tray::window(window, event);
        })
        .on_page_load(|view, payload| {
            if let Some(state) = view.try_state::<Desktop>()
                && view.label() == "main"
            {
                let trusted_nav = payload.event() == PageLoadEvent::Finished
                    && trust::navigation(view, payload.url());
                let ready = state.record_page_load(payload.event(), trusted_nav);
                if !ready {
                    audio::stop_all();
                    speech_out::global().stop_all();
                    state.voice.stop_downlink();
                    state.voice.clear_inflight();
                    state.guide.close_all();
                    state.clear_prepared_upgrade();
                    state.artifact_previews.clear();
                    if state.navigate() {
                        #[cfg(target_os = "macos")]
                        native::Native::retire_targets();
                    }
                }
                // Also discard gestures captured mid-navigation before enabling the document.
                #[cfg(target_os = "macos")]
                media::picker::clear();
                #[cfg(target_os = "macos")]
                native::bind_main(view.app_handle());
                if ready {
                    reveal(view.app_handle(), false);
                }
            }
        })
        .build(tauri::generate_context!())?;
    events::install(&app)?;
    let exiting = AtomicBool::new(false);
    let ready = Arc::new(AtomicBool::new(false));
    app.run(move |app, event| {
        if let RunEvent::ExitRequested { ref api, .. } = event
            && !ready.load(Ordering::Acquire)
        {
            api.prevent_exit();
            if !exiting.swap(true, Ordering::AcqRel) {
                let state = app.state::<Desktop>();
                let page = state.page();
                let deadline = Instant::now() + std::time::Duration::from_millis(200);
                if let Some(view) = app.get_webview_window("main")
                    && let Ok(audience) = state.listeners.audience(page, events::FLUSH_DRAFTS)
                {
                    let _ = state.listeners.emit(&view, page, &audience, &());
                }
                let (ready, app, commands) = (ready.clone(), app.clone(), state.commands.clone());
                tauri::async_runtime::spawn(async move {
                    // Let the renderer submit its pending saves, then drain the command lane.
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    let _ =
                        tokio::time::timeout_at(deadline.into(), commands.acquire_many(8)).await;
                    ready.store(true, Ordering::Release);
                    app.exit(0);
                });
            }
        }
        #[cfg(target_os = "macos")]
        if let RunEvent::MainEventsCleared = event {
            notifications::deliver(app);
            media::picker::drain(app);
        }
        if let RunEvent::Exit = event {
            let state = app.state::<Desktop>();
            state.reset_trusted_origin();
            audio::stop_all();
            speech_out::global().stop_all();
            state.voice.stop_downlink();
            state.voice.clear_inflight();
            state.guide.close_all();
            state.artifact_previews.clear();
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
