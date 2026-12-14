//! Correlate wire variants and echoed identities only. No reducer or permission inference.
use hex_protocol::{
    BackendId, CommandRequest as C, CommandResponse as A, CuaStopScope, GuideAction as G,
    GuideResult as R, QueryRequest as Q, QueryResponse as S, TimelineEntryKind, WorkspaceScope,
};

pub fn local_snapshot(snapshot: &hex_protocol::CuaGlobalSnapshot) -> bool {
    snapshot
        .active_runs
        .iter()
        .all(|run| run.host_id.is_local())
}

pub fn query(q: &Q, s: &S) -> bool {
    match (q, s) {
        (Q::ProtocolInfo, S::ProtocolInfo { host, info }) => {
            host.is_local() && info.protocol_version == hex_protocol::PROTOCOL_VERSION
        }
        (Q::ListSessions { .. }, S::SessionList { sessions }) => sessions
            .iter()
            .all(|s| s.host_id.is_local() && (s.workspace.is_unbound() || bound(&s.workspace))),
        (Q::LoadSession { session_id, .. }, S::SessionLoaded { snapshot }) => {
            snapshot.summary.host_id.is_local()
                && (snapshot.summary.workspace.is_unbound() || bound(&snapshot.summary.workspace))
                && session_id == &snapshot.summary.session_id
                && snapshot.entries.iter().all(|entry| {
                    session_id == &entry.session_id
                        && match &entry.kind {
                            TimelineEntryKind::SwitchoverNotice { trace } => {
                                session_id == &trace.session_id
                            }
                            _ => true,
                        }
                })
                && snapshot
                    .active_cua
                    .as_ref()
                    .is_none_or(|r| r.host_id.is_local() && session_id == &r.session_id)
        }
        (Q::CuaGlobalSnapshot, S::CuaGlobalSnapshot { snapshot }) => local_snapshot(snapshot),
        (Q::ListBoundWorkspaces, S::BoundWorkspaces { workspaces }) => workspaces.iter().all(bound),
        (Q::DebugLogStatus, S::DebugLogStatus { .. })
        | (Q::ListBots, S::BotList { .. })
        | (Q::ListGroups, S::GroupList { .. })
        | (Q::ListFallbackChains, S::FallbackChainList { .. }) => true,
        (Q::GetBot { bot_id }, S::BotDetail { bot }) => bot_id == &bot.bot_id,
        (Q::GetGroup { group_id }, S::GroupDetail { group }) => group_id == &group.group_id,
        (Q::QueryMemories { scope, .. }, S::MemoryList { entries }) => scope
            .as_ref()
            .is_none_or(|id| entries.iter().all(|m| id == &m.scope)),
        (Q::ListBackends { kind_filter }, S::BackendList { backends }) => backends
            .iter()
            .all(|b| b.host_id.is_local() && kind_filter.as_ref().is_none_or(|k| k == &b.kind)),
        (Q::GetUsageReport { window, dimension }, S::UsageReport { report }) => {
            window == &report.window
                && report
                    .attribution
                    .iter()
                    .all(|row| dimension == &row.dimension)
        }
        (Q::ExportUsageReport { window, format }, S::UsageExport { export }) => {
            window == &export.window && format == &export.format
        }
        (Q::GetCuaRun { session_id }, S::CuaRun { run }) => run
            .as_ref()
            .is_none_or(|r| r.host_id.is_local() && session_id == &r.session_id),
        _ => false,
    }
}

fn guide(id: &BackendId, g: &G, r: &R) -> bool {
    match (g, r) {
        (G::RequestInstallPlan, R::InstallPlanReady { plan }) => id == &plan.backend_id,
        (G::ConfirmInstall { .. }, R::InstallStarted { backend_id, .. })
        | (G::StartOAuthLogin, R::OAuthBrowserLaunched { backend_id, .. })
        | (G::StartPtyLogin, R::PtyLoginOpened { backend_id, .. })
        | (G::OpenKeychainPrompt { .. }, R::KeychainEnrollmentRequired { backend_id, .. })
        | (G::PinBinaryPath { .. }, R::BinaryPathPinned { backend_id, .. }) => id == backend_id,
        _ => false,
    }
}

pub fn bound(scope: &WorkspaceScope) -> bool {
    let (id, digest, label) = match scope {
        WorkspaceScope::Unbound => return false,
        WorkspaceScope::Directory {
            scope_id,
            dir_hash,
            display_name,
        } => (scope_id, dir_hash, display_name),
        WorkspaceScope::GitRepo {
            scope_id,
            common_dir_hash,
            display_name,
            branch,
            ..
        } => {
            if branch
                .as_deref()
                .is_some_and(|s| s.starts_with('/') || s.chars().any(char::is_control))
            {
                return false;
            }
            (scope_id, common_dir_hash, display_name)
        }
    };
    let safe =
        |s: &str| !s.is_empty() && !s.contains(['/', '\\']) && !s.chars().any(char::is_control);
    safe(id.as_str())
        && safe(label)
        && digest.as_str().len() == 64
        && digest.as_str().bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn same_scope(a: &WorkspaceScope, b: &WorkspaceScope) -> bool {
    use WorkspaceScope::*;
    match (a, b) {
        (Unbound, Unbound) => true,
        (
            GitRepo {
                scope_id: lhs,
                common_dir_hash: x,
                ..
            },
            GitRepo {
                scope_id: rhs,
                common_dir_hash: y,
                ..
            },
        )
        | (
            Directory {
                scope_id: lhs,
                dir_hash: x,
                ..
            },
            Directory {
                scope_id: rhs,
                dir_hash: y,
                ..
            },
        ) => lhs == rhs && x == y && bound(b),
        _ => false,
    }
}

pub fn command(c: &C, a: &A) -> bool {
    match (c, a) {
        (C::BindWorkspacePath { .. }, A::WorkspaceBound { scope }) => bound(scope),
        (
            C::UnbindWorkspace { workspace_scope_id },
            A::WorkspaceUnbound {
                workspace_scope_id: id,
            },
        ) => workspace_scope_id == id,
        (C::CancelComposerDraft { draft_id }, A::ComposerDraftCancelled { draft_id: id }) => {
            draft_id == id
        }
        (
            C::CreateSession {
                target, workspace, ..
            },
            A::SessionCreated { session },
        ) => {
            session.host_id.is_local()
                && target == &session.target
                && same_scope(workspace, &session.workspace)
        }
        (
            C::BindWorkspace {
                session_id,
                workspace,
            }
            | C::SwitchWorkspace {
                session_id,
                workspace,
            },
            A::WorkspaceUpdated {
                session_id: s,
                workspace: w,
                ..
            },
        ) => session_id == s && same_scope(workspace, w),
        (
            C::DetachWorkspace { session_id },
            A::WorkspaceUpdated {
                session_id: s,
                workspace,
                ..
            },
        ) => session_id == s && workspace.is_unbound(),
        (C::SendMessage { session_id, .. }, A::MessageAccepted { session_id: s, .. }) => {
            session_id == s
        }
        (
            C::CancelTurn {
                session_id,
                turn_id,
            },
            A::TurnCancelAck {
                session_id: s,
                turn_id: t,
                ..
            },
        ) => session_id == s && turn_id == t,
        (
            C::SwitchTurnBackend {
                session_id, bot_id, ..
            },
            A::TurnBackendSwitched {
                session_id: s,
                bot_id: b,
                ..
            },
        ) => session_id == s && bot_id == b,
        (
            C::UpsertBot {
                bot_id,
                fallback_chain_id,
                ..
            },
            A::BotSaved { bot },
        ) => {
            bot_id.as_ref().is_none_or(|id| id == &bot.bot_id)
                && fallback_chain_id == &bot.fallback_chain_id
        }
        (C::DeleteBot { bot_id }, A::BotDeleted { bot_id: id })
        | (C::UpdateBotSoul { bot_id, .. }, A::BotSoulUpdated { bot_id: id, .. }) => bot_id == id,
        (C::PolishBotSoul { bot_id, .. }, A::BotSoulPolished { result }) => {
            bot_id == &result.bot_id
        }
        (C::UpsertGroup { group_id, .. }, A::GroupSaved { group }) => {
            group_id.as_ref().is_none_or(|id| id == &group.group_id)
        }
        (C::DeleteGroup { group_id }, A::GroupDeleted { group_id: id }) => group_id == id,
        (C::UpsertFallbackChain { chain_id, .. }, A::FallbackChainSaved { chain }) => {
            chain_id.as_ref().is_none_or(|id| id == &chain.chain_id)
        }
        (C::DeleteFallbackChain { chain_id }, A::FallbackChainDeleted { chain_id: id }) => {
            chain_id == id
        }
        (C::StartComposeDraft { .. }, A::ComposeDraftStarted { .. })
        | (C::ConfirmComposeDraft { .. }, A::ComposeDraftConfirmed { .. }) => true,
        (
            C::UpsertMemory {
                memory_id, scope, ..
            },
            A::MemorySaved { entry },
        ) => memory_id.as_ref().is_none_or(|id| id == &entry.memory_id) && scope == &entry.scope,
        (C::SetMemoryPinned { memory_id, .. }, A::MemorySaved { entry })
        | (C::UndoDeleteMemory { memory_id }, A::MemoryRestored { entry }) => {
            memory_id == &entry.memory_id
        }
        (C::DeleteMemory { memory_id }, A::MemoryDeleted { result }) => {
            memory_id == &result.memory_id
        }
        (C::ProbeAllBackends { .. }, A::BackendsProbed { backends, .. }) => {
            backends.iter().all(|b| b.host_id.is_local())
        }
        (C::GuideBackend { backend_id, action }, A::BackendGuideResult { result }) => {
            guide(backend_id, action, result)
        }
        (
            C::BindBackendCredential {
                backend_id,
                credential_handle_id,
                ..
            },
            A::BackendCredentialBound {
                backend_id: b,
                credential_handle_id: h,
            },
        ) => backend_id == b && credential_handle_id == h,
        (C::ControlCuaRun { cua_run_id, .. }, A::CuaControlAck { snapshot }) => {
            snapshot.host_id.is_local() && cua_run_id == &snapshot.cua_run_id
        }
        (C::EmergencyStopCua { session_id }, A::CuaEmergencyStopped { ack }) => {
            session_id == &ack.session_id
                && ack.scope
                    == if session_id.is_some() {
                        CuaStopScope::SessionOnly
                    } else {
                        CuaStopScope::LocalCuaAndBrowserWriteLeases
                    }
        }
        (
            C::AckCuaShortcutReady {
                instance_epoch,
                request_id,
                registered,
            },
            A::CuaShortcutAcked {
                instance_epoch: epoch,
                request_id: echoed,
                registered: actual,
            },
        ) => instance_epoch == epoch && request_id == echoed && registered == actual,
        (C::SetDebugLogging { enabled }, A::DebugLoggingUpdated { enabled: actual }) => {
            enabled == actual
        }
        (C::ExportDebugBundle { .. }, A::DebugBundleExported { redacted: true, .. })
        | (C::ClearDebugLogs { .. }, A::DebugLogsCleared { .. }) => true,
        _ => false,
    }
}
