//! Correlate wire variants and echoed identities only. No reducer or permission inference.
use crate::workspace::{branch as safe_branch, public_text};
use hex_protocol::{
    BackendId, BotId, BrowserInputAction, BrowserNavigationAction, CheckoutKind,
    CommandRequest as C, CommandResponse as A, CuaStopScope, FrameId, GuideAction as G,
    GuideResult as R, HookExecutionOutcome, QueryRequest as Q, QueryResponse as S,
    SkillBindingSummary, SkillBindingTarget, SkillScope, WorkspaceScope,
};

pub fn local_snapshot(snapshot: &hex_protocol::CuaGlobalSnapshot) -> bool {
    snapshot
        .active_runs
        .iter()
        .all(|run| run.host_id.is_local())
}

// B1b: the protocol carries padded standard Base64. Validate its alphabet,
// terminal pad bits and raw byte count without allocating a second pixel buffer.
// Rejecting a bad preview costs another read; accepting one can misplace input.
pub(crate) fn chunk_len(data: &str) -> Option<u64> {
    let bytes = data.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = match bytes {
        [.., b'A' | b'Q' | b'g' | b'w', b'=', b'='] => 2,
        [.., last, b'='] if b"AEIMQUYcgkosw048".contains(last) => 1,
        _ => 0,
    };
    bytes[..bytes.len() - padding]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        .then_some((bytes.len() / 4 * 3 - padding) as u64)
}

pub fn query(q: &Q, s: &S) -> bool {
    match (q, s) {
        (Q::ReadTimelineEntryTextChunk { .. }, S::TimelineEntryTextChunk { .. }) => {
            crate::rpc::query(q, s)
        }
        (Q::ReadTimelineEntryTextChunk { .. }, _) | (_, S::TimelineEntryTextChunk { .. }) => false,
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
                && snapshot
                    .proposed_plans
                    .iter()
                    .all(|p| session_id == &p.session_id)
                && snapshot
                    .entries
                    .iter()
                    .all(|entry| session_id == &entry.session_id && crate::rpc::timeline(entry))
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
        (
            Q::ReadBrowserFrameChunk {
                session_id,
                sequence,
                offset,
                max_bytes,
            },
            S::BrowserFrameChunk {
                session_id: id,
                sequence: seq,
                mime_type,
                total_bytes,
                offset: start,
                data_base64,
                next_offset,
                done,
            },
        ) => {
            // The slice DTO echoes no document_epoch or target_generation.
            // The Peer fences daemon lifetimes; the UI owns summary/assembly.
            session_id == id
                && sequence == seq
                && offset == start
                && matches!(mime_type.as_str(), "image/png" | "image/jpeg")
                && max_bytes.get() <= hex_protocol::MAX_BROWSER_FRAME_CHUNK_BYTES
                && chunk_len(data_base64).is_some_and(|len| {
                    len <= max_bytes.get()
                        && offset.checked_add(len).is_some_and(|end| {
                            if *done {
                                end == *total_bytes && next_offset.is_none()
                            } else {
                                end < *total_bytes && *next_offset == Some(end)
                            }
                        })
                })
        }
        (Q::GetBrowserDiagnostics { session_id, .. }, S::BrowserDiagnostics { diagnostics }) => {
            session_id == &diagnostics.session_id
        }
        (
            Q::ListWorktrees { workspace_scope_id },
            S::WorktreeList {
                workspace_scope_id: id,
                worktrees,
            },
        ) => {
            workspace_scope_id == id
                && worktrees
                    .iter()
                    .all(|w| &w.workspace_scope_id == id && public_tree(w))
        }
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
        (Q::DebugLogStatus, S::DebugLogStatus { status }) => status
            .workspaces
            .iter()
            .all(|w| public_text(&w.display_name) && public_text(w.workspace_scope_id.as_str())),
        (Q::ListBots, S::BotList { .. })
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
        _ => crate::v3::query(q, s) || crate::rpc::query(q, s),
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
            if branch.as_deref().is_some_and(|s| !safe_branch(s)) {
                return false;
            }
            (scope_id, common_dir_hash, display_name)
        }
    };
    !id.as_str().is_empty()
        && public_text(id.as_str())
        && crate::workspace::display_name(label)
        && digest.as_str().len() == 64
        && digest.as_str().bytes().all(|b| b.is_ascii_hexdigit())
}

fn public_tree(tree: &hex_protocol::WorktreeSummary) -> bool {
    public_text(tree.worktree_id.as_str())
        && public_text(tree.workspace_scope_id.as_str())
        && safe_branch(&tree.branch_name)
        && (public_text(&tree.display_label) || tree.display_label == tree.branch_name)
        && tree.head_oid.as_deref().is_none_or(public_text)
        && tree
            .account_scope
            .as_ref()
            .is_none_or(|a| public_text(&a.host) && crate::workspace::scm_account_id(&a.account_id))
}

pub(crate) fn sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// scm/hooks.rs emits <origin>/<context SHA-256>:<path SHA-256>.
// A slash is structural only in these positions. Frozen protocol examples
// also use the short indexed form (0/pre-push) without the digest pair.
fn hook_label(kind: hex_protocol::ScmHookKind, label: &str) -> bool {
    use hex_protocol::ScmHookKind::*;
    let (origin, tagged) = if let Some((prefix, digest)) = label.split_once(':') {
        let Some((origin, tag)) = prefix.rsplit_once('/') else {
            return false;
        };
        if !sha256_hex(tag) || !sha256_hex(digest) {
            return false;
        }
        (origin, true)
    } else {
        (label, false)
    };
    let file = match kind {
        WorktreeSetup if tagged => return origin == "setup",
        WorktreeSetup => {
            return !origin.contains('/')
                && !origin.chars().any(char::is_whitespace)
                && crate::workspace::relative_label(origin);
        }
        CustomConfigHook => {
            return tagged
                && origin
                    .strip_prefix("hook.")
                    .and_then(|s| s.strip_suffix(".command"))
                    .is_some_and(crate::workspace::hook_name);
        }
        PrePush => "pre-push",
        PostCheckout => "post-checkout",
        ReferenceTransaction => "reference-transaction",
    };
    match origin.split_once('/') {
        Some((index, name)) => {
            name == file
                && index.bytes().all(|b| b.is_ascii_digit())
                && index.parse::<usize>().is_ok()
                && (index == "0" || !index.starts_with('0'))
        }
        None => !tagged && origin == file,
    }
}

pub(crate) fn public_plan(plan: &hex_protocol::HookApprovalRequestSummary) -> bool {
    use hex_protocol::ScmHookActionKind;
    let action_ok = match &plan.action {
        ScmHookActionKind::Push { remote } => {
            !matches!(remote.as_str(), "" | "." | "..")
                && !remote.starts_with('-')
                && remote
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                && crate::workspace::relative_label(remote)
        }
        ScmHookActionKind::WorktreeSetup { setup_label } => {
            crate::workspace::relative_label(setup_label)
        }
    };
    !plan.plan_id.as_str().is_empty()
        && public_text(plan.plan_id.as_str())
        && !plan.worktree_id.as_str().is_empty()
        && public_text(plan.worktree_id.as_str())
        && sha256_hex(plan.combined_digest.as_str())
        && action_ok
        && plan.hooks.iter().all(|h| {
            hook_label(h.kind, &h.relative_label) && sha256_hex(h.identity.sha256.as_str())
        })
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
        | BrowserInputAction::Drag { frame_id, .. }
        | BrowserInputAction::InsertText { frame_id, .. }
        | BrowserInputAction::KeyPress { frame_id, .. }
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
        (
            C::SendMessage {
                session_id,
                reply_to,
                ..
            },
            A::MessageAccepted {
                session_id: s,
                user_entry_seq,
                ..
            },
        ) => {
            session_id == s
                && reply_to.as_ref().is_none_or(|r| {
                    crate::v3::reply(session_id, r) && r.target_seq < *user_entry_seq
                })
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
                default_workspace_id,
                capability_overrides,
                look_around,
                ..
            },
            A::BotSaved { bot },
        ) => {
            bot_id.as_ref().is_none_or(|id| id == &bot.bot_id)
                && fallback_chain_id == &bot.fallback_chain_id
                // None preserves a prior default only on update (#232 e2697).
                && ((bot_id.is_some() && default_workspace_id.is_none())
                    || default_workspace_id == &bot.default_workspace_id)
                && capability_overrides
                    .as_ref()
                    .is_none_or(|v| v == &bot.capability_overrides)
                && look_around
                    .as_ref()
                    .is_none_or(|v| crate::v3::look_around(v, &bot.look_around))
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
            public_tree(worktree)
                && worktree.kind == CheckoutKind::ManagedWorktree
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
        ) => {
            public_tree(worktree)
                && worktree_id == &worktree.worktree_id
                && branch_name == &worktree.branch_name
        }
        (
            C::SelectActiveWorktree {
                workspace_scope_id,
                worktree_id,
            },
            A::ActiveWorktreeSelected {
                workspace_scope_id: res_scope,
                worktree,
            },
        ) => {
            public_tree(worktree)
                && workspace_scope_id == res_scope
                && workspace_scope_id == &worktree.workspace_scope_id
                && worktree_id == &worktree.worktree_id
                && worktree.is_current == Some(true)
        }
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
            public_plan(plan)
                && worktree_id == &plan.worktree_id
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
        _ => crate::v3::command(c, a) || crate::rpc::command(c, a),
    }
}
