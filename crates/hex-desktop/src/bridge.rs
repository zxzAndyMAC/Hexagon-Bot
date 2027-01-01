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
// W33B §1.4: GetSessionDraft & SaveSessionDraft MUST NOT enter execution() (30s slow lane);
// W34A §1.2: GetUiResumeState, SaveUiResumeState, StartAppUpdateDownload, CancelAppUpdate,
// GetStorageSummary, QueryAuditLog, ExportConfigBackup, ListSlashCommands, ExpandSlashCommand
// stay on the 10s zero-blocking read/control bucket (`wire::LIMIT`).
// W34B §1.1–§1.2: ListSttModels, StartSttModelDownload, CancelSttModelDownload, DeleteSttModel,
// CancelVoiceTranscription, ListActiveRuns MUST NOT enter execution(); ONLY TranscribeVoice
// enters the 30s execution() bucket.
// ADE-P0: ResolveWorkspaceGitRemote, ReadWorkspaceFileChunk, BeginWorkspaceFileWrite,
// AppendWorkspaceFileChunk, ListManagedProcesses, ReadManagedProcessLog, ListManagedPorts,
// StopManagedProcess, and WatchGitHubPullRequest stay on the 10s read/control bucket
// (`wire::LIMIT`). CreateGitHubPullRequest, FetchGitHubFailedCheckLogs, CommitWorkspaceFileWrite,
// and StartManagedProcess enter the 30s execution() bucket.
// W35 §3.3: GetActiveHiringSession, GetSpeechConfig, ExtendHiringOffer, CancelHiringSession,
// UpdateBotPersona, PrepareSpeechCredential, SaveSpeechConfig, and CancelVoiceSynthesis stay on
// the 10s read/control bucket (`wire::LIMIT`); TestSpeechRoute uses a dedicated 15s probe budget;
// StartHiringSession, SendInterviewTurn, SwapHiringCandidate, and RequestHiringPeerReview enter
// the 30s execution() bucket.
pub fn execution(frame: &ClientFrame) -> bool {
    use CommandRequest::*;
    probe(frame)
        || matches!(
            frame,
            ClientFrame::Query {
                query: QueryRequest::CheckBackendUpdate { .. }
                    | QueryRequest::CheckAppUpdate
                    | QueryRequest::RefreshQuotaWindows { .. }
                    | QueryRequest::PreviewConfigBackupImport { .. }
                    | QueryRequest::ScanEcosystemConfigs { .. }
                    | QueryRequest::FetchGitHubFailedCheckLogs { .. }
                    | QueryRequest::LspGotoDefinition { .. }
                    | QueryRequest::LspHover { .. }
                    | QueryRequest::LspFindReferences { .. }
                    | QueryRequest::GetRepoMap { .. }
                    | QueryRequest::RunDoctorChecks { .. },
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
                    | RotateContextEpoch { .. }
                    | GenerateAvatar { .. }
                    | UploadAvatar { .. }
                    | DedupeMemories { .. }
                    | OpenBrowserSession { .. }
                    | NavigateBrowser { .. }
                    | CaptureBrowserFrame { .. }
                    | PrepareBackendUpdate { .. }
                    | PrepareAppUpdateRestart { .. }
                    | CleanStorage { .. }
                    | ApplyConfigBackupImport { .. }
                    | ApplyEcosystemImport { .. }
                    | TranscribeVoice { .. }
                    | CreateGitHubPullRequest { .. }
                    | CommitWorkspaceFileWrite { .. }
                    | StartManagedProcess { .. }
                    | StartHiringSession { .. }
                    | SendInterviewTurn { .. }
                    | SwapHiringCandidate { .. }
                    | RequestHiringPeerReview { .. }
                    | RunGitSyncOp { .. }
                    | DraftGitCommitIntent { .. }
                    | CreateGitCommit { .. }
                    | StartMcpOAuth { .. }
                    | SynthesizeUserHookDraft { .. }
                    | SwitchToCliPty { .. }
                    | ReconcileCliPtyExit { .. }
                    | WarmWorktreePool { .. }
                    | ReleaseWorktreePoolSlot { .. }
                    | CloneRepository { .. }
                    | ApplyDoctorFix { .. }
                    | SwitchSessionAccount { .. },
                ..
            }
        )
}

// D75-2: ResolveToolApproval waits for post-confirmation daemon commit; give it
// a 15s reply budget instead of 3s wire::LIMIT without entering execution().
// D78-P0-2: StartHiringSession and SwapHiringCandidate wait for native candidate
// generation + process-group teardown (up to 30s daemon ceiling), so stratify
// their reply budget to 55s to eliminate 31.7s `Command outcome unconfirmed`.
// D80 (INV-D80-05) / D81 (INV-D81-08): SaveSpeechConfig, DeleteSpeechCredential,
// CreateService, UpdateService, and DeleteService perform OS Keychain reads/retires
// on the daemon (10s permit), so align their reply_budget to 10s without entering execution().
pub(crate) fn reply_budget(frame: &ClientFrame) -> Duration {
    match frame {
        ClientFrame::Command {
            command: CommandRequest::GenerateAvatar { .. },
            ..
        } => Duration::from_secs(190),
        ClientFrame::Command {
            command: CommandRequest::RunGitSyncOp { .. } | CommandRequest::CloneRepository { .. },
            ..
        } => Duration::from_secs(60),
        ClientFrame::Command {
            command:
                CommandRequest::StartHiringSession { .. } | CommandRequest::SwapHiringCandidate { .. },
            ..
        } => Duration::from_secs(55),
        ClientFrame::Query {
            query:
                QueryRequest::LoadSession { .. } | QueryRequest::ReadTimelineEntryTextChunk { .. },
            ..
        } => Duration::from_secs(10),
        ClientFrame::Command {
            command:
                CommandRequest::NavigateBrowser { .. }
                | CommandRequest::SaveSpeechConfig { .. }
                | CommandRequest::DeleteSpeechCredential { .. }
                | CommandRequest::CreateService { .. }
                | CommandRequest::UpdateService { .. }
                | CommandRequest::DeleteService { .. },
            ..
        } => Duration::from_secs(10),
        ClientFrame::Command {
            command:
                CommandRequest::ProbeAllBackends { .. }
                | CommandRequest::ApplyDoctorFix { .. }
                | CommandRequest::CaptureBrowserFrame { .. }
                | CommandRequest::UploadAvatar { .. }
                | CommandRequest::CompleteConnectorAuth { .. }
                | CommandRequest::TestSpeechRoute { .. }
                | CommandRequest::ResolveToolApproval { .. }
                | CommandRequest::RunGitStashOp { .. }
                | CommandRequest::SwitchGitBranch { .. }
                | CommandRequest::CreateGitBranch { .. }
                | CommandRequest::UndoEpochRotation { .. }
                | CommandRequest::StartMcpOAuth { .. }
                | CommandRequest::RevokeMcpOAuth { .. }
                | CommandRequest::PickBrowserElement { .. }
                | CommandRequest::PreviewBrowserCssEdits { .. }
                | CommandRequest::RevertBrowserCssEdits { .. },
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
pub use validation::{renderer_command, valid_voice_settings, validate_voice_synth_chunk};

pub(crate) fn w35_pair_query(q: &QueryRequest, s: &QueryResponse) -> bool {
    match (q, s) {
        (QueryRequest::GetActiveHiringSession, QueryResponse::ActiveHiringSession { .. }) => true,
        (QueryRequest::GetSpeechConfig, QueryResponse::SpeechConfig { config }) => config
            .stt_provider_key_states
            .iter()
            .all(|entry| match &entry.key_state {
                hex_protocol::ServiceKeyState::Stored {
                    fingerprint_redacted,
                } => crate::workspace::public_text(fingerprint_redacted),
                _ => true,
            }),
        _ => false,
    }
}

pub(crate) fn w35_pair_command(c: &CommandRequest, a: &CommandResponse) -> bool {
    use CommandRequest as C;
    use CommandResponse as A;
    match (c, a) {
        (C::StartHiringSession { .. }, A::HiringSessionUpdated { session }) => {
            crate::v3::id(session.hiring_id.as_str())
        }
        (
            C::SendInterviewTurn { hiring_id, .. },
            A::InterviewTurnAccepted {
                hiring_id: hid,
                turn_id,
                ..
            },
        ) => hiring_id == hid && crate::v3::id(turn_id.as_str()),
        (C::SwapHiringCandidate { hiring_id, .. }, A::HiringSessionUpdated { session }) => {
            hiring_id == &session.hiring_id
        }
        (
            C::RequestHiringPeerReview {
                hiring_id,
                reviewer_bot_ids,
                ..
            },
            A::HiringPeerReviewStarted {
                hiring_id: hid,
                reviewer_count,
            },
        ) => hiring_id == hid && usize::from(*reviewer_count) <= reviewer_bot_ids.len(),
        (C::ExtendHiringOffer { .. }, A::HiringOfferAccepted { bot, .. }) => {
            crate::v3::id(bot.bot_id.as_str())
        }
        (
            C::CancelHiringSession { hiring_id, reason },
            A::HiringSessionClosed {
                hiring_id: hid,
                reason: actual,
            },
        ) => hiring_id == hid && reason == actual,
        (C::UpdateBotPersona { bot_id, .. }, A::BotUpdated { bot }) => bot_id == &bot.bot_id,
        (C::PrepareSpeechCredential { provider }, A::SpeechCredentialPrepared { challenge }) => {
            provider == &challenge.provider
                && challenge.keychain_service == "dev.hexagon.daemon"
                && crate::v3::id(challenge.challenge_id.as_str())
                && crate::approval::v7(challenge.credential_receipt_id.as_str())
        }
        (C::SaveSpeechConfig { .. }, A::SpeechConfigSaved { .. }) => true,
        (C::DeleteSpeechCredential { .. }, A::SpeechCredentialDeleted { .. }) => true,
        (C::TestSpeechRoute { kind, .. }, A::SpeechRouteTested { result }) => {
            kind == &result.kind
                && result
                    .summary
                    .as_deref()
                    .is_none_or(crate::workspace::non_secret)
        }
        (
            C::CancelVoiceSynthesis {
                session_id,
                utterance_seq,
            },
            A::VoiceSynthesisCancelled {
                session_id: sid,
                utterance_seq: seq,
            },
        ) => session_id == sid && utterance_seq == seq,
        _ => false,
    }
}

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
        // History already linearized under both lifecycle guards before parking.
        if matches!(
            &result,
            Ok(ServerFrame::QueryResult {
                result: QueryResponse::SessionLoaded { .. }
                    | QueryResponse::TimelineEntryTextChunk { .. },
                ..
            })
        ) {
            return result;
        }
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
                ) if request_id == id
                    && match result {
                        QueryResponse::TimelineEntryTextChunk { .. } => {
                            crate::rpc::chunk_pair(query, result)
                        }
                        _ => crate::pair::query(query, result) || w35_pair_query(query, result),
                    } =>
                {
                    match result {
                        QueryResponse::SessionLoaded { .. }
                        | QueryResponse::TimelineEntryTextChunk { .. } => {
                            peer.accept_history(cycle, result)?
                        }
                        QueryResponse::LookAroundSuggestionList { .. }
                        | QueryResponse::NeedsYouList { .. } => {
                            localize_patrol(result, crate::native::text::current());
                        }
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
                ) if request_id == id
                    && (crate::pair::command(command, result)
                        || w35_pair_command(command, result)) =>
                {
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
            retire_queued_item_id: None,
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

#[cfg(test)]
mod w33b_tests {
    use super::{Lane, execution, renderer_command, reply_budget};
    use crate::{pair, wire};
    use hex_protocol::{
        AttachmentKind, AttachmentToken, ClientFrame, CommandRequest, CommandResponse, ErrorCode,
        MAX_SESSION_DRAFT_ATTACHMENTS, MAX_SESSION_DRAFT_COMBINED_BYTES,
        MAX_SESSION_DRAFT_STASHED_BYTES, MAX_SESSION_DRAFT_TEXT_BYTES,
        MAX_SESSION_DRAFT_TOKEN_BYTES, QueryRequest, QueryResponse, RequestId, SafeU64,
        SessionDraft, SessionDraftAttachment, SessionId, Sha256Hex,
    };

    fn v7_session() -> SessionId {
        SessionId::new(uuid::Uuid::now_v7().to_string())
    }

    fn sha_hex(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn query_frame(query: QueryRequest) -> ClientFrame {
        ClientFrame::Query {
            request_id: RequestId::new("req-w33b-q"),
            query,
        }
    }

    fn cmd_frame(command: CommandRequest) -> ClientFrame {
        ClientFrame::Command {
            request_id: RequestId::new("req-w33b-c"),
            command,
        }
    }

    #[test]
    fn w33b_session_draft_rpcs_stay_in_10s_bucket() {
        let sid = v7_session();
        let get = query_frame(QueryRequest::GetSessionDraft {
            session_id: sid.clone(),
        });
        let save = cmd_frame(CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: sid,
            text: "Draft content".into(),
            attachment_tokens: Vec::new(),
            retained_attachment_ids: Vec::new(),
            stashed_text: None,
            base_revision: None,
            window_id: None,
        });

        assert!(!execution(&get));
        assert_eq!(reply_budget(&get), wire::LIMIT);
        assert!(!execution(&save));
        assert_eq!(reply_budget(&save), wire::LIMIT);
    }

    #[test]
    fn w33b_get_session_draft_validation_enforces_uuidv7() {
        let valid = query_frame(QueryRequest::GetSessionDraft {
            session_id: v7_session(),
        });
        assert!(Lane::Query.validate(&valid).is_ok());

        for bad in [
            "",
            "   ",
            "not-a-uuidv7",
            "550e8400-e29b-41d4-a716-446655440000", // UUIDv4
            "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01\0",
        ] {
            let frame = query_frame(QueryRequest::GetSessionDraft {
                session_id: SessionId::new(bad),
            });
            assert!(
                matches!(
                    Lane::Query.validate(&frame),
                    Err(ref err) if err.code == ErrorCode::InvalidFrame
                ),
                "expected invalid session_id `{bad:?}` to be rejected"
            );
        }
    }

    #[test]
    fn w33b_save_session_draft_validation_accepts_valid_and_rejects_invalid() {
        let sid = v7_session();
        let sha_a = sha_hex('a');

        // Valid cases: clear draft, multiline/CRLF/tab text, 48 KiB combined boundary, 8 attachments, 128 B token.
        let valid_cases = [
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: String::new(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "Line 1\r\n\tLine 2\nDone".into(),
                attachment_tokens: vec![AttachmentToken::new(
                    "t".repeat(MAX_SESSION_DRAFT_TOKEN_BYTES),
                )],
                retained_attachment_ids: vec![sha_a.clone()],
                stashed_text: Some("Stashed\tline\r\n2".into()),
                base_revision: Some(SafeU64::from_u32(2)),
                window_id: Some("win-a".into()),
            },
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "x".repeat(MAX_SESSION_DRAFT_TEXT_BYTES),
                attachment_tokens: (0..4)
                    .map(|i| AttachmentToken::new(format!("tok_{i}")))
                    .collect(),
                retained_attachment_ids: (0..4).map(|i| format!("{i:064x}")).collect(),
                stashed_text: Some(
                    "y".repeat(MAX_SESSION_DRAFT_COMBINED_BYTES - MAX_SESSION_DRAFT_TEXT_BYTES),
                ),
                base_revision: None,
                window_id: None,
            },
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: String::new(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: Some("z".repeat(MAX_SESSION_DRAFT_STASHED_BYTES)),
                base_revision: None,
                window_id: None,
            },
        ];
        for ok_cmd in &valid_cases {
            assert!(renderer_command(ok_cmd).is_ok());
            assert!(Lane::Command.validate(&cmd_frame(ok_cmd.clone())).is_ok());
        }

        // Invalid cases: non-UUIDv7, > 32 KiB text, > 32 KiB stashed, > 48 KiB combined,
        // NUL/C0/DEL control chars, > 8 total attachments, bad SHA-256, bad tokens.
        let invalid_cases = [
            // Non-UUIDv7 session_id
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: SessionId::new("legacy-id"),
                text: "ok".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // UUIDv4 session_id
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: SessionId::new("550e8400-e29b-41d4-a716-446655440000"),
                text: "ok".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // text > 32 KiB
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "x".repeat(MAX_SESSION_DRAFT_TEXT_BYTES + 1),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // stashed_text > 32 KiB
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: String::new(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: Some("y".repeat(MAX_SESSION_DRAFT_STASHED_BYTES + 1)),
                base_revision: None,
                window_id: None,
            },
            // Combined text (32 KiB) + stashed_text (16 KiB + 1) > 48 KiB
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "x".repeat(MAX_SESSION_DRAFT_TEXT_BYTES),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: Some(
                    "y".repeat(MAX_SESSION_DRAFT_COMBINED_BYTES - MAX_SESSION_DRAFT_TEXT_BYTES + 1),
                ),
                base_revision: None,
                window_id: None,
            },
            // NUL byte in text
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "hello\0world".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // Illegal C0 ESC in text
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "hello\x1bworld".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // DEL in stashed_text
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: Some("stash\x7fbad".into()),
                base_revision: None,
                window_id: None,
            },
            // NUL in stashed_text
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: Vec::new(),
                stashed_text: Some("stash\0bad".into()),
                base_revision: None,
                window_id: None,
            },
            // Total attachments > 8 (5 tokens + 4 retained = 9)
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: (0..5)
                    .map(|i| AttachmentToken::new(format!("tok_{i}")))
                    .collect(),
                retained_attachment_ids: (0..4).map(|i| format!("{i:064x}")).collect(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // Retained attachment ID not 64-char lowercase hex (uppercase)
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: vec![sha_hex('A')],
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // Retained attachment ID path traversal
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: vec!["../etc/passwd".into()],
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // Retained attachment ID wrong length (63 chars)
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: Vec::new(),
                retained_attachment_ids: vec!["a".repeat(63)],
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // Blank attachment token
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: vec![AttachmentToken::new("   ")],
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // Overlong attachment token (> 128 B)
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid.clone(),
                text: "ok".into(),
                attachment_tokens: vec![AttachmentToken::new(
                    "t".repeat(MAX_SESSION_DRAFT_TOKEN_BYTES + 1),
                )],
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
            // Control char in attachment token
            CommandRequest::SaveSessionDraft {
                queued_messages: vec![],
                session_id: sid,
                text: "ok".into(),
                attachment_tokens: vec![AttachmentToken::new("tok\nbad")],
                retained_attachment_ids: Vec::new(),
                stashed_text: None,
                base_revision: None,
                window_id: None,
            },
        ];

        for bad in &invalid_cases {
            assert!(
                matches!(
                    renderer_command(bad),
                    Err(ref err) if err.code == ErrorCode::InvalidFrame
                ),
                "expected SaveSessionDraft case {bad:?} to be rejected"
            );
            assert!(matches!(
                Lane::Command.validate(&cmd_frame(bad.clone())),
                Err(ref err) if err.code == ErrorCode::InvalidFrame
            ));
        }
    }

    #[test]
    fn w33b_session_draft_rpc_pairing_enforces_invariants() {
        let sid = v7_session();
        let other_sid = v7_session();
        let sha_a = sha_hex('a');
        let sha_b = sha_hex('b');

        let get_req = QueryRequest::GetSessionDraft {
            session_id: sid.clone(),
        };
        assert!(pair::query(
            &get_req,
            &QueryResponse::SessionDraft { draft: None }
        ));

        let valid_att = SessionDraftAttachment {
            attachment_id: sha_a.clone(),
            asset_kind: AttachmentKind::Image,
            display_name: "mockup.png".into(),
            mime_type: "image/png".into(),
            byte_len: SafeU64::from_u32(2_048),
            width: Some(800),
            height: Some(600),
            preview_hash: Some(Sha256Hex::new(sha_b.clone())),
            folder_file_count: None,
            folder_truncated: false,
            missing: false,
            resend_token: Some(AttachmentToken::new("tok_resend_01")),
        };
        let missing_att = SessionDraftAttachment {
            attachment_id: sha_b,
            asset_kind: AttachmentKind::Document,
            display_name: "notes.md".into(),
            mime_type: "text/markdown".into(),
            byte_len: SafeU64::from_u32(512),
            width: None,
            height: None,
            preview_hash: None,
            folder_file_count: None,
            folder_truncated: false,
            missing: true,
            resend_token: None,
        };
        let valid_draft = SessionDraft {
            queued_messages: vec![],
            session_id: sid.clone(),
            text: "Draft text".into(),
            stashed_text: Some("Stashed".into()),
            attachments: vec![valid_att.clone(), missing_att],
            updated_at_ms: SafeU64::from_u32(100),
            revision: SafeU64::from_u32(1),
            writer_window_id: String::new(),
        };
        assert!(pair::query(
            &get_req,
            &QueryResponse::SessionDraft {
                draft: Some(valid_draft.clone()),
            },
        ));

        // Wrong session_id rejected
        let mut wrong_sid_draft = valid_draft.clone();
        wrong_sid_draft.session_id = other_sid.clone();
        assert!(!pair::query(
            &get_req,
            &QueryResponse::SessionDraft {
                draft: Some(wrong_sid_draft),
            },
        ));

        // Missing attachment with resend_token rejected (invariant violation)
        let mut bad_missing_draft = valid_draft.clone();
        bad_missing_draft.attachments[1].resend_token =
            Some(AttachmentToken::new("forged_resend_tok"));
        assert!(!pair::query(
            &get_req,
            &QueryResponse::SessionDraft {
                draft: Some(bad_missing_draft),
            },
        ));

        // Bad attachment SHA rejected
        let mut bad_sha_draft = valid_draft.clone();
        bad_sha_draft.attachments[0].attachment_id = "../escape".into();
        assert!(!pair::query(
            &get_req,
            &QueryResponse::SessionDraft {
                draft: Some(bad_sha_draft),
            },
        ));

        // Combined > 48 KiB in response rejected
        let mut oversized_draft = valid_draft;
        oversized_draft.text = "a".repeat(MAX_SESSION_DRAFT_TEXT_BYTES);
        oversized_draft.stashed_text =
            Some("b".repeat(MAX_SESSION_DRAFT_COMBINED_BYTES - MAX_SESSION_DRAFT_TEXT_BYTES + 1));
        assert!(!pair::query(
            &get_req,
            &QueryResponse::SessionDraft {
                draft: Some(oversized_draft),
            },
        ));

        // SaveSessionDraft <-> SessionDraftSaved pairing
        let save_req = CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: sid.clone(),
            text: "Keep me".into(),
            attachment_tokens: vec![AttachmentToken::new("tok_1")],
            retained_attachment_ids: vec![sha_a],
            stashed_text: None,
            base_revision: None,
            window_id: None,
        };
        let save_ok = CommandResponse::SessionDraftSaved {
            session_id: sid.clone(),
            updated_at_ms: SafeU64::from_u32(200),
            attachment_count: 2,
            cleared: false,
            revision: SafeU64::from_u32(1),
            writer_window_id: String::new(),
        };
        let save_deduped = CommandResponse::SessionDraftSaved {
            session_id: sid.clone(),
            updated_at_ms: SafeU64::from_u32(200),
            attachment_count: 1,
            cleared: false,
            revision: SafeU64::from_u32(1),
            writer_window_id: String::new(),
        };
        let save_wrong_sid = CommandResponse::SessionDraftSaved {
            session_id: other_sid,
            updated_at_ms: SafeU64::from_u32(200),
            attachment_count: 2,
            cleared: false,
            revision: SafeU64::from_u32(1),
            writer_window_id: String::new(),
        };
        let save_false_cleared = CommandResponse::SessionDraftSaved {
            session_id: sid.clone(),
            updated_at_ms: SafeU64::from_u32(200),
            attachment_count: 0,
            cleared: true,
            revision: SafeU64::from_u32(1),
            writer_window_id: String::new(),
        };
        let save_too_many = CommandResponse::SessionDraftSaved {
            session_id: sid.clone(),
            updated_at_ms: SafeU64::from_u32(200),
            attachment_count: (MAX_SESSION_DRAFT_ATTACHMENTS as u32) + 1,
            cleared: false,
            revision: SafeU64::from_u32(1),
            writer_window_id: String::new(),
        };
        assert!(pair::command(&save_req, &save_ok));
        assert!(pair::command(&save_req, &save_deduped));
        assert!(!pair::command(&save_req, &save_wrong_sid));
        assert!(!pair::command(&save_req, &save_false_cleared));
        assert!(!pair::command(&save_req, &save_too_many));

        // Clear draft requires cleared == true and attachment_count == 0
        let clear_req = CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: sid.clone(),
            text: String::new(),
            attachment_tokens: Vec::new(),
            retained_attachment_ids: Vec::new(),
            stashed_text: Some(String::new()),
            base_revision: None,
            window_id: None,
        };
        let clear_ok = CommandResponse::SessionDraftSaved {
            session_id: sid.clone(),
            updated_at_ms: SafeU64::from_u32(201),
            attachment_count: 0,
            cleared: true,
            revision: SafeU64::from_u32(2),
            writer_window_id: String::new(),
        };
        let clear_not_cleared = CommandResponse::SessionDraftSaved {
            session_id: sid,
            updated_at_ms: SafeU64::from_u32(201),
            attachment_count: 0,
            cleared: false,
            revision: SafeU64::from_u32(2),
            writer_window_id: String::new(),
        };
        assert!(pair::command(&clear_req, &clear_ok));
        assert!(!pair::command(&clear_req, &clear_not_cleared));
    }
}

// The desktop language is persisted by the shell, outside AppSettings.
pub(crate) fn localize_patrol(reply: &mut QueryResponse, language: crate::native::text::Language) {
    match reply {
        QueryResponse::LookAroundSuggestionList { suggestions } => {
            for s in suggestions {
                language.patrol(s);
            }
        }
        QueryResponse::NeedsYouList { entries } => {
            for e in entries {
                if let hex_protocol::NeedsYouDetail::LookAroundSuggestion { suggestion } =
                    &mut e.detail
                {
                    language.patrol(suggestion);
                    e.title.clone_from(&suggestion.title);
                    e.summary.clone_from(&suggestion.evidence_summary);
                }
            }
        }
        _ => {}
    }
}
