//! Correlate only fields carried by the frozen DTOs. Filesystem containment,
//! revision commits and authorization stay with the daemon.
use crate::{pair, workspace::public_text};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as S, *,
};
use sha2::{Digest, Sha256};

pub fn id(s: &str) -> bool {
    !s.trim().is_empty() && !s.chars().any(char::is_control)
}

fn relative(path: &str) -> bool {
    !path.contains([':', '\\'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|s| !matches!(s, "" | "." | ".."))
}

pub fn reply(session: &SessionId, r: &ReplyReference) -> bool {
    session == &r.target_session_id
        && id(session.as_str())
        && id(&r.author_display)
        && r.excerpt.chars().count() <= MAX_REPLY_EXCERPT_CHARS
        && crate::workspace::non_secret(&r.author_display)
        && crate::workspace::non_secret_text(&r.excerpt)
}

pub(crate) fn endpoint(url: &str, local: bool) -> bool {
    tauri::Url::parse(url).is_ok_and(|u| {
        u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && crate::workspace::non_secret(url)
            && if local {
                matches!(u.scheme(), "http" | "https")
                    && u.host_str().is_some_and(|h| {
                        h == "localhost"
                            || h.trim_matches(['[', ']'])
                                .parse::<std::net::IpAddr>()
                                .is_ok_and(|ip| ip.is_loopback())
                    })
            } else {
                u.scheme() == "https"
            }
    })
}

pub fn valid_query(q: &Q) -> bool {
    match q {
        Q::ListWorkspaceFiles {
            session_id,
            scope_id,
            rel_dir,
            ..
        } => {
            id(session_id.as_str())
                && id(scope_id.as_str())
                && rel_dir
                    .as_deref()
                    .is_none_or(|s| s.is_empty() || relative(s))
        }
        Q::ReadWorkspaceFile {
            session_id,
            scope_id,
            rel_path,
            ..
        } => id(session_id.as_str()) && id(scope_id.as_str()) && relative(rel_path),
        Q::GetService { service_id } => id(service_id.as_str()),
        Q::FetchServiceModels {
            service_or_draft_id,
            ..
        } => id(service_or_draft_id),
        Q::ListAgentOptions { bot_id, session_id } => {
            id(bot_id.as_str()) && session_id.as_ref().is_none_or(|s| id(s.as_str()))
        }
        Q::GetQuotaWindows { backend_id } | Q::CheckBackendUpdate { backend_id } => {
            backend_id.as_ref().is_none_or(|b| id(b.as_str()))
        }
        Q::ListLookAroundSuggestions { bot_id, .. } => {
            bot_id.as_ref().is_none_or(|b| id(b.as_str()))
        }
        Q::ListNeedsYou {
            workspace_scope_id, ..
        } => workspace_scope_id.as_ref().is_none_or(|s| id(s.as_str())),
        Q::GetTurnDiff {
            session_id,
            turn_id,
        } => id(session_id.as_str()) && turn_id.as_ref().is_none_or(|t| id(t.as_str())),
        Q::ListContextEpochs { session_id, .. } => id(session_id.as_str()),
        Q::GetEpochCapsule {
            session_id,
            capsule_id,
        } => id(session_id.as_str()) && id(capsule_id.as_str()),
        Q::GetEpochPolicy { session_id } => session_id.as_ref().is_none_or(|s| id(s.as_str())),
        Q::ListExternalMcpServers { workspace_scope_id }
        | Q::ListUserHooks { workspace_scope_id } => workspace_scope_id
            .as_ref()
            .is_none_or(|w| id(w.as_str())),
        Q::GetAskWizard { wizard_id } => id(wizard_id.as_str()),
        Q::ListAskWizards { session_id, .. } | Q::GetCliInteropLease { session_id } => {
            id(session_id.as_str())
        }
        Q::ListQuestionBubbles {
            parent_session_id, ..
        } => id(parent_session_id.as_str()),
        Q::ListCliAdapterManifests
        | Q::GetLspHostStatus
        | Q::ListWorkspaceSets
        | Q::RunDoctorChecks { .. }
        | Q::GetSecretProviderStatus => true,
        Q::LspGotoDefinition {
            workspace_scope_id,
            rel_path,
            ..
        }
        | Q::LspHover {
            workspace_scope_id,
            rel_path,
            ..
        }
        | Q::LspFindReferences {
            workspace_scope_id,
            rel_path,
            ..
        } => id(workspace_scope_id.as_str()) && relative(rel_path),
        Q::GetRepoMap {
            workspace_scope_id,
            session_id,
            ..
        } => {
            id(workspace_scope_id.as_str())
                && session_id.as_ref().is_none_or(|s| id(s.as_str()))
        }
        Q::GetVerifyPulse { session_id } => id(session_id.as_str()),
        Q::GetShadowPrecompactStatus { session_id, bot_id } => {
            id(session_id.as_str()) && bot_id.as_ref().is_none_or(|b| id(b.as_str()))
        }
        Q::GetWorktreePoolStatus { workspace_scope_id } => id(workspace_scope_id.as_str()),
        Q::ListUnifiedThreads {
            workspace_scope_id,
            backend_id,
            ..
        } => {
            workspace_scope_id
                .as_ref()
                .is_none_or(|w| id(w.as_str()))
                && backend_id.as_ref().is_none_or(|b| id(b.as_str()))
        }
        Q::ListAccountProfiles { provider } => provider.as_deref().is_none_or(id),
        Q::PreviewAccountSwitch {
            session_id,
            bot_id,
            target_account_id,
        } => id(session_id.as_str()) && id(bot_id.as_str()) && id(target_account_id),
        _ => true,
    }
}

pub fn valid_command(c: &C) -> bool {
    match c {
        C::SendMessage {
            session_id,
            reply_to,
            ..
        } => id(session_id.as_str()) && reply_to.as_ref().is_none_or(|r| reply(session_id, r)),
        C::WriteWorkspaceFile {
            session_id,
            scope_id,
            rel_path,
            content_utf8,
            expected_sha256,
            ..
        } => {
            id(session_id.as_str())
                && id(scope_id.as_str())
                && relative(rel_path)
                && content_utf8.len() <= 48 * 1024
                && expected_sha256
                    .as_ref()
                    .is_none_or(|v| pair::sha256_hex(v.as_str()))
        }
        C::PrepareService {
            draft,
            target_service_id,
            expected_rev,
        } => {
            target_service_id.is_some() == expected_rev.is_some()
                && target_service_id.as_ref().is_none_or(|s| id(s.as_str()))
                && endpoint(&draft.base_url, draft.local_no_key)
                && public_text(&draft.name)
        }
        C::BeginCredentialEnrollment { draft_id } => id(draft_id.as_str()),
        C::CreateService {
            command_id,
            draft_id,
            ..
        } => id(command_id.as_str()) && id(draft_id.as_str()),
        C::UpdateService {
            command_id,
            service_id,
            draft_id,
            ..
        } => id(command_id.as_str()) && id(service_id.as_str()) && id(draft_id.as_str()),
        C::SetServiceEnabled {
            command_id,
            service_id,
            ..
        }
        | C::DeleteService {
            command_id,
            service_id,
            ..
        } => id(command_id.as_str()) && id(service_id.as_str()),
        C::SetBackgroundUtilityRoute {
            command_id,
            service_id,
            model_id,
        } => {
            id(command_id.as_str())
                && service_id.as_ref().is_none_or(|s| id(s.as_str()))
                && model_id.as_deref().is_none_or(id)
        }
        C::TestService {
            service_or_draft_id,
            ..
        } => id(service_or_draft_id),
        C::SelectTurnModel {
            session_id,
            bot_id,
            backend_id,
            model_id,
            ..
        } => [
            session_id.as_str(),
            bot_id.as_str(),
            backend_id.as_str(),
            model_id,
        ]
        .into_iter()
        .all(id),
        C::PrepareBackendUpdate { backend_id } => id(backend_id.as_str()),
        C::ConfirmBackendUpdate {
            plan_id,
            expected_pin,
            ..
        } => id(plan_id.as_str()) && pair::sha256_hex(expected_pin.as_str()),
        C::AddProject { workspace, .. } => pair::bound(workspace),
        C::UpdateProject { project_id, .. } | C::RemoveProject { project_id, .. } => {
            id(project_id.as_str())
        }
        C::PrepareConnectorAuth { connector_id, .. } => {
            connector_id.as_ref().is_none_or(|s| id(s.as_str()))
        }
        C::CompleteConnectorAuth {
            challenge_id,
            command_id,
            connector_id,
            ..
        } => id(challenge_id) && id(command_id.as_str()) && id(connector_id.as_str()),
        C::DisconnectConnector { connector_id, .. } => id(connector_id.as_str()),
        C::UpdateLookAroundConfig { bot_id, .. } => id(bot_id.as_str()),
        C::TriggerLookAround {
            bot_id,
            workspace_scope_id,
        } => id(bot_id.as_str()) && workspace_scope_id.as_ref().is_none_or(|s| id(s.as_str())),
        C::DispatchLookAroundSuggestion {
            suggestion_id,
            target_session_id,
        } => {
            id(suggestion_id.as_str()) && target_session_id.as_ref().is_none_or(|s| id(s.as_str()))
        }
        C::ResolveNeedsYou { item_id, .. } => id(item_id.as_str()),
        C::ReviewProposedPlan {
            session_id,
            plan_id,
            ..
        } => id(session_id.as_str()) && id(plan_id.as_str()),
        C::RevertTurnCheckpoint {
            session_id,
            turn_id,
        } => id(session_id.as_str()) && id(turn_id.as_str()),
        C::CompactSessionContext { session_id, .. } => id(session_id.as_str()),
        C::RotateContextEpoch {
            command_id,
            session_id,
            ..
        } => id(command_id.as_str()) && id(session_id.as_str()),
        C::UndoEpochRotation {
            command_id,
            session_id,
            rotation_id,
        } => id(command_id.as_str()) && id(session_id.as_str()) && id(rotation_id.as_str()),
        C::UpdateEpochCapsule {
            session_id,
            capsule_id,
            ..
        } => id(session_id.as_str()) && id(capsule_id.as_str()),
        C::SetEpochPolicy { session_id, policy } => {
            session_id.as_ref().is_none_or(|s| id(s.as_str())) && policy.is_valid()
        }
        C::ManageContextEpoch {
            session_id,
            context_epoch_id,
            ..
        } => id(session_id.as_str()) && id(context_epoch_id.as_str()),
        C::DeleteExternalMcpServer { server_id } | C::RevokeMcpOAuth { server_id } => {
            id(server_id.as_str())
        }
        C::StartMcpOAuth {
            server_id,
            redirect_uri,
            ..
        } => id(server_id.as_str()) && endpoint(redirect_uri, true),
        C::DeleteUserHook { hook_id } => id(hook_id),
        C::SaveAskWizardDraft { wizard_id, .. }
        | C::SubmitAskWizard { wizard_id, .. }
        | C::CancelAskWizard { wizard_id } => id(wizard_id.as_str()),
        C::AnswerQuestionBubble { bubble_id, .. } | C::DismissQuestionBubble { bubble_id, .. } => {
            id(bubble_id.as_str())
        }
        C::SwitchToCliPty {
            session_id, bot_id, ..
        } => id(session_id.as_str()) && id(bot_id.as_str()),
        C::ReconcileCliPtyExit {
            session_id,
            lease_id,
            ..
        } => id(session_id.as_str()) && id(lease_id.as_str()),
        C::DeleteCliAdapterManifest { manifest_id } => id(manifest_id),
        C::PickBrowserElement { session_id, .. }
        | C::PreviewBrowserCssEdits { session_id, .. }
        | C::RevertBrowserCssEdits { session_id, .. }
        | C::SubmitVisualAnnotationBundle { session_id, .. } => id(session_id.as_str()),
        C::WarmWorktreePool {
            workspace_scope_id, ..
        } => id(workspace_scope_id.as_str()),
        C::ReleaseWorktreePoolSlot {
            workspace_scope_id,
            worktree_id,
        } => id(workspace_scope_id.as_str()) && id(worktree_id.as_str()),
        C::CloneRepository {
            clone_id,
            parent_workspace_scope_id,
            target_dir_name,
            ..
        } => {
            id(clone_id.as_str())
                && id(parent_workspace_scope_id.as_str())
                && relative(target_dir_name)
        }
        C::UpsertWorkspaceSet {
            primary_scope_id, ..
        } => id(primary_scope_id.as_str()),
        C::DeleteWorkspaceSet { set_id } => id(set_id.as_str()),
        C::ApplyDoctorFix {
            workspace_scope_id, ..
        } => workspace_scope_id
            .as_ref()
            .is_none_or(|w| id(w.as_str())),
        C::UpsertAccountProfile { profile } => {
            id(&profile.account_id) && id(&profile.provider) && id(&profile.secret_ref.uri)
        }
        C::DeleteAccountProfile { account_id } => id(account_id),
        C::SwitchSessionAccount {
            session_id,
            bot_id,
            target_account_id,
            ..
        } => id(session_id.as_str()) && id(bot_id.as_str()) && id(target_account_id),
        _ => true,
    }
}

pub fn selection(s: &ResolvedModelSelection, handoff: Option<&HandoffCapsule>) -> bool {
    id(s.session_id.as_str())
        && id(s.saved_backend_id.as_str())
        && id(&s.saved_model_id)
        && id(s.bot_id.as_str())
        && id(s.next_turn_backend_id.as_str())
        && id(&s.next_turn_model_id)
        && s.active_backend_id.is_some() == s.active_model_id.is_some()
        && handoff.is_none_or(|h| {
            s.applied_policy == MidTurnSwitchPolicy::AbortAndHandoff
                && h.to_backend_id == s.next_turn_backend_id
                && h.to_model_id == s.next_turn_model_id
                && h.to_effort == s.next_turn_effort
        })
}

pub fn quotas(filter: &Option<BackendId>, windows: &[QuotaWindow]) -> bool {
    windows.iter().all(|w| {
        (filter.is_none() || &w.backend_id == filter)
            && w.remaining_bps.is_none_or(|n| n <= 10000)
            && (w.enforcement != QuotaEnforcement::HardStop
                || w.trust_tier == QuotaTrustTier::Authoritative)
    })
}

fn project(p: &ProjectEntry) -> bool {
    id(p.project_id.as_str())
        && p.default_bot_id.as_ref().is_none_or(|bot| id(bot.as_str()))
        && pair::bound(&p.workspace)
        && matches!(
            (&p.workspace, p.kind),
            (WorkspaceScope::GitRepo { .. }, ProjectKind::GitRepo)
                | (WorkspaceScope::Directory { .. }, ProjectKind::PlainFolder)
        )
}

pub fn service(s: &ServiceView) -> bool {
    id(s.id.as_str())
        && public_text(&s.name)
        && crate::workspace::non_secret(&s.endpoint_display)
        && !matches!(&s.test_state,ServiceTestState::Failed{summary,..} if !crate::workspace::non_secret(summary))
        && match &s.key_state {
            ServiceKeyState::Stored {
                fingerprint_redacted,
            } => public_text(fingerprint_redacted),
            _ => true,
        }
}

pub fn query(q: &Q, s: &S) -> bool {
    match (q, s) {
        (Q::ListProviderPresets, S::ProviderPresetList { presets, .. }) => {
            presets.iter().all(|p| id(&p.id))
        }
        (Q::ListServices, S::ServiceList { services }) => services.iter().all(service),
        (Q::GetService { service_id }, S::ServiceDetail { service: s }) => {
            service_id == &s.id && service(s)
        }
        (Q::FetchServiceModels { cursor, .. }, S::ServiceModelPage { page }) => {
            page.models.iter().all(|m| id(&m.id))
                && (cursor.is_none() || cursor != &page.next_cursor)
        }
        (Q::ListAgentOptions { session_id, bot_id }, S::AgentOptions { options }) => {
            session_id == &options.session_id
                && bot_id == &options.bot_id
                && options.active_selection.as_ref().is_none_or(|s| {
                    Some(&s.session_id) == session_id.as_ref()
                        && bot_id == &s.bot_id
                        && selection(s, None)
                })
        }
        (
            Q::GetQuotaWindows { backend_id },
            S::QuotaWindows {
                backend_id: b,
                windows,
                ..
            },
        ) => backend_id == b && quotas(b, windows),
        (Q::GetKeepAwake, S::KeepAwake { .. }) => true,
        (Q::CheckBackendUpdate { backend_id }, S::BackendUpdateList { updates }) => {
            updates.iter().all(|u| {
                id(u.backend_id.as_str()) && backend_id.as_ref().is_none_or(|b| b == &u.backend_id)
            })
        }
        (Q::ListProjects { include_archived }, S::ProjectList { projects }) => projects
            .iter()
            .all(|p| project(p) && (*include_archived || !p.archived)),
        (Q::ListConnectors, S::ConnectorList { connectors }) => connectors.iter().all(|c| {
            id(c.id.as_str())
                && c.account_display
                    .as_deref()
                    .is_none_or(crate::workspace::non_secret)
        }),
        (
            Q::ListLookAroundSuggestions {
                bot_id,
                include_resolved,
            },
            S::LookAroundSuggestionList { suggestions },
        ) => suggestions.iter().all(|s| {
            bot_id.as_ref().is_none_or(|b| b == &s.bot_id)
                && (*include_resolved || s.status == LookAroundSuggestionStatus::Pending)
        }),
        (
            Q::ListNeedsYou {
                workspace_scope_id, ..
            },
            S::NeedsYouList { entries },
        ) => entries.iter().all(|e| {
            id(e.item_id.as_str())
                && (workspace_scope_id.is_none() || workspace_scope_id == &e.workspace_scope_id)
                && match &e.detail {
                    NeedsYouDetail::HookApproval { summary } => pair::public_plan(summary),
                    NeedsYouDetail::BotQuestion { bot_id, .. } => {
                        e.bot_id.as_ref().is_none_or(|b| b == bot_id)
                    }
                    NeedsYouDetail::LookAroundSuggestion { suggestion: s } => {
                        e.bot_id.as_ref().is_none_or(|b| b == &s.bot_id)
                            && e.workspace_scope_id == s.workspace_scope_id
                    }
                    NeedsYouDetail::RecoveryCheckpoint { .. }
                    | NeedsYouDetail::ToolApproval { .. } => true,
                }
        }),
        (
            Q::GetTurnDiff {
                session_id,
                turn_id,
            },
            S::TurnDiff { diff },
        ) => {
            session_id == &diff.session_id
                && turn_id
                    .as_ref()
                    .is_none_or(|t| Some(t) == diff.turn_id.as_ref())
                && diff.files.iter().all(|f| relative(&f.relative_path))
        }
        (
            Q::ListWorkspaceFiles {
                scope_id,
                rel_dir,
                max_entries,
                ..
            },
            S::WorkspaceFiles {
                scope_id: s,
                entries,
            },
        ) => {
            scope_id == s
                && max_entries.is_none_or(|m| entries.len() <= m as usize)
                && entries.iter().all(|e| {
                    let (parent, name) = e.rel_path.rsplit_once('/').unwrap_or(("", &e.rel_path));
                    relative(&e.rel_path)
                        && name == e.name
                        && parent == rel_dir.as_deref().unwrap_or_default()
                })
        }
        (
            Q::ReadWorkspaceFile {
                rel_path,
                max_bytes,
                ..
            },
            S::WorkspaceFileContent { file },
        ) => {
            let n = file.content_utf8.len() as u64;
            n <= 48 * 1024
                && rel_path == &file.rel_path
                && max_bytes.is_none_or(|m| n <= u64::from(m))
                && if file.truncated {
                    n < file.size_bytes.get() && pair::sha256_hex(file.sha256.as_str())
                } else {
                    n == file.size_bytes.get() && digest(&file.content_utf8, &file.sha256)
                }
        }
        _ => false,
    }
}

fn digest(text: &str, hash: &Sha256Hex) -> bool {
    crate::trust::matches_hash(hash.as_str(), &Sha256::digest(text.as_bytes()))
}

pub fn look_around(request: &LookAroundConfig, actual: &LookAroundConfig) -> bool {
    let mut expected = request.clone();
    expected.last_run_at_ms = actual.last_run_at_ms;
    &expected == actual
}

pub fn command(c: &C, a: &A) -> bool {
    match (c, a) {
        (C::PrepareService { draft, .. }, A::ServicePrepared { prepared: p }) => {
            id(p.draft_id.as_str())
                && draft.protocol == p.protocol
                && !(draft.local_no_key && p.requires_credential_enrollment)
                && endpoint(&p.endpoint_preview, draft.local_no_key)
        }
        (
            C::BeginCredentialEnrollment { draft_id },
            A::CredentialEnrollmentStarted { challenge: c },
        ) => {
            draft_id == &c.draft_id
                && id(c.credential_receipt_id.as_str())
                && endpoint(&c.endpoint_preview, false)
        }
        (C::CreateService { enabled, .. }, A::ServiceSaved { service: s }) => {
            service(s) && *enabled == s.enabled
        }
        (
            C::UpdateService {
                service_id,
                expected_rev,
                ..
            },
            A::ServiceSaved { service: s },
        ) => service(s) && service_id == &s.id && *expected_rev < s.rev,
        (
            C::SetServiceEnabled {
                service_id,
                expected_rev,
                enabled,
                ..
            },
            A::ServiceSaved { service: s },
        ) => service(s) && service_id == &s.id && *expected_rev < s.rev && *enabled == s.enabled,
        (C::DeleteService { service_id, .. }, A::ServiceDeleted { service_id: s }) => {
            service_id == s
        }
        (
            C::TestService {
                service_or_draft_id,
                ..
            },
            A::ServiceTested { result },
        ) => {
            service_or_draft_id == &result.service_or_draft_id
                && result
                    .reason
                    .as_deref()
                    .is_none_or(crate::workspace::non_secret)
        }
        (
            C::SetBackgroundUtilityRoute {
                service_id,
                model_id,
                ..
            },
            A::BackgroundUtilityRouteUpdated {
                service_id: s,
                model_id: m,
            },
        ) => service_id == s && model_id == m,
        (
            C::SelectTurnModel {
                session_id,
                bot_id,
                backend_id,
                model_id,
                effort,
                expected_rev,
                policy,
            },
            A::TurnModelSelected {
                resolution: r,
                handoff,
            },
        ) => {
            session_id == &r.session_id
                && bot_id == &r.bot_id
                && backend_id == &r.next_turn_backend_id
                && model_id == &r.next_turn_model_id
                && effort == &r.next_turn_effort
                && policy == &r.applied_policy
                && *expected_rev == r.rev
                && selection(r, handoff.as_deref())
        }
        (C::SetKeepAwakeMode { mode, .. }, A::KeepAwakeUpdated { state }) => mode == &state.mode,
        (C::PrepareBackendUpdate { backend_id }, A::BackendUpdatePrepared { plan }) => {
            backend_id == &plan.backend_id
                && id(plan.plan_id.as_str())
                && pair::sha256_hex(plan.expected_pin.as_str())
        }
        (
            C::ConfirmBackendUpdate { plan_id, .. },
            A::BackendUpdateConfirmed {
                plan_id: p,
                backend_id,
                ..
            },
        ) => plan_id == p && id(backend_id.as_str()),
        (
            C::AddProject {
                workspace,
                pinned,
                default_bot_id,
                ..
            },
            A::ProjectAdded { project: p },
        ) => {
            project(p)
                && pair::same_scope(workspace, &p.workspace)
                && pinned == &p.pinned
                && default_bot_id == &p.default_bot_id
        }
        (
            C::UpdateProject {
                project_id,
                expected_rev,
                pinned,
                default_bot_id,
                archived,
                ..
            },
            A::ProjectUpdated { project: p },
        ) => {
            project(p)
                && project_id == &p.project_id
                && *expected_rev < p.rev
                && default_bot_id
                    .as_ref()
                    .is_none_or(|bot| p.default_bot_id.as_ref() == Some(bot))
                && pinned.is_none_or(|v| v == p.pinned)
                && archived.is_none_or(|v| v == p.archived)
        }
        (C::RemoveProject { project_id, .. }, A::ProjectRemoved { project_id: p }) => {
            project_id == p
        }
        (
            C::PrepareConnectorAuth {
                connector_id,
                kind,
                requested_scopes,
                ..
            },
            A::ConnectorAuthPrepared { plan },
        ) => {
            id(&plan.challenge_id)
                && id(plan.connector_id.as_str())
                && connector_id
                    .as_ref()
                    .is_none_or(|c| c == &plan.connector_id)
                && kind == &plan.kind
                && requested_scopes == &plan.requested_scopes
                && plan
                    .auth_url_hint
                    .as_deref()
                    .is_none_or(crate::workspace::non_secret)
        }
        (
            C::CompleteConnectorAuth { connector_id, .. },
            A::ConnectorAuthCompleted { connector },
        ) => {
            connector_id == &connector.id
                && connector.status == ConnectorStatus::Connected
                && connector
                    .account_display
                    .as_deref()
                    .is_none_or(crate::workspace::non_secret)
        }
        (
            C::DisconnectConnector { connector_id, .. },
            A::ConnectorDisconnected { connector_id: c },
        ) => connector_id == c,
        (
            C::UpdateLookAroundConfig { bot_id, config },
            A::LookAroundConfigUpdated {
                bot_id: b,
                config: a,
            },
        ) => bot_id == b && look_around(config, a),
        (
            C::TriggerLookAround { bot_id, .. },
            A::LookAroundTriggered {
                bot_id: b,
                run_ref_id,
                ..
            },
        ) => bot_id == b && id(run_ref_id),
        (
            C::DispatchLookAroundSuggestion {
                suggestion_id,
                target_session_id,
            },
            A::LookAroundSuggestionDispatched {
                suggestion_id: s,
                session_id,
                ..
            },
        ) => suggestion_id == s && target_session_id.as_ref().is_none_or(|t| t == session_id),
        (
            C::ResolveNeedsYou {
                item_id,
                host_approval_receipt_id,
                ..
            },
            A::NeedsYouResolved { receipt: r },
        ) => item_id == &r.item_id && host_approval_receipt_id == &r.host_approval_receipt_id,
        (
            C::ReviewProposedPlan {
                session_id,
                plan_id,
                approved,
                revision_note,
                ..
            },
            A::ProposedPlanReviewed { plan: p },
        ) => {
            session_id == &p.session_id
                && plan_id == &p.plan_id
                && revision_note == &p.revision_note
                && p.status
                    == if *approved {
                        ProposedPlanStatus::Approved
                    } else {
                        ProposedPlanStatus::RevisionRequested
                    }
        }
        (
            C::RevertTurnCheckpoint {
                session_id,
                turn_id,
            },
            A::TurnCheckpointReverted {
                session_id: s,
                turn_id: t,
                reverted_files,
                ..
            },
        ) => session_id == s && turn_id == t && reverted_files.iter().all(|f| relative(f)),
        (
            C::CompactSessionContext { session_id, .. },
            A::SessionContextCompacted { session_id: s, .. },
        ) => session_id == s,
        (
            C::WriteWorkspaceFile {
                rel_path,
                content_utf8,
                ..
            },
            A::WorkspaceFileWritten { result },
        ) => {
            rel_path == &result.rel_path
                && content_utf8.len() as u64 == result.bytes_written.get()
                && digest(content_utf8, &result.sha256)
        }
        _ => false,
    }
}
