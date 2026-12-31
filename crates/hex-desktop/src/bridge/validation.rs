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
        }
        // ADE-CORE-P1B/P1C + D61: forbid renderer-forged host approval receipts & direct StartMcpOAuth.
        | StartMcpOAuth { .. }
        | UpsertExternalMcpServer {
            host_approval_receipt_id: Some(_),
            ..
        }
        | UpsertExternalMcpServer {
            input: hex_protocol::McpServerDraftInput {
                transport_kind: hex_protocol::McpTransportKind::Stdio, enabled: true, ..
            }, ..
        }
        | ApproveWorkspaceMcpConfig { .. }
        | UpsertUserHook {
            host_approval_receipt_id: Some(_),
            ..
        }
        | UpsertUserHook{spec:hex_protocol::UserToolHookSpec{enabled:true,..},..}
        | ApproveWorkspaceHookConfig {..}
        | UpdateGroupTask{force_reason:Some(_),..}
        | UpdateGroupTask{host_approval_receipt_id:Some(_),..}
        | UpsertCliAdapterManifest {
            host_approval_receipt_id: Some(_),
            ..
        }
        | SwitchSessionAccount {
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

// Mirror hex_core::privacy_shield only for human workspace operations.
fn is_safe_workspace_skill_path(path: &str, is_dir: bool) -> bool {
    if is_dir && matches!(path, ".hexagon" | ".hexagon/skills") {
        return true;
    }
    let Some(rest) = path.strip_prefix(".hexagon/skills/") else {
        return false;
    };
    let name = if is_dir {
        rest
    } else if let Some(name) = rest.strip_suffix("/SKILL.md") {
        name
    } else {
        return false;
    };
    is_safe_workspace_skill_dir_name(name)
}

// Alphabetic includes combining marks. Exclude the intersection of Unicode Mark and Alphabetic.
fn is_safe_workspace_skill_dir_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && !name.starts_with(['.', '-'])
        && crate::files::safe(name)
        && !matches!(name.to_ascii_lowercase().as_str(), "target" | "node_modules" | "__pycache__")
        && name.chars().all(|c| {
            (c.is_alphanumeric() || matches!(c, '_' | '-'))
                && !matches!(c as u32, 0x115f | 0x1160 | 0x17b4 | 0x17b5 | 0x3164 | 0xffa0)
                && !matches!(c as u32,
                0x345 | 0x363..=0x36f | 0x5b0..=0x5bd | 0x5bf | 0x5c1..=0x5c2 |
                0x5c4..=0x5c5 | 0x5c7 | 0x610..=0x61a | 0x64b..=0x657 | 0x659..=0x65f |
                0x670 | 0x6d6..=0x6dc | 0x6e1..=0x6e4 | 0x6e7..=0x6e8 | 0x6ed |
                0x711 | 0x730..=0x73f | 0x7a6..=0x7b0 | 0x816..=0x817 | 0x81b..=0x823 |
                0x825..=0x827 | 0x829..=0x82c | 0x897 | 0x8d4..=0x8df | 0x8e3..=0x8e9 |
                0x8f0..=0x903 | 0x93a..=0x93b | 0x93e..=0x94c | 0x94e..=0x94f | 0x955..=0x957 |
                0x962..=0x963 | 0x981..=0x983 | 0x9be..=0x9c4 | 0x9c7..=0x9c8 | 0x9cb..=0x9cc |
                0x9d7 | 0x9e2..=0x9e3 | 0xa01..=0xa03 | 0xa3e..=0xa42 | 0xa47..=0xa48 |
                0xa4b..=0xa4c | 0xa51 | 0xa70..=0xa71 | 0xa75 | 0xa81..=0xa83 |
                0xabe..=0xac5 | 0xac7..=0xac9 | 0xacb..=0xacc | 0xae2..=0xae3 | 0xafa..=0xafc |
                0xb01..=0xb03 | 0xb3e..=0xb44 | 0xb47..=0xb48 | 0xb4b..=0xb4c | 0xb56..=0xb57 |
                0xb62..=0xb63 | 0xb82 | 0xbbe..=0xbc2 | 0xbc6..=0xbc8 | 0xbca..=0xbcc |
                0xbd7 | 0xc00..=0xc04 | 0xc3e..=0xc44 | 0xc46..=0xc48 | 0xc4a..=0xc4c |
                0xc55..=0xc56 | 0xc62..=0xc63 | 0xc81..=0xc83 | 0xcbe..=0xcc4 | 0xcc6..=0xcc8 |
                0xcca..=0xccc | 0xcd5..=0xcd6 | 0xce2..=0xce3 | 0xcf3 | 0xd00..=0xd03 |
                0xd3e..=0xd44 | 0xd46..=0xd48 | 0xd4a..=0xd4c | 0xd57 | 0xd62..=0xd63 |
                0xd81..=0xd83 | 0xdcf..=0xdd4 | 0xdd6 | 0xdd8..=0xddf | 0xdf2..=0xdf3 |
                0xe31 | 0xe34..=0xe3a | 0xe4d | 0xeb1 | 0xeb4..=0xeb9 |
                0xebb..=0xebc | 0xecd | 0xf71..=0xf83 | 0xf8d..=0xf97 | 0xf99..=0xfbc |
                0x102b..=0x1036 | 0x1038 | 0x103b..=0x103e | 0x1056..=0x1059 | 0x105e..=0x1060 |
                0x1062..=0x1064 | 0x1067..=0x106d | 0x1071..=0x1074 | 0x1082..=0x108d | 0x108f |
                0x109a..=0x109d | 0x1712..=0x1713 | 0x1732..=0x1733 | 0x1752..=0x1753 | 0x1772..=0x1773 |
                0x17b6..=0x17c8 | 0x1885..=0x1886 | 0x18a9 | 0x1920..=0x192b | 0x1930..=0x1938 |
                0x1a17..=0x1a1b | 0x1a55..=0x1a5e | 0x1a61..=0x1a74 | 0x1abf..=0x1ac0 | 0x1acc..=0x1ace |
                0x1b00..=0x1b04 | 0x1b35..=0x1b43 | 0x1b80..=0x1b82 | 0x1ba1..=0x1ba9 | 0x1bac..=0x1bad |
                0x1be7..=0x1bf1 | 0x1c24..=0x1c36 | 0x1dd3..=0x1df4 | 0x2de0..=0x2dff | 0xa674..=0xa67b |
                0xa69e..=0xa69f | 0xa802 | 0xa80b | 0xa823..=0xa827 | 0xa880..=0xa881 |
                0xa8b4..=0xa8c3 | 0xa8c5 | 0xa8ff | 0xa926..=0xa92a | 0xa947..=0xa952 |
                0xa980..=0xa983 | 0xa9b4..=0xa9bf | 0xa9e5 | 0xaa29..=0xaa36 | 0xaa43 |
                0xaa4c..=0xaa4d | 0xaa7b..=0xaa7d | 0xaab0 | 0xaab2..=0xaab4 | 0xaab7..=0xaab8 |
                0xaabe | 0xaaeb..=0xaaef | 0xaaf5 | 0xabe3..=0xabea | 0xfb1e |
                0x10376..=0x1037a | 0x10a01..=0x10a03 | 0x10a05..=0x10a06 | 0x10a0c..=0x10a0f | 0x10d24..=0x10d27 |
                0x10d69 | 0x10eab..=0x10eac | 0x10efa..=0x10efc | 0x11000..=0x11002 | 0x11038..=0x11045 |
                0x11073..=0x11074 | 0x11080..=0x11082 | 0x110b0..=0x110b8 | 0x110c2 | 0x11100..=0x11102 |
                0x11127..=0x11132 | 0x11145..=0x11146 | 0x11180..=0x11182 | 0x111b3..=0x111bf | 0x111ce..=0x111cf |
                0x1122c..=0x11234 | 0x11237 | 0x1123e | 0x11241 | 0x112df..=0x112e8 |
                0x11300..=0x11303 | 0x1133e..=0x11344 | 0x11347..=0x11348 | 0x1134b..=0x1134c | 0x11357 |
                0x11362..=0x11363 | 0x113b8..=0x113c0 | 0x113c2 | 0x113c5 | 0x113c7..=0x113ca |
                0x113cc..=0x113cd | 0x11435..=0x11441 | 0x11443..=0x11445 | 0x114b0..=0x114c1 | 0x115af..=0x115b5 |
                0x115b8..=0x115be | 0x115dc..=0x115dd | 0x11630..=0x1163e | 0x11640 | 0x116ab..=0x116b5 |
                0x1171d..=0x1172a | 0x1182c..=0x11838 | 0x11930..=0x11935 | 0x11937..=0x11938 | 0x1193b..=0x1193c |
                0x11940 | 0x11942 | 0x119d1..=0x119d7 | 0x119da..=0x119df | 0x119e4 |
                0x11a01..=0x11a0a | 0x11a35..=0x11a39 | 0x11a3b..=0x11a3e | 0x11a51..=0x11a5b | 0x11a8a..=0x11a97 |
                0x11b60..=0x11b67 | 0x11c2f..=0x11c36 | 0x11c38..=0x11c3e | 0x11c92..=0x11ca7 | 0x11ca9..=0x11cb6 |
                0x11d31..=0x11d36 | 0x11d3a | 0x11d3c..=0x11d3d | 0x11d3f..=0x11d41 | 0x11d43 |
                0x11d47 | 0x11d8a..=0x11d8e | 0x11d90..=0x11d91 | 0x11d93..=0x11d96 | 0x11ef3..=0x11ef6 |
                0x11f00..=0x11f01 | 0x11f03 | 0x11f34..=0x11f3a | 0x11f3e..=0x11f40 | 0x1611e..=0x1612e |
                0x16f4f | 0x16f51..=0x16f87 | 0x16f8f..=0x16f92 | 0x16ff0..=0x16ff1 | 0x1bc9e |
                0x1e000..=0x1e006 | 0x1e008..=0x1e018 | 0x1e01b..=0x1e021 | 0x1e023..=0x1e024 | 0x1e026..=0x1e02a |
                0x1e08f | 0x1e6e3 | 0x1e6e6 | 0x1e6ee..=0x1e6ef | 0x1e6f5 |
                0x1e947)
        })
}

fn valid_safe_ide_rel_path(path: &str, is_dir: bool) -> bool {
    valid_safe_rel_path(path) || is_safe_workspace_skill_path(path, is_dir)
}

// Metadata containers are traversable and creatable, never movable as a whole.
fn movable_ide_entry(path: &str, is_dir: bool) -> bool {
    !matches!(path, ".hexagon" | ".hexagon/skills") && valid_safe_ide_rel_path(path, is_dir)
}

fn valid_diff_annotation(annotation: &hex_protocol::DiffAnnotationRef) -> bool {
    valid_safe_ide_rel_path(&annotation.rel_path, false)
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
    window_id: Option<&str>,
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
        && window_id.is_none_or(|w| {
            !w.trim().is_empty()
                && w.len() <= hex_protocol::MAX_WINDOW_ID_BYTES
                && !w.chars().any(char::is_control)
        })
}

fn valid_css_property(prop: &str) -> bool {
    matches!(
        prop,
        "color"
            | "background-color"
            | "border-color"
            | "font-size"
            | "font-weight"
            | "line-height"
            | "width"
            | "height"
            | "display"
            | "opacity"
            | "padding"
            | "margin"
            | "gap"
            | "border-radius"
    )
}

fn valid_css_value(value: &str) -> bool {
    if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return false;
    }
    let mut depth = 0usize;
    for (i, c) in value.char_indices() {
        match c {
            '(' => {
                let name = value[..i]
                    .split([' ', '(', ','])
                    .next_back()
                    .unwrap_or_default();
                if !matches!(
                    name,
                    "rgb" | "rgba" | "hsl" | "hsla" | "calc" | "min" | "max" | "clamp"
                ) {
                    return false;
                }
                depth += 1;
            }
            ')' if depth > 0 => depth -= 1,
            ' ' | '.' | '-' | '+' | '%' | '#' | ',' | '*' => {}
            c if c.is_ascii_alphanumeric() => {}
            _ => return false,
        }
    }
    depth == 0 && crate::workspace::source_safe_text(value, 256)
}

fn valid_safe_clone_url(url: &str) -> bool {
    if url.len() > 512 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    fn atom(s: &str) -> bool {
        !s.is_empty()
            && !s.starts_with('-')
            && !s.contains("..")
            && s != "."
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    }
    fn host(s: &str) -> bool {
        s.len() <= 253
            && s.split('.').all(|part| {
                atom(part) && part.len() <= 63 && !part.ends_with('-') && !part.contains('_')
            })
    }
    fn authority(s: &str) -> bool {
        match s.split_once(':') {
            Some((h, port)) => {
                host(h)
                    && port.bytes().all(|b| b.is_ascii_digit())
                    && port.parse::<u16>().is_ok_and(|p| p != 0)
            }
            None => host(s),
        }
    }
    let path = if let Some((h, path)) = url.strip_prefix("https://").and_then(|s| s.split_once('/'))
    {
        if !authority(h) {
            return false;
        }
        path
    } else if let Some((login, path)) = url.strip_prefix("ssh://").and_then(|s| s.split_once('/')) {
        if !login
            .split_once('@')
            .is_some_and(|(user, h)| atom(user) && authority(h))
        {
            return false;
        }
        path
    } else if let Some((h, path)) = url.strip_prefix("git@").and_then(|s| s.split_once(':')) {
        if !host(h) || !path.contains('/') {
            return false;
        }
        path
    } else {
        return false;
    };
    path.split('/').all(|part| {
        atom(part)
            && ![".git", "hooks", ".githooks", "core.hookspath"]
                .iter()
                .any(|name| part.eq_ignore_ascii_case(name))
    })
}

fn valid_workspace_alias(alias: &str) -> bool {
    (1..=32).contains(&alias.len())
        && alias
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
}

fn valid_secret_ref_view(view: &hex_protocol::SecretRefView) -> bool {
    if view.uri.is_empty()
        || view.uri.len() > hex_protocol::MAX_SECRET_REF_URI_BYTES
        || view.uri.chars().any(char::is_control)
        || !crate::workspace::source_safe_text(&view.redacted_label, 256)
    {
        return false;
    }
    let Some((scheme, rest)) = view.uri.split_once("://") else {
        return false;
    };
    let valid_op_seg = |s: &str| {
        !s.is_empty()
            && !s.starts_with(['-', '.'])
            && !s.contains("..")
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    };
    match (view.provider, scheme) {
        (hex_protocol::SecretProviderKind::Keychain, "keychain") => crate::approval::v7(rest),
        (hex_protocol::SecretProviderKind::OnePasswordCli, "op") => {
            rest.split('/').count() == 3 && rest.split('/').all(valid_op_seg)
        }
        (hex_protocol::SecretProviderKind::EnvAllowlist, "env") => matches!(
            rest,
            "OPENAI_API_KEY" | "ANTHROPIC_API_KEY" | "GEMINI_API_KEY" | "OP_SERVICE_ACCOUNT_TOKEN"
        ),
        _ => false,
    }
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
            == &crate::pair::input_frame(action).session_id && !matches!(action, hex_protocol::BrowserInputAction::Drag{points,..} if !(2..=hex_protocol::MAX_BROWSER_DRAG_POINTS).contains(&points.len())))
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
        C::SelectActiveWorktree {
            workspace_scope_id,
            worktree_id,
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && valid_bounded_id(worktree_id.as_str()))
            .then_some(())
            .ok_or_else(invalid),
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
        | C::DeleteSkill { .. }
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
            force_reason,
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
                .is_none_or(valid_group_task_paths)
            && force_reason.as_deref().is_none_or(|r| {
                !r.trim().is_empty()
                    && crate::workspace::source_safe_text(
                        r,
                        hex_protocol::MAX_GROUP_TASK_FORCE_REASON_BYTES,
                    )
            }))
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
            diff_annotations,
            retire_queued_item_id,
            ..
        } => (retire_queued_item_id
            .as_deref()
            .is_none_or(hex_protocol::valid_queue_id)
            && valid_diff_annotations(diff_annotations))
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
        C::SetBrowserScreencast { session_id, .. } => crate::approval::v7(session_id.as_str())
            .then_some(())
            .ok_or_else(invalid),
        C::SaveSessionDraft {
            session_id,
            text,
            attachment_tokens,
            retained_attachment_ids,
            stashed_text,
            queued_messages,
            window_id,
            ..
        } => (hex_protocol::valid_draft_queue(text, stashed_text.as_deref(), queued_messages)
            && validate_save_session_draft(
                session_id,
                text,
                attachment_tokens,
                retained_attachment_ids,
                stashed_text.as_deref(),
                window_id.as_deref(),
            ))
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
            && valid_safe_ide_rel_path(rel_path, false)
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
            && rel_paths.iter().all(|p| valid_safe_ide_rel_path(p, false)))
        .then_some(())
        .ok_or_else(invalid),
        C::ApplyGitHunkIndex {
            workspace_scope_id,
            rel_path,
            hunk_patch,
            expected_file_sha256,
            ..
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && valid_safe_ide_rel_path(rel_path, false)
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
            && rel_paths.iter().all(|p| valid_safe_ide_rel_path(p, false))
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
                hex_protocol::GitStashOp::Push { message, .. } => {
                    message.as_deref().is_none_or(|m| {
                        !m.trim().is_empty()
                            && m.len() <= 256
                            && !m.chars().any(char::is_control)
                            && crate::workspace::source_safe_text(m, 256)
                    })
                }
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
            kind,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(scope_id.as_str())
            && valid_safe_ide_rel_path(
                rel_path,
                *kind == hex_protocol::WorkspaceEntryKind::Directory,
            ))
        .then_some(())
        .ok_or_else(invalid),
        C::RenameWorkspaceEntry {
            session_id,
            scope_id,
            from_rel_path,
            to_rel_path,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(scope_id.as_str())
            && [false, true].into_iter().any(|dir| {
                movable_ide_entry(from_rel_path, dir)
                    && movable_ide_entry(to_rel_path, dir)
                    && (!dir
                        || !to_rel_path.starts_with(".hexagon/skills/")
                        || from_rel_path.starts_with(".hexagon/skills/"))
            })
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
        C::UpsertExternalMcpServer {
            input,
            host_approval_receipt_id,
        } => {
            let endpoint_ok = match input.transport_kind {
                hex_protocol::McpTransportKind::Stdio => {
                    !input.endpoint_or_cmd.trim().is_empty()
                        && input.endpoint_or_cmd.len() <= 512
                        && !input.endpoint_or_cmd.chars().any(char::is_control)
                        && input.args.len() <= hex_protocol::MAX_HOOK_ARGS
                        && input
                            .args
                            .iter()
                            .all(|a| a.len() <= 512 && !a.chars().any(char::is_control))
                }
                hex_protocol::McpTransportKind::StreamableHttp => {
                    crate::v3::endpoint(&input.endpoint_or_cmd, false)
                }
            };
            (input
                .server_id
                .as_ref()
                .is_none_or(|id| valid_bounded_id(id.as_str()))
                && !input.display_name.trim().is_empty()
                && crate::workspace::source_safe_text(&input.display_name, 128)
                && endpoint_ok
                && input.env_keys.len() <= hex_protocol::MAX_HOOK_ARGS
                && input
                    .env_keys
                    .iter()
                    .all(|k| valid_bounded_id(k) && !k.contains('='))
                && input.oauth_secret_ref.as_ref().is_none_or(|r| {
                    crate::workspace::public_text(&r.redacted_label)
                        && r.credential_handle_id
                            .as_ref()
                            .is_none_or(|h| valid_bounded_id(h.as_str()))
                })
                && input
                    .workspace_scope_id
                    .as_ref()
                    .is_none_or(|w| valid_bounded_id(w.as_str()))
                && host_approval_receipt_id
                    .as_ref()
                    .is_none_or(|r| valid_bounded_id(r.as_str())))
            .then_some(())
            .ok_or_else(invalid)
        }
        C::DeleteExternalMcpServer { server_id } | C::RevokeMcpOAuth { server_id } => {
            valid_bounded_id(server_id.as_str())
                .then_some(())
                .ok_or_else(invalid)
        }
        C::StartMcpOAuth {
            server_id,
            redirect_uri,
            extra_scopes,
        } => (valid_bounded_id(server_id.as_str())
            && crate::v3::endpoint(redirect_uri, true)
            && extra_scopes.len() <= hex_protocol::MAX_OAUTH_SCOPES
            && extra_scopes.iter().all(|s| {
                !s.is_empty() && s.len() <= 256 && s.bytes().all(|b| (0x21..=0x7E).contains(&b))
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::ApproveWorkspaceHookConfig { rel_path, .. } if rel_path != ".hexagon/hooks.json" => {
            Err(invalid())
        }
        C::ApproveWorkspaceMcpConfig { rel_path, .. } if rel_path != ".mcp.json" => Err(invalid()),
        C::ApproveWorkspaceMcpConfig {
            workspace_scope_id,
            rel_path,
            expected_sha256,
            host_approval_receipt_id,
        }
        | C::ApproveWorkspaceHookConfig {
            workspace_scope_id,
            rel_path,
            expected_sha256,
            host_approval_receipt_id,
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && (rel_path == ".hexagon/hooks.json" || valid_safe_rel_path(rel_path))
            && rel_path.len() <= hex_protocol::MAX_CONFIG_REL_PATH_BYTES
            && crate::pair::sha256_hex(expected_sha256.as_str())
            && host_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::UpsertUserHook {
            spec,
            host_approval_receipt_id,
        } => {
            let scope_ok = match &spec.scope {
                hex_protocol::UserHookScope::UserGlobal => true,
                hex_protocol::UserHookScope::Workspace { workspace_scope_id } => {
                    valid_bounded_id(workspace_scope_id.as_str())
                }
            };
            let async_ok =
                !spec.run_async || spec.event == hex_protocol::UserHookEvent::PostToolUse;
            (valid_bounded_id(&spec.hook_id)
                && scope_ok
                && async_ok
                && !spec.tool_matcher_glob.trim().is_empty()
                && spec.tool_matcher_glob.len() <= 256
                && !spec.tool_matcher_glob.chars().any(char::is_control)
                && spec.path_matcher_glob.as_deref().is_none_or(|g| {
                    !g.trim().is_empty()
                        && g.len() <= 256
                        && !g.chars().any(char::is_control)
                        && !g.contains("..")
                })
                && !spec.command.trim().is_empty()
                && spec.command.len() <= 512
                && !spec.command.chars().any(char::is_control)
                && spec.args.len() <= hex_protocol::MAX_HOOK_ARGS
                && spec
                    .args
                    .iter()
                    .all(|a| a.len() <= 512 && !a.chars().any(char::is_control))
                && (hex_protocol::MIN_HOOK_TIMEOUT_MS..=hex_protocol::MAX_HOOK_TIMEOUT_MS)
                    .contains(&spec.timeout_ms)
                && spec
                    .expected_digest
                    .as_ref()
                    .is_none_or(|d| crate::pair::sha256_hex(d.as_str()))
                && spec
                    .description
                    .as_deref()
                    .is_none_or(|d| crate::workspace::source_safe_text(d, 512))
                && host_approval_receipt_id
                    .as_ref()
                    .is_none_or(|r| valid_bounded_id(r.as_str())))
            .then_some(())
            .ok_or_else(invalid)
        }
        C::DeleteUserHook { hook_id } => {
            valid_bounded_id(hook_id).then_some(()).ok_or_else(invalid)
        }
        C::SynthesizeUserHookDraft {
            prompt,
            workspace_scope_id,
        } => (!prompt.trim().is_empty()
            && crate::workspace::source_safe_text(
                prompt,
                hex_protocol::MAX_HOOK_SYNTHESIS_PROMPT_BYTES,
            )
            && workspace_scope_id
                .as_ref()
                .is_none_or(|w| valid_bounded_id(w.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::SaveAskWizardDraft { wizard_id, answers }
        | C::SubmitAskWizard { wizard_id, answers } => (crate::approval::v7(wizard_id.as_str())
            && answers.len() <= hex_protocol::MAX_ASK_WIZARD_QUESTIONS
            && answers.iter().all(|a| {
                valid_bounded_id(&a.question_id)
                    && a.selected_option_ids.len() <= hex_protocol::MAX_ASK_WIZARD_OPTIONS
                    && a.selected_option_ids.iter().all(|o| valid_bounded_id(o))
                    && a.custom_text.as_deref().is_none_or(|t| {
                        crate::workspace::source_safe_text(
                            t,
                            hex_protocol::MAX_ASK_WIZARD_TEXT_BYTES,
                        )
                    })
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::CancelAskWizard { wizard_id } => crate::approval::v7(wizard_id.as_str())
            .then_some(())
            .ok_or_else(invalid),
        C::AnswerQuestionBubble {
            bubble_id,
            bubble_epoch,
            answer_text,
            evidence_refs,
        } => (crate::approval::v7(bubble_id.as_str())
            && bubble_epoch.get() >= 1
            && !answer_text.trim().is_empty()
            && crate::workspace::source_safe_text(
                answer_text,
                hex_protocol::MAX_QUESTION_BUBBLE_TEXT_BYTES,
            )
            && evidence_refs.len() <= hex_protocol::MAX_WIZARD_CONTEXT_REFS
            && evidence_refs.iter().all(|r| {
                valid_safe_rel_path(&r.rel_path)
                    && r.label
                        .as_deref()
                        .is_none_or(|l| crate::workspace::source_safe_text(l, 256))
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::DismissQuestionBubble {
            bubble_id,
            bubble_epoch,
        } => (crate::approval::v7(bubble_id.as_str()) && bubble_epoch.get() >= 1)
            .then_some(())
            .ok_or_else(invalid),
        C::SwitchToCliPty {
            session_id,
            bot_id,
            manifest_id,
            cols,
            rows,
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(bot_id.as_str())
            && manifest_id.as_deref().is_none_or(valid_bounded_id)
            && cols.is_none_or(|c| (20..=500).contains(&c))
            && rows.is_none_or(|r| (5..=200).contains(&r)))
        .then_some(())
        .ok_or_else(invalid),
        C::ReconcileCliPtyExit {
            session_id,
            lease_id,
            ..
        } => (crate::approval::v7(session_id.as_str()) && crate::approval::v7(lease_id.as_str()))
            .then_some(())
            .ok_or_else(invalid),
        C::UpsertCliAdapterManifest {
            manifest,
            host_approval_receipt_id,
        } => (valid_bounded_id(&manifest.manifest_id)
            && !manifest.display_name.trim().is_empty()
            && crate::workspace::source_safe_text(&manifest.display_name, 128)
            && manifest.bin_path.starts_with('/')
            && manifest.bin_path.len() <= 512
            && !manifest.bin_path.chars().any(char::is_control)
            && !manifest.bin_path.contains("..")
            && manifest
                .bin_sha256
                .as_ref()
                .is_none_or(|h| crate::pair::sha256_hex(h.as_str()))
            && manifest.new_args.len() <= hex_protocol::MAX_CLI_MANIFEST_ARGS
            && manifest.resume_args.len() <= hex_protocol::MAX_CLI_MANIFEST_ARGS
            && manifest.env_allowlist.len() <= hex_protocol::MAX_CLI_MANIFEST_ENV_KEYS
            && manifest
                .new_args
                .iter()
                .chain(manifest.resume_args.iter())
                .all(|a| a.len() <= 256 && !a.chars().any(char::is_control))
            && manifest
                .env_allowlist
                .iter()
                .all(|k| valid_bounded_id(k) && !k.contains('='))
            && manifest.session_id_regex.as_deref().is_none_or(|r| {
                !r.is_empty() && r.len() <= 256 && !r.chars().any(char::is_control)
            })
            && manifest.transcript_glob.as_deref().is_none_or(|g| {
                !g.is_empty()
                    && g.len() <= 256
                    && !g.chars().any(char::is_control)
                    && !g.contains("..")
            })
            && serde_json::to_vec(manifest)
                .is_ok_and(|b| b.len() <= hex_protocol::MAX_CLI_MANIFEST_JSON_BYTES)
            && host_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
        .then_some(())
        .ok_or_else(invalid),
        C::DeleteCliAdapterManifest { manifest_id } => valid_bounded_id(manifest_id)
            .then_some(())
            .ok_or_else(invalid),
        C::PickBrowserElement {
            session_id,
            frame_id,
            ..
        } => (crate::approval::v7(session_id.as_str()) && session_id == &frame_id.session_id)
            .then_some(())
            .ok_or_else(invalid),
        C::PreviewBrowserCssEdits {
            session_id, edits, ..
        } => (crate::approval::v7(session_id.as_str())
            && !edits.is_empty()
            && edits.len() <= hex_protocol::MAX_CSS_MUTATIONS_PER_REQUEST
            && edits.iter().all(|e| {
                (1..=hex_protocol::MAX_MULTI_SELECTED_ELEMENTS).contains(&e.ref_index)
                    && !e.selector.trim().is_empty()
                    && crate::workspace::source_safe_text(&e.selector, 256)
                    && e.style_sheet_id.as_deref().is_none_or(valid_bounded_id)
                    && valid_css_property(&e.property)
                    && valid_css_value(&e.value)
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::RevertBrowserCssEdits {
            session_id, target, ..
        } => (crate::approval::v7(session_id.as_str())
            && match target {
                hex_protocol::CssRevertTarget::Single {
                    ref_index,
                    property,
                } => {
                    (1..=hex_protocol::MAX_MULTI_SELECTED_ELEMENTS).contains(ref_index)
                        && valid_css_property(property)
                }
                hex_protocol::CssRevertTarget::Element { ref_index } => {
                    (1..=hex_protocol::MAX_MULTI_SELECTED_ELEMENTS).contains(ref_index)
                }
                hex_protocol::CssRevertTarget::All => true,
            })
        .then_some(())
        .ok_or_else(invalid),
        C::SubmitVisualAnnotationBundle {
            session_id,
            bundle,
            human_confirmed,
        } => {
            let count = bundle.elements.len();
            let valid_ref = |i: u8| (1..=count).contains(&usize::from(i));
            let elem_ok = count <= usize::from(hex_protocol::MAX_MULTI_SELECTED_ELEMENTS)
                && (count > 0 || bundle.brush.is_some())
                && bundle.elements.iter().all(|e| {
                    e.document_epoch == bundle.document_epoch
                        && e.frame_id.document_epoch == bundle.document_epoch
                        && &e.frame_id.session_id == session_id
                        && e.trust == hex_protocol::ContentTrust::UntrustedWebContent
                        && e.requires_human_confirmation
                        && !e.css_selector.trim().is_empty()
                        && crate::workspace::source_safe_text(&e.css_selector, 256)
                });
            let css_ok = bundle.css_diffs.as_ref().is_none_or(|p| {
                p.document_epoch == bundle.document_epoch
                    && p.requires_human_confirmation
                    && p.entries.len() <= hex_protocol::MAX_CSS_MUTATIONS_PER_REQUEST
                    && p.entries.iter().all(|e| {
                        valid_ref(e.ref_index)
                            && bundle.elements[usize::from(e.ref_index) - 1].css_selector
                                == e.selector
                            && valid_css_property(&e.property)
                            // An absent declaration has no previous value in CDP.
                            && (e.before.is_empty() || valid_css_value(&e.before))
                            && valid_css_value(&e.after)
                    })
            });
            let brush_ok = bundle.brush.as_ref().is_none_or(|b| {
                b.document_epoch == bundle.document_epoch
                    && b.requires_human_confirmation
                    && crate::pair::sha256_hex(b.screenshot_ref.as_str())
                    && !b.strokes.is_empty()
                    && b.strokes.len() <= hex_protocol::MAX_BRUSH_STROKES
                    && b.strokes.iter().map(|s| s.points.len()).sum::<usize>() <= 8192
                    && b.strokes.iter().all(|s| {
                        let shape = match &s.kind {
                            hex_protocol::BrushStrokeKind::Freehand => !s.points.is_empty(),
                            hex_protocol::BrushStrokeKind::Arrow
                            | hex_protocol::BrushStrokeKind::Rectangle => s.points.len() == 2,
                            hex_protocol::BrushStrokeKind::Text { label } => {
                                s.points.len() == 1
                                    && !label.trim().is_empty()
                                    && crate::workspace::source_safe_text(label, 1024)
                            }
                        };
                        shape
                            && s.points.len() <= hex_protocol::MAX_BRUSH_POINTS_PER_STROKE
                            && s.points.iter().all(|pt| {
                                pt.x_permille <= hex_protocol::MAX_BRUSH_COORD_PERMILLE
                                    && pt.y_permille <= hex_protocol::MAX_BRUSH_COORD_PERMILLE
                            })
                            && s.anchored_element_indices.is_empty() == (count == 0)
                            && s.anchored_element_indices.len() <= count
                            && s.anchored_element_indices
                                .iter()
                                .enumerate()
                                .all(|(n, &i)| {
                                    valid_ref(i) && !s.anchored_element_indices[..n].contains(&i)
                                })
                    })
            });
            let trace_ok = bundle.cursor_trace.as_ref().is_none_or(|t| {
                t.document_epoch == bundle.document_epoch
                    && t.requires_human_confirmation
                    && !t.samples.is_empty()
                    && t.samples.len() <= hex_protocol::MAX_CURSOR_TRACE_SAMPLES
                    && t.samples.iter().all(|s| {
                        s.t_ms < hex_protocol::MAX_CURSOR_TRACE_DURATION_MS
                            && s.x_permille <= hex_protocol::MAX_BRUSH_COORD_PERMILLE
                            && s.y_permille <= hex_protocol::MAX_BRUSH_COORD_PERMILLE
                            && s.target_ref_idx.is_none_or(valid_ref)
                    })
                    && (hex_protocol::MIN_SEMANTIC_KEYFRAMES..=hex_protocol::MAX_SEMANTIC_KEYFRAMES)
                        .contains(&t.keyframes.len())
                    && t.keyframes.iter().all(|k| {
                        k.t_ms < hex_protocol::MAX_CURSOR_TRACE_DURATION_MS
                            && crate::pair::sha256_hex(k.asset_ref.as_str())
                    })
            });
            (crate::approval::v7(session_id.as_str())
                && *human_confirmed
                && bundle.requires_human_confirmation
                && bundle.trust == hex_protocol::ContentTrust::UntrustedWebContent
                && elem_ok
                && css_ok
                && brush_ok
                && trace_ok)
                .then_some(())
                .ok_or_else(invalid)
        }
        C::WarmWorktreePool {
            workspace_scope_id,
            target_slots,
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && target_slots.is_none_or(|n| {
                (hex_protocol::MIN_WORKTREE_POOL_SLOTS..=hex_protocol::MAX_WORKTREE_POOL_SLOTS)
                    .contains(&n)
            }))
        .then_some(())
        .ok_or_else(invalid),
        C::ReleaseWorktreePoolSlot {
            workspace_scope_id,
            worktree_id,
        } => (valid_bounded_id(workspace_scope_id.as_str())
            && valid_bounded_id(worktree_id.as_str()))
        .then_some(())
        .ok_or_else(invalid),
        C::CloneRepository {
            clone_id,
            repository_url,
            parent_workspace_scope_id,
            target_dir_name,
            ..
        } => (crate::approval::v7(clone_id.as_str())
            && valid_safe_clone_url(repository_url)
            && valid_bounded_id(parent_workspace_scope_id.as_str())
            && crate::files::safe(target_dir_name)
            && !target_dir_name.starts_with('.'))
        .then_some(())
        .ok_or_else(invalid),
        C::UpsertWorkspaceSet {
            set_id,
            display_name,
            primary_scope_id,
            linked_roots,
        } => {
            let mut aliases = std::collections::HashSet::with_capacity(linked_roots.len());
            let mut scopes = std::collections::HashSet::with_capacity(linked_roots.len() + 1);
            scopes.insert(primary_scope_id.as_str());
            let roots_ok = linked_roots.len() <= hex_protocol::MAX_LINKED_WORKSPACE_ROOTS
                && linked_roots.iter().all(|r| {
                    valid_workspace_alias(&r.alias)
                        && aliases.insert(r.alias.as_str())
                        && valid_bounded_id(r.workspace_scope_id.as_str())
                        && scopes.insert(r.workspace_scope_id.as_str())
                        && crate::workspace::source_safe_text(&r.display_name, 128)
                });
            (set_id
                .as_ref()
                .is_none_or(|s| crate::approval::v7(s.as_str()))
                && !display_name.trim().is_empty()
                && crate::workspace::source_safe_text(display_name, 128)
                && valid_bounded_id(primary_scope_id.as_str())
                && roots_ok)
                .then_some(())
                .ok_or_else(invalid)
        }
        C::DeleteWorkspaceSet { set_id } => crate::approval::v7(set_id.as_str())
            .then_some(())
            .ok_or_else(invalid),
        C::ApplyDoctorFix {
            workspace_scope_id, ..
        } => workspace_scope_id
            .as_ref()
            .is_none_or(|w| valid_bounded_id(w.as_str()))
            .then_some(())
            .ok_or_else(invalid),
        C::UpsertAccountProfile { profile } => (valid_bounded_id(&profile.account_id)
            && valid_bounded_id(&profile.provider)
            && !profile.display_label.trim().is_empty()
            && crate::workspace::source_safe_text(
                &profile.display_label,
                hex_protocol::MAX_ACCOUNT_LABEL_BYTES,
            )
            && valid_secret_ref_view(&profile.secret_ref)
            && profile
                .cli_home_rel
                .as_deref()
                .is_none_or(valid_safe_rel_path))
        .then_some(())
        .ok_or_else(invalid),
        C::DeleteAccountProfile { account_id } => valid_bounded_id(account_id)
            .then_some(())
            .ok_or_else(invalid),
        C::SwitchSessionAccount {
            session_id,
            bot_id,
            target_account_id,
            host_approval_receipt_id,
            ..
        } => (crate::approval::v7(session_id.as_str())
            && valid_bounded_id(bot_id.as_str())
            && valid_bounded_id(target_account_id)
            && host_approval_receipt_id
                .as_ref()
                .is_none_or(|r| valid_bounded_id(r.as_str())))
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
                | Q::ReadTimelineEntryTextChunk { .. }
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
                        || !valid_safe_ide_rel_path(rel_path, false)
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
                        || !valid_safe_ide_rel_path(rel_path, false)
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
                        || !cursor.as_deref().is_none_or(|c| {
                            !c.is_empty() && c.len() <= 64 && !c.chars().any(char::is_control)
                        })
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
                        || !(movable_ide_entry(rel_path, false)
                            || movable_ide_entry(rel_path, true))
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
                Q::ListExternalMcpServers { workspace_scope_id }
                | Q::ListUserHooks { workspace_scope_id } => {
                    if !workspace_scope_id
                        .as_ref()
                        .is_none_or(|w| valid_bounded_id(w.as_str()))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetAskWizard { wizard_id } => {
                    if !crate::approval::v7(wizard_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListAskWizards { session_id, .. } | Q::GetCliInteropLease { session_id } => {
                    if !crate::approval::v7(session_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListQuestionBubbles {
                    parent_session_id, ..
                } => {
                    if !crate::approval::v7(parent_session_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListCliAdapterManifests
                | Q::GetLspHostStatus
                | Q::ListWorkspaceSets
                | Q::RunDoctorChecks { .. }
                | Q::GetSecretProviderStatus => (Self::Query, request_id),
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
                } => {
                    if !valid_bounded_id(workspace_scope_id.as_str())
                        || !valid_safe_rel_path(rel_path)
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetRepoMap {
                    workspace_scope_id,
                    session_id,
                    mentioned_paths,
                } => {
                    if !valid_bounded_id(workspace_scope_id.as_str())
                        || !session_id
                            .as_ref()
                            .is_none_or(|s| crate::approval::v7(s.as_str()))
                        || mentioned_paths.len() > hex_protocol::MAX_REPO_MAP_MENTIONED_PATHS
                        || !mentioned_paths
                            .iter()
                            .all(|p| valid_safe_ide_rel_path(p, false))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetVerifyPulse { session_id } => {
                    if !crate::approval::v7(session_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetShadowPrecompactStatus { session_id, bot_id } => {
                    if !crate::approval::v7(session_id.as_str())
                        || !bot_id.as_ref().is_none_or(|b| valid_bounded_id(b.as_str()))
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::GetWorktreePoolStatus { workspace_scope_id } => {
                    if !valid_bounded_id(workspace_scope_id.as_str()) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListUnifiedThreads {
                    workspace_scope_id,
                    backend_id,
                    cursor,
                    limit,
                    ..
                } => {
                    if !workspace_scope_id
                        .as_ref()
                        .is_none_or(|w| valid_bounded_id(w.as_str()))
                        || !backend_id
                            .as_ref()
                            .is_none_or(|b| valid_bounded_id(b.as_str()))
                        || !cursor.as_deref().is_none_or(valid_bounded_id)
                        || !limit.is_none_or(|n| {
                            (1..=hex_protocol::MAX_UNIFIED_THREADS_LIMIT).contains(&n)
                        })
                    {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::ListAccountProfiles { provider } => {
                    if !provider.as_deref().is_none_or(valid_bounded_id) {
                        return Err(invalid());
                    }
                    (Self::Query, request_id)
                }
                Q::PreviewAccountSwitch {
                    session_id,
                    bot_id,
                    target_account_id,
                } => {
                    if !crate::approval::v7(session_id.as_str())
                        || !valid_bounded_id(bot_id.as_str())
                        || !valid_bounded_id(target_account_id)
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

#[test]
fn inv_v46_renderer_skill_name_boundaries() {
    assert!(is_safe_workspace_skill_path(
        ".hexagon/skills/山泉便签/SKILL.md",
        false
    ));
    assert!(is_safe_workspace_skill_dir_name(&"a".repeat(64)));
    for name in [
        "-x",
        "e\u{301}",
        "山\u{3164}",
        "新\u{202e}建",
        "a\u{200b}",
        "a\u{e0020}",
        "x\u{345}",
        "target",
        "node_modules",
        "id_rsa",
        &"山".repeat(22),
    ] {
        assert!(!is_safe_workspace_skill_dir_name(name));
    }
    assert!(!is_safe_workspace_skill_path(
        ".hexagon/skills/山泉便签/hooks.json",
        false
    ));
}
