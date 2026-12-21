//! Serde omits some valid nulls and empty lists on output. Accept only those exact slots.
use serde_json::Value;
pub(super) fn valid(input: &Value, typed: &Value) -> bool {
    let Some(op) = typed.pointer("/frame/command/op").and_then(Value::as_str) else {
        return false;
    };
    compare(input, typed, op, "")
}

fn compare(input: &Value, typed: &Value, op: &str, path: &str) -> bool {
    match input {
        Value::Object(map) => map.iter().all(|(key, v)| {
            if let Some(t) = typed.get(key) {
                return compare(v, t, op, &format!("{path}/{key}"));
            }
            if v.as_array().is_some_and(Vec::is_empty) {
                return path == "/frame/command"
                    && matches!(
                        (op, key.as_str()),
                        ("send_message", "attachment_tokens")
                            | ("add_mcp_server", "secret_refs")
                            | ("extend_hiring_offer", "capability_overrides")
                    );
            }
            v.is_null() && nullable(op, path, key)
        }),
        Value::Array(list) => typed.as_array().is_some_and(|out| {
            list.len() == out.len()
                && list
                    .iter()
                    .zip(out)
                    .all(|(i, t)| compare(i, t, op, &format!("{path}/*")))
        }),
        // JS has one numeric type. AvatarCrop alone stores these coordinates as f32.
        Value::Number(n)
            if op == "upload_avatar"
                && matches!(
                    path,
                    "/frame/command/crop/x" | "/frame/command/crop/y" | "/frame/command/crop/size"
                ) =>
        {
            n.as_f64()
                .is_some_and(|x| typed.as_f64() == Some(f64::from(x as f32)))
        }
        _ => input == typed,
    }
}

fn nullable(op: &str, path: &str, key: &str) -> bool {
    match (path, op) {
        ("/frame/command", op) => matches!(
            (op, key),
            ("prepare_service", "target_service_id")
                | ("complete_connector_auth", "credential_receipt_id")
                | ("send_message", "reply_to" | "reply_target")
                | ("upsert_bot", "capability_overrides" | "look_around")
                | ("create_session", "title")
                | ("update_session_meta", "title" | "pinned" | "archived")
                | (
                    "set_session_permission_mode" | "update_app_settings",
                    "host_approval_receipt_id"
                )
                | ("handoff_session" | "compact_session_context", "focus_hint")
                | ("resolve_tool_approval", "note" | "host_approval_receipt_id")
                | (
                    "set_context_policy",
                    "auto_compact_threshold_pct" | "working_budget_tokens"
                )
                | ("upload_avatar", "crop")
                | ("generate_avatar", "prompt")
                | (
                    "add_mcp_server",
                    "workspace_scope_id"
                        | "idle_timeout_ms"
                        | "max_rss_bytes"
                        | "host_approval_receipt_id"
                )
                | (
                    "create_skill",
                    "slash_command" | "lifecycle_hook" | "host_approval_receipt_id"
                )
                | ("dedupe_memories", "workspace_scope_id" | "bot_id")
                | (
                    "prepare_app_update_restart" | "apply_config_backup_import",
                    "host_approval_receipt_id"
                )
                | (
                    "apply_ecosystem_import",
                    "workspace_scope_id" | "host_approval_receipt_id"
                )
                | ("expand_slash_command", "workspace_scope_id" | "bot_id")
                | (
                    "review_proposed_plan",
                    "transition_to_mode" | "host_approval_receipt_id"
                )
                | ("create_git_hub_pull_request", "host_approval_receipt_id")
                | (
                    "begin_workspace_file_write" | "commit_workspace_file_write",
                    "expected_sha256"
                )
                | (
                    "start_managed_process",
                    "ready_pattern" | "port_hint" | "cwd_rel"
                )
                | (
                    "start_hiring_session",
                    "workspace_scope_id" | "target_group_id" | "preferred_backend_id"
                )
                | ("send_interview_turn", "voice_audio_token")
                | ("swap_hiring_candidate", "note")
                | ("request_hiring_peer_review", "focus_question")
                | (
                    "extend_hiring_offer",
                    "display_name"
                        | "work_soul_override"
                        | "persona"
                        | "target_group_id"
                        | "fallback_chain_id"
                )
                | ("update_bot_persona", "expected_persona_rev" | "persona")
                | ("save_speech_config", "receipt_id")
                | ("test_speech_route", "tts_resource_id" | "speaker_id")
        ),
        ("/frame/command/patch", "save_speech_config") => matches!(
            key,
            "tts_engine" | "doubao_config" | "allow_local_tts_fallback"
        ),
        ("/frame/command/patch/doubao_config", "save_speech_config") => {
            matches!(key, "asr_resource_id" | "default_speaker_id")
        }
        ("/frame/command/persona", "extend_hiring_offer" | "update_bot_persona") => {
            key == "voice_profile"
        }
        ("/frame/command/persona/voice_profile", "extend_hiring_offer" | "update_bot_persona") => {
            matches!(key, "doubao_resource_id" | "speaker_id" | "tone_hint")
        }
        ("/frame/command/state", "save_ui_resume_state") => {
            matches!(key, "active_session_id" | "split_session_id")
        }
        ("/frame/command/patch", "update_app_settings") => matches!(
            key,
            "default_autonomy_tier"
                | "apfs_external_cache_enabled"
                | "require_hook_sha256_verification"
                | "anti_poisoning_guard_enabled"
                | "update_check_cadence"
                | "low_battery_guard_enabled"
                | "completion_sound_enabled"
                | "default_auto_compact_threshold_pct"
                | "send_shortcut_mode"
                | "spend_guardrails"
                | "close_to_tray"
                | "launch_at_login"
                | "preferred_editor"
                | "preferred_terminal"
                | "voice"
        ),
        ("/frame/command/patch/voice", "update_app_settings") => {
            matches!(key, "enabled_track" | "active_engine")
        }
        ("/frame/command/patch/spend_guardrails", "update_app_settings") => matches!(
            key,
            "daily_warn_micro_usd" | "daily_hard_cap_micro_usd" | "monthly_hard_cap_micro_usd"
        ),
        ("/frame/command/secret_refs/*", "add_mcp_server") => key == "credential_handle_id",
        ("/frame/command/attachments/*/annotation", "send_message") => {
            matches!(key, "fallback_locator" | "cropped_png_ref")
        }
        ("/frame/command/look_around", "upsert_bot") => {
            matches!(key, "quiet_hours_utc" | "last_run_at_ms")
        }
        _ => false,
    }
}
