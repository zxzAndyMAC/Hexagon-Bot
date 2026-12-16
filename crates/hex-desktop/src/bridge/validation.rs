use super::*;
// W15-W2A: checking the reply alone used to allow an unreviewed write
// onto the socket and only then return "unconfirmed". Exhaust the request
// enums here: a missing route costs a review, a false positive a side effect.
pub fn renderer_command(command: &CommandRequest) -> Result<()> {
    use CommandRequest::*;
    match command {
        BeginCredentialEnrollment { .. }
        | TestService {
            mode: hex_protocol::ServiceTestMode::MinimalGeneration,
            ..
        }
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
        }
        | PrepareAppUpdateRestart { .. }
        | ApplyConfigBackupImport {
            host_approval_receipt_id: Some(_),
            ..
        }
        | ApplyEcosystemImport {
            host_approval_receipt_id: Some(_),
            ..
        }
        | TranscribeVoice { .. }
        | CancelVoiceTranscription { .. } => Err(crate::denied()),
        _ => wire_command(command),
    }
}

fn valid_group_task_paths(paths: &[String]) -> bool {
    paths.len() <= hex_protocol::MAX_GROUP_TASK_LINKED_PATHS
        && paths.iter().all(|path| {
            !path.is_empty()
                && path.len() <= hex_protocol::MAX_GROUP_TASK_LINKED_PATH_BYTES
                && !path.starts_with('/')
                && !path.ends_with('/')
                && path.split('/').all(crate::files::safe)
        })
}

fn valid_optional_id_patch(patch: &hex_protocol::OptionalStringPatch) -> bool {
    match patch {
        hex_protocol::OptionalStringPatch::Set { value } => crate::v3::id(value),
        hex_protocol::OptionalStringPatch::Clear => true,
    }
}

fn valid_task_title(title: &str) -> bool {
    !title.trim().is_empty()
        && title.len() <= hex_protocol::MAX_GROUP_TASK_TITLE_BYTES
        && !title.chars().any(char::is_control)
}

fn valid_safe_rel_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= hex_protocol::MAX_DIFF_ANNOTATION_PATH_BYTES
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.split('/').all(crate::files::safe)
}

fn valid_diff_annotation(annotation: &hex_protocol::DiffAnnotationRef) -> bool {
    valid_safe_rel_path(&annotation.rel_path)
        && annotation
            .hunk_id
            .as_deref()
            .is_none_or(|h| crate::v3::id(h) && h.len() <= 128)
        && annotation.start_line >= 1
        && annotation.end_line >= annotation.start_line
        && !annotation.comment.trim().is_empty()
        && annotation.comment.len() <= hex_protocol::MAX_DIFF_ANNOTATION_COMMENT_BYTES
        && !annotation
            .comment
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
}

fn valid_diff_annotations(annotations: &[hex_protocol::DiffAnnotationRef]) -> bool {
    annotations.len() <= hex_protocol::MAX_DIFF_ANNOTATIONS_PER_MESSAGE
        && annotations.iter().all(valid_diff_annotation)
}

fn valid_draft_text(text: &str, max_bytes: usize) -> bool {
    text.len() <= max_bytes
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn validate_get_session_draft(session_id: &hex_protocol::SessionId) -> bool {
    crate::approval::v7(session_id.as_str())
}

fn valid_bounded_id(text: &str) -> bool {
    crate::v3::id(text) && text.len() <= 128
}

fn unique_bounded_ids(ids: &[String]) -> bool {
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    ids.iter()
        .all(|s| valid_bounded_id(s) && seen.insert(s.as_str()))
}

fn valid_target_version(version: &str) -> bool {
    !version.trim().is_empty()
        && version.len() <= 64
        && !version.chars().any(char::is_control)
        && !version.contains('/')
        && !version.contains('\\')
        && !version.contains("..")
}

fn valid_ui_resume_state(state: &hex_protocol::UiResumeState) -> bool {
    state.open_session_ids.len() <= hex_protocol::MAX_UI_RESUME_OPEN_SESSIONS
        && state
            .active_session_id
            .as_ref()
            .is_none_or(|s| valid_bounded_id(s.as_str()))
        && state
            .split_session_id
            .as_ref()
            .is_none_or(|s| valid_bounded_id(s.as_str()))
        && state
            .open_session_ids
            .iter()
            .all(|s| valid_bounded_id(s.as_str()))
        && serde_json::to_vec(state)
            .is_ok_and(|bytes| bytes.len() <= hex_protocol::MAX_UI_RESUME_STATE_BYTES)
}

fn valid_config_backup_json(payload_json: &str) -> bool {
    !payload_json.trim().is_empty()
        && payload_json.len() <= hex_protocol::MAX_CONFIG_BACKUP_PAYLOAD_BYTES
}

pub fn valid_voice_settings(voice: &hex_protocol::VoiceSettings) -> bool {
    hex_protocol::is_valid_voice_language_hint(&voice.language_hint)
        && voice.custom_hotwords.len() <= hex_protocol::MAX_VOICE_CUSTOM_HOTWORDS
        && voice.custom_hotwords.iter().all(|word| {
            !word.trim().is_empty()
                && word.len() <= hex_protocol::MAX_VOICE_HOTWORD_BYTES
                && !word.chars().any(char::is_control)
        })
}

fn valid_audio_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 256
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn validate_save_session_draft(
    session_id: &hex_protocol::SessionId,
    text: &str,
    attachment_tokens: &[hex_protocol::AttachmentToken],
    retained_attachment_ids: &[String],
    stashed_text: Option<&str>,
) -> bool {
    let stashed_len = stashed_text.map_or(0, str::len);
    crate::approval::v7(session_id.as_str())
        && valid_draft_text(text, hex_protocol::MAX_SESSION_DRAFT_TEXT_BYTES)
        && stashed_text
            .is_none_or(|s| valid_draft_text(s, hex_protocol::MAX_SESSION_DRAFT_STASHED_BYTES))
        && text.len().saturating_add(stashed_len) <= hex_protocol::MAX_SESSION_DRAFT_COMBINED_BYTES
        && attachment_tokens
            .len()
            .saturating_add(retained_attachment_ids.len())
            <= hex_protocol::MAX_SESSION_DRAFT_ATTACHMENTS
        && retained_attachment_ids
            .iter()
            .all(|h| crate::pair::sha256_hex(h))
        && attachment_tokens.iter().all(|tok| {
            crate::v3::id(tok.as_str())
                && tok.as_str().len() <= hex_protocol::MAX_SESSION_DRAFT_TOKEN_BYTES
        })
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
        | C::AddMcpServer { .. }
        | C::RemoveMcpServer { .. }
        | C::CreateSkill { .. }
        | C::DedupeMemories { .. } => Ok(()),
        C::UpdateAppSettings { patch, .. } => patch
            .voice
            .as_ref()
            .is_none_or(valid_voice_settings)
            .then_some(())
            .ok_or_else(invalid),
        C::CreateGroupTask {
            group_id,
            session_id,
            title,
            done_means,
            owner_bot_id,
            linked_turn_id,
            linked_rel_paths,
            ..
        } => (crate::v3::id(group_id.as_str())
            && session_id
                .as_ref()
                .is_none_or(|s| crate::v3::id(s.as_str()))
            && valid_task_title(title)
            && done_means.len() <= hex_protocol::MAX_GROUP_TASK_DONE_MEANS_BYTES
            && owner_bot_id
                .as_ref()
                .is_none_or(|b| crate::v3::id(b.as_str()))
            && linked_turn_id
                .as_ref()
                .is_none_or(|t| crate::v3::id(t.as_str()))
            && valid_group_task_paths(linked_rel_paths))
        .then_some(())
        .ok_or_else(invalid),
        C::UpdateGroupTask {
            task_id,
            expected_rev,
            title,
            done_means,
            owner_bot_id,
            linked_turn_id,
            linked_rel_paths,
            ..
        } => (crate::v3::id(task_id.as_str())
            && expected_rev.get() >= 1
            && title.as_deref().is_none_or(valid_task_title)
            && done_means
                .as_deref()
                .is_none_or(|d| d.len() <= hex_protocol::MAX_GROUP_TASK_DONE_MEANS_BYTES)
            && owner_bot_id.as_ref().is_none_or(valid_optional_id_patch)
            && linked_turn_id.as_ref().is_none_or(valid_optional_id_patch)
            && linked_rel_paths
                .as_deref()
                .is_none_or(valid_group_task_paths))
        .then_some(())
        .ok_or_else(invalid),
        C::AddGroupTaskComment {
            task_id,
            body,
            reply_to_comment_id,
        } => (crate::v3::id(task_id.as_str())
            && !body.trim().is_empty()
            && body.len() <= hex_protocol::MAX_GROUP_TASK_COMMENT_BYTES
            && reply_to_comment_id
                .as_ref()
                .is_none_or(|c| crate::v3::id(c.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::DeleteGroupTask {
            task_id,
            expected_rev,
        } => (crate::v3::id(task_id.as_str()) && expected_rev.get() >= 1)
            .then_some(())
            .ok_or_else(invalid),
        C::ForkSession {
            command_id,
            source_session_id,
            title,
            ..
        } => (crate::v3::id(command_id.as_str())
            && crate::v3::id(source_session_id.as_str())
            && title.as_deref().is_none_or(|t| {
                !t.trim().is_empty() && t.len() <= 256 && !t.chars().any(char::is_control)
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::EditAndRegenerate {
            command_id,
            session_id,
            target_user_seq,
            new_text,
            mentions,
            attachment_tokens,
            ..
        } => (crate::v3::id(command_id.as_str())
            && crate::v3::id(session_id.as_str())
            && target_user_seq.get() >= 1
            && (!new_text.trim().is_empty() || !attachment_tokens.is_empty())
            && mentions.iter().all(|b| crate::v3::id(b.as_str()))
            && crate::media::valid_attachments(&[], attachment_tokens))
        .then_some(())
        .ok_or_else(invalid),
        C::RetryLastTurn {
            command_id,
            session_id,
        } => (crate::v3::id(command_id.as_str()) && crate::v3::id(session_id.as_str()))
            .then_some(())
            .ok_or_else(invalid),
        C::DeleteSession { session_id } => crate::v3::id(session_id.as_str())
            .then_some(())
            .ok_or_else(invalid),
        C::SendMessage {
            diff_annotations, ..
        } => valid_diff_annotations(diff_annotations)
            .then_some(())
            .ok_or_else(invalid),
        C::SteerTurn {
            session_id,
            turn_id,
            text,
            attachment_tokens,
        } => (crate::approval::v7(session_id.as_str())
            && crate::approval::v7(turn_id.as_str())
            && !text.trim().is_empty()
            && text.len() <= hex_protocol::MAX_STEER_TEXT_BYTES
            && attachment_tokens.len() <= hex_protocol::MAX_STEER_ATTACHMENT_TOKENS
            && attachment_tokens
                .iter()
                .all(|tok| crate::v3::id(tok.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::RevertTurnHunk {
            session_id,
            turn_id,
            rel_path,
            expected_sha256,
            ..
        } => (crate::approval::v7(session_id.as_str())
            && crate::approval::v7(turn_id.as_str())
            && valid_safe_rel_path(rel_path)
            && crate::pair::sha256_hex(expected_sha256.as_str()))
        .then_some(())
        .ok_or_else(invalid),
        C::SaveSessionDraft {
            session_id,
            text,
            attachment_tokens,
            retained_attachment_ids,
            stashed_text,
        } => validate_save_session_draft(
            session_id,
            text,
            attachment_tokens,
            retained_attachment_ids,
            stashed_text.as_deref(),
        )
        .then_some(())
        .ok_or_else(invalid),
        C::SaveUiResumeState { state } => valid_ui_resume_state(state)
            .then_some(())
            .ok_or_else(invalid),
        C::StartAppUpdateDownload {
            target_version,
            expected_sha256,
        }
        | C::PrepareAppUpdateRestart {
            target_version,
            expected_sha256,
            ..
        } => (valid_target_version(target_version)
            && crate::pair::sha256_hex(expected_sha256.as_str()))
        .then_some(())
        .ok_or_else(invalid),
        C::CancelAppUpdate => Ok(()),
        C::CleanStorage { targets } => (!targets.is_empty()
            && targets.len() <= hex_protocol::MAX_STORAGE_CLEANUP_TARGETS)
            .then_some(())
            .ok_or_else(invalid),
        C::ApplyConfigBackupImport { payload_json, .. } => valid_config_backup_json(payload_json)
            .then_some(())
            .ok_or_else(invalid),
        C::ApplyEcosystemImport {
            workspace_scope_id,
            selected_item_ids,
            ..
        } => (workspace_scope_id
            .as_ref()
            .is_none_or(|w| valid_bounded_id(w.as_str()))
            && !selected_item_ids.is_empty()
            && selected_item_ids.len() <= hex_protocol::MAX_ECOSYSTEM_SELECTED_ITEMS
            && unique_bounded_ids(selected_item_ids))
        .then_some(())
        .ok_or_else(invalid),
        C::ExpandSlashCommand {
            workspace_scope_id,
            bot_id,
            command,
            raw_arguments,
        } => (workspace_scope_id
            .as_ref()
            .is_none_or(|w| valid_bounded_id(w.as_str()))
            && bot_id.as_ref().is_none_or(|b| valid_bounded_id(b.as_str()))
            && valid_bounded_id(command)
            && valid_draft_text(raw_arguments, 16_384))
        .then_some(())
        .ok_or_else(invalid),
        C::StartSttModelDownload { .. }
        | C::CancelSttModelDownload { .. }
        | C::DeleteSttModel { .. } => Ok(()),
        C::TranscribeVoice {
            audio_token,
            session_id,
            workspace_scope_id,
            language_hint,
            ..
        } => (valid_audio_token(audio_token)
            && session_id
                .as_ref()
                .is_none_or(|s| valid_bounded_id(s.as_str()))
            && workspace_scope_id
                .as_ref()
                .is_none_or(|w| valid_bounded_id(w.as_str()))
            && language_hint
                .as_deref()
                .is_none_or(hex_protocol::is_valid_voice_language_hint))
        .then_some(())
        .ok_or_else(invalid),
        C::CancelVoiceTranscription { audio_token } => valid_audio_token(audio_token)
            .then_some(())
            .ok_or_else(invalid),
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
                | Q::ReadAttachmentPreview { .. }
                | Q::ReadAvatar { .. }
                | Q::GetAppSettings
                | Q::ReadWorkspaceFile { .. } => (Self::Query, request_id),
                Q::ListGroupTasks {
                    group_id,
                    session_id,
                    limit,
                    ..
                } => {
                    if !group_id.as_ref().is_none_or(|g| crate::v3::id(g.as_str()))
                        || !session_id
                            .as_ref()
                            .is_none_or(|s| crate::v3::id(s.as_str()))
                        || !limit.is_none_or(|n| {
                            (1..=hex_protocol::MAX_GROUP_TASK_PAGE_LIMIT).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetGroupTask {
                    task_id,
                    comment_limit,
                    ..
                } => {
                    if !crate::v3::id(task_id.as_str())
                        || !comment_limit.is_none_or(|n| {
                            (1..=hex_protocol::MAX_GROUP_TASK_PAGE_LIMIT).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::SearchHistory {
                    query,
                    session_id,
                    workspace_scope_id,
                    limit,
                    offset,
                    ..
                } => {
                    if query.chars().count() > hex_protocol::MAX_HISTORY_SEARCH_QUERY_CHARS
                        || !session_id
                            .as_ref()
                            .is_none_or(|s| crate::v3::id(s.as_str()))
                        || !workspace_scope_id
                            .as_ref()
                            .is_none_or(|w| crate::v3::id(w.as_str()))
                        || !limit.is_none_or(|n| {
                            (1..=hex_protocol::MAX_HISTORY_SEARCH_LIMIT).contains(&n)
                        })
                        || !offset.is_none_or(|n| n <= hex_protocol::MAX_HISTORY_SEARCH_OFFSET)
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ExportSessionMarkdown {
                    session_id,
                    offset,
                    max_bytes,
                    ..
                } => {
                    if !crate::v3::id(session_id.as_str())
                        || !max_bytes.is_none_or(|m| {
                            (1..=hex_protocol::MAX_MEDIA_CHUNK_BYTES).contains(&m.get())
                        })
                        || !offset.is_none_or(|o| o.checked_add(1).is_some())
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetWorkspaceContextPolicy { session_id } => {
                    if !crate::v3::id(session_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetSessionDraft { session_id } => {
                    if !validate_get_session_draft(session_id) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::CheckAppUpdate
                | Q::GetUiResumeState
                | Q::GetStorageSummary
                | Q::ExportConfigBackup
                | Q::ListSttModels
                | Q::ListActiveRuns => (Self::Query, request_id),
                Q::RefreshQuotaWindows { backend_id } => {
                    if !backend_id
                        .as_ref()
                        .is_none_or(|b| valid_bounded_id(b.as_str()))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::QueryAuditLog { filter, limit, .. } => {
                    if !(1..=hex_protocol::MAX_AUDIT_LOG_PAGE_LIMIT).contains(limit)
                        || !filter
                            .session_id
                            .as_ref()
                            .is_none_or(|s| valid_bounded_id(s.as_str()))
                        || !filter
                            .search
                            .as_deref()
                            .is_none_or(|q| q.len() <= 256 && !q.chars().any(char::is_control))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::PreviewConfigBackupImport { payload_json, .. } => {
                    if !valid_config_backup_json(payload_json) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ScanEcosystemConfigs { workspace_scope_id } => {
                    if !workspace_scope_id
                        .as_ref()
                        .is_none_or(|w| valid_bounded_id(w.as_str()))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListSlashCommands {
                    workspace_scope_id,
                    bot_id,
                } => {
                    if !workspace_scope_id
                        .as_ref()
                        .is_none_or(|w| valid_bounded_id(w.as_str()))
                        || !bot_id.as_ref().is_none_or(|b| valid_bounded_id(b.as_str()))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
            },
            _ => return Err(invalid()),
        };
        let valid = match frame {
            ClientFrame::Command { command, .. } => {
                crate::v3::valid_command(command) && crate::rpc::valid(command)
            }
            ClientFrame::Query { query, .. } => {
                crate::v3::valid_query(query) && crate::rpc::valid_query(query)
            }
            _ => false,
        };
        (lane == self && !id.as_str().trim().is_empty() && valid)
            .then_some(id)
            .ok_or_else(invalid)
    }
}
