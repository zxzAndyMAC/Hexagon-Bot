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
        | CancelVoiceTranscription { .. }
        | ReviewProposedPlan {
            host_approval_receipt_id: Some(_),
            ..
        }
        // ADE-P0 (P0-8, INV-ADE-02): CreateGitHubPullRequest ALWAYS requires a host-minted
        // human approval receipt via `hex_native_command`; renderer callers must never bypass
        // native confirmation or forge `host_approval_receipt_id`.
        | CreateGitHubPullRequest { .. }
        // Demo v3.8 / P1-1: Destructive Git discards, stash drops, pushes, and forged hook/host
        // approval receipts are strictly forbidden from unreviewed renderer commands.
        | DiscardGitWorkingPaths { .. }
        | RunGitStashOp {
            stash_op: hex_protocol::GitStashOp::Drop { .. },
            ..
        }
        | CreateGitCommit {
            hook_approval_receipt_id: Some(_),
            ..
        }
        | RunGitSyncOp {
            sync_op: hex_protocol::GitSyncOp::Push { .. },
            ..
        }
        | RunGitSyncOp {
            host_approval_receipt_id: Some(_),
            ..
        } => Err(crate::denied()),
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

fn valid_github_repo(repo: &str) -> bool {
    if repo.is_empty()
        || repo.len() > 201
        || repo.chars().any(char::is_control)
        || !crate::workspace::non_secret(repo)
    {
        return false;
    }
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    if name.contains('/') {
        return false;
    }
    let valid_seg = |s: &str| {
        (1..=100).contains(&s.len())
            && !matches!(s, "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    valid_seg(owner) && valid_seg(name)
}

fn valid_scm_scope(scope: &hex_protocol::ScmAccountScope) -> bool {
    !scope.host.is_empty()
        && scope.host.len() <= 253
        && crate::workspace::public_text(&scope.host)
        && crate::workspace::scm_account_id(&scope.account_id)
}

fn valid_chunk_base64(chunk_base64: &str) -> Option<u64> {
    if chunk_base64.len() > hex_protocol::MAX_FILE_CHUNK_BASE64_BYTES {
        return None;
    }
    crate::pair::chunk_len(chunk_base64)
        .filter(|&len| (1..=u64::from(hex_protocol::MAX_FILE_CHUNK_BYTES)).contains(&len))
}

fn valid_optional_cwd_rel(cwd_rel: Option<&str>) -> bool {
    cwd_rel.is_none_or(|p| p.is_empty() || valid_safe_rel_path(p))
}

fn valid_speaker_id(raw: &str) -> bool {
    !raw.trim().is_empty()
        && raw.len() <= hex_protocol::MAX_SPEAKER_ID_BYTES
        && !raw.chars().any(char::is_control)
        && crate::workspace::non_secret(raw)
}

fn valid_persona_overlay(persona: &hex_protocol::PersonaOverlay) -> bool {
    persona.validate()
        && crate::workspace::non_secret(&persona.style_markdown)
        && persona.voice_profile.as_ref().is_none_or(|vp| {
            vp.speaker_id.as_deref().is_none_or(valid_speaker_id)
                && vp
                    .tone_hint
                    .as_deref()
                    .is_none_or(crate::workspace::non_secret)
        })
}

fn valid_doubao_speech_config(cfg: &hex_protocol::DoubaoSpeechConfig) -> bool {
    cfg.asr_resource_id.as_deref().is_none_or(valid_speaker_id)
        && cfg
            .default_speaker_id
            .as_deref()
            .is_none_or(valid_speaker_id)
}

/// Fail-closed validator for private UDS downlink [`hex_protocol::VoiceSynthChunk`] frames.
pub fn validate_voice_synth_chunk(chunk: &hex_protocol::VoiceSynthChunk) -> Result<()> {
    if !chunk.validate_bounds() {
        return Err(invalid());
    }
    if chunk.pcm_byte_len == 0 {
        return (chunk.is_final && chunk.pcm_base64.is_empty())
            .then_some(())
            .ok_or_else(invalid);
    }
    let decoded = crate::pair::chunk_len(&chunk.pcm_base64).ok_or_else(invalid)?;
    if decoded != u64::from(chunk.pcm_byte_len)
        || decoded > hex_protocol::MAX_VOICE_SYNTH_PCM_BYTES as u64
    {
        return Err(invalid());
    }
    Ok(())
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
        | C::ResizePtySession { .. }
        | C::TerminatePtySession { .. }
        | C::ResolveRecoveryCheckpoint { .. } => Ok(()),
        C::WritePtyInput {
            pty_session_id,
            data,
            ..
        } => (valid_bounded_id(pty_session_id.as_str())
            && data.len() <= hex_protocol::MAX_PTY_INPUT_BYTES)
            .then_some(())
            .ok_or_else(invalid),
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
        | C::RevertTurnCheckpoint { .. }
        | C::CompactSessionContext { .. }
        | C::WriteWorkspaceFile { .. } => Ok(()),
        C::ReviewProposedPlan {
            session_id,
            plan_id,
            approved,
            transition_to_mode,
            host_approval_receipt_id,
            ..
        } => (valid_bounded_id(session_id.as_str())
            && valid_bounded_id(plan_id.as_str())
            && (*approved || transition_to_mode.is_none())
            && host_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
        .then_some(())
        .ok_or_else(invalid),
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
        C::CreateGitHubPullRequest {
            workspace_scope_id,
            worktree_id,
            title,
            body,
            base_branch,
            host_approval_receipt_id,
            ..
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && valid_bounded_id(worktree_id.as_str())
            && !title.trim().is_empty()
            && title.len() <= hex_protocol::MAX_GITHUB_PR_TITLE_BYTES
            && !title.chars().any(char::is_control)
            && crate::workspace::non_secret(title)
            && valid_draft_text(body, hex_protocol::MAX_GITHUB_PR_BODY_BYTES)
            && crate::workspace::non_secret(body)
            && crate::workspace::branch(base_branch)
            && host_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::WatchGitHubPullRequest {
            session_id,
            account_scope,
            repository,
            pr_number,
            auto_fix_max_attempts,
        } => (crate::approval::v7(session_id.as_str())
            && valid_scm_scope(account_scope)
            && valid_github_repo(repository)
            && pr_number.get() >= 1
            && *auto_fix_max_attempts <= hex_protocol::MAX_GITHUB_AUTO_FIX_ATTEMPTS)
            .then_some(())
            .ok_or_else(invalid),
        C::BeginWorkspaceFileWrite {
            session_id,
            workspace_scope_id,
            rel_path,
            total_bytes,
            expected_sha256,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(workspace_scope_id.as_str())
            && valid_safe_rel_path(rel_path)
            && total_bytes.get() <= hex_protocol::MAX_CHUNKED_FILE_BYTES
            && expected_sha256
                .as_ref()
                .is_none_or(|h| crate::pair::sha256_hex(h.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::AppendWorkspaceFileChunk {
            session_id,
            upload_id,
            offset_bytes,
            chunk_base64,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(upload_id.as_str())
            && valid_chunk_base64(chunk_base64).is_some_and(|decoded| {
                offset_bytes
                    .checked_add(decoded)
                    .is_some_and(|end| end.get() <= hex_protocol::MAX_CHUNKED_FILE_BYTES)
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::CommitWorkspaceFileWrite {
            session_id,
            upload_id,
            expected_sha256,
            content_sha256,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(upload_id.as_str())
            && expected_sha256
                .as_ref()
                .is_none_or(|h| crate::pair::sha256_hex(h.as_str()))
            && crate::pair::sha256_hex(content_sha256.as_str()))
        .then_some(())
        .ok_or_else(invalid),
        C::StartManagedProcess {
            session_id,
            workspace_scope_id,
            command,
            ready_pattern,
            port_hint,
            cwd_rel,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(workspace_scope_id.as_str())
            && !command.trim().is_empty()
            && command.len() <= hex_protocol::MAX_MANAGED_PROCESS_COMMAND_BYTES
            && !command.chars().any(char::is_control)
            && crate::workspace::non_secret(command)
            && ready_pattern.as_deref().is_none_or(|p| {
                !p.is_empty()
                    && p.len() <= hex_protocol::MAX_MANAGED_PROCESS_READY_PATTERN_BYTES
                    && !p.chars().any(char::is_control)
                    && crate::workspace::non_secret(p)
            })
            && port_hint.is_none_or(|port| port >= 1024)
            && valid_optional_cwd_rel(cwd_rel.as_deref()))
        .then_some(())
        .ok_or_else(invalid),
        C::StopManagedProcess {
            session_id,
            proc_id,
        } => (crate::approval::v7(session_id.as_str()) && valid_bounded_id(proc_id.as_str()))
            .then_some(())
            .ok_or_else(invalid),
        C::StartHiringSession {
            role_intent,
            workspace_scope_id,
            target_group_id,
            preferred_backend_id,
        } => (!role_intent.trim().is_empty()
            && valid_draft_text(role_intent, hex_protocol::MAX_HIRING_ROLE_INTENT_BYTES)
            && crate::workspace::non_secret(role_intent)
            && workspace_scope_id
                .as_ref()
                .is_none_or(|w| valid_bounded_id(w.as_str()))
            && target_group_id
                .as_ref()
                .is_none_or(|g| valid_bounded_id(g.as_str()))
            && preferred_backend_id
                .as_ref()
                .is_none_or(|b| valid_bounded_id(b.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::SendInterviewTurn {
            hiring_id,
            text,
            voice_audio_token,
            ..
        } => (valid_bounded_id(hiring_id.as_str())
            && (!text.trim().is_empty() || voice_audio_token.is_some())
            && valid_draft_text(text, hex_protocol::MAX_HIRING_INTERVIEW_TURN_BYTES)
            && voice_audio_token.as_deref().is_none_or(valid_audio_token))
        .then_some(())
        .ok_or_else(invalid),
        C::SwapHiringCandidate {
            hiring_id,
            negative_tags,
            note,
        } => (valid_bounded_id(hiring_id.as_str())
            && negative_tags.len() <= 6
            && note.as_deref().is_none_or(|n| {
                valid_draft_text(n, hex_protocol::MAX_HIRING_SWAP_NOTE_BYTES)
                    && crate::workspace::non_secret(n)
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::RequestHiringPeerReview {
            hiring_id,
            reviewer_bot_ids,
            focus_question,
        } => {
            let ids: Vec<String> = reviewer_bot_ids
                .iter()
                .map(|b| b.as_str().to_owned())
                .collect();
            (valid_bounded_id(hiring_id.as_str())
                && (1..=hex_protocol::MAX_HIRING_PEER_REVIEWERS).contains(&reviewer_bot_ids.len())
                && unique_bounded_ids(&ids)
                && focus_question.as_deref().is_none_or(|q| {
                    valid_draft_text(q, hex_protocol::MAX_HIRING_FOCUS_QUESTION_BYTES)
                        && crate::workspace::non_secret(q)
                }))
            .then_some(())
            .ok_or_else(invalid)
        }
        C::ExtendHiringOffer {
            command_id,
            hiring_id,
            display_name,
            work_soul_override,
            persona,
            target_group_id,
            fallback_chain_id,
            ..
        } => (valid_bounded_id(command_id.as_str())
            && valid_bounded_id(hiring_id.as_str())
            && display_name.as_deref().is_none_or(|n| {
                !n.trim().is_empty()
                    && n.len() <= 128
                    && !n.chars().any(char::is_control)
                    && crate::workspace::non_secret(n)
            })
            && work_soul_override
                .as_deref()
                .is_none_or(|s| valid_draft_text(s, 32 * 1024) && crate::workspace::non_secret(s))
            && persona.as_ref().is_none_or(valid_persona_overlay)
            && target_group_id
                .as_ref()
                .is_none_or(|g| valid_bounded_id(g.as_str()))
            && fallback_chain_id
                .as_ref()
                .is_none_or(|c| valid_bounded_id(c.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::CancelHiringSession { hiring_id, .. } => valid_bounded_id(hiring_id.as_str())
            .then_some(())
            .ok_or_else(invalid),
        C::UpdateBotPersona {
            bot_id, persona, ..
        } => (valid_bounded_id(bot_id.as_str())
            && persona.as_ref().is_none_or(valid_persona_overlay))
        .then_some(())
        .ok_or_else(invalid),
        C::PrepareSpeechCredential { .. } => Ok(()),
        C::DeleteSpeechCredential { .. } => Ok(()),
        C::SaveSpeechConfig { receipt_id, patch } => (receipt_id
            .as_ref()
            .is_none_or(|r| crate::approval::v7(r.as_str()))
            && patch
                .doubao_config
                .as_ref()
                .is_none_or(valid_doubao_speech_config))
        .then_some(())
        .ok_or_else(invalid),
        C::TestSpeechRoute { speaker_id, .. } => speaker_id
            .as_deref()
            .is_none_or(valid_speaker_id)
            .then_some(())
            .ok_or_else(invalid),
        C::CancelVoiceSynthesis { session_id, .. } => valid_bounded_id(session_id)
            .then_some(())
            .ok_or_else(invalid),
        C::StageGitPaths {
            workspace_scope_id,
            rel_paths,
        }
        | C::UnstageGitPaths {
            workspace_scope_id,
            rel_paths,
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && !rel_paths.is_empty()
            && rel_paths.len() <= hex_protocol::MAX_GIT_BATCH_PATHS
            && rel_paths.iter().all(|p| valid_safe_rel_path(p)))
        .then_some(())
        .ok_or_else(invalid),
        C::ApplyGitHunkIndex {
            workspace_scope_id,
            rel_path,
            hunk_patch,
            expected_file_sha256,
            ..
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && valid_safe_rel_path(rel_path)
            && !hunk_patch.trim().is_empty()
            && hunk_patch.len() <= hex_protocol::MAX_V38_RESPONSE_PAYLOAD_BYTES
            && crate::pair::sha256_hex(expected_file_sha256.as_str()))
        .then_some(())
        .ok_or_else(invalid),
        C::DiscardGitWorkingPaths {
            workspace_scope_id,
            rel_paths,
            host_approval_receipt_id,
            ..
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && !rel_paths.is_empty()
            && rel_paths.len() <= hex_protocol::MAX_GIT_BATCH_PATHS
            && rel_paths.iter().all(|p| valid_safe_rel_path(p))
            && host_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::CreateGitCommit {
            workspace_scope_id,
            message,
            hook_approval_receipt_id,
            ..
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && !message.trim().is_empty()
            && crate::workspace::source_safe_text(message, 16_384)
            && hook_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::RunGitStashOp {
            workspace_scope_id,
            stash_op,
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && match stash_op {
                hex_protocol::GitStashOp::Push { message, .. } => message.as_deref().is_none_or(|m| {
                    !m.trim().is_empty()
                        && m.len() <= 256
                        && !m.chars().any(char::is_control)
                        && crate::workspace::source_safe_text(m, 256)
                }),
                hex_protocol::GitStashOp::Pop { .. } | hex_protocol::GitStashOp::Apply { .. } => {
                    true
                }
                hex_protocol::GitStashOp::Drop {
                    host_approval_receipt_id,
                    ..
                } => host_approval_receipt_id
                    .as_ref()
                    .is_none_or(|r| valid_bounded_id(r.as_str())),
            })
        .then_some(())
        .ok_or_else(invalid),
        C::RunGitSyncOp {
            workspace_scope_id,
            host_approval_receipt_id,
            ..
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && host_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::DraftGitCommitIntent { workspace_scope_id } => {
            valid_bounded_id(workspace_scope_id.as_str())
                .then_some(())
                .ok_or_else(invalid)
        }
        C::SwitchGitBranch {
            session_id,
            workspace_scope_id,
            branch_name,
            ..
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(workspace_scope_id.as_str())
            && crate::workspace::branch(branch_name))
        .then_some(())
        .ok_or_else(invalid),
        C::CreateGitBranch {
            session_id,
            workspace_scope_id,
            branch_name,
            start_point,
            ..
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(workspace_scope_id.as_str())
            && crate::workspace::branch(branch_name)
            && start_point.as_deref().is_none_or(|sp| {
                !sp.is_empty()
                    && sp.len() <= 256
                    && !sp.starts_with('-')
                    && !sp.chars().any(char::is_control)
                    && crate::workspace::branch(sp)
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::CreateWorkspaceEntry {
            session_id,
            scope_id,
            rel_path,
            ..
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(scope_id.as_str())
            && valid_safe_rel_path(rel_path))
        .then_some(())
        .ok_or_else(invalid),
        C::RenameWorkspaceEntry {
            session_id,
            scope_id,
            from_rel_path,
            to_rel_path,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(scope_id.as_str())
            && valid_safe_rel_path(from_rel_path)
            && valid_safe_rel_path(to_rel_path)
            && from_rel_path != to_rel_path)
        .then_some(())
        .ok_or_else(invalid),
        C::RotateContextEpoch {
            command_id,
            session_id,
            scope,
            focus_hint,
            carry_over_prompt,
            ..
        } => (crate::approval::v7(command_id.as_str())
            && crate::approval::v7(session_id.as_str())
            && crate::rpc::valid_epoch_rotation_scope(scope)
            && focus_hint.as_deref().is_none_or(|hint| {
                crate::workspace::source_safe_text(hint, hex_protocol::MAX_EPOCH_FOCUS_HINT_BYTES)
            })
            && carry_over_prompt.as_deref().is_none_or(|prompt| {
                crate::workspace::source_safe_text(
                    prompt,
                    hex_protocol::MAX_EPOCH_CARRY_OVER_PROMPT_BYTES,
                )
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::UndoEpochRotation {
            command_id,
            session_id,
            rotation_id,
        } => (crate::approval::v7(command_id.as_str())
            && crate::approval::v7(session_id.as_str())
            && crate::approval::v7(rotation_id.as_str()))
        .then_some(())
        .ok_or_else(invalid),
        C::UpdateEpochCapsule {
            session_id,
            capsule_id,
            digest,
            ..
        } => (crate::approval::v7(session_id.as_str())
            && crate::approval::v7(capsule_id.as_str())
            && crate::rpc::valid_epoch_capsule_digest(digest))
        .then_some(())
        .ok_or_else(invalid),
        C::SetEpochPolicy { session_id, policy } => (session_id
            .as_ref()
            .is_none_or(|sid| crate::approval::v7(sid.as_str()))
            && policy.is_valid())
        .then_some(())
        .ok_or_else(invalid),
        C::ManageContextEpoch {
            session_id,
            context_epoch_id,
            action,
        } => (crate::approval::v7(session_id.as_str())
            && crate::approval::v7(context_epoch_id.as_str())
            && match action {
                hex_protocol::EpochManageAction::Rename { title } => {
                    !title.trim().is_empty()
                        && crate::workspace::source_safe_text(
                            title,
                            hex_protocol::MAX_EPOCH_TITLE_BYTES,
                        )
                }
                hex_protocol::EpochManageAction::SetArchivedInUi { .. }
                | hex_protocol::EpochManageAction::SnoozeReminder => true,
            })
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
                | Q::ListActiveRuns
                | Q::GetActiveHiringSession
                | Q::GetSpeechConfig => (Self::Query, request_id),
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
                Q::ResolveWorkspaceGitRemote { workspace_scope_id } => {
                    if !valid_bounded_id(workspace_scope_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::FetchGitHubFailedCheckLogs {
                    account_scope,
                    repository,
                    run_id,
                    max_bytes,
                } => {
                    if !valid_scm_scope(account_scope)
                        || !valid_github_repo(repository)
                        || run_id.get() < 1
                        || !max_bytes.is_none_or(|n| {
                            (1..=hex_protocol::MAX_GITHUB_CHECK_LOG_BYTES).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ReadWorkspaceFileChunk {
                    session_id,
                    workspace_scope_id,
                    rel_path,
                    offset_bytes,
                    max_bytes,
                } => {
                    if !crate::approval::v7(session_id.as_str())
                        || !valid_bounded_id(workspace_scope_id.as_str())
                        || !valid_safe_rel_path(rel_path)
                        || offset_bytes.get() > hex_protocol::MAX_CHUNKED_FILE_BYTES
                        || !(1..=hex_protocol::MAX_FILE_CHUNK_BYTES).contains(max_bytes)
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListManagedProcesses { session_id } | Q::ListManagedPorts { session_id } => {
                    if !crate::approval::v7(session_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ReadManagedProcessLog {
                    session_id,
                    proc_id,
                    cursor,
                    max_bytes,
                } => {
                    if !crate::approval::v7(session_id.as_str())
                        || !valid_bounded_id(proc_id.as_str())
                        || cursor.checked_add(1).is_none()
                        || !max_bytes.is_none_or(|n| {
                            (1..=hex_protocol::MAX_MANAGED_PROCESS_LOG_READ_BYTES).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetGitWorkingStatus { workspace_scope_id }
                | Q::ListGitStashes { workspace_scope_id }
                | Q::GetWorkspaceDiagnostics { workspace_scope_id } => {
                    if !valid_bounded_id(workspace_scope_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetGitWorkingDiff {
                    workspace_scope_id,
                    rel_path,
                    ..
                } => {
                    if !valid_bounded_id(workspace_scope_id.as_str())
                        || !valid_safe_rel_path(rel_path)
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListGitBranches {
                    workspace_scope_id,
                    limit,
                } => {
                    if !valid_bounded_id(workspace_scope_id.as_str())
                        || !limit.is_none_or(|n| {
                            (1..=hex_protocol::MAX_GIT_BRANCH_LIST_LIMIT).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetGitCommitLog {
                    workspace_scope_id,
                    cursor,
                    limit,
                } => {
                    if !valid_bounded_id(workspace_scope_id.as_str())
                        || !cursor
                            .as_deref()
                            .is_none_or(|c| !c.is_empty() && c.len() <= 64 && !c.chars().any(char::is_control))
                        || !limit.is_none_or(|n| {
                            (1..=hex_protocol::MAX_GIT_COMMIT_LOG_LIMIT).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::QuickOpenFiles {
                    workspace_scope_id,
                    query,
                    limit,
                    active_session_id,
                } => {
                    if !valid_bounded_id(workspace_scope_id.as_str())
                        || query.chars().count() > hex_protocol::MAX_QUICK_OPEN_QUERY_CHARS
                        || query.chars().any(char::is_control)
                        || !limit
                            .is_none_or(|n| (1..=hex_protocol::MAX_QUICK_OPEN_LIMIT).contains(&n))
                        || !active_session_id
                            .as_ref()
                            .is_none_or(|s| crate::approval::v7(s.as_str()))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::SearchWorkspaceCode {
                    workspace_scope_id,
                    query,
                    include_glob,
                    exclude_glob,
                    max_matches,
                    ..
                } => {
                    let valid_glob = |g: &str| {
                        !g.trim().is_empty()
                            && g.len() <= 256
                            && !g.chars().any(char::is_control)
                            && !g.contains("..")
                    };
                    if !valid_bounded_id(workspace_scope_id.as_str())
                        || query.is_empty()
                        || query.chars().count() > 256
                        || query.chars().any(char::is_control)
                        || !include_glob.as_deref().is_none_or(valid_glob)
                        || !exclude_glob.as_deref().is_none_or(valid_glob)
                        || !max_matches.is_none_or(|n| {
                            (1..=hex_protocol::MAX_CODE_SEARCH_MATCHES).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::InspectWorkspaceEntryForTrash {
                    session_id,
                    scope_id,
                    rel_path,
                } => {
                    if !crate::approval::v7(session_id.as_str())
                        || !valid_bounded_id(scope_id.as_str())
                        || !valid_safe_rel_path(rel_path)
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListContextEpochs { session_id, .. } => {
                    if !crate::approval::v7(session_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetEpochCapsule {
                    session_id,
                    capsule_id,
                } => {
                    if !crate::approval::v7(session_id.as_str())
                        || !crate::approval::v7(capsule_id.as_str())
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetEpochPolicy { session_id } => {
                    if !session_id
                        .as_ref()
                        .is_none_or(|sid| crate::approval::v7(sid.as_str()))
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
        if lane != self || id.as_str().trim().is_empty() || !valid {
            return Err(invalid());
        }
        // INV-ADE-26: reject any outbound ClientFrame exceeding 65,536 B JSON payload before dispatch.
        let encoded = crate::wire::encode(frame)?;
        if encoded.len().saturating_sub(4) > hex_protocol::MAX_UDS_FRAME_BYTES {
            return Err(invalid());
        }
        Ok(id)
    }
}
