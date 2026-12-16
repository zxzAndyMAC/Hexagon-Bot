use super::*;
use events::{Gate, Hold};
use tauri::ipc::{InvokeResolver, IpcResponse};

#[cfg(test)]
mod tests;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

pub(crate) fn shell_report(
    state: &Desktop,
    body: &tauri::ipc::InvokeBody,
) -> Result<shell_env::Report> {
    let _: Empty = invoke_args(body)?;
    state.host.shell.report()
}
pub(crate) fn cancel_media(
    state: &Desktop,
    page: u64,
    body: &tauri::ipc::InvokeBody,
) -> Result<()> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Cancel {
        batch_id: String,
    }
    let Cancel { batch_id } = invoke_args(body)?;
    if state.page() != page || !approval::v7(&batch_id) {
        return Err(denied());
    }
    state.host.current()?.batches.cancel(page, &batch_id)
}

pub(crate) struct Pending {
    interactive: Gate,
    permissions: Gate,
    cli: Gate,
    connector: Gate,
    subscribe: Gate,
    unsubscribe: Gate,
}

impl Default for Pending {
    fn default() -> Self {
        Self {
            interactive: Gate::default(),
            permissions: Gate::default(),
            cli: Gate::default(),
            connector: Gate::default(),
            subscribe: Gate::new(streams::MAX_STREAMS),
            unsubscribe: Gate::new(streams::MAX_STREAMS),
        }
    }
}

impl Desktop {
    #[cfg(test)]
    pub(crate) async fn request(&self, lane: Lane, frame: ClientFrame) -> Result<ServerFrame> {
        self.request_on(Instant::now(), self.page(), lane, frame)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn request_on(
        &self,
        started: Instant,
        page: u64,
        lane: Lane,
        frame: ClientFrame,
    ) -> Result<ServerFrame> {
        let _hold = self.rpc_permit(started, lane, &frame)?;
        self.admitted_request(started, page, lane, frame).await
    }

    pub(crate) fn rpc_permit(
        &self,
        started: Instant,
        lane: Lane,
        frame: &ClientFrame,
    ) -> Result<Hold> {
        if let ClientFrame::Command { command, .. } = frame {
            bridge::renderer_command(command)?;
        }
        lane.validate(frame)?;
        if bridge::probe_deadline(frame, started).is_some_and(|end| Instant::now() >= end) {
            return Err(unavailable());
        }
        // Enrollment takes its own command permit only after checking the grant.
        if matches!(
            frame,
            ClientFrame::Command {
                command: CommandRequest::CompleteConnectorAuth { .. },
                ..
            }
        ) {
            return self.pending.connector.enter();
        }
        self.permit(frame)
    }
}

// Reserve before Tauri spawns. The task and its actual callback may finish in either order.
pub(crate) fn schedule<F: Future + 'static>(
    admission: Result<Hold>,
    build: impl FnOnce(Hold) -> F,
) -> Result<impl Future<Output = F::Output> + 'static> {
    let hold = admission?;
    let task = build(hold.clone());
    Ok(async move {
        let _hold = hold;
        task.await
    })
}

pub(crate) fn respond<T: IpcResponse, F: Future<Output = Result<T>> + Send + 'static>(
    resolver: InvokeResolver<tauri::Wry>,
    admission: Result<Hold>,
    build: impl FnOnce(Hold) -> F,
) {
    match schedule(admission, build) {
        Ok(task) => resolver.respond_async(async move { task.await.map_err(Into::into) }),
        Err(error) => resolver.reject(error),
    }
}

#[derive(serde::Serialize)]
struct RestartDaemonResult {
    restarted: bool,
    daemon_pid: u32,
    daemon_instance_epoch: SafeU64,
}

async fn restart_daemon(view: tauri::WebviewWindow, page: u64) -> Result<RestartDaemonResult> {
    let state = view.state::<Desktop>();
    let _permit = state.selection.try_acquire().map_err(|_| busy())?;
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    if let Ok(peer) = state.host.current()
        && let Ok(hex_protocol::QueryResponse::SessionList { sessions }) = bridge::query(
            &peer,
            hex_protocol::QueryRequest::ListSessions {
                search: None,
                limit: None,
                include_archived: false,
            },
        )
        .await
    {
        let active_count = sessions.iter().filter(|s| s.is_running).count();
        if active_count > 0 {
            let body = format!(
                "Restart Hexagon daemon now?\n{active_count} active turn(s) will be saved as ResumeCheckpoint before restarting."
            );
            native::confirm(&view, page, body).await?;
        }
    }
    if state.page() != page || !workspace::valid_document(&view, &state, page) {
        return Err(denied());
    }
    state.clear_prepared_upgrade();
    let peer = state.host.restart().await?;
    Ok(RestartDaemonResult {
        restarted: true,
        daemon_pid: peer.pid,
        daemon_instance_epoch: peer.epoch,
    })
}

fn empty(body: &tauri::ipc::InvokeBody) -> Result<()> {
    invoke_args::<Empty>(body).map(|_| ())
}

pub fn handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool {
    let handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool =
        tauri::generate_handler![protocol_version];
    move |invoke| {
        let started = Instant::now();
        let view = invoke.message.webview_ref();
        let Some(state) = view.try_state::<Desktop>() else {
            invoke.resolver.reject(unavailable());
            return true;
        };
        let page = state.page();
        if !trust::trusted(view) {
            invoke.resolver.reject(denied());
            return true;
        }
        let Some(window) = view.get_webview_window("main") else {
            invoke.resolver.reject(denied());
            return true;
        };
        let epoch = native::epoch();
        let body = invoke.message.payload();
        let name = invoke.message.command();
        let interactive = &state.pending.interactive;
        match name {
            "hex_cancel_media_batch" => invoke
                .resolver
                .respond(cancel_media(&state, page, body).map_err(Into::into)),
            "hex_shell_path_status" => invoke
                .resolver
                .respond(shell_report(&state, body).map_err(Into::into)),
            "hex_events_ready" => invoke.resolver.respond(
                empty(body)
                    .and_then(|()| state.listeners.ready(page, state.page()))
                    .map_err(Into::into),
            ),
            "hex_notification_context" => {
                let result = invoke_args(body).and_then(|ctx| {
                    if state.page() != page {
                        return Err(denied());
                    }
                    state.notifications.set_context(page, ctx)
                });
                invoke.resolver.respond(result.map_err(Into::into));
            }
            "pick_composer_attachments" | "pick_avatar_image" | "paste_composer_image" => {
                let peer = state.host.current();
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    let session = if invoke.message.command() == "pick_avatar_image" {
                        empty(invoke.message.payload())?;
                        None
                    } else {
                        Some(invoke_args(invoke.message.payload())?)
                    };
                    media::batch::pick(
                        window,
                        page,
                        peer?,
                        session,
                        invoke.message.command() == "paste_composer_image",
                        epoch,
                    )
                    .await
                })
            }
            "reveal_in_finder" | "open_with" | "open_in_editor" | "open_in_terminal" => {
                let mode = match name {
                    "reveal_in_finder" => files::OpenMode::Reveal,
                    "open_with" => files::OpenMode::OpenFile,
                    "open_in_editor" => files::OpenMode::OpenEditor,
                    _ => files::OpenMode::OpenTerminal,
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    files::open_target(window, page, invoke_args(invoke.message.payload())?, mode)
                        .await
                })
            }
            "hex_restart_daemon" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(denied());
                    return true;
                }
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    restart_daemon(window, page).await
                })
            }
            "hex_apply_app_update_restart" => {
                let req: upgrade_launcher::ApplyUpgradeRequest = match invoke_args(body) {
                    Ok(req) => req,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    let state = window.state::<Desktop>();
                    if state.page() != page || !workspace::valid_document(&window, &state, page) {
                        return Err(denied());
                    }
                    upgrade_launcher::apply_restart(window.app_handle().clone(), &state, page, req)
                        .await
                })
            }
            "hex_read_third_party_notices" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(denied());
                    return true;
                }
                respond(
                    invoke.resolver,
                    events::acquire(&state.queries),
                    |_| async move {
                        let state = window.state::<Desktop>();
                        if state.page() != page || !workspace::valid_document(&window, &state, page)
                        {
                            return Err(denied());
                        }
                        notices::load().await
                    },
                )
            }
            "hex_system_permissions_status" => respond(
                invoke.resolver,
                empty(body).and_then(|()| state.pending.permissions.enter()),
                |_| permissions::status(window, page),
            ),
            "hex_request_system_permission" | "hex_open_system_permission_settings" => {
                if name == "hex_request_system_permission" {
                    respond(invoke.resolver, interactive.enter(), |_| async move {
                        permissions::request(
                            window,
                            page,
                            epoch,
                            invoke_args(invoke.message.payload())?,
                        )
                        .await
                    })
                } else {
                    respond(invoke.resolver, interactive.enter(), |_| async move {
                        permissions::settings(
                            window,
                            page,
                            epoch,
                            invoke_args(invoke.message.payload())?,
                        )
                        .await
                    })
                }
            }
            "hex_query" | "hex_command" => {
                let query = name == "hex_query";
                let frame = if query {
                    invoke_args::<QueryArgs>(body).map(|args| args.frame)
                } else {
                    approval::native_frame(body)
                };
                let frame = match frame {
                    Ok(frame) => frame,
                    Err(e) => {
                        invoke.resolver.reject(e);
                        return true;
                    }
                };
                let lane = if query { Lane::Query } else { Lane::Command };
                respond(
                    invoke.resolver,
                    state.rpc_permit(started, lane, &frame),
                    |_| async move {
                        let state = window.state::<Desktop>();
                        if query {
                            hex_query(window.app_handle(), &state, started, page, frame).await
                        } else {
                            state.admitted_request(started, page, lane, frame).await
                        }
                    },
                )
            }
            "hex_native_command" | "hex_confirm_backend_update" => {
                let peer = state.host.current();
                respond(invoke.resolver, interactive.enter(), |_| async move {
                    let intent =
                        approval::intent(invoke.message.command(), invoke.message.payload())?;
                    approval::run(window, page, epoch, peer?, intent, started).await
                })
            }
            "hex_cli_status"
            | "hex_install_cli"
            | "hex_enable_notifications"
            | "pick_and_bind_workspace" => {
                if empty(body).is_err() {
                    invoke.resolver.reject(denied());
                    return true;
                }
                match name {
                    "hex_enable_notifications" => {
                        respond(invoke.resolver, interactive.enter(), |_| async move {
                            let state = window.state::<Desktop>();
                            state
                                .notifications
                                .enable(
                                    window.clone(),
                                    page,
                                    epoch,
                                    permissions::selection(&state)?,
                                )
                                .await
                        })
                    }
                    "pick_and_bind_workspace" => {
                        respond(invoke.resolver, interactive.enter(), |_| {
                            workspace::pick_and_bind_workspace(window, page)
                        })
                    }
                    _ => respond(invoke.resolver, state.pending.cli.enter(), |hold| {
                        native::install(window, page, name == "hex_install_cli", hold)
                    }),
                }
            }
            "hex_connection_status" => respond(
                invoke.resolver,
                events::acquire(&state.queries),
                |_| async move { hex_connection_status(&window.state::<Desktop>()).await },
            ),
            "hex_stream_subscribe" => respond(
                invoke.resolver,
                state.pending.subscribe.enter(),
                |_| async move {
                    let args = invoke_args(invoke.message.payload())?;
                    hex_stream_subscribe(window.app_handle().clone(), page, args).await
                },
            ),
            "hex_stream_unsubscribe" => respond(
                invoke.resolver,
                state.pending.unsubscribe.enter(),
                |_| async move {
                    let args: UnsubscribeArgs = invoke_args(invoke.message.payload())?;
                    window
                        .state::<Desktop>()
                        .streams
                        .unsubscribe_on(page, args.subscription_id)
                        .await
                },
            ),
            _ => return handler(invoke),
        }
        true
    }
}
