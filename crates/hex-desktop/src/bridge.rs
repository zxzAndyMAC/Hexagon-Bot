use crate::{
    Result, invalid, unavailable,
    wire::{self, Cycle, Peer},
};
use hex_protocol::{
    ClientFrame, CommandRequest, CommandResponse, ErrorCode, ProtocolError, QueryRequest,
    QueryResponse, RequestId, ServerFrame, WorkspaceScope,
};
use std::time::{Duration, Instant};
use tokio::time::timeout_at;
pub const BUDGET: Duration = Duration::from_millis(200);

pub fn urgent(frame: &ClientFrame) -> bool {
    matches!(
        frame,
        ClientFrame::Command {
            command: CommandRequest::EmergencyStopCua { .. },
            ..
        }
    )
}

// One monotonic budget, including invoke scheduling and joining a cold launch.
pub const PROBE_LIMIT: Duration = Duration::from_secs(20);

pub fn probe_deadline(frame: &ClientFrame, started: Instant) -> Option<Instant> {
    probe(frame).then(|| started + PROBE_LIMIT)
}

pub fn probe(frame: &ClientFrame) -> bool {
    matches!(
        frame,
        ClientFrame::Query {
            query: QueryRequest::FetchServiceModels { .. },
            ..
        } | ClientFrame::Command {
            command: CommandRequest::TestService { .. },
            ..
        }
    )
}

pub fn execution(frame: &ClientFrame) -> bool {
    use CommandRequest::*;
    probe(frame)
        || matches!(
            frame,
            ClientFrame::Query {
                query: QueryRequest::CheckBackendUpdate { .. },
                ..
            } | ClientFrame::Command {
                command: ConfirmBackendUpdate { .. }
                    | CompactSessionContext { .. }
                    | TriggerLookAround { .. }
                    | DispatchLookAroundSuggestion { .. }
                    | SendMessage { .. }
                    | OpenBrowserSession { .. }
                    | NavigateBrowser { .. }
                    | CaptureBrowserFrame { .. }
                    | PrepareBackendUpdate { .. },
                ..
            }
        )
}

fn reply_budget(frame: &ClientFrame) -> Duration {
    match frame {
        ClientFrame::Command {
            command: CommandRequest::NavigateBrowser { .. },
            ..
        } => Duration::from_secs(10),
        ClientFrame::Command {
            command: CommandRequest::CaptureBrowserFrame { .. },
            ..
        } => Duration::from_secs(15),
        _ if execution(frame) => Duration::from_secs(30),
        _ => wire::LIMIT,
    }
}

fn expired() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::BackendUnavailable,
        "Emergency dispatch deadline expired",
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    Query,
    Command,
}

// W15-W2A: checking the reply alone used to allow an unreviewed write
// onto the socket and only then return "unconfirmed". Exhaust the request
// enums here: a missing route costs a review, a false positive a side effect.
pub fn renderer_command(command: &CommandRequest) -> Result<()> {
    use CommandRequest::*;
    match command {
        BeginCredentialEnrollment { .. }
        | CompleteConnectorAuth {
            credential_receipt_id: Some(_),
            ..
        }
        | ConfirmBackendUpdate { .. }
        | ExecuteApprovedScmHook { .. }
        | ResolveRecoveryCheckpoint { .. }
        | ResolveNeedsYou {
            host_approval_receipt_id: Some(_),
            ..
        }
        | ResolveToolApproval {
            host_approval_receipt_id: Some(_),
            ..
        }
        | AddMcpServer {
            host_approval_receipt_id: Some(_),
            ..
        }
        | CreateSkill {
            host_approval_receipt_id: Some(_),
            ..
        }
        | UpdateAppSettings {
            host_approval_receipt_id: Some(_),
            ..
        }
        | SetSessionPermissionMode {
            host_approval_receipt_id: Some(_),
            ..
        } => Err(crate::denied()),
        _ => wire_command(command),
    }
}

fn wire_command(command: &CommandRequest) -> Result<()> {
    use CommandRequest as C;
    match command {
        C::AckCuaShortcutReady { .. } | C::BindWorkspacePath { .. } => Err(crate::denied()),
        // Only a native owner can guarantee cleanup of this private guide.
        // The D18 managed PTY commands below have no access to that socket.
        C::GuideBackend {
            action: hex_protocol::GuideAction::StartPtyLogin,
            ..
        } => Err(crate::onboard::unsupported()),
        C::AnnotateBrowserElement {
            session_id,
            frame_id,
            ..
        } => (session_id == &frame_id.session_id)
            .then_some(())
            .ok_or_else(invalid),
        C::DispatchBrowserInput { session_id, action } => (session_id
            == &crate::pair::input_frame(action).session_id)
            .then_some(())
            .ok_or_else(invalid),
        C::UnbindWorkspace { .. }
        | C::CreateSession { .. }
        | C::BindWorkspace { .. }
        | C::SwitchWorkspace { .. }
        | C::DetachWorkspace { .. }
        | C::SendMessage { .. }
        | C::CancelTurn { .. }
        | C::SwitchTurnBackend { .. }
        | C::UpsertBot { .. }
        | C::DeleteBot { .. }
        | C::UpdateBotSoul { .. }
        | C::PolishBotSoul { .. }
        | C::UpsertGroup { .. }
        | C::DeleteGroup { .. }
        | C::UpsertFallbackChain { .. }
        | C::DeleteFallbackChain { .. }
        | C::StartComposeDraft { .. }
        | C::ConfirmComposeDraft { .. }
        | C::CancelComposerDraft { .. }
        | C::UpsertMemory { .. }
        | C::SetMemoryPinned { .. }
        | C::DeleteMemory { .. }
        | C::UndoDeleteMemory { .. }
        | C::ProbeAllBackends { .. }
        | C::GuideBackend { .. }
        | C::BindBackendCredential { .. }
        | C::EmergencyStopCua { .. }
        | C::ControlCuaRun { .. }
        | C::SetDebugLogging { .. }
        | C::ExportDebugBundle { .. }
        | C::ClearDebugLogs { .. }
        | C::OpenBrowserSession { .. }
        | C::CloseBrowserSession { .. }
        | C::NavigateBrowser { .. }
        | C::CaptureBrowserFrame { .. }
        | C::CreateManagedWorktree { .. }
        | C::SwitchWorktreeBranch { .. }
        | C::ReclaimManagedWorktree { .. }
        | C::PrepareScmHookPlan { .. }
        | C::ExecuteApprovedScmHook { .. }
        | C::ControlMcpServer { .. }
        | C::BindBotSkill { .. }
        | C::UnbindBotSkill { .. }
        | C::StartPtySession { .. }
        | C::WritePtyInput { .. }
        | C::ResizePtySession { .. }
        | C::TerminatePtySession { .. }
        | C::ResolveRecoveryCheckpoint { .. } => Ok(()),
        C::PrepareService { .. }
        | C::BeginCredentialEnrollment { .. }
        | C::CreateService { .. }
        | C::UpdateService { .. }
        | C::SetServiceEnabled { .. }
        | C::DeleteService { .. }
        | C::TestService { .. }
        | C::SetBackgroundUtilityRoute { .. }
        | C::SelectTurnModel { .. }
        | C::SetKeepAwakeMode { .. }
        | C::PrepareBackendUpdate { .. }
        | C::ConfirmBackendUpdate { .. }
        | C::AddProject { .. }
        | C::UpdateProject { .. }
        | C::RemoveProject { .. }
        | C::PrepareConnectorAuth { .. }
        | C::CompleteConnectorAuth { .. }
        | C::DisconnectConnector { .. }
        | C::UpdateLookAroundConfig { .. }
        | C::TriggerLookAround { .. }
        | C::DispatchLookAroundSuggestion { .. }
        | C::ResolveNeedsYou { .. }
        | C::ReviewProposedPlan { .. }
        | C::RevertTurnCheckpoint { .. }
        | C::CompactSessionContext { .. }
        | C::WriteWorkspaceFile { .. } => Ok(()),
        C::UpdateSessionMeta { .. }
        | C::SetSessionPermissionMode { .. }
        | C::HandoffSession { .. }
        | C::ResolveToolApproval { .. }
        | C::SetContextPolicy { .. }
        | C::UploadAvatar { .. }
        | C::DeleteAvatar { .. }
        | C::SetImageGenerationRoute { .. }
        | C::GenerateAvatar { .. }
        | C::UpdateAppSettings { .. }
        | C::AddMcpServer { .. }
        | C::RemoveMcpServer { .. }
        | C::CreateSkill { .. }
        | C::DedupeMemories { .. } => Err(crate::onboard::unsupported()),
    }
}

impl Lane {
    pub fn validate(self, frame: &ClientFrame) -> Result<&RequestId> {
        use QueryRequest as Q;
        let (lane, id) = match frame {
            ClientFrame::Command {
                command,
                request_id,
            } => {
                wire_command(command)?;
                (Self::Command, request_id)
            }
            ClientFrame::Query { query, request_id } => match query {
                Q::ReadBrowserFrameChunk {
                    session_id,
                    max_bytes,
                    offset,
                    ..
                } => {
                    if session_id.as_str().is_empty()
                        || !(1..=hex_protocol::MAX_BROWSER_FRAME_CHUNK_BYTES)
                            .contains(&max_bytes.get())
                        || offset.checked_add(1).is_none()
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ProtocolInfo
                | Q::ListBoundWorkspaces
                | Q::ListSessions { .. }
                | Q::LoadSession { .. }
                | Q::ListBots
                | Q::GetBot { .. }
                | Q::ListGroups
                | Q::GetGroup { .. }
                | Q::ListFallbackChains
                | Q::QueryMemories { .. }
                | Q::ListBackends { .. }
                | Q::GetUsageReport { .. }
                | Q::ExportUsageReport { .. }
                | Q::GetCuaRun { .. }
                | Q::CuaGlobalSnapshot
                | Q::DebugLogStatus
                | Q::GetBrowserFrameSummary { .. }
                | Q::GetBrowserDiagnostics { .. }
                | Q::ListWorktrees { .. }
                | Q::FetchGitHubSummary { .. }
                | Q::ListMcpServers { .. }
                | Q::ListSkills { .. }
                | Q::GetUpgradeStatus
                | Q::ListRecoveryCheckpoints { .. } => (Self::Query, request_id),
                Q::ListProviderPresets
                | Q::ListServices
                | Q::GetService { .. }
                | Q::FetchServiceModels { .. }
                | Q::ListAgentOptions { .. }
                | Q::GetQuotaWindows { .. }
                | Q::GetKeepAwake
                | Q::CheckBackendUpdate { .. }
                | Q::ListProjects { .. }
                | Q::ListConnectors
                | Q::ListLookAroundSuggestions { .. }
                | Q::ListNeedsYou { .. }
                | Q::GetTurnDiff { .. }
                | Q::ListWorkspaceFiles { .. }
                | Q::ReadWorkspaceFile { .. } => (Self::Query, request_id),
                Q::ReadAttachmentPreview { .. } | Q::ReadAvatar { .. } | Q::GetAppSettings => {
                    return Err(crate::onboard::unsupported());
                }
            },
            _ => return Err(invalid()),
        };
        let valid = match frame {
            ClientFrame::Command { command, .. } => crate::v3::valid_command(command),
            ClientFrame::Query { query, .. } => crate::v3::valid_query(query),
            _ => false,
        };
        (lane == self && !id.as_str().trim().is_empty() && valid)
            .then_some(id)
            .ok_or_else(invalid)
    }

    // No write queue or retry. A broken write may have reached the daemon.
    pub async fn call(self, peer: &Peer, frame: &ClientFrame) -> Result<ServerFrame> {
        self.call_at(peer, frame, Instant::now(), None).await
    }

    pub async fn call_at(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        started: Instant,
        cycle: Option<&Cycle>,
    ) -> Result<ServerFrame> {
        let id = self.validate(frame)?;
        self.dispatch(peer, frame, id, started, cycle, &|| true)
            .await
    }

    pub async fn authorized(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<ServerFrame> {
        let id = self.validate(frame)?;
        self.dispatch(peer, frame, id, Instant::now(), None, valid)
            .await
    }

    // The owner of the cancellation race must also own the write marker.
    // Authentication, epoch Ping and private onboarding are not this command.
    async fn dispatch(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        id: &RequestId,
        started: Instant,
        cycle: Option<&Cycle>,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<ServerFrame> {
        let deadline = probe_deadline(frame, started);
        if deadline.is_some_and(|end| Instant::now() >= end) {
            return Err(unavailable());
        }
        let mut written = false;
        let result = tokio::select! {
            biased;
            _ = peer.ended() => return Err(self.stale(written)),
            _ = tokio::time::sleep_until(deadline.unwrap_or(started).into()), if deadline.is_some() => return Err(self.stale(written)),
            // An old native shortcut cycle may never confirm a fresh stop.
            _ = async {
                if let Some(cycle) = cycle { cycle.retired().await; }
                else { std::future::pending::<()>().await; }
            } => return Err(unconfirmed()),
            result = self.exchange(peer, frame, id, (started, cycle), &mut written,valid) => result,
        };
        if (!peer.live() || cycle.is_some_and(|c| !c.active())) && result.is_ok() {
            return Err(self.stale(written));
        }
        result
    }

    fn stale(self, written: bool) -> ProtocolError {
        if written && self == Self::Command {
            unconfirmed()
        } else {
            unavailable()
        }
    }

    async fn exchange(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        id: &RequestId,
        (started, cycle): (Instant, Option<&Cycle>),
        written: &mut bool,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<ServerFrame> {
        let mut lease;
        let mut stop;
        let io = if urgent(frame) {
            let deadline = started + BUDGET;
            if Instant::now() >= deadline {
                return Err(expired());
            }
            let io = peer.transport(
                timeout_at(deadline.into(), peer.connect())
                    .await
                    .map_err(|_| expired())?,
            )?;
            // No timer-driven retry. A partial frame cannot be dispatched as a command.
            let data = wire::encode(frame)?;
            let mut rest = data.as_slice();
            while !rest.is_empty() {
                timeout_at(deadline.into(), io.writable())
                    .await
                    .map_err(|_| expired())?
                    .map_err(|_| unavailable())?;
                let result = peer
                    .try_live_write(cycle, || {
                        if Instant::now() >= deadline {
                            return Err(std::io::ErrorKind::TimedOut.into());
                        }
                        io.try_write(rest)
                    })
                    .ok_or_else(unconfirmed)?;
                match result {
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Err(expired()),
                    Ok(0) => return peer.transport(Err(unavailable())),
                    Ok(n) => {
                        *written = true;
                        rest = &rest[n..];
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Err(_) => {
                        peer.end(wire::End::Lost);
                        return Err(unconfirmed());
                    }
                }
            }
            if Instant::now() > deadline {
                return Err(unconfirmed());
            }
            stop = io;
            lease = None;
            &mut stop
        } else {
            let mut link = peer.lease(frame).await?;
            if matches!(
                frame,
                ClientFrame::Command {
                    command: CommandRequest::BindWorkspacePath { .. },
                    ..
                }
            ) {
                let (_, epoch) = crate::host::ping_on(&mut link.io).await?;
                peer.check_epoch(epoch)?;
            }
            if let Err(e) = crate::onboard::prepare(peer, &mut link.io, frame).await {
                if matches!(e.code, ErrorCode::Unsupported | ErrorCode::Unauthorized) {
                    link.park();
                }
                return Err(e);
            }
            let data = match wire::encode(frame) {
                Ok(data) => data,
                Err(e) => {
                    link.park();
                    return Err(e);
                }
            };
            let deadline = probe_deadline(frame, started);
            let in_time = || deadline.is_none_or(|end| Instant::now() < end);
            if let Err(e) = peer
                .send_tracked(&link.io, &data, written, &|| in_time() && valid())
                .await
            {
                if e.code == ErrorCode::Unauthorized {
                    link.isolate();
                }
                if !in_time() {
                    return Err(self.stale(*written));
                }
                return Err(if *written && self == Self::Command {
                    unconfirmed()
                } else {
                    e
                });
            }
            lease = Some(link);
            &mut lease.as_mut().ok_or_else(unavailable)?.io
        };
        let deadline =
            probe_deadline(frame, started).unwrap_or_else(|| Instant::now() + reply_budget(frame));
        let result = timeout_at(deadline.into(), wire::receive_rpc(io))
            .await
            .map_err(|_| unavailable())
            .and_then(|r| peer.transport(r));
        let park = || {
            if let Some(link) = lease {
                link.park();
            }
        };
        match result {
            Ok(mut reply) => match (&mut reply, frame) {
                (
                    ServerFrame::QueryResult { request_id, result },
                    ClientFrame::Query { query, .. },
                ) if request_id == id && crate::pair::query(query, result) => {
                    match result {
                        QueryResponse::ProtocolInfo { info, .. } => {
                            peer.check_epoch(info.daemon_instance_epoch)?
                        }
                        QueryResponse::CuaGlobalSnapshot { snapshot } => {
                            peer.check_epoch(snapshot.instance_epoch)?
                        }
                        _ => {}
                    }
                    park();
                    Ok(reply)
                }
                (
                    ServerFrame::CommandAck { request_id, result },
                    ClientFrame::Command { command, .. },
                ) if request_id == id && crate::pair::command(command, result) => {
                    park();
                    if let CommandResponse::BackendUpdateConfirmed {
                        plan_id,
                        backend_id,
                        ..
                    } = result
                        && !peer
                            .plan(plan_id)
                            .is_some_and(|p| p.backend_id == *backend_id)
                    {
                        return Err(unconfirmed());
                    }
                    crate::workspace::redact_details(result);
                    Ok(reply)
                }
                (
                    ServerFrame::Error {
                        request_id: Some(r),
                        subscription_id: None,
                        error,
                    },
                    _,
                ) if r == id => {
                    park();
                    Err(crate::workspace::diagnostic(frame, error.clone()))
                }
                _ if matches!(self, Self::Command) => Err(unconfirmed()),
                _ => Err(invalid()),
            },
            Err(e) if e.code == ErrorCode::Unsupported => {
                park();
                Err(e)
            }
            Err(_) if matches!(self, Self::Command) => Err(unconfirmed()),
            Err(e) => Err(e),
        }
    }
}

// Native callers must already own the guide and provide a consumer.
pub(crate) async fn open_guide(peer: &Peer, backend_id: hex_protocol::BackendId) -> Result<()> {
    let id = RequestId::new(uuid::Uuid::now_v7().to_string());
    let frame = ClientFrame::Command {
        request_id: id.clone(),
        command: CommandRequest::GuideBackend {
            backend_id,
            action: hex_protocol::GuideAction::StartPtyLogin,
        },
    };
    Lane::Command
        .dispatch(peer, &frame, &id, Instant::now(), None, &|| true)
        .await?;
    Ok(())
}

// This private host route alone can send a path. Ping on the very same
// socket before dispatch, then reconcile the grant against the app registry.
pub async fn bind(peer: &Peer, raw: &str) -> Result<WorkspaceScope> {
    #[cfg(hex_native_fixture)]
    record_gesture(raw)?;
    let id = RequestId::new(uuid::Uuid::now_v7().to_string());
    let frame = ClientFrame::Command {
        request_id: id.clone(),
        command: CommandRequest::BindWorkspacePath {
            raw_path: raw.into(),
        },
    };
    let reply = Lane::Command
        .dispatch(peer, &frame, &id, Instant::now(), None, &|| true)
        .await?;
    let ServerFrame::CommandAck {
        result: CommandResponse::WorkspaceBound { scope },
        ..
    } = reply
    else {
        return Err(unconfirmed());
    };
    verify_grant(peer, &scope)
        .await
        .map_err(|_| unconfirmed())?;
    Ok(scope)
}

pub async fn verify_grant(peer: &Peer, scope: &WorkspaceScope) -> Result<WorkspaceScope> {
    if !crate::pair::bound(scope) {
        return Err(crate::denied());
    }
    let list = ClientFrame::Query {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        query: QueryRequest::ListBoundWorkspaces,
    };
    match Lane::Query.call(peer, &list).await? {
        ServerFrame::QueryResult {
            result: QueryResponse::BoundWorkspaces { workspaces },
            ..
        } if peer.live() => workspaces
            .into_iter()
            .find(|other| crate::pair::same_scope(scope, other))
            .ok_or_else(crate::denied),
        _ => Err(crate::denied()),
    }
}

pub fn unconfirmed() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::UnknownSideEffectInFlight,
        "Command outcome unconfirmed",
    )
}

pub fn emergency() -> ClientFrame {
    ClientFrame::Command {
        request_id: RequestId::new(uuid::Uuid::now_v7().to_string()),
        command: CommandRequest::EmergencyStopCua { session_id: None },
    }
}

pub fn error_frame(request: &ClientFrame, error: ProtocolError) -> ServerFrame {
    ServerFrame::Error {
        request_id: Lane::Command.validate(request).ok().cloned(),
        subscription_id: None,
        error,
    }
}

// Only compiled into tests/embedded.py's disposable probe. Use the UUID
// parent of the selected fixture directory to correlate even a late bind.
#[cfg(hex_native_fixture)]
fn record_gesture(raw: &str) -> Result<()> {
    use std::{io::Write, path::Path};
    let marker = Path::new(raw)
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .and_then(|name| uuid::Uuid::parse_str(name).ok())
        .map_or_else(|| "unexpected".to_owned(), |id| id.to_string());
    let home = std::env::var_os("HOME").ok_or_else(unavailable)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(&home).join("binds"))
        .and_then(|mut f| f.write_all(format!("{marker}\n").as_bytes()))
        .map_err(|_| unavailable())
}

#[cfg(test)]
mod w32a_tests {
    use super::renderer_command;
    use hex_protocol::{
        AppSettingsPatch, ApprovalReceiptId, CommandRequest, ErrorCode, McpServerTransportSpec,
        SessionId, SessionPermissionMode, SkillScope, ToolApprovalId, ToolApprovalResolution,
    };

    #[test]
    fn renderer_command_rejects_forged_w32a_host_approval_receipts() {
        let receipt = Some(ApprovalReceiptId::new("forged-receipt"));
        let cmds = [
            CommandRequest::ResolveToolApproval {
                session_id: SessionId::new("s-1"),
                approval_id: ToolApprovalId::new("ap-1"),
                resolution: ToolApprovalResolution::ApprovedOnce,
                note: None,
                host_approval_receipt_id: receipt.clone(),
            },
            CommandRequest::AddMcpServer {
                name: "mcp".into(),
                transport: McpServerTransportSpec::StreamableHttp {
                    endpoint_url: "https://example.invalid".into(),
                },
                workspace_scope_id: None,
                shared_across_sessions: false,
                idle_timeout_ms: None,
                max_rss_bytes: None,
                secret_refs: Vec::new(),
                host_approval_receipt_id: receipt.clone(),
            },
            CommandRequest::CreateSkill {
                name: "skill".into(),
                trigger_description: "desc".into(),
                scope: SkillScope::Global,
                body_markdown: "# skill".into(),
                slash_command: None,
                lifecycle_hook: None,
                host_approval_receipt_id: receipt.clone(),
            },
            CommandRequest::UpdateAppSettings {
                patch: AppSettingsPatch::default(),
                host_approval_receipt_id: receipt.clone(),
            },
            CommandRequest::SetSessionPermissionMode {
                session_id: SessionId::new("s-1"),
                mode: SessionPermissionMode::FullAutonomy,
                host_approval_receipt_id: receipt,
            },
        ];
        for cmd in &cmds {
            assert!(matches!(
                renderer_command(cmd),
                Err(ref err) if err.code == ErrorCode::Unauthorized
            ));
        }
    }
}
