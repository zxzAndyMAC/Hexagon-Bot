//! Authenticated application protocol. Never deserialize authority from a frame.
use super::logs::{DebugEvent, Tag, sid_hash};
use super::{Kernel, MAX_FRAME, Op, Session, Store, Transport};
use crate::{Error, Result};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as R, *,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub(in crate::transport) fn safe(value: u64) -> Result<SafeU64> {
    SafeU64::new(value).map_err(|_| Error::Invalid)
}
pub(in crate::transport) fn now() -> Result<SafeU64> {
    safe(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Invalid)?
            .as_millis() as u64,
    )
}

const EPOCH: &str = "INSERT INTO wire_epoch VALUES(1,?) ON CONFLICT(singleton)
             DO UPDATE SET epoch=max(epoch+1,excluded.epoch) RETURNING epoch";
fn enabled(db: &rusqlite::Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT coalesce((SELECT enabled FROM wire_settings WHERE id=1),0)",
        [],
        |r| r.get(0),
    )?)
}
pub(crate) fn prepare(store: &Store) -> Result<()> {
    store.db.write(|db| {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS wire_epoch(
                singleton INTEGER PRIMARY KEY CHECK(singleton=1), epoch INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS wire_settings(
                id INTEGER PRIMARY KEY CHECK(id=1), enabled INTEGER NOT NULL);",
        )?;
        catalog::init(db)?;
        crate::platform::probe_cache::ensure_schema(db)?;
        services::init(db)?;
        workspace::init(db)?;
        w3_bots::init(db)?;
        w3_work::init(db)?;
        sessions::init(db)?;
        context::init(db)?;
        settings::init(db)?;
        streams::init(db)?;
        browser::init(db)?;
        group_tasks::init(db)?;
        history_search::init(db)?;
        session_ops::init(db)?;
        crate::p2::init_p2_tables(db)?;
        upgrade_ops::init(db)?;
        audit::init(db)?;
        crate::hiring::init(db)?;
        crate::voice::speech_auth::init(db)?;
        mcp_manage::init(db)?;
        user_hooks::init(db)?;
        ask_wizard::init(db)?;
        cli_interop::init(db)?;
        turns::prepare(db)?;
        compose::validate(db)?;
        // Compile the actual upsert (including uniqueness and trigger
        // checks) without advancing the epoch or consuming a draft.
        db.prepare(EPOCH)?;
        enabled(db)?;
        db.prepare("SELECT name,id FROM wire_drivers")?;
        db.prepare("SELECT topic,seq,body FROM wire_log")?;
        db.prepare("SELECT session,seq,body FROM wire_timeline")?;
        Ok(())
    })
}
pub(crate) fn recover(store: &Store) -> Result<(SafeU64, bool)> {
    let res = store.db.write(activate)?;
    turns::live::reconcile_interrupted_shadow_checkpoints(store)?;
    Ok(res)
}
pub(crate) fn activate(db: &rusqlite::Connection) -> Result<(SafeU64, bool)> {
    catalog::seed(db)?;
    backends::init(db)?;
    usage::init(db)?;
    streams::activate(db)?;
    context::activate(db)?;
    turns::recover(db)?;
    compose::recover(db)?;
    crate::hiring::recover_and_sweep(db, now()?.get())?;
    turns::prune_choices(db, None)?;
    let epoch: i64 = db.query_row(EPOCH, [now()?.get() as i64], |r| r.get(0))?;
    Ok((safe(epoch as u64)?, enabled(db)?))
}
fn failure(
    request_id: Option<RequestId>,
    subscription_id: Option<SubscriptionId>,
    code: ErrorCode,
) -> ServerFrame {
    ServerFrame::Error {
        request_id,
        subscription_id,
        error: ProtocolError::new(code, format!("{code:?}")),
    }
}
impl Kernel {
    pub(super) fn route(
        &self,
        s: &Session,
        io: &mut impl Transport,
        streams: &mut Streams,
        runtime: &mut super::Runtime<'_>,
        frame: ClientFrame,
    ) -> Result<()> {
        let op = match &frame {
            ClientFrame::Ping { .. } => Op::Ping,
            ClientFrame::Command {
                command:
                    C::AckCuaShortcutReady { .. } | C::ControlCuaRun { .. } | C::EmergencyStopCua { .. },
                ..
            } => Op::Cua,
            ClientFrame::Command {
                command:
                    C::SwitchSessionAccount { .. }
                    | C::UpsertAccountProfile { .. }
                    | C::DeleteAccountProfile { .. }
                    | C::PrepareConnectorAuth { .. }
                    | C::CompleteConnectorAuth { .. }
                    | C::DisconnectConnector { .. }
                    | C::BeginCredentialEnrollment { .. }
                    | C::CreateService { .. }
                    | C::UpdateService { .. }
                    | C::DeleteService { .. }
                    | C::BindBackendCredential { .. }
                    | C::PrepareSpeechCredential { .. }
                    | C::SaveSpeechConfig { .. }
                    | C::DeleteSpeechCredential { .. }
                    | C::StartMcpOAuth { .. }
                    | C::RevokeMcpOAuth { .. }
                    | C::GuideBackend {
                        action: GuideAction::OpenKeychainPrompt { .. },
                        ..
                    },
                ..
            } => Op::Keychain,
            ClientFrame::Command {
                command:
                    C::GuideBackend {
                        action: GuideAction::StartPtyLogin | GuideAction::StartOAuthLogin,
                        ..
                    },
                ..
            } => Op::Login,
            ClientFrame::Command {
                command:
                    C::PrepareBackendUpdate { .. }
                    | C::ConfirmBackendUpdate { .. }
                    | C::StartAppUpdateDownload { .. }
                    | C::CancelAppUpdate
                    | C::PrepareAppUpdateRestart { .. }
                    | C::GuideBackend {
                        action: GuideAction::ConfirmInstall { .. } | GuideAction::RequestInstallPlan,
                        ..
                    },
                ..
            } => Op::Install,
            ClientFrame::Command {
                command:
                    C::WarmWorktreePool { .. }
                    | C::ReleaseWorktreePoolSlot { .. }
                    | C::CloneRepository { .. }
                    | C::ApplyDoctorFix { .. }
                    | C::StartPtySession { .. }
                    | C::WritePtyInput { .. }
                    | C::ResizePtySession { .. }
                    | C::TerminatePtySession { .. }
                    | C::StartManagedProcess { .. }
                    | C::StopManagedProcess { .. }
                    | C::BeginWorkspaceFileWrite { .. }
                    | C::AppendWorkspaceFileChunk { .. }
                    | C::CommitWorkspaceFileWrite { .. }
                    | C::ControlMcpServer { .. }
                    | C::ExecuteApprovedScmHook { .. }
                    | C::SendMessage { .. }
                    | C::EditAndRegenerate { .. }
                    | C::RetryLastTurn { .. }
                    | C::SwitchTurnBackend { .. }
                    | C::SelectTurnModel { .. }
                    | C::RevertTurnCheckpoint { .. }
                    | C::WriteWorkspaceFile { .. }
                    | C::ResolveNeedsYou { .. }
                    | C::ResolveToolApproval { .. }
                    | C::CancelTurn { .. }
                    | C::SteerTurn { .. }
                    | C::RevertTurnHunk { .. }
                    | C::StartHiringSession { .. }
                    | C::SendInterviewTurn { .. }
                    | C::SwapHiringCandidate { .. }
                    | C::RequestHiringPeerReview { .. }
                    | C::TranscribeVoice { .. }
                    | C::TestSpeechRoute { .. }
                    | C::StageGitPaths { .. }
                    | C::UnstageGitPaths { .. }
                    | C::ApplyGitHunkIndex { .. }
                    | C::DiscardGitWorkingPaths { .. }
                    | C::CreateGitCommit { .. }
                    | C::RunGitStashOp { .. }
                    | C::RunGitSyncOp { .. }
                    | C::DraftGitCommitIntent { .. }
                    | C::SwitchGitBranch { .. }
                    | C::CreateGitBranch { .. }
                    | C::CreateWorkspaceEntry { .. }
                    | C::RenameWorkspaceEntry { .. }
                    | C::SynthesizeUserHookDraft { .. }
                    | C::SwitchToCliPty { .. }
                    | C::ReconcileCliPtyExit { .. },
                ..
            } => Op::Run,
            ClientFrame::Command { .. } => Op::Write,
            _ => Op::Read,
        };
        self.authorize(s, scoped(&frame, s.subject()), op)?;
        let _ = self.principal(s);
        if let ClientFrame::Query { request_id, .. } | ClientFrame::Command { request_id, .. } =
            &frame
            && !(1..=128).contains(&request_id.as_str().len())
        {
            return super::send(io, &failure(None, None, ErrorCode::InvalidFrame));
        }
        let trace = if self.logs.enabled() {
            match &frame {
                ClientFrame::Query {
                    query: Q::DebugLogStatus,
                    ..
                }
                | ClientFrame::Command {
                    command:
                        C::ClearDebugLogs { .. }
                        | C::ExportDebugBundle { .. }
                        | C::SetDebugLogging { .. },
                    ..
                } => None,
                ClientFrame::Query { .. } => Some(super::logs::Component::Query),
                ClientFrame::Command { .. } => Some(super::logs::Component::Command),
                _ => None,
            }
            .map(|c| (c, std::time::Instant::now()))
        } else {
            None
        };
        let rpc = trace.as_ref().and_then(|_| {
            let value = match &frame {
                ClientFrame::Query { query, .. } => serde_json::to_value(query),
                ClientFrame::Command { command, .. } => serde_json::to_value(command),
                _ => return None,
            }
            .ok()?;
            Some((
                value["op"].as_str()?.to_owned(),
                value["session_id"].as_str().map(sid_hash),
            ))
        });
        let response = match frame {
            ClientFrame::Ping { seq } => ServerFrame::Pong {
                seq,
                protocol_version: PROTOCOL_VERSION,
                host: ExecutionHostId::local(),
                daemon_instance_epoch: self.epoch,
            },
            ClientFrame::Query { request_id, query } => answer(
                request_id,
                self.query(s, query, runtime),
                |request_id, result| ServerFrame::QueryResult { request_id, result },
            ),
            ClientFrame::Command {
                request_id,
                command:
                    C::AckCuaShortcutReady {
                        request_id: key,
                        instance_epoch,
                        registered,
                    },
            } => {
                let ack = if request_id.as_str() == key {
                    streams.ack(self, s, instance_epoch, key, registered)
                } else {
                    Err(Error::Denied)
                };
                answer(request_id, ack, |request_id, result| {
                    ServerFrame::CommandAck { request_id, result }
                })
            }
            ClientFrame::Command {
                request_id,
                command:
                    C::BindBackendCredential {
                        backend_id,
                        credential_handle_id,
                        redacted_fingerprint,
                    },
            } => answer(
                request_id,
                self.bind_reference(
                    runtime,
                    backend_id,
                    credential_handle_id,
                    redacted_fingerprint,
                ),
                |request_id, result| ServerFrame::CommandAck { request_id, result },
            ),
            ClientFrame::Command {
                request_id,
                command: C::GuideBackend { backend_id, action },
            } => answer(
                request_id,
                self.guide(runtime, backend_id, action),
                |request_id, result| ServerFrame::CommandAck { request_id, result },
            ),
            ClientFrame::Command {
                request_id,
                command,
            } if browser::handles(&command) => {
                let result = self.browser(s, &request_id, command);
                answer(request_id, result, |request_id, result| {
                    ServerFrame::CommandAck { request_id, result }
                })
            }
            ClientFrame::Command {
                request_id,
                command,
            } => answer(
                request_id,
                {
                    let receipt = match &command {
                        C::SwitchSessionAccount {
                            host_approval_receipt_id: Some(id),
                            ..
                        }
                        | C::ConfirmBackendUpdate {
                            approval_receipt_id: id,
                            ..
                        }
                        | C::ResolveNeedsYou {
                            host_approval_receipt_id: Some(id),
                            ..
                        }
                        | C::PrepareAppUpdateRestart {
                            host_approval_receipt_id: Some(id),
                            ..
                        }
                        | C::ApplyConfigBackupImport {
                            host_approval_receipt_id: Some(id),
                            ..
                        }
                        | C::ApplyEcosystemImport {
                            host_approval_receipt_id: Some(id),
                            ..
                        }
                        | C::DiscardGitWorkingPaths {
                            host_approval_receipt_id: Some(id),
                            ..
                        }
                        | C::RunGitStashOp {
                            stash_op:
                                GitStashOp::Drop {
                                    host_approval_receipt_id: Some(id),
                                    ..
                                },
                            ..
                        }
                        | C::CreateGitCommit {
                            hook_approval_receipt_id: Some(id),
                            ..
                        }
                        | C::RunGitSyncOp {
                            host_approval_receipt_id: Some(id),
                            ..
                        } => Some(id.clone()),
                        _ => None,
                    };
                    let result = self.command(s, command);
                    if let Some(id) = receipt {
                        self.discard_approval(&id);
                    }
                    result
                },
                |request_id, result| ServerFrame::CommandAck { request_id, result },
            ),
            ClientFrame::Subscribe {
                subscription_id,
                topic,
                since_seq,
            } => match streams.subscribe(self, s, subscription_id.clone(), topic, since_seq) {
                Ok(()) => return Ok(()),
                Err(e) => failure(None, Some(subscription_id), code(e)),
            },
            ClientFrame::Unsubscribe { subscription_id } => {
                self.cua.disconnect(s.subject(), Some(&subscription_id));
                streams.remove(&subscription_id);
                return Ok(());
            }
        };
        if let (Some((op, sid)), ServerFrame::Error { error, .. }) = (rpc, &response) {
            self.logs.rpc(op, sid, error);
        }
        if let Some((component, timer)) = trace {
            let session = match &response {
                ServerFrame::CommandAck {
                    result: A::SessionCreated { session },
                    ..
                } => Some(session),
                _ => None,
            };
            self.logs.trace(
                if session.is_some() {
                    super::logs::Component::Session
                } else {
                    component
                },
                timer.elapsed(),
                session,
                None,
            );
        }
        let encoded = serde_json::to_vec(&response).map_err(|_| Error::Invalid)?;
        if encoded.len() > MAX_FRAME {
            let key = match response {
                ServerFrame::CommandAck { request_id, .. }
                | ServerFrame::QueryResult { request_id, .. } => Some(request_id),
                _ => None,
            };
            return super::send(io, &failure(key, None, ErrorCode::InvalidFrame));
        }
        io.transmit(&encoded)
    }
}
pub(crate) mod ask_wizard;
mod audit;
mod browser;
mod cli_interop;
pub(in crate::transport) mod cli_sock;
mod config_backup;
pub(crate) mod context;
pub mod drafts;
mod ecosystem_import;
mod git_ops;
mod group_tasks;
mod hiring;
mod history_search;
pub(in crate::transport) mod mcp_manage;
mod media;
pub(crate) mod p2;
mod resources;
mod session_ops;
mod settings;
mod slash_commands;
mod storage;
mod upgrade_ops;
mod user_hooks;
mod voice;
mod workspace_policy;
mod workspace_search;
mod worktrees;
pub(in crate::transport) use resources::install_default_ade_browser;
pub use resources::{HostServices, HumanReview};
pub use turns::live::shadow_checkpoint_counters;
mod recovery;
pub(super) use resources::Resources;
mod github;
mod multiplexer;
mod skills;
mod terminal;
fn tier(level: u8) -> AutonomyTier {
    match level {
        0 => AutonomyTier::L0,
        1 => AutonomyTier::L1,
        2 => AutonomyTier::L2,
        _ => AutonomyTier::L3,
    }
}
mod catalog;
mod cua;
pub(in crate::transport) mod receipts;
pub(in crate::transport) mod services;
pub(crate) mod w3_bots;
pub(in crate::transport) mod w3_runtime;
pub(in crate::transport) mod w3_work;
pub use cua::CuaSupervisor;
pub(crate) mod turns;
pub(super) use streams::Changes;
pub(super) use turns::{Engine, providers::Providers};
mod compose;
pub(super) use compose::{Generator, online::Online};
pub(super) mod streams;
pub(super) use streams::Streams;
mod backends;
pub(super) use backends::{DiscoveryCache, Plans};
mod notes;
mod records;
pub(super) mod sessions;
mod usage;
use crate::auth::workspace;
use records::*;
use rusqlite::Connection;
fn answer<T>(
    id: RequestId,
    result: Result<T>,
    ok: impl FnOnce(RequestId, T) -> ServerFrame,
) -> ServerFrame {
    match result {
        Ok(value) => ok(id, value),
        Err(Error::Public(code, message)) => ServerFrame::Error {
            request_id: Some(id),
            subscription_id: None,
            error: ProtocolError::new(code, message),
        },
        Err(Error::Protocol(error)) => ServerFrame::Error {
            request_id: Some(id),
            subscription_id: None,
            error: *error,
        },
        Err(Error::KeychainUnavailable) => ServerFrame::Error {
            request_id: Some(id),
            subscription_id: None,
            error: ProtocolError::new(
                ErrorCode::BackendUnavailable,
                "Keychain storage unavailable",
            ),
        },
        Err(e) => failure(Some(id), None, code(e)),
    }
}
fn code(e: Error) -> ErrorCode {
    match e {
        Error::Rpc(c) | Error::Public(c, _) => c,
        Error::Protocol(p) => p.code,
        Error::Invalid => ErrorCode::ValidationFailed,
        Error::Stale => ErrorCode::Conflict,
        Error::Denied => ErrorCode::Unauthorized,
        Error::OutcomeUnknown => ErrorCode::UnknownSideEffectInFlight,
        Error::Timeout => ErrorCode::BackendUnavailable,
        Error::KeychainUnavailable | Error::Exhausted => ErrorCode::BackendUnavailable,
        _ => ErrorCode::Internal,
    }
}
impl Kernel {
    fn query(&self, s: &Session, q: Q, runtime: &super::Runtime<'_>) -> Result<R> {
        match q {
            Q::GetQuotaWindows { .. } | Q::GetKeepAwake | Q::CheckBackendUpdate { .. } => {
                w3_runtime::query(self, s, q)
            }
            Q::GetTurnDiff { .. }
            | Q::ListWorkspaceFiles { .. }
            | Q::ReadWorkspaceFile { .. }
            | Q::InspectWorkspaceEntryForTrash { .. } => w3_work::query(self, s, q),
            Q::GetGitWorkingStatus { .. }
            | Q::GetGitWorkingDiff { .. }
            | Q::ListGitBranches { .. }
            | Q::GetGitCommitLog { .. }
            | Q::ListGitStashes { .. } => git_ops::query(self, s, q),
            Q::QuickOpenFiles { .. }
            | Q::SearchWorkspaceCode { .. }
            | Q::GetWorkspaceDiagnostics { .. } => workspace_search::query(self, s, q),
            Q::ListContextEpochs { .. } | Q::GetEpochCapsule { .. } | Q::GetEpochPolicy { .. } => {
                context::epochs::query(self, s, q)
            }
            Q::ReadWorkspaceFileChunk { .. } => w3_work::files::chunked_query(self, s, q),
            Q::ListManagedProcesses { .. }
            | Q::ReadManagedProcessLog { .. }
            | Q::ListManagedPorts { .. } => self.terminal_query(s, q),
            Q::ListProjects { .. } | Q::ListConnectors | Q::ListNeedsYou { .. } => {
                w3_bots::query(self, s, q)
            }
            Q::ListLookAroundSuggestions { .. } => self.suggestion_list(s, q),
            Q::ListActiveRuns => {
                let (runs, snapshot_at_ms) = self.changes.active_runs(self)?;
                Ok(R::ActiveRunList {
                    runs,
                    snapshot_at_ms,
                })
            }
            Q::ListBots => catalog::list_bots(self, s),
            Q::GetBot { .. } => {
                let mut result = self.store.db.call(move |db| catalog::query(db, q))?;
                w3_bots::project_bots(self, s, &mut result)?;
                Ok(result)
            }
            Q::FetchServiceModels {
                service_or_draft_id,
                cursor,
            } => services::fetch(self, s, service_or_draft_id, cursor),
            Q::ListAgentOptions { session_id, bot_id } => {
                turns::selection::options(self, session_id, bot_id)
            }
            Q::ListProviderPresets => services::presets(),
            Q::ListServices | Q::GetService { .. } => {
                self.store.db.call(move |db| services::query(db, q))
            }
            Q::ReadBrowserFrameChunk {
                session_id,
                sequence,
                offset,
                max_bytes,
            } => self.frame_chunk(s, session_id, sequence, offset, max_bytes),
            Q::GetBrowserFrameSummary { session_id } => self.frame_summary(s, session_id),
            Q::GetBrowserDiagnostics { session_id, limit } => {
                self.diagnostics(s, session_id, limit)
            }
            Q::FetchGitHubSummary { .. } => {
                self.gate.application(s)?;
                self.host.github.as_ref().ok_or(Error::Denied)?(q)
            }
            Q::ResolveWorkspaceGitRemote { workspace_scope_id } => {
                github::resolve_workspace_git_remote(self, s, workspace_scope_id)
            }
            Q::FetchGitHubFailedCheckLogs { .. } => github::fetch_failed_check_logs(self, s, q),
            Q::ListMcpServers { workspace_scope_id } => self.list_servers(s, workspace_scope_id),
            Q::ListSkills {
                workspace_scope_id,
                bot_id,
            } => self.skill_catalog(s, workspace_scope_id, bot_id, true),
            Q::ListWorktrees { workspace_scope_id } => {
                self.worktree_response(s, workspace_scope_id)
            }
            Q::GetUpgradeStatus => Ok(R::UpgradeStatus {
                status: self.app_update_status()?,
            }),
            Q::CheckAppUpdate => self.check_app_update(),
            Q::GetUiResumeState => upgrade_ops::get_ui_resume_state(&self.store),
            Q::RefreshQuotaWindows { backend_id } => self.refresh_quota_windows(backend_id),
            Q::GetStorageSummary => self.storage_summary(),
            Q::QueryAuditLog {
                filter,
                before_ms,
                limit,
            } => self.query_audit_log(filter, before_ms, limit),
            Q::ExportConfigBackup => self.export_config_backup(),
            Q::PreviewConfigBackupImport { payload_json, mode } => {
                self.preview_config_backup_import(payload_json, mode)
            }
            Q::ScanEcosystemConfigs { workspace_scope_id } => {
                self.scan_ecosystem_configs(s, workspace_scope_id)
            }
            Q::ListSlashCommands {
                workspace_scope_id,
                bot_id,
            } => self.list_slash_commands(s, workspace_scope_id, bot_id),
            Q::ListRecoveryCheckpoints { include_terminal } => self
                .store
                .db
                .call(move |db| recovery::list_response(db, include_terminal)),
            Q::ListBoundWorkspaces => {
                let rows = self.store.db.call(|db| workspace::list(db))?;
                fit_frame_vec(rows, |workspaces| R::BoundWorkspaces { workspaces })
            }
            Q::GetUsageReport { window, dimension } => Ok(R::UsageReport {
                report: Box::new(self.usage(window, dimension)?),
            }),
            Q::ExportUsageReport { window, format } => Ok(R::UsageExport {
                export: self.export_usage(window, format)?,
            }),
            Q::ListBackends { kind_filter } => {
                let backends = self
                    .backends(true)?
                    .into_iter()
                    .filter(|b| kind_filter.is_none_or(|k| b.kind == k))
                    .map(|mut b| {
                        self.project_reference(runtime, &mut b);
                        b
                    })
                    .collect();
                fit_frame_vec(backends, |backends| R::BackendList { backends })
            }
            Q::CuaGlobalSnapshot => {
                let snapshot = self.cua.global(self.epoch)?.1;
                fit_frame_vec(snapshot.active_runs, |active_runs| R::CuaGlobalSnapshot {
                    snapshot: CuaGlobalSnapshot {
                        active_runs,
                        ..snapshot
                    },
                })
            }
            Q::GetCuaRun { session_id } => Ok(R::CuaRun {
                run: self
                    .cua
                    .global(self.epoch)?
                    .1
                    .active_runs
                    .into_iter()
                    .find(|r| r.session_id == session_id),
            }),
            Q::DebugLogStatus => {
                let status = self.logs.status()?;
                fit_frame_vec(status.workspaces, |workspaces| R::DebugLogStatus {
                    status: DebugLogStatus {
                        workspaces,
                        ..status
                    },
                })
            }
            Q::ProtocolInfo => Ok(R::ProtocolInfo {
                info: ProtocolVersionInfo::for_instance(self.epoch),
                host: ExecutionHostId::local(),
            }),
            Q::ListSessions {
                search,
                limit,
                include_archived,
            } => {
                let runs = self.cua.global(self.epoch)?.1.active_runs;
                let result = self
                    .store
                    .db
                    .call(move |db| sessions::list(db, search, limit, include_archived, &runs));
                self.turns.schedule_idle_reclaim();
                result
            }
            Q::LoadSession {
                ref session_id,
                since_seq,
                ..
            } => {
                context::refresh_mcp(self, s, session_id)?;
                context::refresh_instructions(self, s, session_id)?;
                let mut result = self.store.db.call(move |db| notes::query(db, q))?;
                let runs = self.cua.global(self.epoch)?.1.active_runs;
                let R::SessionLoaded { snapshot } = &mut result else {
                    return Err(Error::Invalid);
                };
                let run = runs
                    .into_iter()
                    .find(|r| r.session_id == snapshot.summary.session_id);
                snapshot.summary.active_cua_state = run.as_ref().map(|r| r.state);
                snapshot.active_cua = run;
                if !snapshot.summary.is_running {
                    self.turns.wake_outbox();
                }
                if since_seq.is_none() && !snapshot.proposed_plans.is_empty() {
                    let plans = std::mem::take(&mut snapshot.proposed_plans);
                    let kept = FrameBudget::for_list(&result)?.take_vec(plans)?;
                    if let R::SessionLoaded { snapshot } = &mut result {
                        snapshot.proposed_plans = kept;
                    }
                }
                self.turns.schedule_idle_reclaim();
                Ok(result)
            }
            Q::ReadAttachmentPreview { .. } | Q::ReadAvatar { .. } | Q::GetAppSettings => {
                settings::query(self, s, q)
            }
            Q::ListGroupTasks { .. } | Q::GetGroupTask { .. } => group_tasks::query(self, s, q),
            Q::SearchHistory { .. } => history_search::query(self, s, q),
            Q::ReadTimelineEntryTextChunk { .. } | Q::ExportSessionMarkdown { .. } => {
                session_ops::query(self, s, q)
            }
            Q::GetWorkspaceContextPolicy { .. } => workspace_policy::query(self, s, q),
            Q::LspGotoDefinition { .. }
            | Q::LspHover { .. }
            | Q::LspFindReferences { .. }
            | Q::GetRepoMap { .. }
            | Q::GetLspHostStatus
            | Q::GetVerifyPulse { .. }
            | Q::GetShadowPrecompactStatus { .. }
            | Q::GetWorktreePoolStatus { .. }
            | Q::ListWorkspaceSets
            | Q::RunDoctorChecks { .. }
            | Q::ListAccountProfiles { .. }
            | Q::PreviewAccountSwitch { .. }
            | Q::GetSecretProviderStatus => p2::query(self, s, q),
            Q::ListUnifiedThreads { .. } => {
                let result = p2::query(self, s, q);
                self.turns.schedule_idle_reclaim();
                result
            }
            Q::GetSessionDraft { session_id } => drafts::get(self, s, session_id),
            Q::GetActiveHiringSession => hiring::query(self, s, q),
            Q::GetSpeechConfig | Q::ListSttModels => voice::query(self, s, q),
            Q::ListExternalMcpServers { .. } => mcp_manage::query(self, s, q),
            Q::ListUserHooks { .. } => user_hooks::query(self, s, q),
            Q::GetAskWizard { .. } | Q::ListAskWizards { .. } | Q::ListQuestionBubbles { .. } => {
                ask_wizard::query(self, s, q)
            }
            Q::GetCliInteropLease { .. } | Q::ListCliAdapterManifests => {
                cli_interop::query(self, s, q)
            }
            _ => self.store.db.call(move |db| notes::query(db, q)),
        }
    }
    fn accept_inline(
        &self,
        session_id: SessionId,
        text: String,
        user_entry_seq: SafeU64,
    ) -> Result<A> {
        let sid = session_id.clone();
        self.store.db.write(move |db| {
            // Classification may have yielded to a newer draft in another window.
            let current: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_drafts WHERE session_id=? AND text=?)",
                rusqlite::params![sid.as_str(), text],
                |row| row.get(0),
            )?;
            if current {
                drafts::retire_draft(db, &sid, &[], None, now()?.get())?;
            }
            Ok(())
        })?;
        Ok(A::MessageAccepted {
            session_id,
            user_entry_seq,
            dispatched_turn_ids: vec![],
        })
    }

    fn command(&self, s: &Session, c: C) -> Result<A> {
        match c {
            C::CreateGroupTask { .. }
            | C::UpdateGroupTask { .. }
            | C::AddGroupTaskComment { .. }
            | C::DeleteGroupTask { .. } => return group_tasks::command(self, s, c),
            C::UpsertExternalMcpServer { .. }
            | C::DeleteExternalMcpServer { .. }
            | C::StartMcpOAuth { .. }
            | C::RevokeMcpOAuth { .. }
            | C::ApproveWorkspaceMcpConfig { .. } => return mcp_manage::command(self, s, c),
            C::UpsertUserHook { .. }
            | C::DeleteUserHook { .. }
            | C::ApproveWorkspaceHookConfig { .. }
            | C::SynthesizeUserHookDraft { .. } => return user_hooks::command(self, s, c),
            C::SaveAskWizardDraft { .. }
            | C::SubmitAskWizard { .. }
            | C::CancelAskWizard { .. }
            | C::AnswerQuestionBubble { .. }
            | C::DismissQuestionBubble { .. } => return ask_wizard::command(self, s, c),
            C::SwitchToCliPty { .. }
            | C::ReconcileCliPtyExit { .. }
            | C::UpsertCliAdapterManifest { .. }
            | C::DeleteCliAdapterManifest { .. } => return cli_interop::command(self, s, c),
            C::StartHiringSession { .. }
            | C::SendInterviewTurn { .. }
            | C::SwapHiringCandidate { .. }
            | C::RequestHiringPeerReview { .. }
            | C::ExtendHiringOffer { .. }
            | C::CancelHiringSession { .. }
            | C::UpdateBotPersona { .. } => return hiring::command(self, s, c),
            C::PrepareSpeechCredential { .. }
            | C::SaveSpeechConfig { .. }
            | C::DeleteSpeechCredential { .. }
            | C::TestSpeechRoute { .. }
            | C::CancelVoiceSynthesis { .. }
            | C::TranscribeVoice { .. }
            | C::CancelVoiceTranscription { .. } => return voice::command(self, s, c),
            C::ForkSession { .. } | C::EditAndRegenerate { .. } | C::RetryLastTurn { .. } => {
                return session_ops::command(self, s, c);
            }
            C::DeleteSession { ref session_id } => {
                let sid = session_id.clone();
                let ack = session_ops::command(self, s, c)?;
                let mcp_res = self.resources.revoke_ade_mcp_session(&sid);
                let term_res = self.resources.terminals.teardown_session(&sid);
                mcp_res?;
                term_res?;
                return Ok(ack);
            }
            C::WarmWorktreePool { .. }
            | C::ReleaseWorktreePoolSlot { .. }
            | C::CloneRepository { .. }
            | C::UpsertWorkspaceSet { .. }
            | C::DeleteWorkspaceSet { .. }
            | C::ApplyDoctorFix { .. }
            | C::UpsertAccountProfile { .. }
            | C::DeleteAccountProfile { .. }
            | C::SwitchSessionAccount { .. } => return p2::command(self, s, c),
            C::SaveSessionDraft { .. } => return drafts::save(self, s, c),
            C::SaveUiResumeState { state } => {
                return upgrade_ops::save_ui_resume_state(&self.store, state);
            }
            C::StartAppUpdateDownload {
                target_version,
                expected_sha256,
            } => return self.start_app_update_download(target_version, expected_sha256),
            C::CancelAppUpdate => return self.cancel_app_update(),
            C::PrepareAppUpdateRestart {
                target_version,
                expected_sha256,
                host_approval_receipt_id,
            } => {
                return self.prepare_app_update_restart(
                    s,
                    target_version,
                    expected_sha256,
                    host_approval_receipt_id,
                );
            }
            C::CleanStorage { targets } => return self.clean_storage(targets),
            C::ApplyConfigBackupImport {
                payload_json,
                mode,
                host_approval_receipt_id,
            } => {
                return self.apply_config_backup_import(
                    s,
                    payload_json,
                    mode,
                    host_approval_receipt_id,
                );
            }
            C::ApplyEcosystemImport {
                workspace_scope_id,
                selected_item_ids,
                overwrite_conflicts,
                host_approval_receipt_id,
            } => {
                return self.apply_ecosystem_import(
                    s,
                    workspace_scope_id,
                    selected_item_ids,
                    overwrite_conflicts,
                    host_approval_receipt_id,
                );
            }
            C::ExpandSlashCommand {
                workspace_scope_id,
                bot_id,
                command,
                raw_arguments,
            } => {
                return self.expand_slash_command(
                    s,
                    workspace_scope_id,
                    bot_id,
                    command,
                    raw_arguments,
                );
            }
            C::SendMessage {
                retire_queued_item_id: Some(_),
                ..
            } => return turns::command(self, s, c),
            C::SendMessage { .. } => {
                let (outcome, attempt) =
                    context::epoch_intent::maybe_handle_front_door(self, s, &c)?;
                match outcome {
                    context::epoch_intent::FrontDoorOutcome::NormalMessage => {
                        return turns::input::command_with_attempt(self, s, c, attempt);
                    }
                    context::epoch_intent::FrontDoorOutcome::SuggestedConfirm { user_seq } => {
                        if let C::SendMessage {
                            session_id, text, ..
                        } = c
                        {
                            return self.accept_inline(session_id, text, user_seq);
                        }
                    }
                    context::epoch_intent::FrontDoorOutcome::HandledInline {
                        carry_over_prompt,
                        user_seq,
                    } => {
                        if let Some(prompt) = carry_over_prompt
                            && let C::SendMessage {
                                session_id,
                                attachments,
                                attachment_tokens,
                                mentions,
                                reply_target,
                                reply_to,
                                diff_annotations,
                                override_backend_id,
                                override_model_id,
                                ..
                            } = c
                        {
                            return turns::command(
                                self,
                                s,
                                C::SendMessage {
                                    retire_queued_item_id: None,
                                    session_id,
                                    text: prompt,
                                    attachments,
                                    attachment_tokens,
                                    mentions,
                                    reply_target,
                                    reply_to,
                                    diff_annotations,
                                    override_backend_id,
                                    override_model_id,
                                },
                            );
                        }
                        if let C::SendMessage {
                            session_id, text, ..
                        } = c
                        {
                            return self.accept_inline(session_id, text, user_seq);
                        }
                    }
                }
                return turns::command(self, s, c);
            }
            C::ResolveToolApproval { .. } => {
                return turns::command(self, s, c);
            }
            C::SteerTurn {
                session_id,
                turn_id,
                text,
                attachment_tokens,
            } => {
                let _ = self
                    .turns
                    .on_urgent_fyi(w3_bots::coalesce::GroupNoticeKind::SteerTurn, now()?.get());
                return turns::steer(self, s, session_id, turn_id, text, attachment_tokens);
            }
            C::SwitchTurnBackend { .. } | C::SelectTurnModel { .. } => {
                return self.turns.command(c);
            }
            C::HandoffSession { .. } | C::SetContextPolicy { .. } => {
                return context::command(self, s, c);
            }
            C::UpdateSessionMeta { .. }
            | C::SetSessionPermissionMode { .. }
            | C::UploadAvatar { .. }
            | C::DeleteAvatar { .. }
            | C::SetImageGenerationRoute { .. }
            | C::GenerateAvatar { .. }
            | C::UpdateAppSettings { .. }
            | C::AddMcpServer { .. }
            | C::CreateSkill { .. }
            | C::DedupeMemories { .. } => return settings::command(self, s, c),
            C::PrepareService { .. }
            | C::BeginCredentialEnrollment { .. }
            | C::CreateService { .. }
            | C::UpdateService { .. }
            | C::SetServiceEnabled { .. }
            | C::DeleteService { .. }
            | C::TestService { .. }
            | C::SetBackgroundUtilityRoute { .. } => return services::command(self, s, c),
            C::SetKeepAwakeMode { .. }
            | C::PrepareBackendUpdate { .. }
            | C::ConfirmBackendUpdate { .. } => return w3_runtime::command(self, s, c),
            C::ReviewProposedPlan { .. }
            | C::RevertTurnCheckpoint { .. }
            | C::RevertTurnHunk { .. }
            | C::CompactSessionContext { .. }
            | C::WriteWorkspaceFile { .. }
            | C::CreateWorkspaceEntry { .. }
            | C::RenameWorkspaceEntry { .. } => return w3_work::command(self, s, c),
            C::StageGitPaths { .. }
            | C::UnstageGitPaths { .. }
            | C::ApplyGitHunkIndex { .. }
            | C::DiscardGitWorkingPaths { .. }
            | C::CreateGitCommit { .. }
            | C::RunGitStashOp { .. }
            | C::RunGitSyncOp { .. }
            | C::DraftGitCommitIntent { .. }
            | C::SwitchGitBranch { .. }
            | C::CreateGitBranch { .. } => return git_ops::command(self, s, c),
            C::RotateContextEpoch { .. }
            | C::UndoEpochRotation { .. }
            | C::UpdateEpochCapsule { .. }
            | C::SetEpochPolicy { .. }
            | C::ManageContextEpoch { .. } => return context::epochs::command(self, s, c),
            C::AddProject { .. }
            | C::UpdateProject { .. }
            | C::RemoveProject { .. }
            | C::PrepareConnectorAuth { .. }
            | C::CompleteConnectorAuth { .. }
            | C::DisconnectConnector { .. }
            | C::UpdateLookAroundConfig { .. }
            | C::TriggerLookAround { .. }
            | C::DispatchLookAroundSuggestion { .. }
            | C::ResolveNeedsYou { .. } => return w3_bots::command(self, s, c),
            C::RemoveMcpServer { server_id } => return self.remove_server(s, server_id),
            C::ControlMcpServer { server_id, action } => {
                return self.control_server(s, server_id, action);
            }
            C::BindBotSkill { .. } | C::DeleteSkill { .. } => {
                // Bind discovers manifests outside the writer. Fence deletion through its commit.
                static SKILL_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());
                let _guard = SKILL_WRITE.lock().map_err(|_| Error::Stopped)?;
                return if matches!(c, C::DeleteSkill { .. }) {
                    settings::command(self, s, c)
                } else {
                    self.skill(s, c)
                };
            }
            C::UnbindBotSkill { .. } => return self.skill(s, c),
            C::PrepareScmHookPlan { .. } | C::ExecuteApprovedScmHook { .. } => {
                return self.hook_command(s, c);
            }
            C::CreateManagedWorktree { .. }
            | C::SwitchWorktreeBranch { .. }
            | C::SelectActiveWorktree { .. }
            | C::ReclaimManagedWorktree { .. } => return self.worktree_command(s, c),
            C::CreateGitHubPullRequest { .. } => {
                return github::create_pull_request_command(self, s, c);
            }
            C::WatchGitHubPullRequest { .. } => return github::watch_pull_request(self, s, c),
            C::ResolveRecoveryCheckpoint {
                command_id,
                action_id,
                decision,
                new_command_id,
            } => return self.resolve(s, command_id, action_id, decision, new_command_id),
            C::BeginWorkspaceFileWrite { .. }
            | C::AppendWorkspaceFileChunk { .. }
            | C::CommitWorkspaceFileWrite { .. } => {
                return w3_work::files::chunked_command(self, s, c);
            }
            C::StartManagedProcess { ref session_id, .. } => {
                self.resources
                    .track_managed_proc_session(session_id.clone());
                return self.terminal(s, c);
            }
            C::StartPtySession { .. }
            | C::WritePtyInput { .. }
            | C::ResizePtySession { .. }
            | C::TerminatePtySession { .. }
            | C::StopManagedProcess { .. } => return self.terminal(s, c),
            C::CancelTurn {
                ref session_id,
                ref turn_id,
            } => {
                // Step 1 (< 1ms, 0 DB lock): immediately abort HTTP socket / child PGID
                // and trigger this turn's teardown subtree without disrupting sibling turns.
                let cancel_ts = now()?.get();
                let owner = ask_wizard::begin_cancel(session_id, turn_id)?;
                let _pin = self.turns.pin_cancel(session_id, turn_id);
                self.turns.preempt_turn(session_id, turn_id);
                self.turns.signal_cancel(session_id, turn_id);
                let _ = self
                    .turns
                    .on_urgent_fyi(w3_bots::coalesce::GroupNoticeKind::CancelTurn, cancel_ts);
                let cancel_sid = session_id.as_str().to_owned();
                self.store.db.try_post(move |db| {
                    let _ = turns::outbox::cancel_session_jobs(db, &cancel_sid, cancel_ts);
                });
                let cancel_session_id = session_id.clone();
                let result = self
                    .providers
                    .stop_turn(&self.store, session_id.clone(), turn_id.clone())
                    .and_then(|_| self.turns.command(c));
                ask_wizard::finish_cancel(
                    &self.store,
                    owner,
                    matches!(result, Ok(A::TurnCancelAck { .. })),
                )?;
                let ack = result?;
                // Gate session-wide managed-process & upload teardown on accepted cancel of the
                // target active turn (`INV-ADE-06, 09`): invalid/finished TurnId is a zero-teardown no-op.
                if matches!(ack, A::TurnCancelAck { .. }) {
                    self.resources
                        .terminals
                        .teardown_session_async(cancel_session_id);
                }
                return Ok(ack);
            }
            C::CancelComposerDraft { draft_id } => {
                self.providers.stop_draft(&self.store, draft_id.clone())?;
                let id = draft_id.clone();
                self.store.db.write(move |db| compose::cancel(db, &id))?;
                if let Some(online) = &self.online {
                    online.interrupt(&draft_id);
                }
                if let Some(generator) = &self.composer {
                    generator.interrupt(&draft_id);
                }
                self.changes.notify();
                return Ok(A::ComposerDraftCancelled { draft_id });
            }
            C::UnbindWorkspace { workspace_scope_id } => {
                let closing = self
                    .providers
                    .close_workspace(&self.store, workspace_scope_id.clone())?;
                let _grant = self
                    .store
                    .scm
                    .admission
                    .try_read()
                    .map_err(|_| Error::Denied)?;
                let _native = self.native.barrier.write().map_err(|_| Error::Denied)?;
                let scope = workspace_scope_id.clone();
                let _guard = self.logs.binding_change(None)?;
                let barrier = self
                    .store
                    .mcp
                    .boundary
                    .write()
                    .map_err(|_| Error::Stopped)?;
                let (ack, interrupt, turns, generation) = self.store.db.write(move |db| {
                    use rusqlite::OptionalExtension;
                    let generation = db
                        .query_row(
                            "SELECT generation FROM workspace_bindings WHERE scope=?",
                            [workspace_scope_id.as_str()],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()?;
                    closing.commit(db, &workspace_scope_id)?;
                    w3_work::prune(db)?;
                    w3_bots::unbind(db, &workspace_scope_id)?;
                    crate::hiring::unbind_workspace(db, &workspace_scope_id)?;
                    let turns = turns::revoke(db, &workspace_scope_id)?;
                    let ids = compose::revoke(db, &workspace_scope_id)?;
                    Ok((
                        A::WorkspaceUnbound { workspace_scope_id },
                        ids,
                        turns,
                        generation,
                    ))
                })?;
                drop(barrier);
                drop(_guard);
                // Binding removal has committed. A failed drain cannot undo
                // that revocation or suppress any independent cancellation.
                let cleanup = if let Some(generation) = generation {
                    let evict = self.store.mcp.evict_workspace(scope.as_str(), &generation);
                    let close = self
                        .resources
                        .revoke(&scope, &generation, self.cleanup_check);
                    evict.and(close)
                } else {
                    Ok(())
                };
                let interrupted = self.turns.interrupt(turns);
                self.native.stop(scope.as_str());

                if let Some(online) = &self.online {
                    for id in &interrupt {
                        online.interrupt(id);
                    }
                }
                if let Some(generator) = &self.composer {
                    for id in interrupt {
                        generator.interrupt(&id);
                    }
                }
                self.changes.notify();
                cleanup
                    .and(interrupted)
                    .map_err(|_| Error::OutcomeUnknown)?;
                return Ok(ack);
            }
            C::BindWorkspacePath { raw_path } => {
                let selection = self.gate.select(s, &raw_path)?;
                let path = selection.path.clone();
                let _guard = self.logs.binding_change(Some(selection.id()?))?;
                let (scope, generation) = self.store.db.write(move |db| {
                    turns::admission::check_bind(db, selection.id()?)?;
                    let scope = selection.register(db)?;
                    // The frozen query has no cursor. Never commit a binding
                    // that makes the complete picker list unrecoverable.
                    if json(&workspace::list(db)?)?.len() > MAX_FRAME - 1024 {
                        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
                    }
                    let generation =
                        workspace::generation(db, scope.scope_id().ok_or(Error::Invalid)?)?;
                    Ok((scope, generation))
                })?;
                self.resources.remember(
                    scope.scope_id().ok_or(Error::Invalid)?,
                    path,
                    generation,
                )?;
                return Ok(A::WorkspaceBound { scope });
            }
            C::ProbeAllBackends {
                include_login_shell_path,
            } => {
                return Ok(A::BackendsProbed {
                    backends: self.scan(Some(include_login_shell_path))?,
                    probed_at_ms: now()?,
                });
            }
            C::StartComposeDraft { request } if self.online.is_some() => {
                self.authorize(s, s.subject(), Op::Run)?;
                return self
                    .online
                    .as_ref()
                    .ok_or(Error::Stopped)?
                    .start(self, request);
            }
            C::StartComposeDraft { request } if self.composer.is_some() => {
                return self
                    .composer
                    .as_ref()
                    .ok_or(Error::Stopped)?
                    .start(&self.store, request);
            }
            C::ControlCuaRun { cua_run_id, action } => return self.cua.control(cua_run_id, action),
            C::EmergencyStopCua { session_id } => {
                if let Some(ref sid) = session_id {
                    self.turns.preempt_session(sid);
                    let sid_str = sid.as_str().to_owned();
                    let ts = now()?.get();
                    self.store.db.try_post(move |db| {
                        let _ = turns::outbox::cancel_session_jobs(db, &sid_str, ts);
                    });
                }
                return self.cua.stop(session_id);
            }
            C::SetDebugLogging { enabled } => return self.logs.toggle(&self.store, enabled),
            C::ClearDebugLogs { workspace_scope_id } => {
                let ack = self.logs.clear(workspace_scope_id)?;
                self.store.db.mark_reclaim_pending();
                return Ok(ack);
            }
            C::ExportDebugBundle { workspace_scope_id } => {
                return self.logs.export(workspace_scope_id);
            }
            _ => {}
        }
        let detach_sid = match &c {
            C::DetachWorkspace { session_id } | C::SwitchWorkspace { session_id, .. } => {
                Some(session_id.clone())
            }
            _ => None,
        };
        let providers = self.providers.clone();
        let mut result = self.store.db.write(move |db| {
            if let C::UpsertFallbackChain { slots, .. } = &c {
                for slot in slots {
                    if let Some(level) = slot.effort.as_deref() {
                        let route = providers
                            .route(&slot.backend_id)
                            .filter(|r| r.matches_model(&slot.model_id))
                            .ok_or(Error::Invalid)?;
                        route.effort_for_model(&slot.model_id, Some(level))?;
                    }
                }
            }
            let result = compose::command(db, c)?;
            if matches!(
                result,
                A::FallbackChainSaved { .. }
                    | A::FallbackChainDeleted { .. }
                    | A::BotSaved { .. }
                    | A::BotDeleted { .. }
                    | A::GroupSaved { .. }
                    | A::GroupDeleted { .. }
            ) {
                turns::prune_choices(db, Some(&providers))?;
            }
            if json(&result)?.len() > MAX_FRAME - 1024 {
                return Err(Error::Invalid);
            }
            Ok(result)
        })?;
        if let Some(sid) = detach_sid {
            let mcp_res = self.resources.revoke_ade_mcp_session(&sid);
            let term_res = self.resources.terminals.teardown_session(&sid);
            mcp_res?;
            term_res?;
        }
        if let A::BotSaved { bot } = &mut result {
            w3_bots::project_bot(self, s, bot)?;
        }
        Ok(result)
    }
}

// A broken public frame with an intact correlation envelope must not be
// mistaken for a private control. Preserve legacy rejection for unkeyed input.
pub(super) fn malformed(bytes: &[u8]) -> Option<ServerFrame> {
    let raw: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let field = |name: &str| raw.get(name)?.as_str().filter(|id| id.len() <= 128);
    match raw.get("type")?.as_str()? {
        "query" | "command" => Some(failure(
            Some(RequestId::new(field("request_id")?)),
            None,
            ErrorCode::InvalidFrame,
        )),
        "subscribe" | "unsubscribe" => Some(failure(
            None,
            Some(SubscriptionId::new(field("subscription_id")?)),
            ErrorCode::InvalidFrame,
        )),
        _ => None,
    }
}
fn scoped(frame: &ClientFrame, subject: uuid::Uuid) -> uuid::Uuid {
    let key = match frame {
        ClientFrame::Command {
            command: C::CreateGitHubPullRequest { worktree_id, .. },
            ..
        } => worktree_id.as_str(),
        ClientFrame::Command {
            command:
                C::SendMessage { session_id, .. }
                | C::UpdateSessionMeta { session_id, .. }
                | C::SetSessionPermissionMode { session_id, .. }
                | C::SetContextPolicy { session_id, .. }
                | C::HandoffSession { session_id, .. }
                | C::ResolveToolApproval { session_id, .. }
                | C::WriteWorkspaceFile { session_id, .. }
                | C::BeginWorkspaceFileWrite { session_id, .. }
                | C::AppendWorkspaceFileChunk { session_id, .. }
                | C::CommitWorkspaceFileWrite { session_id, .. }
                | C::StartManagedProcess { session_id, .. }
                | C::StopManagedProcess { session_id, .. }
                | C::SelectTurnModel { session_id, .. }
                | C::ReviewProposedPlan { session_id, .. }
                | C::RevertTurnCheckpoint { session_id, .. }
                | C::CompactSessionContext { session_id, .. }
                | C::BindWorkspace { session_id, .. }
                | C::SwitchWorkspace { session_id, .. }
                | C::DetachWorkspace { session_id }
                | C::ForkSession {
                    source_session_id: session_id,
                    ..
                }
                | C::EditAndRegenerate { session_id, .. }
                | C::RetryLastTurn { session_id, .. }
                | C::DeleteSession { session_id }
                | C::SteerTurn { session_id, .. }
                | C::RevertTurnHunk { session_id, .. }
                | C::WatchGitHubPullRequest { session_id, .. }
                | C::SaveSessionDraft { session_id, .. }
                | C::SwitchGitBranch { session_id, .. }
                | C::CreateGitBranch { session_id, .. }
                | C::CreateWorkspaceEntry { session_id, .. }
                | C::RenameWorkspaceEntry { session_id, .. }
                | C::RotateContextEpoch { session_id, .. }
                | C::UndoEpochRotation { session_id, .. }
                | C::UpdateEpochCapsule { session_id, .. }
                | C::ManageContextEpoch { session_id, .. }
                | C::SwitchToCliPty { session_id, .. }
                | C::ReconcileCliPtyExit { session_id, .. }
                | C::SetEpochPolicy {
                    session_id: Some(session_id),
                    ..
                }
                | C::EmergencyStopCua {
                    session_id: Some(session_id),
                },
            ..
        }
        | ClientFrame::Query {
            query:
                Q::LoadSession { session_id, .. }
                | Q::ListWorkspaceFiles { session_id, .. }
                | Q::ReadWorkspaceFile { session_id, .. }
                | Q::ReadWorkspaceFileChunk { session_id, .. }
                | Q::InspectWorkspaceEntryForTrash { session_id, .. }
                | Q::QuickOpenFiles {
                    active_session_id: Some(session_id),
                    ..
                }
                | Q::ListManagedProcesses { session_id }
                | Q::ReadManagedProcessLog { session_id, .. }
                | Q::ListManagedPorts { session_id }
                | Q::GetCuaRun { session_id }
                | Q::GetTurnDiff { session_id, .. }
                | Q::ReadTimelineEntryTextChunk { session_id, .. }
                | Q::ExportSessionMarkdown { session_id, .. }
                | Q::GetWorkspaceContextPolicy { session_id }
                | Q::GetSessionDraft { session_id }
                | Q::ListContextEpochs { session_id, .. }
                | Q::GetEpochCapsule { session_id, .. }
                | Q::ListAskWizards { session_id, .. }
                | Q::ListQuestionBubbles {
                    parent_session_id: session_id,
                    ..
                }
                | Q::GetCliInteropLease { session_id }
                | Q::GetEpochPolicy {
                    session_id: Some(session_id),
                }
                | Q::SearchHistory {
                    session_id: Some(session_id),
                    ..
                }
                | Q::ListGroupTasks {
                    session_id: Some(session_id),
                    ..
                }
                | Q::ListAgentOptions {
                    session_id: Some(session_id),
                    ..
                },
            ..
        }
        | ClientFrame::Subscribe {
            topic:
                StreamTopic::SessionTimeline { session_id }
                | StreamTopic::ModelSelection { session_id }
                | StreamTopic::CuaStatus {
                    session_id: Some(session_id),
                },
            ..
        } => session_id.as_str(),
        ClientFrame::Command {
            command:
                C::CancelTurn { turn_id, .. }
                | C::SwitchTurnBackend {
                    turn_id: Some(turn_id),
                    ..
                },
            ..
        } => turn_id.as_str(),
        ClientFrame::Command {
            command:
                C::GuideBackend { backend_id, .. } | C::BindBackendCredential { backend_id, .. },
            ..
        } => backend_id.as_str(),
        ClientFrame::Command {
            command:
                C::DeleteMemory { memory_id }
                | C::UndoDeleteMemory { memory_id }
                | C::SetMemoryPinned { memory_id, .. }
                | C::UpsertMemory {
                    memory_id: Some(memory_id),
                    ..
                },
            ..
        } => memory_id.as_str(),
        ClientFrame::Command {
            command: C::ControlCuaRun { cua_run_id, .. },
            ..
        } => cua_run_id.as_str(),
        ClientFrame::Command {
            command:
                C::SendInterviewTurn { hiring_id, .. }
                | C::SwapHiringCandidate { hiring_id, .. }
                | C::RequestHiringPeerReview { hiring_id, .. }
                | C::ExtendHiringOffer { hiring_id, .. }
                | C::CancelHiringSession { hiring_id, .. },
            ..
        }
        | ClientFrame::Subscribe {
            topic: StreamTopic::Hiring { hiring_id },
            ..
        } => hiring_id.as_str(),
        _ => return subject,
    };
    uuid::Uuid::try_parse(key).unwrap_or(subject)
}
pub(crate) use turns::live::tools::browser_tools;

#[derive(Clone)]
pub(crate) struct AdeWorkRoot(w3_work::files::Root);

impl AdeWorkRoot {
    pub(crate) fn from_verified(
        session_id: SessionId,
        scope_id: WorkspaceScopeId,
        generation: String,
        directory: String,
        path: std::path::PathBuf,
    ) -> Result<Self> {
        Ok(Self(w3_work::files::Root::from_verified(
            session_id, scope_id, generation, directory, path,
        )?))
    }

    pub(crate) fn check(&self, db: &Connection) -> Result<()> {
        self.0.check(db)
    }

    pub(crate) fn dispatch_proc_or_plan(
        &self,
        store: &Store,
        proc_host: &crate::pty::proc_host::ManagedProcHost,
        scope: (&SessionId, &WorkspaceScopeId),
        call: (&str, &serde_json::Value, &[u8]),
    ) -> std::result::Result<String, (i32, String)> {
        let (session_id, workspace_scope_id) = scope;
        let (name, args, canary) = call;
        use turns::live::tools::{plan_tools, proc_tools};
        match name {
            "hex_proc_start" => proc_tools::parse_proc_start_args(args)
                .map_err(|e| (-32602, e))
                .and_then(|p| {
                    proc_host.ensure_session_guard_entry(session_id);
                    proc_tools::run_proc_start(proc_host, &self.0, &p, canary)
                        .map_err(|e| (-32004, e))
                }),
            "hex_proc_read_log" => proc_tools::parse_proc_read_log_args(args)
                .map_err(|e| (-32602, e))
                .and_then(|p| {
                    proc_tools::run_proc_read_log(proc_host, session_id, &p, canary)
                        .map_err(|e| (-32004, e))
                }),
            "hex_proc_list_ports" => proc_tools::run_proc_list_ports(proc_host, session_id, canary)
                .map_err(|e| (-32004, e)),
            "hex_proc_stop" => proc_tools::parse_proc_stop_args(args)
                .map_err(|e| (-32602, e))
                .and_then(|p| {
                    proc_tools::run_proc_stop(proc_host, session_id, &p).map_err(|e| (-32004, e))
                }),
            "hex_plan_update_step" => {
                let p = plan_tools::parse_plan_update_args(args).map_err(|e| (-32602, e))?;
                let req = plan_tools::PlanStepUpdateRequest {
                    session_id: session_id.clone(),
                    workspace_scope_id: Some(workspace_scope_id.clone()),
                    plan_id: ProposedPlanId::new(p.plan_id),
                    step_id: p.step_id,
                    completed: p.completed,
                    evidence_summary: p.evidence_summary,
                    expected_version: p.expected_version,
                    expected_plan_digest: p.expected_plan_digest,
                };
                let sec = canary.to_vec();
                let res = store
                    .db
                    .write(move |db| plan_tools::update_plan_step(db, &req, &sec))
                    .map_err(|e| (-32004, format!("Plan step update rejected: {e}")))?;
                serde_json::to_string(&res).map_err(|_| (-32603, "Serialization error".to_owned()))
            }
            _ => Err((-32601, format!("Unknown ADE MCP tool: {name}"))),
        }
    }
}

pub(crate) fn effective_session_permission(
    db: &Connection,
    session_id: &SessionId,
) -> Result<hex_core::SessionPermissionMode> {
    turns::approval::effective_session_permission(db, session_id)
}

impl Kernel {
    /// Lazily binds (or reuses) the per-session `0o600` UDS built-in ADE MCP Server
    /// inside the live running daemon (`P0-5`, `INV-ADE-15, 16, 17`).
    /// Zero listeners or processes exist until a bound session requests one; tearing down
    /// the session, detaching/unbinding the workspace, or shutting down the daemon closes
    /// the listener, revokes the token, and removes the socket deterministically.
    pub(in crate::transport) fn ensure_ade_mcp_session(
        &self,
        s: &Session,
        session_id: SessionId,
    ) -> Result<(std::path::PathBuf, String)> {
        self.gate.application(s)?;
        let _ = self.principal(s)?;
        let sid = session_id.clone();
        let (scope_id, generation) = self.store.db.call(move |db| {
            let summary = SessionSummary::get(db, &sid)?;
            require(!summary.archived)?;
            workspace::check(db, &summary)?;
            let scope = summary.workspace.scope_id().cloned().ok_or(Error::Denied)?;
            let generation = workspace::generation(db, &scope)?;
            Ok((scope, generation))
        })?;
        self.owner(s, Some(session_id.clone()), Some(scope_id.clone()))?;
        self.resources
            .track_managed_proc_session(session_id.clone());
        let workspace_path = self.directory(&scope_id)?;
        let stale_listener = {
            let mut map = self.resources.ade_mcp.lock().map_err(|_| Error::Stopped)?;
            if let Some(entry) = map.get(&session_id)
                && entry.scope == scope_id
                && entry.generation == generation
                && entry.listener.socket_path().exists()
            {
                return Ok((
                    entry.listener.socket_path().to_path_buf(),
                    entry.listener.auth_token().to_owned(),
                ));
            }
            map.remove(&session_id).map(|entry| entry.listener)
        };
        if let Some(mut old) = stale_listener {
            old.shutdown()?;
        }
        let binding = crate::mcp::ade_server::AdeMcpSessionBinding {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            generation: generation.clone(),
            workspace_path,
        };
        let server = std::sync::Arc::new(crate::mcp::ade_server::AdeMcpServer::new(
            self.store.clone(),
            binding,
            std::sync::Arc::clone(crate::pty::proc_host::ManagedProcHost::global()),
            std::sync::Arc::clone(&self.resources.ade_browser_gateway),
        )?);
        let listener = server.bind_uds(&self.store.root)?;
        let endpoint = (
            listener.socket_path().to_path_buf(),
            listener.auth_token().to_owned(),
        );
        self.resources
            .install_ade_mcp_listener(session_id, scope_id, generation, listener)?;
        Ok(endpoint)
    }
}
pub use compose::{DraftOrigin, OfflineReason};
pub use turns::providers::{LoopbackControls, LoopbackStage, NativeEvidence, NativeProfile};
