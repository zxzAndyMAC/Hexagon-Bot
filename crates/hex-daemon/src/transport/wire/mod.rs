//! Authenticated application protocol. Never deserialize authority from a frame.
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
        sessions::init(db)?;
        workspace::init(db)?;
        streams::init(db)?;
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
    store.db.write(activate)
}
pub(crate) fn activate(db: &rusqlite::Connection) -> Result<(SafeU64, bool)> {
    catalog::seed(db)?;
    backends::init(db)?;
    usage::init(db)?;
    turns::recover(db)?;
    compose::recover(db)?;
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
                    C::BindBackendCredential { .. }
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
                    C::GuideBackend {
                        action: GuideAction::ConfirmInstall { .. } | GuideAction::RequestInstallPlan,
                        ..
                    },
                ..
            } => Op::Install,
            ClientFrame::Command {
                command: C::SendMessage { .. } | C::SwitchTurnBackend { .. } | C::CancelTurn { .. },
                ..
            } => Op::Run,
            ClientFrame::Command { .. } => Op::Write,
            _ => Op::Read,
        };
        self.authorize(s, scoped(&frame, s.subject()), op)?;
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
        let response = match frame {
            ClientFrame::Ping { seq } => ServerFrame::Pong {
                seq,
                protocol_version: PROTOCOL_VERSION,
                host: ExecutionHostId::local(),
                daemon_instance_epoch: self.epoch,
            },
            ClientFrame::Query { request_id, query } => answer(
                request_id,
                self.query(query, runtime),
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
            } => answer(
                request_id,
                self.command(s, command),
                |request_id, result| ServerFrame::CommandAck { request_id, result },
            ),
            ClientFrame::Subscribe {
                subscription_id,
                topic,
                since_seq,
            } => match streams.subscribe(subscription_id.clone(), topic, since_seq) {
                Ok(()) => return Ok(()),
                Err(e) => failure(None, Some(subscription_id), code(e)),
            },
            ClientFrame::Unsubscribe { subscription_id } => {
                self.cua.disconnect(s.subject(), Some(&subscription_id));
                streams.remove(&subscription_id);
                return Ok(());
            }
        };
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
mod catalog;
mod cua;
pub use cua::CuaSupervisor;
mod turns;
pub(super) use streams::Changes;
pub(super) use turns::{Engine, providers::Providers};
mod compose;
pub(super) use compose::{Generator, online::Online};
mod streams;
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
        Err(e) => failure(Some(id), None, code(e)),
    }
}
fn code(e: Error) -> ErrorCode {
    match e {
        Error::Rpc(c) => c,
        Error::Invalid => ErrorCode::ValidationFailed,
        Error::Stale => ErrorCode::Conflict,
        Error::Denied => ErrorCode::Unauthorized,
        Error::OutcomeUnknown => ErrorCode::UnknownSideEffectInFlight,
        Error::Exhausted => ErrorCode::BackendUnavailable,
        _ => ErrorCode::Internal,
    }
}
impl Kernel {
    fn query(&self, q: Q, runtime: &super::Runtime<'_>) -> Result<R> {
        match q {
            Q::ListBoundWorkspaces => Ok(R::BoundWorkspaces {
                workspaces: self.store.db.call(|db| workspace::list(db))?,
            }),
            Q::GetUsageReport { window, dimension } => Ok(R::UsageReport {
                report: Box::new(self.usage(window, dimension)?),
            }),
            Q::ExportUsageReport { window, format } => Ok(R::UsageExport {
                export: self.export_usage(window, format)?,
            }),
            Q::ListBackends { kind_filter } => Ok(R::BackendList {
                backends: self
                    .backends(true)?
                    .into_iter()
                    .filter(|b| kind_filter.is_none_or(|k| b.kind == k))
                    .map(|mut b| {
                        self.project_reference(runtime, &mut b);
                        b
                    })
                    .collect(),
            }),
            Q::CuaGlobalSnapshot => Ok(R::CuaGlobalSnapshot {
                snapshot: self.cua.global(self.epoch)?.1,
            }),
            Q::GetCuaRun { session_id } => Ok(R::CuaRun {
                run: self
                    .cua
                    .global(self.epoch)?
                    .1
                    .active_runs
                    .into_iter()
                    .find(|r| r.session_id == session_id),
            }),
            Q::DebugLogStatus => Ok(R::DebugLogStatus {
                status: self.logs.status()?,
            }),
            Q::ProtocolInfo => Ok(R::ProtocolInfo {
                info: ProtocolVersionInfo::for_instance(self.epoch),
                host: ExecutionHostId::local(),
            }),
            Q::ListSessions { .. } | Q::LoadSession { .. } => {
                let mut result = self.store.db.call(move |db| notes::query(db, q))?;
                let runs = self.cua.global(self.epoch)?.1.active_runs;
                let project = |s: &mut SessionSummary| {
                    let run = runs.iter().find(|r| r.session_id == s.session_id);
                    s.active_cua_state = run.map(|r| r.state);
                    run.cloned()
                };
                match &mut result {
                    R::SessionList { sessions } => {
                        for s in sessions {
                            project(s);
                        }
                    }
                    R::SessionLoaded { snapshot } => {
                        snapshot.active_cua = project(&mut snapshot.summary)
                    }
                    _ => return Err(Error::Invalid),
                }
                Ok(result)
            }
            _ => self.store.db.call(move |db| notes::query(db, q)),
        }
    }
    fn command(&self, s: &Session, c: C) -> Result<A> {
        match c {
            C::CancelTurn {
                ref session_id,
                ref turn_id,
            } => {
                self.providers
                    .stop_turn(&self.store, session_id.clone(), turn_id.clone())?;
                return self.turns.command(c);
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
                let (ack, interrupt, turns) = self.store.db.write(move |db| {
                    closing.commit(db, &workspace_scope_id)?;
                    let turns = turns::revoke(db, &workspace_scope_id)?;
                    let ids = compose::revoke(db, &workspace_scope_id)?;
                    Ok((A::WorkspaceUnbound { workspace_scope_id }, ids, turns))
                })?;
                drop(_guard);
                self.turns.interrupt(turns)?;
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
                return Ok(ack);
            }
            C::BindWorkspacePath { raw_path } => {
                let selection = self.gate.select(s, &raw_path)?;
                let _guard = self.logs.binding_change(Some(selection.id()?))?;
                return self.store.db.write(move |db| {
                    turns::admission::check_bind(db, selection.id()?)?;
                    let scope = selection.register(db)?;
                    // The frozen query has no cursor. Never commit a binding
                    // that makes the complete picker list unrecoverable.
                    if json(&workspace::list(db)?)?.len() > MAX_FRAME - 1024 {
                        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
                    }
                    Ok(A::WorkspaceBound { scope })
                });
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
            C::EmergencyStopCua { session_id } => return self.cua.stop(session_id),
            C::SetDebugLogging { enabled } => return self.logs.toggle(&self.store, enabled),
            C::ClearDebugLogs { workspace_scope_id } => return self.logs.clear(workspace_scope_id),
            C::ExportDebugBundle { workspace_scope_id } => {
                return self.logs.export(workspace_scope_id);
            }
            _ => {}
        }
        if matches!(c, C::SendMessage { .. } | C::SwitchTurnBackend { .. }) {
            return self.turns.command(c);
        }
        let providers = self.providers.clone();
        self.store.db.write(move |db| {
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
        })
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
            command:
                C::SendMessage { session_id, .. }
                | C::BindWorkspace { session_id, .. }
                | C::SwitchWorkspace { session_id, .. }
                | C::DetachWorkspace { session_id }
                | C::EmergencyStopCua {
                    session_id: Some(session_id),
                },
            ..
        }
        | ClientFrame::Query {
            query: Q::LoadSession { session_id, .. } | Q::GetCuaRun { session_id },
            ..
        }
        | ClientFrame::Subscribe {
            topic:
                StreamTopic::SessionTimeline { session_id }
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
        _ => return subject,
    };
    uuid::Uuid::try_parse(key).unwrap_or(subject)
}
pub use compose::{DraftOrigin, OfflineReason};
pub use turns::providers::{LoopbackControls, LoopbackStage, NativeEvidence, NativeProfile};
