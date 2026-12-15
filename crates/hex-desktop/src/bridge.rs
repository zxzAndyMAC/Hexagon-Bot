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

// W33A §1.3: SteerTurn & RevertTurnHunk MUST NOT enter execution() (30s slow lane);
// they stay on the 10s zero-blocking control bucket alongside CancelTurn & RevertTurnCheckpoint.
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
                    | ForkSession { .. }
                    | EditAndRegenerate { .. }
                    | RetryLastTurn { .. }
                    | HandoffSession { .. }
                    | GenerateAvatar { .. }
                    | UploadAvatar { .. }
                    | DedupeMemories { .. }
                    | OpenBrowserSession { .. }
                    | NavigateBrowser { .. }
                    | CaptureBrowserFrame { .. }
                    | PrepareBackendUpdate { .. },
                ..
            }
        )
}

pub(crate) fn reply_budget(frame: &ClientFrame) -> Duration {
    match frame {
        ClientFrame::Command {
            command: CommandRequest::GenerateAvatar { .. },
            ..
        } => Duration::from_secs(190),
        ClientFrame::Command {
            command: CommandRequest::NavigateBrowser { .. },
            ..
        } => Duration::from_secs(10),
        ClientFrame::Command {
            command:
                CommandRequest::CaptureBrowserFrame { .. } | CommandRequest::UploadAvatar { .. },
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

mod validation;
pub use validation::renderer_command;

pub async fn active_session(peer: &Peer, sid: &hex_protocol::SessionId, limit: u32) -> bool {
    crate::approval::v7(sid.as_str())
        && matches!(
        query(peer,QueryRequest::LoadSession{session_id:sid.clone(),since_seq:None,limit:Some(limit)}).await,
        Ok(QueryResponse::SessionLoaded{snapshot}) if !snapshot.summary.archived)
}

pub async fn query(peer: &crate::wire::Peer, query: QueryRequest) -> Result<QueryResponse> {
    let frame = ClientFrame::Query {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        query,
    };
    match Lane::Query.call(peer, &frame).await? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        _ => Err(crate::denied()),
    }
}

impl Lane {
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
        self.dispatch(peer, frame, id, (started, cycle), None, &|| true)
            .await
    }

    pub async fn authorized(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        deadline: Option<Instant>,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<ServerFrame> {
        let id = self.validate(frame)?;
        self.dispatch(peer, frame, id, (Instant::now(), None), deadline, valid)
            .await
    }

    // The owner of the cancellation race must also own the write marker.
    // Authentication, epoch Ping and private onboarding are not this command.
    async fn dispatch(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        id: &RequestId,
        (started, cycle): (Instant, Option<&Cycle>),
        deadline: Option<Instant>,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<ServerFrame> {
        let deadline = deadline.or_else(|| probe_deadline(frame, started));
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
            result = self.exchange(peer, frame, id, (started, cycle, deadline), &mut written, valid) => result,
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
        (started, cycle, deadline): (Instant, Option<&Cycle>, Option<Instant>),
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
            if deadline.is_some() {
                // A local probe timeout also isolates its GetService reads.
                link.isolate();
            }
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
        let deadline = match deadline {
            Some(end) if probe(frame) => end,
            _ => Instant::now() + reply_budget(frame),
        };
        let result = match timeout_at(deadline.into(), wire::receive_rpc(io)).await {
            Ok(reply) => peer.transport(reply),
            Err(_) => {
                if let Some(link) = &mut lease
                    && execution(frame)
                {
                    link.isolate();
                }
                Err(unavailable())
            }
        };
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
        .dispatch(peer, &frame, &id, (Instant::now(), None), None, &|| true)
        .await?;
    Ok(())
}

// This private host route alone can send a path. Ping on the very same
// socket before dispatch, then reconcile the grant against the app registry.
pub async fn bind(
    peer: &Peer,
    raw: &str,
    valid: &(dyn Fn() -> bool + Sync),
) -> Result<WorkspaceScope> {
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
        .dispatch(peer, &frame, &id, (Instant::now(), None), None, valid)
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

    #[test]
    fn w32b1_execution_lane_and_validation_boundaries() {
        use super::{Lane, execution};
        use hex_protocol::{
            ClientFrame, CommandId, GroupId, GroupTaskId, GroupTaskPriority, GroupTaskStatus,
            MAX_GROUP_TASK_PAGE_LIMIT, MAX_HISTORY_SEARCH_LIMIT, MAX_HISTORY_SEARCH_OFFSET,
            MAX_MEDIA_CHUNK_BYTES, QueryRequest, RequestId, SafeU64,
        };

        let cmd_frame = |command| ClientFrame::Command {
            request_id: RequestId::new("req-w32b1"),
            command,
        };
        let query_frame = |query| ClientFrame::Query {
            request_id: RequestId::new("req-w32b1-q"),
            query,
        };

        let edit_cmd = CommandRequest::EditAndRegenerate {
            command_id: CommandId::new("c-1"),
            session_id: SessionId::new("s-1"),
            target_user_seq: SafeU64::from_u32(2),
            new_text: "Updated prompt".into(),
            reply_target: None,
            mentions: Vec::new(),
            attachment_tokens: Vec::new(),
        };
        let retry_cmd = CommandRequest::RetryLastTurn {
            command_id: CommandId::new("c-2"),
            session_id: SessionId::new("s-1"),
        };
        let fork_cmd = CommandRequest::ForkSession {
            command_id: CommandId::new("c-3"),
            source_session_id: SessionId::new("s-1"),
            up_to_seq: SafeU64::from_u32(2),
            title: Some("Fork".into()),
        };
        let create_task = CommandRequest::CreateGroupTask {
            group_id: GroupId::new("g-1"),
            session_id: None,
            title: "Ship contract".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec!["src/main.rs".into()],
        };

        assert!(execution(&cmd_frame(edit_cmd.clone())));
        assert!(execution(&cmd_frame(retry_cmd.clone())));
        assert!(execution(&cmd_frame(fork_cmd.clone())));
        assert!(!execution(&cmd_frame(create_task.clone())));

        assert!(renderer_command(&edit_cmd).is_ok());
        assert!(renderer_command(&retry_cmd).is_ok());
        assert!(renderer_command(&fork_cmd).is_ok());
        assert!(renderer_command(&create_task).is_ok());

        // Reject invalid parameters fail-closed.
        let bad_task_path = CommandRequest::CreateGroupTask {
            group_id: GroupId::new("g-1"),
            session_id: None,
            title: "Ship contract".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: vec![".env".into()],
        };
        assert!(matches!(
            renderer_command(&bad_task_path),
            Err(ref err) if err.code == ErrorCode::InvalidFrame
        ));
        let bad_edit_seq = CommandRequest::EditAndRegenerate {
            command_id: CommandId::new("c-1"),
            session_id: SessionId::new("s-1"),
            target_user_seq: SafeU64::ZERO,
            new_text: "Updated prompt".into(),
            reply_target: None,
            mentions: Vec::new(),
            attachment_tokens: Vec::new(),
        };
        assert!(matches!(
            renderer_command(&bad_edit_seq),
            Err(ref err) if err.code == ErrorCode::InvalidFrame
        ));
        let bad_delete_rev = CommandRequest::DeleteGroupTask {
            task_id: GroupTaskId::new("t-1"),
            expected_rev: SafeU64::ZERO,
        };
        assert!(matches!(
            renderer_command(&bad_delete_rev),
            Err(ref err) if err.code == ErrorCode::InvalidFrame
        ));

        // Query bounds validation.
        assert!(
            Lane::Query
                .validate(&query_frame(QueryRequest::ListGroupTasks {
                    group_id: Some(GroupId::new("g-1")),
                    session_id: None,
                    include_closed: false,
                    limit: Some(MAX_GROUP_TASK_PAGE_LIMIT),
                    offset: Some(0),
                }))
                .is_ok()
        );
        assert!(
            Lane::Query
                .validate(&query_frame(QueryRequest::ListGroupTasks {
                    group_id: None,
                    session_id: None,
                    include_closed: false,
                    limit: Some(MAX_GROUP_TASK_PAGE_LIMIT + 1),
                    offset: None,
                }))
                .is_err()
        );
        assert!(
            Lane::Query
                .validate(&query_frame(QueryRequest::SearchHistory {
                    query: "权限".into(),
                    session_id: None,
                    workspace_scope_id: None,
                    include_archived: false,
                    limit: Some(MAX_HISTORY_SEARCH_LIMIT),
                    offset: Some(MAX_HISTORY_SEARCH_OFFSET),
                }))
                .is_ok()
        );
        assert!(
            Lane::Query
                .validate(&query_frame(QueryRequest::SearchHistory {
                    query: "a".repeat(257),
                    session_id: None,
                    workspace_scope_id: None,
                    include_archived: false,
                    limit: None,
                    offset: None,
                }))
                .is_err()
        );
        assert!(
            Lane::Query
                .validate(&query_frame(QueryRequest::ExportSessionMarkdown {
                    session_id: SessionId::new("s-1"),
                    include_tool_summaries: false,
                    offset: Some(SafeU64::ZERO),
                    max_bytes: Some(SafeU64::from_u32(MAX_MEDIA_CHUNK_BYTES as u32)),
                }))
                .is_ok()
        );
        assert!(
            Lane::Query
                .validate(&query_frame(QueryRequest::ExportSessionMarkdown {
                    session_id: SessionId::new("s-1"),
                    include_tool_summaries: false,
                    offset: None,
                    max_bytes: Some(SafeU64::from_u32(MAX_MEDIA_CHUNK_BYTES as u32 + 1)),
                }))
                .is_err()
        );
        assert!(
            Lane::Query
                .validate(&query_frame(QueryRequest::GetWorkspaceContextPolicy {
                    session_id: SessionId::new("s-1"),
                }))
                .is_ok()
        );
    }
}

#[cfg(test)]
mod w33a_tests {
    use super::{Lane, execution, renderer_command, reply_budget};
    use crate::{pair, wire};
    use hex_protocol::{
        AttachmentToken, ClientFrame, CommandRequest, CommandResponse, DiffAnnotationRef,
        DiffAnnotationSide, ErrorCode, MAX_DIFF_ANNOTATION_COMMENT_BYTES,
        MAX_DIFF_ANNOTATION_PATH_BYTES, MAX_DIFF_ANNOTATIONS_PER_MESSAGE,
        MAX_STEER_ATTACHMENT_TOKENS, MAX_STEER_TEXT_BYTES, RequestId, SafeU64, SessionId,
        Sha256Hex, SteerDisposition, TurnId,
    };

    fn v7_session() -> SessionId {
        SessionId::new(uuid::Uuid::now_v7().to_string())
    }

    fn v7_turn() -> TurnId {
        TurnId::new(uuid::Uuid::now_v7().to_string())
    }

    fn valid_sha() -> Sha256Hex {
        Sha256Hex::new("a".repeat(64))
    }

    fn cmd_frame(command: CommandRequest) -> ClientFrame {
        ClientFrame::Command {
            request_id: RequestId::new("req-w33a"),
            command,
        }
    }

    fn valid_annotation() -> DiffAnnotationRef {
        DiffAnnotationRef {
            rel_path: "crates/hex-protocol/src/frames.rs".into(),
            hunk_id: Some("hunk-0".into()),
            side: DiffAnnotationSide::New,
            start_line: 10,
            end_line: 12,
            comment: "Keep outer envelope as the sole request correlation carrier.\n\tNo duplicate command_id.".into(),
        }
    }

    fn send_with_annotations(diff_annotations: Vec<DiffAnnotationRef>) -> CommandRequest {
        CommandRequest::SendMessage {
            session_id: v7_session(),
            text: "Please apply review comments.".into(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations,
        }
    }

    #[test]
    fn w33a_steer_and_revert_hunk_stay_in_10s_control_bucket() {
        let steer = cmd_frame(CommandRequest::SteerTurn {
            session_id: v7_session(),
            turn_id: v7_turn(),
            text: "Focus on minimal additive diff.".into(),
            attachment_tokens: Vec::new(),
        });
        let revert = cmd_frame(CommandRequest::RevertTurnHunk {
            session_id: v7_session(),
            turn_id: v7_turn(),
            rel_path: "crates/hex-protocol/src/session.rs".into(),
            hunk_index: 0,
            expected_sha256: valid_sha(),
        });

        assert!(!execution(&steer));
        assert_eq!(reply_budget(&steer), wire::LIMIT);
        assert!(!execution(&revert));
        assert_eq!(reply_budget(&revert), wire::LIMIT);
    }

    #[test]
    fn w33a_steer_turn_validation_accepts_valid_and_rejects_invalid() {
        let sid = v7_session();
        let tid = v7_turn();
        let ok_cmd = CommandRequest::SteerTurn {
            session_id: sid.clone(),
            turn_id: tid.clone(),
            text: "x".repeat(MAX_STEER_TEXT_BYTES),
            attachment_tokens: (0..MAX_STEER_ATTACHMENT_TOKENS)
                .map(|i| AttachmentToken::new(format!("tok_{i}")))
                .collect(),
        };
        assert!(renderer_command(&ok_cmd).is_ok());
        assert!(Lane::Command.validate(&cmd_frame(ok_cmd)).is_ok());

        let invalid_cases = [
            // Non-UUIDv7 session_id
            CommandRequest::SteerTurn {
                session_id: SessionId::new("not-a-uuidv7"),
                turn_id: tid.clone(),
                text: "steer".into(),
                attachment_tokens: Vec::new(),
            },
            // Non-UUIDv7 turn_id (UUIDv4 rejected)
            CommandRequest::SteerTurn {
                session_id: sid.clone(),
                turn_id: TurnId::new("550e8400-e29b-41d4-a716-446655440000"),
                text: "steer".into(),
                attachment_tokens: Vec::new(),
            },
            // Blank text
            CommandRequest::SteerTurn {
                session_id: sid.clone(),
                turn_id: tid.clone(),
                text: "   \n\t ".into(),
                attachment_tokens: Vec::new(),
            },
            // Oversized text (> 32 KiB)
            CommandRequest::SteerTurn {
                session_id: sid.clone(),
                turn_id: tid.clone(),
                text: "x".repeat(MAX_STEER_TEXT_BYTES + 1),
                attachment_tokens: Vec::new(),
            },
            // Too many attachment tokens (> 8)
            CommandRequest::SteerTurn {
                session_id: sid.clone(),
                turn_id: tid.clone(),
                text: "steer".into(),
                attachment_tokens: (0..=MAX_STEER_ATTACHMENT_TOKENS)
                    .map(|i| AttachmentToken::new(format!("tok_{i}")))
                    .collect(),
            },
            // Blank attachment token
            CommandRequest::SteerTurn {
                session_id: sid,
                turn_id: tid,
                text: "steer".into(),
                attachment_tokens: vec![AttachmentToken::new("   ")],
            },
        ];
        for bad in &invalid_cases {
            assert!(matches!(
                renderer_command(bad),
                Err(ref err) if err.code == ErrorCode::InvalidFrame
            ));
        }
    }

    #[test]
    fn w33a_revert_turn_hunk_validation_blocks_traversal_and_bad_sha() {
        let sid = v7_session();
        let tid = v7_turn();
        let ok_cmd = CommandRequest::RevertTurnHunk {
            session_id: sid.clone(),
            turn_id: tid.clone(),
            rel_path: "crates/hex-desktop/src/bridge/validation.rs".into(),
            hunk_index: 2,
            expected_sha256: valid_sha(),
        };
        assert!(renderer_command(&ok_cmd).is_ok());
        assert!(Lane::Command.validate(&cmd_frame(ok_cmd)).is_ok());

        let too_long_path = format!("a/{}.rs", "b".repeat(MAX_DIFF_ANNOTATION_PATH_BYTES));
        let bad_paths = [
            "",
            "/etc/passwd",
            "src/",
            "../secret.rs",
            "src/../secret.rs",
            "./src/lib.rs",
            "src//lib.rs",
            "src\\lib.rs",
            "src/\0lib.rs",
            "src/\nlib.rs",
            ".env",
            "config/.env.local",
            ".git/config",
            "certs/server.pem",
            too_long_path.as_str(),
        ];
        for path in bad_paths {
            let bad = CommandRequest::RevertTurnHunk {
                session_id: sid.clone(),
                turn_id: tid.clone(),
                rel_path: path.into(),
                hunk_index: 0,
                expected_sha256: valid_sha(),
            };
            assert!(
                matches!(
                    renderer_command(&bad),
                    Err(ref err) if err.code == ErrorCode::InvalidFrame
                ),
                "expected invalid rel_path `{path:?}` to be rejected"
            );
        }

        let bad_shas = [
            String::new(),
            "a".repeat(63),
            "a".repeat(65),
            "A".repeat(64),
            "g".repeat(64),
        ];
        for sha in bad_shas {
            let bad = CommandRequest::RevertTurnHunk {
                session_id: sid.clone(),
                turn_id: tid.clone(),
                rel_path: "src/lib.rs".into(),
                hunk_index: 0,
                expected_sha256: Sha256Hex::new(sha),
            };
            assert!(matches!(
                renderer_command(&bad),
                Err(ref err) if err.code == ErrorCode::InvalidFrame
            ));
        }

        // Non-UUIDv7 IDs rejected
        let bad_sid = CommandRequest::RevertTurnHunk {
            session_id: SessionId::new("legacy-id"),
            turn_id: tid,
            rel_path: "src/lib.rs".into(),
            hunk_index: 0,
            expected_sha256: valid_sha(),
        };
        assert!(matches!(
            renderer_command(&bad_sid),
            Err(ref err) if err.code == ErrorCode::InvalidFrame
        ));
    }

    #[test]
    fn w33a_send_message_diff_annotations_validation_bounds() {
        // Empty and up to 16 valid annotations pass.
        assert!(renderer_command(&send_with_annotations(Vec::new())).is_ok());
        let max_valid: Vec<DiffAnnotationRef> = (0..MAX_DIFF_ANNOTATIONS_PER_MESSAGE)
            .map(|_| valid_annotation())
            .collect();
        assert!(renderer_command(&send_with_annotations(max_valid.clone())).is_ok());

        // Exact 1_024 B comment passes.
        let mut exact_comment = valid_annotation();
        exact_comment.comment = "c".repeat(MAX_DIFF_ANNOTATION_COMMENT_BYTES);
        assert!(renderer_command(&send_with_annotations(vec![exact_comment])).is_ok());

        // 17 annotations (> 16) rejected.
        let mut too_many = max_valid;
        too_many.push(valid_annotation());
        assert!(matches!(
            renderer_command(&send_with_annotations(too_many)),
            Err(ref err) if err.code == ErrorCode::InvalidFrame
        ));

        // Invalid annotation cases.
        let mut bad_path = valid_annotation();
        bad_path.rel_path = "../escape.rs".into();
        let mut bad_start = valid_annotation();
        bad_start.start_line = 0;
        let mut bad_range = valid_annotation();
        bad_range.start_line = 20;
        bad_range.end_line = 19;
        let mut blank_comment = valid_annotation();
        blank_comment.comment = "   ".into();
        let mut overlong_comment = valid_annotation();
        overlong_comment.comment = "c".repeat(MAX_DIFF_ANNOTATION_COMMENT_BYTES + 1);
        let mut nul_comment = valid_annotation();
        nul_comment.comment = "bad\0comment".into();
        let mut esc_comment = valid_annotation();
        esc_comment.comment = "bad\x1bcomment".into();
        let mut cr_comment = valid_annotation();
        cr_comment.comment = "bad\rcomment".into();
        let mut bad_hunk_id = valid_annotation();
        bad_hunk_id.hunk_id = Some("hunk\0bad".into());

        for ann in [
            bad_path,
            bad_start,
            bad_range,
            blank_comment,
            overlong_comment,
            nul_comment,
            esc_comment,
            cr_comment,
            bad_hunk_id,
        ] {
            assert!(matches!(
                renderer_command(&send_with_annotations(vec![ann])),
                Err(ref err) if err.code == ErrorCode::InvalidFrame
            ));
        }
    }

    #[test]
    fn w33a_rpc_response_pairing_correlates_ids_and_sha() {
        let sid = v7_session();
        let tid = v7_turn();
        let other_tid = v7_turn();

        let steer_req = CommandRequest::SteerTurn {
            session_id: sid.clone(),
            turn_id: tid.clone(),
            text: "steer".into(),
            attachment_tokens: Vec::new(),
        };
        let steer_ok = CommandResponse::TurnSteered {
            session_id: sid.clone(),
            turn_id: tid.clone(),
            disposition: SteerDisposition::Injected,
            steer_seq: Some(SafeU64::from_u32(1)),
            reason: None,
        };
        let steer_wrong_turn = CommandResponse::TurnSteered {
            session_id: sid.clone(),
            turn_id: other_tid,
            disposition: SteerDisposition::Injected,
            steer_seq: None,
            reason: None,
        };
        assert!(pair::command(&steer_req, &steer_ok));
        assert!(!pair::command(&steer_req, &steer_wrong_turn));

        let revert_req = CommandRequest::RevertTurnHunk {
            session_id: sid.clone(),
            turn_id: tid.clone(),
            rel_path: "src/lib.rs".into(),
            hunk_index: 1,
            expected_sha256: valid_sha(),
        };
        let revert_ok = CommandResponse::TurnHunkReverted {
            session_id: sid.clone(),
            turn_id: tid.clone(),
            rel_path: "src/lib.rs".into(),
            hunk_index: 1,
            new_sha256: Sha256Hex::new("b".repeat(64)),
            reverted_at_ms: SafeU64::from_u32(100),
        };
        let revert_bad_sha = CommandResponse::TurnHunkReverted {
            session_id: sid.clone(),
            turn_id: tid.clone(),
            rel_path: "src/lib.rs".into(),
            hunk_index: 1,
            new_sha256: Sha256Hex::new("not-sha256"),
            reverted_at_ms: SafeU64::from_u32(100),
        };
        let revert_wrong_hunk = CommandResponse::TurnHunkReverted {
            session_id: sid,
            turn_id: tid,
            rel_path: "src/lib.rs".into(),
            hunk_index: 2,
            new_sha256: Sha256Hex::new("b".repeat(64)),
            reverted_at_ms: SafeU64::from_u32(100),
        };
        assert!(pair::command(&revert_req, &revert_ok));
        assert!(!pair::command(&revert_req, &revert_bad_sha));
        assert!(!pair::command(&revert_req, &revert_wrong_hunk));
    }
}
