//! Correlate wire variants and echoed identities only. No reducer or permission inference.
use hex_protocol::{
    BackendId, BotId, BrowserInputAction, BrowserNavigationAction, CheckoutKind,
    CommandRequest as C, CommandResponse as A, CuaStopScope, FrameId, GuideAction as G,
    GuideResult as R, HookExecutionOutcome, QueryRequest as Q, QueryResponse as S,
    SkillBindingSummary, SkillBindingTarget, SkillScope, TimelineEntryKind, WorkspaceScope,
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
        (
            Q::GetBrowserFrameSummary { session_id },
            S::BrowserFrameSummary {
                session_id: id,
                frame,
                ..
            },
        ) => session_id == id && frame.as_ref().is_none_or(|f| &f.frame_id.session_id == id),
        (Q::GetBrowserDiagnostics { session_id, .. }, S::BrowserDiagnostics { diagnostics }) => {
            session_id == &diagnostics.session_id
        }
        (
            Q::ListWorktrees { workspace_scope_id },
            S::WorktreeList {
                workspace_scope_id: id,
                worktrees,
            },
        ) => workspace_scope_id == id && worktrees.iter().all(|w| &w.workspace_scope_id == id),
        (
            Q::FetchGitHubSummary {
                account_scope,
                repository,
                ..
            },
            S::GitHubSummary { summary },
        ) => account_scope == &summary.account_scope && repository == &summary.repository,
        // W15-W2A: global entries have no competing owner. Compare only pairs
        // of explicit scopes. Discovery and visibility remain daemon decisions.
        (Q::ListMcpServers { workspace_scope_id }, S::McpServerList { servers }) => {
            servers.iter().all(
                |server| match (&server.workspace_scope_id, workspace_scope_id) {
                    (Some(actual), Some(requested)) => actual == requested,
                    _ => true,
                },
            )
        }
        (
            Q::ListSkills {
                workspace_scope_id,
                bot_id,
            },
            S::SkillCatalog {
                manifests,
                bindings,
            },
        ) => {
            manifests.iter().all(|m| match &m.scope {
                SkillScope::Global => true,
                SkillScope::Workspace {
                    workspace_scope_id: id,
                } => workspace_scope_id.as_ref().is_none_or(|s| s == id),
                SkillScope::Bot { bot_id: id } => bot_id.as_ref().is_none_or(|b| b == id),
            }) && bindings.iter().all(|b| match &b.target {
                SkillBindingTarget::Global => true,
                SkillBindingTarget::Bot { bot_id: id } => bot_id.as_ref().is_none_or(|b| b == id),
            })
        }
        (Q::GetUpgradeStatus, S::UpgradeStatus { .. })
        | (Q::ListRecoveryCheckpoints { .. }, S::RecoveryCheckpointList { .. }) => true,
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

pub fn input_frame(action: &BrowserInputAction) -> &FrameId {
    match action {
        BrowserInputAction::Click { frame_id, .. }
        | BrowserInputAction::InsertText { frame_id, .. }
        | BrowserInputAction::Scroll { frame_id, .. } => frame_id,
    }
}

fn bot_binding(binding: &SkillBindingSummary, id: &BotId, name: &str) -> bool {
    matches!(&binding.target, SkillBindingTarget::Bot { bot_id } if id == bot_id)
        && name == binding.skill_name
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
        (
            C::OpenBrowserSession {
                session_id,
                viewport,
            },
            A::BrowserSessionOpened {
                session_id: id,
                viewport: actual,
                ..
            },
        ) => session_id == id && viewport.as_ref().is_none_or(|v| v == actual),
        (C::CloseBrowserSession { session_id }, A::BrowserSessionClosed { session_id: id, .. }) => {
            session_id == id
        }
        (
            C::NavigateBrowser { session_id, action },
            A::BrowserNavigated {
                session_id: id,
                viewport,
                outcome_unknown,
            },
        ) => {
            session_id == id
                && (*outcome_unknown
                    || !matches!(action, BrowserNavigationAction::SetViewport { viewport: requested } if requested != viewport))
        }
        (C::CaptureBrowserFrame { session_id }, A::BrowserFrameCaptured { frame }) => {
            session_id == &frame.frame_id.session_id
        }
        (
            C::AnnotateBrowserElement {
                session_id,
                frame_id,
                ..
            },
            A::BrowserElementAnnotated { draft },
        ) => {
            session_id == &frame_id.session_id
                && frame_id == &draft.frame_id
                && frame_id.document_epoch == draft.annotation.document_epoch
                && frame_id.sequence == draft.annotation.frame_seq
                && draft.requires_human_confirmation
        }
        (
            C::DispatchBrowserInput { session_id, action },
            A::BrowserInputDispatched {
                session_id: id,
                frame_id,
                ..
            },
        ) => session_id == id && id == &frame_id.session_id && input_frame(action) == frame_id,
        (
            C::CreateManagedWorktree {
                workspace_scope_id,
                branch_name,
                account_scope,
                ..
            },
            A::WorktreeCreated { worktree },
        ) => {
            worktree.kind == CheckoutKind::ManagedWorktree
                && workspace_scope_id == &worktree.workspace_scope_id
                && branch_name == &worktree.branch_name
                && account_scope == &worktree.account_scope
        }
        (
            C::SwitchWorktreeBranch {
                worktree_id,
                branch_name,
            },
            A::WorktreeSwitched { worktree },
        ) => worktree_id == &worktree.worktree_id && branch_name == &worktree.branch_name,
        (
            C::ReclaimManagedWorktree { worktree_id, .. },
            A::WorktreeReclaimed {
                worktree_id: id, ..
            },
        ) => worktree_id == id,
        (
            C::PrepareScmHookPlan {
                worktree_id,
                action,
                hooks_enabled_by_user,
            },
            A::ScmHookPlanPrepared { plan, .. },
        ) => {
            worktree_id == &plan.worktree_id
                && action == &plan.action
                && hooks_enabled_by_user == &plan.hooks_enabled_by_user
        }
        (
            C::ExecuteApprovedScmHook {
                plan_id,
                worktree_id,
                expected_combined_digest,
                verified_identities,
                hooks_enabled_by_user,
            },
            A::ScmHookExecuted { outcome },
        ) => {
            // W15-W2A: this is correlation, never approval. A mismatch costs
            // reconciliation; accepting a different plan could confirm the wrong write.
            match outcome {
                HookExecutionOutcome::ExecutedApproved {
                    plan_id: id,
                    combined_digest,
                } => plan_id == id && expected_combined_digest == combined_digest,
                HookExecutionOutcome::PendingHumanApproval { summary } => {
                    plan_id == &summary.plan_id
                        && worktree_id == &summary.worktree_id
                        && expected_combined_digest == &summary.combined_digest
                        && hooks_enabled_by_user == &summary.hooks_enabled_by_user
                        && verified_identities
                            .iter()
                            .eq(summary.hooks.iter().map(|h| &h.identity))
                }
                HookExecutionOutcome::ExecutedWithHooksDisabled
                | HookExecutionOutcome::RejectedToctouMismatch { .. }
                | HookExecutionOutcome::Denied { .. }
                | HookExecutionOutcome::OutcomeUnknown { .. } => true,
            }
        }
        (C::ControlMcpServer { server_id, .. }, A::McpServerUpdated { server }) => {
            server_id == &server.server_id
        }
        (
            C::BindBotSkill {
                bot_id,
                skill_name,
                content_digest,
                credential_ref,
                ..
            },
            A::BotSkillBindingUpdated { binding },
        ) => {
            bot_binding(binding, bot_id, skill_name)
                && binding.enabled
                && content_digest == &binding.content_digest
                && credential_ref == &binding.credential_ref
        }
        (
            C::UnbindBotSkill {
                bot_id, skill_name, ..
            },
            A::BotSkillBindingUpdated { binding },
        ) => bot_binding(binding, bot_id, skill_name) && !binding.enabled,
        (
            C::StartPtySession {
                session_id,
                workspace_scope_id,
                dimensions,
                ..
            },
            A::PtySessionStarted { pty },
        ) => {
            session_id == &pty.session_id
                && workspace_scope_id == &pty.workspace_scope_id
                && dimensions == &pty.dimensions
        }
        (
            C::WritePtyInput {
                pty_session_id,
                lane,
                data,
            },
            A::PtyInputAccepted {
                pty_session_id: id,
                lane: actual,
                accepted_bytes,
            },
        ) => pty_session_id == id && lane == actual && accepted_bytes.get() <= data.len() as u64,
        (
            C::ResizePtySession {
                pty_session_id,
                dimensions,
            },
            A::PtySessionResized {
                pty_session_id: id,
                dimensions: actual,
            },
        ) => pty_session_id == id && dimensions == actual,
        (
            C::TerminatePtySession { pty_session_id, .. },
            A::PtySessionTerminated {
                pty_session_id: id, ..
            },
        ) => pty_session_id == id,
        // D21 returns the reviewed checkpoint. new_command_id belongs to a
        // possible subsequent attempt, and has no echo in this response.
        (
            C::ResolveRecoveryCheckpoint {
                command_id,
                action_id,
                decision,
                ..
            },
            A::RecoveryCheckpointResolved {
                entry,
                applied_decision,
            },
        ) => {
            command_id == &entry.command_id
                && action_id == &entry.action_id
                && decision == applied_decision
        }
        (C::SetDebugLogging { enabled }, A::DebugLoggingUpdated { enabled: actual }) => {
            enabled == actual
        }
        (C::ExportDebugBundle { .. }, A::DebugBundleExported { redacted: true, .. })
        | (C::ClearDebugLogs { .. }, A::DebugLogsCleared { .. }) => true,
        _ => false,
    }
}
