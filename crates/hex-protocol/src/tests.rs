//! Unit tests for `hex-protocol`: CI zero-drift TS export, standard Turn <= 4,000 B
//! wire budget, D09 three-axis UI derivation, D15 `SafeU64` bounds, and contract invariants.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use crate::test_json::{from_str, to_string};
use crate::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn bindings_ts_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/protocol-ts/src/bindings.ts")
}

fn roundtrip<T>(value: &T) -> Result<String, Box<dyn std::error::Error>>
where
    T: serde::Serialize + for<'de> serde::Deserialize<'de> + PartialEq + core::fmt::Debug,
{
    let json = to_string(value)?;
    let decoded: T = from_str(&json)?;
    assert_eq!(&decoded, value);
    Ok(json)
}

#[test]
fn typescript_bindings_zero_drift() -> TestResult {
    let first = export_typescript()?;
    let second = export_typescript()?;
    assert_eq!(
        first, second,
        "TypeScript export must be byte-deterministic"
    );

    assert!(first.starts_with(TYPESCRIPT_BINDINGS_HEADER));
    assert!(first.contains("export type ClientFrame ="));
    assert!(first.contains("export type ServerFrame ="));
    assert!(first.contains("export type ExecutionHostId ="));
    assert!(first.contains("export type ErrorCode ="));
    assert!(first.contains("export type SafeU64 = number;"));
    assert!(first.contains("export type UuidV7 = string;"));
    assert!(first.contains("export type Sha256Hex = string;"));
    assert!(
        !first.contains("bigint"),
        "D15 forbids raw BigInt exports in generated TypeScript bindings"
    );

    let path = bindings_ts_path();
    if std::env::var("HEX_UPDATE_TS_BINDINGS").as_deref() == Ok("1") {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, &first)?;
    }

    let on_disk = fs::read_to_string(&path).map_err(|err| {
        format!(
            "failed to read committed bindings at {}: {err}. Regenerate with: HEX_UPDATE_TS_BINDINGS=1 cargo test -p hex-protocol typescript_bindings_zero_drift",
            path.display()
        )
    })?;

    assert_eq!(
        on_disk,
        first,
        "TypeScript bindings drift detected at {}! Run `HEX_UPDATE_TS_BINDINGS=1 cargo test -p hex-protocol typescript_bindings_zero_drift` to regenerate.",
        path.display()
    );
    Ok(())
}

#[test]
fn standard_turn_wire_payload_within_4000_bytes() -> TestResult {
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e01");
    let turn_id = TurnId::new("01960c1a-7b30-7a11-8f30-1a2b3c4d5e02");
    let bot_id = BotId::new("01960c1a-7b01-7a11-8f30-1a2b3c4d5e03");
    let backend_id = BackendId::new("01960c1a-7b02-7a11-8f30-1a2b3c4d5e04");
    let req_id = RequestId::new("req-01");
    let sub_id = SubscriptionId::new("sub-01");
    let epoch = SafeU64::from_u32(1);

    let send_frame = ClientFrame::Command {
        request_id: req_id.clone(),
        command: CommandRequest::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: "Inspect Cargo.toml and summarize the workspace crate layers.".to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations: Vec::new(),
        },
    };

    let ack_frame = ServerFrame::CommandAck {
        request_id: req_id,
        result: CommandResponse::MessageAccepted {
            session_id: session_id.clone(),
            user_entry_seq: SafeU64::from_u32(10),
            dispatched_turn_ids: vec![turn_id.clone()],
        },
    };

    let started = ServerFrame::StreamEvent {
        subscription_id: sub_id.clone(),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(11),
        payload: StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnStarted {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                bot_id: bot_id.clone(),
                attempt_epoch: epoch,
                backend_id: backend_id.clone(),
                model_id: "claude-sonnet-4-6".to_owned(),
                seq: SafeU64::from_u32(11),
                timestamp_ms: SafeU64::new(1_765_700_000_000)?,
                routing_rationale: None,
            },
        },
    };

    let tool_read = ServerFrame::StreamEvent {
        subscription_id: sub_id.clone(),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(12),
        payload: StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::ToolEvent {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                bot_id: bot_id.clone(),
                attempt_epoch: epoch,
                seq: SafeU64::from_u32(12),
                receipt: ToolReceiptSummary {
                    call_id: "call_01".to_owned(),
                    tool_name: "read_file".to_owned(),
                    tier: ToolExecutionTier::ReadChip,
                    status: ToolExecutionStatus::Committed,
                    summary: "Read Cargo.toml (38 lines)".to_owned(),
                    digest: Some(Sha256Hex::new("a1b2c3d4")),
                    affected_target: Some("Cargo.toml".to_owned()),
                    payload: None,
                },
            },
        },
    };

    let delta_1 = ServerFrame::StreamEvent {
        subscription_id: sub_id.clone(),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(13),
        payload: StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TextDelta {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                bot_id: bot_id.clone(),
                attempt_epoch: epoch,
                seq: SafeU64::from_u32(13),
                delta: "The workspace defines 8 crates across 4 acyclic layers: ".to_owned(),
                ttft_ms: None,
            },
        },
    };

    let delta_2 = ServerFrame::StreamEvent {
        subscription_id: sub_id.clone(),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(14),
        payload: StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TextDelta {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                bot_id: bot_id.clone(),
                attempt_epoch: epoch,
                seq: SafeU64::from_u32(14),
                delta: "L0 (hex-core, hex-protocol), L1 adapters, L2 hex-daemon, L3 hex-desktop."
                    .to_owned(),
                ttft_ms: None,
            },
        },
    };

    let completed = ServerFrame::StreamEvent {
        subscription_id: sub_id,
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(15),
        payload: StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnCompleted {
                session_id,
                turn_id,
                bot_id,
                attempt_epoch: epoch,
                seq: SafeU64::from_u32(15),
                committed_seq: SafeU64::from_u32(15),
                active_generation_ms: SafeU64::from_u32(820),
                output_tokens: SafeU64::from_u32(42),
                live_tok_per_sec: 51.2,
            },
        },
    };

    let mut total_bytes = 0_usize;
    total_bytes += roundtrip(&send_frame)?.len();
    for frame in [
        &ack_frame, &started, &tool_read, &delta_1, &delta_2, &completed,
    ] {
        total_bytes += roundtrip(frame)?.len();
    }

    let _ = writeln!(
        std::io::stdout(),
        "[hex-protocol] standard Turn wire payload total = {total_bytes} B (budget <= 4000 B)"
    );

    assert!(
        total_bytes <= 4_000,
        "standard Turn wire payload {total_bytes} B exceeded 4,000 B budget"
    );
    Ok(())
}

#[test]
fn safe_u64_enforces_max_safe_js_integer_bounds() -> TestResult {
    assert_eq!(MAX_SAFE_JS_INTEGER, 9_007_199_254_740_991);

    let zero = SafeU64::new(0)?;
    let max = SafeU64::new(MAX_SAFE_JS_INTEGER)?;
    assert_eq!(zero.get(), 0);
    assert_eq!(max.get(), MAX_SAFE_JS_INTEGER);
    assert_eq!(max.checked_add(1), None);
    assert!(SafeU64::new(MAX_SAFE_JS_INTEGER + 1).is_err());
    assert!(SafeU64::new(u64::MAX).is_err());

    let json_max = roundtrip(&max)?;
    assert_eq!(json_max, "9007199254740991");

    let overflow_decode: Result<SafeU64, _> = from_str("9007199254740992");
    assert!(
        overflow_decode.is_err(),
        "deserializing 2^53 into SafeU64 must fail closed"
    );
    Ok(())
}

#[test]
fn d09_three_axis_orthogonal_state_derives_four_ui_primary_states() -> TestResult {
    let ts = SafeU64::new(1_765_700_000_000)?;
    let make_state = |installation, auth, protocol| BackendOrthogonalState {
        installation,
        auth,
        protocol,
        profile_name: Some("default".to_owned()),
        driver_version: "0.1.0".to_owned(),
        privilege_boundary: ExecutionPrivilegeBoundary::LocalUserPrivilege,
        inspected_at_ms: ts,
    };

    // 1. Missing binary -> NotInstalled (+ Installing sub-badge when active)
    let missing = make_state(
        InstallationState::Missing,
        AuthState::Unknown,
        ProtocolState::Unknown,
    );
    let ui = derive_backend_ui_status(&missing, None, false, Some(OnboardingActivity::Installing));
    assert_eq!(ui.primary, BackendUiPrimaryState::NotInstalled);
    assert!(ui.sub_badges.contains(&BackendUiSubBadge::Installing));

    // 2. Blocked signature (e.g. opencode codesign fail) -> NotInstalled + BlockedSignature
    let blocked = make_state(
        InstallationState::Blocked {
            reason: "codesign --verify failed".to_owned(),
        },
        AuthState::Authenticated,
        ProtocolState::Cli,
    );
    let ui = derive_backend_ui_status(&blocked, None, false, None);
    assert_eq!(ui.primary, BackendUiPrimaryState::NotInstalled);
    assert!(ui.sub_badges.contains(&BackendUiSubBadge::BlockedSignature));

    // 3. Ambiguous binary without pinned path (e.g. dual claude installs) -> NotInstalled + AmbiguousBinary
    let ambiguous_unpinned = make_state(
        InstallationState::Ambiguous {
            candidate_paths: vec![
                "/Users/dev/.local/bin/claude".to_owned(),
                "/Users/dev/.nvm/bin/claude".to_owned(),
            ],
            pinned_path: None,
        },
        AuthState::Authenticated,
        ProtocolState::Cli,
    );
    let ui = derive_backend_ui_status(&ambiguous_unpinned, None, false, None);
    assert_eq!(ui.primary, BackendUiPrimaryState::NotInstalled);
    assert!(ui.sub_badges.contains(&BackendUiSubBadge::AmbiguousBinary));

    // 4. Ambiguous binary WITH pinned path + Authenticated + Acp -> Ready
    let ambiguous_pinned = make_state(
        InstallationState::Ambiguous {
            candidate_paths: vec![
                "/Users/dev/.local/bin/claude".to_owned(),
                "/Users/dev/.nvm/bin/claude".to_owned(),
            ],
            pinned_path: Some("/Users/dev/.local/bin/claude".to_owned()),
        },
        AuthState::Authenticated,
        ProtocolState::Acp,
    );
    let ui = derive_backend_ui_status(&ambiguous_pinned, None, false, None);
    assert_eq!(ui.primary, BackendUiPrimaryState::Ready);

    // 5. Available + SignedOut / Expired / Unknown -> Unauthenticated (never falsely Ready)
    let available = InstallationState::Available {
        resolved_path: Some("/usr/local/bin/devin".to_owned()),
        version: Some("1.5.30".to_owned()),
        binary_fingerprint: Some(Sha256Hex::new("deadbeef")),
    };
    for (auth, expected_badge) in [
        (AuthState::SignedOut, None),
        (AuthState::Expired, Some(BackendUiSubBadge::AuthExpired)),
        (AuthState::Unknown, Some(BackendUiSubBadge::AuthUnknown)),
    ] {
        let state = make_state(available.clone(), auth, ProtocolState::Acp);
        let ui = derive_backend_ui_status(&state, None, false, None);
        assert_eq!(ui.primary, BackendUiPrimaryState::Unauthenticated);
        if let Some(badge) = expected_badge {
            assert!(ui.sub_badges.contains(&badge));
        }
    }

    // 6. Available + Authenticated + Incompatible protocol -> NotInstalled + ProtocolIncompatible
    let incompatible = make_state(
        available.clone(),
        AuthState::Authenticated,
        ProtocolState::Incompatible {
            detail: "ACP v0 unsupported".to_owned(),
        },
    );
    let ui = derive_backend_ui_status(&incompatible, None, false, None);
    assert_eq!(ui.primary, BackendUiPrimaryState::NotInstalled);
    assert!(
        ui.sub_badges
            .contains(&BackendUiSubBadge::ProtocolIncompatible)
    );

    // 7. Available + Authenticated + Acp + quota cooldown -> QuotaExhausted
    let ready_state = make_state(available, AuthState::Authenticated, ProtocolState::Acp);
    let until = SafeU64::new(1_765_700_600_000)?;
    let ui = derive_backend_ui_status(&ready_state, Some(until), false, None);
    assert_eq!(ui.primary, BackendUiPrimaryState::QuotaExhausted);
    assert_eq!(ui.cooling_down_until_ms, Some(until));

    // 8. Healthy Ready with Degraded badge
    let ui = derive_backend_ui_status(&ready_state, None, true, None);
    assert_eq!(ui.primary, BackendUiPrimaryState::Ready);
    assert!(ui.sub_badges.contains(&BackendUiSubBadge::Degraded));
    Ok(())
}

#[test]
fn three_channel_frames_and_phase2_seams_roundtrip() -> TestResult {
    assert!(ExecutionHostId::local().is_local());
    assert!(
        !ExecutionHostId::RemoteHost {
            host_id: "mac-studio-01".to_owned()
        }
        .is_local()
    );

    let ts = SafeU64::new(1_765_700_000_000)?;
    let session_id = SessionId::new("01960c1a-0000-7000-8000-000000000001");
    let bot_id = BotId::new("01960c1a-0000-7000-8000-000000000002");
    let group_id = GroupId::new("01960c1a-0000-7000-8000-000000000003");
    let backend_id = BackendId::new("01960c1a-0000-7000-8000-000000000004");
    let chain_id = FallbackChainId::new("01960c1a-0000-7000-8000-000000000005");
    let draft_id = DraftId::new("01960c1a-0000-7000-8000-000000000006");
    let memory_id = MemoryId::new("01960c1a-0000-7000-8000-000000000007");
    let cua_run_id = CuaRunId::new("01960c1a-0000-7000-8000-000000000008");
    let ws_scope_id = WorkspaceScopeId::new("ws-git-1234");

    // Ping / Pong
    let _ = roundtrip(&ClientFrame::Ping { seq: 7 })?;
    let _ = roundtrip(&ServerFrame::Pong {
        seq: 7,
        protocol_version: PROTOCOL_VERSION,
        host: ExecutionHostId::LocalHost,
        daemon_instance_epoch: SafeU64::from_u32(1),
    })?;

    // Query channel with `since_seq` incremental resume cursor
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-load"),
        query: QueryRequest::LoadSession {
            session_id: session_id.clone(),
            since_seq: Some(SafeU64::from_u32(42)),
            limit: Some(100),
        },
    })?;

    // Query View 3 Usage Report (1h/24h/7d/30d) & CSV/JSON Export
    for window in [
        UsageWindow::OneHour,
        UsageWindow::TwentyFourHours,
        UsageWindow::SevenDays,
        UsageWindow::ThirtyDays,
    ] {
        let _ = roundtrip(&ClientFrame::Query {
            request_id: RequestId::new("q-usage"),
            query: QueryRequest::GetUsageReport {
                window,
                dimension: UsageAttributionDimension::BackendModel,
            },
        })?;
    }
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-export"),
        query: QueryRequest::ExportUsageReport {
            window: UsageWindow::SevenDays,
            format: UsageExportFormat::Csv,
        },
    })?;

    // Command channel: View 1 workspace bind + View 4 ElementAnnotation (UntrustedWebContent)
    let annotation = ElementAnnotation::untrusted(
        "http://localhost:5173/dashboard",
        "#submit-btn",
        Some("button[data-testid='submit']".to_owned()),
        "<button id=\"submit-btn\">Save</button>",
        ViewportBbox {
            x: 120.0,
            y: 340.5,
            width: 96.0,
            height: 36.0,
        },
        2.0,
        Some("artifact://crop-1.png".to_owned()),
        "Align button height with input bar",
        SafeU64::from_u32(3),
        SafeU64::from_u32(19),
    );
    assert_eq!(annotation.trust, ContentTrust::UntrustedWebContent);

    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-send-annotated"),
        command: CommandRequest::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: "Fix button alignment".to_owned(),
            attachments: vec![MessageAttachment::ElementAnnotation { annotation }],
            mentions: vec![bot_id.clone()],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations: Vec::new(),
        },
    })?;

    // Command channel: View 2 AI Compose -> ConfirmDraft, Soul Polish, Dual-Layer Memory 5s undo
    let draft = AssemblyDraft {
        draft_id: draft_id.clone(),
        kind: ComposeDraftKind::Group,
        bots: vec![BotDraft {
            temp_id: "bot-1".to_owned(),
            display_name: "Rust Reviewer".to_owned(),
            color_token: "accent".to_owned(),
            soul_markdown: "# Reviewer\nAudit Rust invariants.".to_owned(),
            recommended_slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "claude-sonnet-4-6".to_owned(),
                effort: Some("high".to_owned()),
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
        }],
        group: Some(GroupDraft {
            display_name: "Core Squad".to_owned(),
            color_token: "chart-1".to_owned(),
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
                max_bot_hops: 3,
            },
            member_temp_ids: vec!["bot-1".to_owned()],
        }),
        rationale: "Matched ready Claude CLI slot".to_owned(),
        ready_backend_count: 2,
        complete: true,
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-confirm-draft"),
        command: CommandRequest::ConfirmComposeDraft {
            request: ConfirmDraftRequest {
                draft_id: draft_id.clone(),
                edited_draft: draft,
                start_session: true,
            },
        },
    })?;

    for scope in [
        MemoryScope::Workspace {
            scope_id: ws_scope_id,
        },
        MemoryScope::GroupConvention { group_id },
        MemoryScope::BotExperience { bot_id },
        MemoryScope::UserPreference,
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-mem"),
            command: CommandRequest::UpsertMemory {
                memory_id: Some(memory_id.clone()),
                scope,
                kind: MemoryKind::Convention,
                content: "Always use pnpm in this repo".to_owned(),
                pinned: true,
            },
        })?;
    }
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-del-mem"),
        result: CommandResponse::MemoryDeleted {
            result: DeleteMemoryResult {
                memory_id,
                tombstoned_at_ms: ts,
                undo_window_ms: SafeU64::new(MEMORY_UNDO_WINDOW_MS)?,
            },
        },
    })?;

    // Command channel: View 4 global 200ms emergency stop + CUA capsule states
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-estop"),
        command: CommandRequest::EmergencyStopCua {
            session_id: Some(session_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-cua"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::CuaUpdated {
            snapshot: CuaRunSnapshot {
                cua_run_id,
                session_id: session_id.clone(),
                host_id: ExecutionHostId::LocalHost,
                target: CuaTarget::MacOsApp {
                    bundle_id: "com.apple.Notes".to_owned(),
                    app_name: "Notes".to_owned(),
                    window_id: SafeU64::from_u32(99),
                },
                state: CuaRunState::RunningBackground,
                status_summary: "Inspecting note list in background".to_owned(),
                decision_prompt: None,
                started_at_ms: ts,
                updated_at_ms: ts,
            },
        },
    })?;

    // Stream channel: Subscribe with `since_seq` + Unsubscribe + UsageMicroCard + Structured Error
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-timeline"),
        topic: StreamTopic::SessionTimeline {
            session_id: session_id.clone(),
        },
        since_seq: Some(SafeU64::from_u32(15)),
    })?;
    let _ = roundtrip(&ClientFrame::Unsubscribe {
        subscription_id: SubscriptionId::new("sub-timeline"),
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-usage"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(2),
        payload: StreamPayload::UsageMicroCard {
            tick: UsageMicroCardTick {
                live_tok_per_sec: 64.5,
                primary_backend_id: Some(backend_id.clone()),
                primary_backend_name: Some("Claude Code".to_owned()),
                primary_remaining_percent: Some(78.0),
                measurement_source: MeasurementSource::ObservedLocal,
                timestamp_ms: ts,
            },
        },
    })?;
    let _ = roundtrip(&ServerFrame::Error {
        request_id: Some(RequestId::new("c-send")),
        subscription_id: None,
        error: ProtocolError::new(
            ErrorCode::UnknownSideEffectInFlight,
            "Write tool outcome unknown; automatic switchover blocked",
        )
        .with_retryable(false)
        .with_recovery_action(ErrorRecoveryAction::InspectUnknownSideEffect {
            session_id,
            turn_id: TurnId::new("01960c1a-0000-7000-8000-000000000099"),
        }),
    })?;

    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-chain"),
        command: CommandRequest::DeleteFallbackChain { chain_id },
    })?;
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-draft"),
        topic: StreamTopic::ComposeDraft { draft_id },
        since_seq: None,
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-bind-cred"),
        command: CommandRequest::BindBackendCredential {
            backend_id,
            credential_handle_id: CredentialHandleId::new("keychain:hex:anthropic:default"),
            redacted_fingerprint: "sk-ant-***9f2a".to_owned(),
        },
    })?;

    Ok(())
}

#[test]
fn cua_global_epoch_four_state_stop_resync_and_debug_log_rpcs_roundtrip() -> TestResult {
    let epoch = SafeU64::new(1_765_700_000_042)?;
    let ts = SafeU64::new(1_765_700_000_000)?;
    let session_id = SessionId::new("01960c1a-0000-7000-8000-000000000101");
    let cua_run_id = CuaRunId::new("01960c1a-0000-7000-8000-000000000102");
    let ws_scope_id = WorkspaceScopeId::new("ws-git-9876");

    // 1. Daemon instance epoch on ProtocolVersionInfo, Pong, and StreamEvent
    let proto_info = ProtocolVersionInfo::for_instance(epoch);
    assert_eq!(proto_info.daemon_instance_epoch, epoch);
    assert_eq!(
        ProtocolVersionInfo::current().daemon_instance_epoch,
        SafeU64::ZERO
    );
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-proto"),
        result: QueryResponse::ProtocolInfo {
            info: proto_info,
            host: ExecutionHostId::LocalHost,
        },
    })?;
    let _ = roundtrip(&ServerFrame::Pong {
        seq: 11,
        protocol_version: PROTOCOL_VERSION,
        host: ExecutionHostId::LocalHost,
        daemon_instance_epoch: epoch,
    })?;

    // 2. CuaGlobalSnapshot query + CuaGlobalStatus stream + AckCuaShortcutReady command
    let run_snapshot = CuaRunSnapshot {
        cua_run_id: cua_run_id.clone(),
        session_id: session_id.clone(),
        host_id: ExecutionHostId::LocalHost,
        target: CuaTarget::BuiltinBrowser {
            target_id: "tab-1".to_owned(),
            url: "http://localhost:5173/".to_owned(),
        },
        state: CuaRunState::RunningBackground,
        status_summary: "Inspecting local preview".to_owned(),
        decision_prompt: None,
        started_at_ms: ts,
        updated_at_ms: ts,
    };
    let global_snapshot = CuaGlobalSnapshot {
        instance_epoch: epoch,
        active_run_count: 1,
        active_runs: vec![run_snapshot],
    };
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-cua-global"),
        query: QueryRequest::CuaGlobalSnapshot,
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-cua-global"),
        result: QueryResponse::CuaGlobalSnapshot {
            snapshot: global_snapshot.clone(),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-shortcut-ack"),
        command: CommandRequest::AckCuaShortcutReady {
            instance_epoch: epoch,
            request_id: "shortcut-boot-1".to_owned(),
            registered: true,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-shortcut-ack"),
        result: CommandResponse::CuaShortcutAcked {
            instance_epoch: epoch,
            request_id: "shortcut-boot-1".to_owned(),
            registered: true,
        },
    })?;

    // 3. EmergencyStopCua four-state receipt x both scopes
    for (outcome, scope, run_state, cleanup) in [
        (
            CuaStopOutcome::Draining,
            CuaStopScope::LocalCuaAndBrowserWriteLeases,
            CuaRunState::RunningBackground,
            ProcessCleanupStatus::Unknown,
        ),
        (
            CuaStopOutcome::Stopped,
            CuaStopScope::LocalCuaAndBrowserWriteLeases,
            CuaRunState::PausedForDecision,
            ProcessCleanupStatus::Confirmed,
        ),
        (
            CuaStopOutcome::Quarantined,
            CuaStopScope::SessionOnly,
            CuaRunState::Aborted,
            ProcessCleanupStatus::Partial,
        ),
        (
            CuaStopOutcome::Rejected,
            CuaStopScope::SessionOnly,
            CuaRunState::Idle,
            ProcessCleanupStatus::Unknown,
        ),
    ] {
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-estop-4state"),
            result: CommandResponse::CuaEmergencyStopped {
                ack: CuaEmergencyStopAck {
                    session_id: Some(session_id.clone()),
                    cua_run_id: Some(cua_run_id.clone()),
                    outcome,
                    scope,
                    affected_run_count: 1,
                    frozen_within_ms: SafeU64::from_u32(42),
                    state: run_state,
                    cleanup,
                    reason: Some("verified 4-state stop outcome".to_owned()),
                },
            },
        })?;
    }

    // 4. First-class ResyncRequired & StreamTopic delivery modes
    assert_eq!(
        StreamTopic::SessionTimeline {
            session_id: session_id.clone(),
        }
        .delivery_mode(),
        StreamDeliveryMode::AppendOnlyLog
    );
    assert_eq!(
        StreamTopic::ComposeDraft {
            draft_id: DraftId::new("draft-1"),
        }
        .delivery_mode(),
        StreamDeliveryMode::AppendOnlyLog
    );
    assert_eq!(
        StreamTopic::UsageMicroCard.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );
    assert_eq!(
        StreamTopic::CuaGlobalStatus.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );
    assert_eq!(
        StreamTopic::BackendStatus.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );
    assert_eq!(
        StreamTopic::CuaStatus { session_id: None }.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );

    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-cua-global"),
        topic: StreamTopic::CuaGlobalStatus,
        since_seq: None,
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-cua-global"),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(3),
        payload: StreamPayload::CuaGlobalStatus {
            snapshot: global_snapshot,
        },
    })?;
    let _ = roundtrip(&ServerFrame::ResyncRequired {
        subscription_id: SubscriptionId::new("sub-timeline"),
        reason: "cursor behind compacted retention window".to_owned(),
        current_head_seq: SafeU64::from_u32(128),
    })?;

    // 5. D20 Debug Logging RPCs (status, toggle, export, clear global & per-workspace)
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-debug-status"),
        query: QueryRequest::DebugLogStatus,
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-debug-status"),
        result: QueryResponse::DebugLogStatus {
            status: DebugLogStatus {
                enabled: true,
                total_bytes: SafeU64::from_u32(1_048_576),
                max_bytes: SafeU64::from_u32(52_428_800),
                global_bytes: SafeU64::from_u32(262_144),
                workspaces: vec![WorkspaceDebugLogUsage {
                    workspace_scope_id: ws_scope_id.clone(),
                    display_name: "hexagon".to_owned(),
                    bytes: SafeU64::from_u32(786_432),
                    file_count: 4,
                }],
            },
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-debug-toggle"),
        command: CommandRequest::SetDebugLogging { enabled: true },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-debug-toggle"),
        result: CommandResponse::DebugLoggingUpdated { enabled: true },
    })?;
    for scope_opt in [None, Some(ws_scope_id)] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-debug-export"),
            command: CommandRequest::ExportDebugBundle {
                workspace_scope_id: scope_opt.clone(),
            },
        })?;
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-debug-export"),
            result: CommandResponse::DebugBundleExported {
                archive_path: "/tmp/hex-debug-bundle.tar.gz".to_owned(),
                bytes: SafeU64::from_u32(65_536),
                redacted: true,
            },
        })?;
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-debug-clear"),
            command: CommandRequest::ClearDebugLogs {
                workspace_scope_id: scope_opt,
            },
        })?;
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-debug-clear"),
            result: CommandResponse::DebugLogsCleared {
                freed_bytes: SafeU64::from_u32(786_432),
            },
        })?;
    }

    Ok(())
}

#[test]
fn host_workspace_binding_and_cancel_composer_draft_roundtrip() -> TestResult {
    let git_scope_id = WorkspaceScopeId::new("ws-git-deadbeef");
    let dir_scope_id = WorkspaceScopeId::new("ws-dir-cafebabe");
    let git_scope = WorkspaceScope::GitRepo {
        scope_id: git_scope_id.clone(),
        common_dir_hash: Sha256Hex::new(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ),
        display_name: "hexagon".to_owned(),
        branch: Some("w1w/scope-proto".to_owned()),
        dirty_count: 2,
    };
    let dir_scope = WorkspaceScope::Directory {
        scope_id: dir_scope_id.clone(),
        dir_hash: Sha256Hex::new(
            "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
        ),
        display_name: "sandbox".to_owned(),
    };

    // 1. Host-trusted BindWorkspacePath & WorkspaceBound (GitRepo + Directory)
    let bind_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-bind-ws-path"),
        command: CommandRequest::BindWorkspacePath {
            raw_path: "/Users/dev/work/hexagon".to_owned(),
        },
    })?;
    assert!(bind_json.contains("\"op\":\"bind_workspace_path\""));

    for scope in [git_scope.clone(), dir_scope.clone()] {
        let ack_json = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-bind-ws-path"),
            result: CommandResponse::WorkspaceBound { scope },
        })?;
        assert!(ack_json.contains("\"op\":\"workspace_bound\""));
    }

    // 2. UnbindWorkspace & WorkspaceUnbound
    let unbind_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-unbind-ws"),
        command: CommandRequest::UnbindWorkspace {
            workspace_scope_id: git_scope_id.clone(),
        },
    })?;
    assert!(unbind_json.contains("\"op\":\"unbind_workspace\""));

    let unbound_json = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-unbind-ws"),
        result: CommandResponse::WorkspaceUnbound {
            workspace_scope_id: git_scope_id,
        },
    })?;
    assert!(unbound_json.contains("\"op\":\"workspace_unbound\""));

    // 3. ListBoundWorkspaces & BoundWorkspaces
    let list_json = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-bound-ws"),
        query: QueryRequest::ListBoundWorkspaces,
    })?;
    assert!(list_json.contains("\"op\":\"list_bound_workspaces\""));

    let bound_list_json = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-bound-ws"),
        result: QueryResponse::BoundWorkspaces {
            workspaces: vec![git_scope, dir_scope],
        },
    })?;
    assert!(bound_list_json.contains("\"op\":\"bound_workspaces\""));

    // 4. CancelComposerDraft & ComposerDraftCancelled
    let draft_id = DraftId::new("01960c1a-0000-7000-8000-000000000201");
    let cancel_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-cancel-draft"),
        command: CommandRequest::CancelComposerDraft {
            draft_id: draft_id.clone(),
        },
    })?;
    assert!(cancel_json.contains("\"op\":\"cancel_composer_draft\""));

    let cancelled_json = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-cancel-draft"),
        result: CommandResponse::ComposerDraftCancelled { draft_id },
    })?;
    assert!(cancelled_json.contains("\"op\":\"composer_draft_cancelled\""));

    Ok(())
}

#[test]
fn blacklist_terms_and_plaintext_secret_fields_are_absent() -> TestResult {
    let ts = export_typescript()?;

    // Wave 3 D28 explicitly approves `ProjectEntry` and its CRUD surface
    // (`ListProjects`/`AddProject`/`UpdateProject`/`RemoveProject` plus typed ID/kind/responses),
    // and Wave 3.4A (`w34a-arch-contract.md §1.1`) explicitly approves `EcosystemImportItem`
    // and `EcosystemItemKind`. Strip ONLY these exact approved identifiers before checking
    // `"Project"` and `"Item"`, while continuing to reject every stray symbol verbatim.
    let approved_contract_tokens = [
        "RemoveProject",
        "UpdateProject",
        "ProjectRemoved",
        "ProjectUpdated",
        "ListProjects",
        "ProjectAdded",
        "ProjectEntry",
        "ProjectList",
        "ProjectKind",
        "AddProject",
        "ProjectId",
        "EcosystemImportItem",
        "EcosystemItemKind",
        "WholeRoom",
        // ADE-CORE-P1B/P1C + D61 contract-mandated DTOs (§3.3, §4.2, §5.1)
        "AskWizardQuestion",
        "AskWizardOption",
        "AskWizardState",
        "AskWizardView",
        "AskWizardDraftAnswer",
        "AskWizardDetail",
        "AskWizardList",
        "AskWizardUpdated",
        "GetAskWizard",
        "ListAskWizards",
        "SaveAskWizardDraft",
        "SubmitAskWizard",
        "CancelAskWizard",
        "QuestionWizardOpened",
        "QuestionWizardUpdated",
        "WizardContextRef",
        "UnresolvedAskWizards",
        "CliAdapterManifestList",
        "CliAdapterManifestSaved",
        "CliAdapterManifestDeleted",
        "ListCliAdapterManifests",
        "UpsertCliAdapterManifest",
        "DeleteCliAdapterManifest",
        "CliAdapterManifest",
        // ADE-CORE-P2 contract-mandated DTOs (§3.2, §5.1)
        "ThreadStatusFacet",
        "UnifiedThreadRow",
        "ListUnifiedThreads",
        "UnifiedThreadList",
        "createListUnifiedThreadsFrame",
        "DoctorCheckItem",
    ];
    let strip_approved_tokens = |input: &str| -> String {
        let mut out = input.to_owned();
        for token in approved_contract_tokens {
            out = out.replace(token, "");
        }
        out
    };

    let blacklisted_terms = [
        "Project",
        "Wizard",
        "Launcher",
        "WorkflowPack",
        "StageGate",
        "RolePack",
        "PendingDecisionCard",
        "TeamRosterLock",
        "EngineProfile",
        "ProviderConfig",
        "Adapter",
        "Thread",
        "Room",
        "Item",
    ];

    let sanitized_ts = strip_approved_tokens(&ts);
    for term in blacklisted_terms {
        assert!(
            !sanitized_ts.contains(term),
            "generated TypeScript bindings must not contain blacklisted term `{term}`"
        );
    }

    let forbidden_secret_fields = [
        "api_key:",
        "access_token:",
        "refresh_token:",
        "secret:",
        "secret_key:",
        "client_secret:",
        "private_key:",
        "bearer_token:",
        "auth_token:",
        "session_token:",
        "oauth_token:",
        "password:",
        "raw_key:",
        "plaintext_key:",
        "credential_value:",
        "authorization:",
    ];
    for field in forbidden_secret_fields {
        assert!(
            !ts.contains(field),
            "protocol DTOs must never expose plaintext credential field `{field}`"
        );
    }

    assert!(
        !ts.to_ascii_lowercase().contains("proxy"),
        "D41 protocol contract forbids any proxy / network proxy fields"
    );

    // Also audit all non-test protocol Rust source files for blacklisted terms.
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    for file_name in [
        "lib.rs",
        "primitives.rs",
        "session.rs",
        "bot_group.rs",
        "backend_telemetry.rs",
        "model_services.rs",
        "workspace_ops.rs",
        "cua_browser.rs",
        "scm_github.rs",
        "harness_mcp.rs",
        "pty_terminal.rs",
        "settings.rs",
        "upgrade_recovery.rs",
        "w34_ops.rs",
        "w34b_ops.rs",
        "ade_p0.rs",
        "group_tasks.rs",
        "search_policy.rs",
        "v38_session_rotation.rs",
        "p1_mcp_hooks.rs",
        "p1_collab_resilience.rs",
        "p1_d61_cli_interop.rs",
        "p2a_code_intel.rs",
        "p2b_visual_workspace.rs",
        "p2c_accounts_drafts.rs",
        "frames.rs",
    ] {
        let content = fs::read_to_string(src_dir.join(file_name))?;
        let sanitized = strip_approved_tokens(&content);
        for term in blacklisted_terms {
            assert!(
                !sanitized.contains(term),
                "source file `{file_name}` must not contain blacklisted term `{term}`"
            );
        }
    }

    // Also audit `packages/protocol-ts/src/index.ts` for blacklisted terms and duplicate type definitions.
    let ts_index_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/protocol-ts/src/index.ts");
    let ts_index = fs::read_to_string(&ts_index_path)?;
    assert!(
        ts_index.contains("export type * from \"./bindings\";"),
        "index.ts must re-export generated types from ./bindings"
    );
    assert!(
        !ts_index.contains("export interface ") && !ts_index.contains("export type ClientFrame"),
        "index.ts must not duplicate generated domain types"
    );
    let sanitized_index = strip_approved_tokens(&ts_index);
    for term in blacklisted_terms {
        assert!(
            !sanitized_index.contains(term),
            "packages/protocol-ts/src/index.ts must not contain blacklisted term `{term}`"
        );
    }

    Ok(())
}

#[test]
fn w2a_builtin_browser_rpc_and_stream_roundtrip() -> TestResult {
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e10");
    let epoch = SafeU64::from_u32(2);
    let ts = SafeU64::new(1_765_700_100_000)?;
    let viewport = BrowserViewport {
        width: 1280,
        height: 800,
        dpr_milli: 2_000,
    };
    let frame_id = FrameId {
        session_id: session_id.clone(),
        target_generation: SafeU64::from_u32(1),
        document_epoch: SafeU64::from_u32(3),
        sequence: SafeU64::from_u32(7),
    };
    let point = ImagePoint {
        x: 320.5,
        y: 180.25,
        width: 1280.0,
        height: 800.0,
    };
    let frame_summary = BrowserFrameSummary {
        frame_id: frame_id.clone(),
        viewport,
        viewport_box: ViewportBbox {
            x: 0.0,
            y: 48.0,
            width: 1280.0,
            height: 800.0,
        },
        origin: "http://127.0.0.1:4173".to_owned(),
        png_byte_len: SafeU64::from_u32(84_210),
        captured_at_ms: ts,
    };

    // Open & Close session
    let open_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-browser-open"),
        command: CommandRequest::OpenBrowserSession {
            session_id: session_id.clone(),
            viewport: Some(viewport),
        },
    })?;
    assert!(open_json.contains("\"op\":\"open_browser_session\""));
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-browser-open"),
        result: CommandResponse::BrowserSessionOpened {
            session_id: session_id.clone(),
            state: BrowserSessionLifecycleState::Ready,
            viewport,
        },
    })?;

    // Navigate / Reload / Back / Forward / SetViewport
    for action in [
        BrowserNavigationAction::Navigate {
            url: "http://127.0.0.1:4173/dashboard".to_owned(),
        },
        BrowserNavigationAction::Reload,
        BrowserNavigationAction::Back,
        BrowserNavigationAction::Forward,
        BrowserNavigationAction::SetViewport { viewport },
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-browser-nav"),
            command: CommandRequest::NavigateBrowser {
                session_id: session_id.clone(),
                action,
            },
        })?;
    }
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-browser-nav"),
        result: CommandResponse::BrowserNavigated {
            session_id: session_id.clone(),
            viewport,
            outcome_unknown: false,
        },
    })?;

    // On-demand PNG frame capture (summary only; no raw PNG bytes over wire)
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-browser-cap"),
        command: CommandRequest::CaptureBrowserFrame {
            session_id: session_id.clone(),
        },
    })?;
    let cap_json = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-browser-cap"),
        result: CommandResponse::BrowserFrameCaptured {
            frame: frame_summary.clone(),
        },
    })?;
    assert!(cap_json.contains("\"op\":\"browser_frame_captured\""));

    // Pure-CDP visual annotation from ImagePoint -> untrusted ElementAnnotation draft
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-browser-ann"),
        command: CommandRequest::AnnotateBrowserElement {
            session_id: session_id.clone(),
            frame_id: frame_id.clone(),
            point,
            user_note: "Button alignment shifted".to_owned(),
        },
    })?;
    let draft = BrowserAnnotationDraft {
        trust: ContentTrust::UntrustedWebContent,
        annotation: ElementAnnotation::untrusted(
            "http://127.0.0.1:4173",
            "button",
            None,
            "button Submit",
            ViewportBbox {
                x: 300.0,
                y: 160.0,
                width: 96.0,
                height: 36.0,
            },
            2.0,
            None,
            "Button alignment shifted",
            SafeU64::from_u32(3),
            SafeU64::from_u32(7),
        ),
        frame_id: frame_id.clone(),
        timestamp_ms: ts,
        page_x: 320,
        page_y: 228,
        tag: "button".to_owned(),
        attributes: vec![BrowserAttributePair {
            name: "type".to_owned(),
            value: "button".to_owned(),
        }],
        role: Some("button".to_owned()),
        name: Some("Submit".to_owned()),
        requires_human_confirmation: true,
    };
    let ann_json = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-browser-ann"),
        result: CommandResponse::BrowserElementAnnotated {
            draft: Box::new(draft),
        },
    })?;
    assert!(ann_json.contains("\"trust\":\"untrusted_web_content\""));

    for key in [
        "arrow_down",
        "arrow_up",
        "arrow_left",
        "arrow_right",
        "enter",
        "escape",
        "tab",
        "space",
        "backspace",
    ] {
        let wire = format!(r#""{key}""#);
        assert_eq!(roundtrip(&from_str::<BrowserNavKey>(&wire)?)?, wire);
    }
    for key in ["ArrowDown", "ctrl+c", "meta", "delete", "a", ""] {
        assert!(from_str::<BrowserNavKey>(&format!(r#""{key}""#)).is_err());
    }

    // CDP Click / InsertText / Scroll
    for action in [
        BrowserInputAction::Drag {
            frame_id: frame_id.clone(),
            points: vec![point; 2],
        },
        BrowserInputAction::Click {
            frame_id: frame_id.clone(),
            point,
        },
        BrowserInputAction::InsertText {
            frame_id: frame_id.clone(),
            text: "hello".to_owned(),
        },
        BrowserInputAction::KeyPress {
            frame_id: frame_id.clone(),
            key: BrowserNavKey::ArrowDown,
        },
        BrowserInputAction::Scroll {
            frame_id: frame_id.clone(),
            point,
            delta_x: 0,
            delta_y: 240,
        },
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-browser-input"),
            command: CommandRequest::DispatchBrowserInput {
                session_id: session_id.clone(),
                action,
            },
        })?;
    }
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-browser-input"),
        result: CommandResponse::BrowserInputDispatched {
            session_id: session_id.clone(),
            frame_id,
            dispatched: true,
            outcome_unknown: false,
        },
    })?;

    // Queries: frame summary & bounded redacted diagnostics
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-browser-frame"),
        query: QueryRequest::GetBrowserFrameSummary {
            session_id: session_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-browser-frame"),
        result: QueryResponse::BrowserFrameSummary {
            session_id: session_id.clone(),
            state: BrowserSessionLifecycleState::Ready,
            frame: Some(frame_summary.clone()),
        },
    })?;

    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-browser-diag"),
        query: QueryRequest::GetBrowserDiagnostics {
            session_id: session_id.clone(),
            limit: Some(64),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-browser-diag"),
        result: QueryResponse::BrowserDiagnostics {
            diagnostics: BrowserDiagnosticsSnapshot {
                session_id: session_id.clone(),
                console: vec![
                    BrowserConsoleEntry {
                        trust: ContentTrust::UntrustedWebContent,
                        level: "info".to_owned(),
                        text: "ready".to_owned(),
                        source: BrowserConsoleSource::ConsoleApi,
                        category: None,
                        timestamp_ms: ts,
                    },
                    BrowserConsoleEntry {
                        trust: ContentTrust::UntrustedWebContent,
                        level: "warning".to_owned(),
                        text: "Message omitted".to_owned(),
                        source: BrowserConsoleSource::BrowserLog,
                        category: Some("security".to_owned()),
                        timestamp_ms: ts,
                    },
                ],
                network: vec![BrowserNetworkEntry {
                    trust: ContentTrust::UntrustedWebContent,
                    request_id: "r1".to_owned(),
                    method: "GET".to_owned(),
                    origin: "http://127.0.0.1:4173".to_owned(),
                    status: Some(200),
                    mime: Some("text/html".to_owned()),
                    elapsed_ms: Some(SafeU64::from_u32(14)),
                    failed_error: None,
                }],
                console_capacity: 128,
                network_capacity: 128,
            },
        },
    })?;

    // Close & stream status topic
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-browser-close"),
        command: CommandRequest::CloseBrowserSession {
            session_id: session_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-browser-close"),
        result: CommandResponse::BrowserSessionClosed {
            session_id: session_id.clone(),
            state: BrowserSessionLifecycleState::Closed,
            cleanup: ProcessCleanupStatus::Confirmed,
        },
    })?;

    let topic = StreamTopic::BrowserStatus {
        session_id: session_id.clone(),
    };
    assert_eq!(topic.delivery_mode(), StreamDeliveryMode::Snapshot);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-browser-1"),
        topic,
        since_seq: None,
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-browser-1"),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::BrowserStatus {
            event: BrowserStatusEvent {
                screencast_active: None,
                session_id,
                state: BrowserSessionLifecycleState::QuarantinedCleanupUnconfirmed,
                latest_frame: Some(frame_summary),
                cleanup: Some(ProcessCleanupStatus::Unknown),
                reason: Some("process group still active after 2s drain".to_owned()),
                updated_at_ms: ts,
            },
        },
    })?;
    Ok(())
}

#[test]
fn d16_d18_worktree_github_and_hook_toctou_roundtrip() -> TestResult {
    let ws_scope_id = WorkspaceScopeId::new("git-0123456789abcdef");
    let wt_shared = WorktreeId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e20");
    let wt_managed = WorktreeId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e21");
    let plan_id = HookPlanId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e22");
    let ts = SafeU64::new(1_765_700_200_000)?;
    let digest = Sha256Hex::new("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
    let account = ScmAccountScope {
        host: "github.com".to_owned(),
        account_id: "alice".to_owned(),
    };

    let shared_wt = WorktreeSummary {
        is_main: None,
        is_current: None,
        is_bound: None,
        worktree_id: wt_shared,
        workspace_scope_id: ws_scope_id.clone(),
        kind: CheckoutKind::SharedCheckout,
        branch_name: "main".to_owned(),
        head_oid: Some("0528fbeb11b6c7b10ad323fcb7c3927ae8544979".to_owned()),
        display_label: "hexagon (shared)".to_owned(),
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 1,
        destructive_git_blocked: true,
        active_leases: vec![WorktreeLeaseSummary {
            slot: WorktreeLeaseSlot::TurnStart,
            level: LeaseLevel::CheckoutRead,
            active_count: 1,
        }],
        account_scope: Some(account.clone()),
    };
    let legacy = roundtrip(&shared_wt)?;
    assert!(
        !legacy.contains("is_main")
            && !legacy.contains("is_current")
            && !legacy.contains("is_bound")
    );
    let managed_wt = WorktreeSummary {
        is_main: None,
        is_current: None,
        is_bound: None,
        worktree_id: wt_managed.clone(),
        workspace_scope_id: ws_scope_id.clone(),
        kind: CheckoutKind::ManagedWorktree,
        branch_name: "w15/w2a-proto".to_owned(),
        head_oid: Some("0528fbeb11b6c7b10ad323fcb7c3927ae8544979".to_owned()),
        display_label: "w15-w2a-proto".to_owned(),
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: Vec::new(),
        account_scope: Some(account.clone()),
    };

    // Query: ListWorktrees
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-wt-list"),
        query: QueryRequest::ListWorktrees {
            workspace_scope_id: ws_scope_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-wt-list"),
        result: QueryResponse::WorktreeList {
            workspace_scope_id: ws_scope_id.clone(),
            worktrees: vec![shared_wt, managed_wt.clone()],
        },
    })?;

    // Query: FetchGitHubSummary (PullRequests, Issues, CheckRuns, BatchByNumber)
    for query in [
        GitHubQueryKind::PullRequests { page: 1 },
        GitHubQueryKind::Issues { page: 1 },
        GitHubQueryKind::CheckRuns {
            commit_oid: "0528fbeb11b6c7b10ad323fcb7c3927ae8544979".to_owned(),
            page: 1,
        },
        GitHubQueryKind::BatchByNumber { number: 82 },
    ] {
        let _ = roundtrip(&ClientFrame::Query {
            request_id: RequestId::new("q-gh-summary"),
            query: QueryRequest::FetchGitHubSummary {
                account_scope: account.clone(),
                repository: "hexagon/hexagon".to_owned(),
                query,
                priority: ScmRequestPriority::UserInitiated,
            },
        })?;
    }
    let gh_json = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-gh-summary"),
        result: QueryResponse::GitHubSummary {
            summary: Box::new(GitHubSummaryPage {
                account_scope: account.clone(),
                repository: "hexagon/hexagon".to_owned(),
                etag_cache_hit: true,
                not_modified_304: true,
                quota: Some(ScmQuotaReserveSnapshot {
                    limit: 5_000,
                    remaining: 4_250,
                    remaining_percent: 85.0,
                    reserve_ratio_bps: 1_000,
                    background_poll_allowed: true,
                    reset_at_ms: SafeU64::new(1_765_703_600_000)?,
                    updated_at_ms: ts,
                }),
                pull_requests: vec![GitHubPullRequestSummary {
                    number: 82,
                    title: "W15-W2A protocol contracts".to_owned(),
                    state: "open".to_owned(),
                    draft: false,
                    head_ref: Some("w15/w2a-proto".to_owned()),
                    base_ref: Some("main".to_owned()),
                    author_login: Some("alice".to_owned()),
                    updated_at_ms: Some(ts),
                }],
                issues: vec![GitHubIssueSummary {
                    number: 82,
                    title: "Protocol zero-drift bindings".to_owned(),
                    state: "open".to_owned(),
                    author_login: Some("alice".to_owned()),
                    labels: vec!["protocol".to_owned()],
                    updated_at_ms: Some(ts),
                }],
                check_runs: vec![GitHubCheckRunSummary {
                    run_id: SafeU64::from_u32(9_001),
                    pipeline_id: "ci".to_owned(),
                    trigger_event: "pull_request".to_owned(),
                    check_name: "clippy".to_owned(),
                    attempt: 2,
                    started_at_ms: ts,
                    status: CheckRunStatus::Completed,
                    conclusion: Some(CheckRunConclusion::Success),
                }],
                has_next_page: false,
            }),
        },
    })?;
    assert!(gh_json.contains("\"etag_cache_hit\":true"));
    assert!(gh_json.contains("\"remaining_percent\":85"));

    // Commands: Create / Switch / Two-stage Reclaim managed worktree
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-wt-create"),
        command: CommandRequest::CreateManagedWorktree {
            workspace_scope_id: ws_scope_id,
            branch_name: "w15/w2a-proto".to_owned(),
            base_ref: Some("main".to_owned()),
            account_scope: Some(account),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-wt-create"),
        result: CommandResponse::WorktreeCreated {
            worktree: managed_wt.clone(),
        },
    })?;

    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-wt-switch"),
        command: CommandRequest::SwitchWorktreeBranch {
            worktree_id: wt_managed.clone(),
            branch_name: "w15/w2a-proto-v2".to_owned(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-wt-switch"),
        result: CommandResponse::WorktreeSwitched {
            worktree: managed_wt,
        },
    })?;

    for stage in [
        WorktreeReclaimStage::BeginQuiesce,
        WorktreeReclaimStage::AbortQuiesce,
        WorktreeReclaimStage::TombstoneToTrash,
        WorktreeReclaimStage::CompleteReap,
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-wt-reclaim"),
            command: CommandRequest::ReclaimManagedWorktree {
                worktree_id: wt_managed.clone(),
                stage,
            },
        })?;
    }
    for outcome in [
        WorktreeReclaimOutcome::Transitioned {
            lifecycle: WorktreeLifecycle::TombstonedInTrash {
                tombstoned_at_ms: ts,
            },
        },
        WorktreeReclaimOutcome::Transitioned {
            lifecycle: WorktreeLifecycle::Reaped { reaped_at_ms: ts },
        },
        WorktreeReclaimOutcome::RejectedSharedCheckout,
        WorktreeReclaimOutcome::RejectedActiveTurns { active_turns: 2 },
        WorktreeReclaimOutcome::RejectedGatesFailed {
            failures: vec![
                WorktreeReclaimGateFailure::PendingWriteEffects { count: 1 },
                WorktreeReclaimGateFailure::SymlinkTargetRejected,
            ],
        },
        WorktreeReclaimOutcome::CrossVolumeRenameBlocked {
            detail: "EXDEV rollback verified".to_owned(),
        },
        WorktreeReclaimOutcome::OutcomeUnknown {
            detail: "metadata archive interrupted".to_owned(),
        },
    ] {
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-wt-reclaim"),
            result: CommandResponse::WorktreeReclaimed {
                worktree_id: wt_managed.clone(),
                outcome,
            },
        })?;
    }

    // Push / Setup Hook plan & (device_id, inode, sha256) TOCTOU verification
    let file_identity = HookFileIdentity {
        device_id: SafeU64::from_u32(16_777_234),
        inode: SafeU64::new(98_765_432_100)?,
        sha256: digest.clone(),
    };
    let hook_plan = HookApprovalRequestSummary {
        plan_id: plan_id.clone(),
        worktree_id: wt_managed.clone(),
        action: ScmHookActionKind::Push {
            remote: "origin".to_owned(),
        },
        combined_digest: digest.clone(),
        hooks: vec![HookFileSnapshotSummary {
            kind: ScmHookKind::PrePush,
            relative_label: "0/pre-push".to_owned(),
            preview_summary: "#!/bin/sh\ncargo test".to_owned(),
            identity: file_identity.clone(),
        }],
        hooks_enabled_by_user: true,
        expires_at_ms: Some(SafeU64::new(1_765_700_230_000)?),
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-hook-plan"),
        command: CommandRequest::PrepareScmHookPlan {
            worktree_id: wt_managed.clone(),
            action: ScmHookActionKind::WorktreeSetup {
                setup_label: "setup.sh".to_owned(),
            },
            hooks_enabled_by_user: true,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-hook-plan"),
        result: CommandResponse::ScmHookPlanPrepared {
            plan: hook_plan.clone(),
            requires_human_approval: true,
        },
    })?;
    let exec_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-hook-exec"),
        command: CommandRequest::ExecuteApprovedScmHook {
            plan_id: plan_id.clone(),
            worktree_id: wt_managed,
            expected_combined_digest: digest.clone(),
            verified_identities: vec![file_identity],
            hooks_enabled_by_user: true,
        },
    })?;
    assert!(exec_json.contains("\"device_id\":16777234"));
    assert!(exec_json.contains("\"inode\":98765432100"));
    for outcome in [
        HookExecutionOutcome::PendingHumanApproval { summary: hook_plan },
        HookExecutionOutcome::ExecutedWithHooksDisabled,
        HookExecutionOutcome::ExecutedApproved {
            plan_id,
            combined_digest: digest,
        },
        HookExecutionOutcome::RejectedToctouMismatch {
            detail: "inode changed after approval".to_owned(),
        },
        HookExecutionOutcome::Denied {
            reason: "human session revoked".to_owned(),
        },
        HookExecutionOutcome::OutcomeUnknown {
            detail: "hook process interrupted".to_owned(),
        },
    ] {
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-hook-exec"),
            result: CommandResponse::ScmHookExecuted { outcome },
        })?;
    }
    Ok(())
}

#[test]
fn d18_d19_mcp_multiplexer_and_layered_skills_roundtrip() -> TestResult {
    let ws_scope_id = WorkspaceScopeId::new("git-0123456789abcdef");
    let bot_id = BotId::new("01960c1a-7b01-7a11-8f30-1a2b3c4d5e30");
    let server_id = McpServerId::new("01960c1a-7b02-7a11-8f30-1a2b3c4d5e31");
    let digest = Sha256Hex::new("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210");
    let ts = SafeU64::new(1_765_700_300_000)?;
    let secret_ref = SecretRefDescriptor {
        scheme: SecretRefScheme::Keychain,
        redacted_label: "keychain:github-mcp".to_owned(),
        credential_handle_id: Some(CredentialHandleId::new("kc-handle-mcp-01")),
    };

    let states = [
        McpServerState::Dormant,
        McpServerState::Starting { started_at_ms: ts },
        McpServerState::Warm {
            last_active_at_ms: ts,
            active_calls: 2,
            observed_rss_bytes: SafeU64::from_u32(14_467_072),
        },
        McpServerState::Draining {
            drain_started_at_ms: ts,
        },
        McpServerState::Tripped {
            reason: McpTripReason::RssLimitExceeded {
                observed_bytes: SafeU64::from_u32(536_870_912),
                max_bytes: SafeU64::from_u32(268_435_456),
            },
            tripped_at_ms: ts,
            cooldown_until_ms: SafeU64::new(1_765_700_330_000)?,
        },
    ];

    let servers: Vec<McpServerSummary> = states
        .into_iter()
        .map(|state| McpServerSummary {
            server_id: server_id.clone(),
            name: "filesystem-mcp".to_owned(),
            server_fingerprint: digest.clone(),
            workspace_scope_id: Some(ws_scope_id.clone()),
            enabled: true,
            shared_across_sessions: true,
            state,
            cached_tool_count: 1,
            cached_tools: vec![McpToolSummary {
                name: "search_symbols".to_owned(),
                description: "Search indexed symbols".to_owned(),
                schema_digest: digest.clone(),
                minimum_autonomy: AutonomyTier::L0,
            }],
            idle_timeout_ms: SafeU64::from_u32(300_000),
            scale_to_zero_remaining_ms: Some(SafeU64::from_u32(240_000)),
            observed_rss_bytes: SafeU64::from_u32(14_467_072),
            max_rss_bytes: SafeU64::from_u32(268_435_456),
            spawn_count: SafeU64::from_u32(1),
            secret_refs: vec![secret_ref.clone()],
            lazy_search_active: false,
            exposed_schema_bytes: None,
        })
        .collect();

    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-mcp-list"),
        query: QueryRequest::ListMcpServers {
            workspace_scope_id: Some(ws_scope_id.clone()),
        },
    })?;
    let mcp_json = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-mcp-list"),
        result: QueryResponse::McpServerList {
            servers: servers.clone(),
        },
    })?;
    assert!(mcp_json.contains("\"scale_to_zero_remaining_ms\":240000"));
    assert!(mcp_json.contains("\"observed_rss_bytes\":14467072"));

    for action in [
        McpServerControlAction::Enable {
            secret_ref: Some(secret_ref.clone()),
        },
        McpServerControlAction::Disable,
        McpServerControlAction::Wake,
        McpServerControlAction::Reclaim,
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-mcp-ctrl"),
            command: CommandRequest::ControlMcpServer {
                server_id: server_id.clone(),
                action,
            },
        })?;
    }
    if let Some(first_server) = servers.into_iter().next() {
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-mcp-ctrl"),
            result: CommandResponse::McpServerUpdated {
                server: first_server,
            },
        })?;
    }

    // Layered Skills: Global / Workspace / Bot discovery & binding
    let manifests = vec![
        SkillManifestSummary {
            name: "review-diff".to_owned(),
            trigger_description: "Inspect git diff".to_owned(),
            scope: SkillScope::Global,
            content_digest: digest.clone(),
            revision: SafeU64::from_u32(1),
            slash_command: Some(SlashCommandSummary {
                command: "/review".to_owned(),
                description: "Run diff review".to_owned(),
                target: SlashCommandTarget::Skill {
                    skill_name: "review-diff".to_owned(),
                },
                min_autonomy: AutonomyTier::L0,
            }),
            lifecycle_hook: Some(LifecycleHookSpecSummary {
                hook_id: "pre-tool-check".to_owned(),
                event: LifecycleHookEvent::PreTool,
                timeout_ms: SafeU64::from_u32(5_000),
                on_nonzero_exit: HookExitPolicy::FailClosed,
            }),
        },
        SkillManifestSummary {
            name: "repo-check".to_owned(),
            trigger_description: "Workspace lint helper".to_owned(),
            scope: SkillScope::Workspace {
                workspace_scope_id: ws_scope_id.clone(),
            },
            content_digest: digest.clone(),
            revision: SafeU64::from_u32(2),
            slash_command: None,
            lifecycle_hook: None,
        },
        SkillManifestSummary {
            name: "bot-notes".to_owned(),
            trigger_description: "Bot local conventions".to_owned(),
            scope: SkillScope::Bot {
                bot_id: bot_id.clone(),
            },
            content_digest: digest.clone(),
            revision: SafeU64::from_u32(3),
            slash_command: None,
            lifecycle_hook: None,
        },
    ];
    let binding = SkillBindingSummary {
        target: SkillBindingTarget::Bot {
            bot_id: bot_id.clone(),
        },
        skill_name: "review-diff".to_owned(),
        content_digest: digest.clone(),
        enabled: true,
        credential_ref: Some(secret_ref.clone()),
    };

    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-skills"),
        query: QueryRequest::ListSkills {
            workspace_scope_id: Some(ws_scope_id.clone()),
            bot_id: Some(bot_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-skills"),
        result: QueryResponse::SkillCatalog {
            manifests,
            bindings: vec![binding.clone()],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-skill-bind"),
        command: CommandRequest::BindBotSkill {
            bot_id: bot_id.clone(),
            workspace_scope_id: Some(ws_scope_id.clone()),
            skill_name: "review-diff".to_owned(),
            content_digest: digest,
            credential_ref: Some(secret_ref),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-skill-unbind"),
        command: CommandRequest::UnbindBotSkill {
            bot_id,
            workspace_scope_id: Some(ws_scope_id),
            skill_name: "review-diff".to_owned(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-skill-bind"),
        result: CommandResponse::BotSkillBindingUpdated { binding },
    })?;
    Ok(())
}

#[test]
fn d18_pty_express_lane_and_osc7501_stream_roundtrip() -> TestResult {
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e40");
    let ws_scope_id = WorkspaceScopeId::new("git-0123456789abcdef");
    let pty_id = PtySessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e41");
    let dims = PtyDimensions {
        cols: 120,
        rows: 36,
    };
    let epoch = SafeU64::from_u32(3);
    let ts = SafeU64::new(1_765_700_400_000)?;

    // Start / Write (Express Lane) / Resize / Terminate PTY
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-pty-start"),
        command: CommandRequest::StartPtySession {
            session_id: Some(session_id.clone()),
            workspace_scope_id: Some(ws_scope_id.clone()),
            dimensions: dims,
            initial_label: Some("cargo test".to_owned()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-pty-start"),
        result: CommandResponse::PtySessionStarted {
            pty: PtySessionSummary {
                pty_session_id: pty_id.clone(),
                session_id: Some(session_id),
                workspace_scope_id: Some(ws_scope_id),
                dimensions: dims,
                state: PtySessionState::Running,
                started_at_ms: ts,
                title: None,
                raw_ansi: false,
            },
        },
    })?;

    let express_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-pty-write"),
        command: CommandRequest::WritePtyInput {
            pty_session_id: pty_id.clone(),
            data: "\u{3}".to_owned(),
            lane: PtyInputLane::Express,
        },
    })?;
    assert!(express_json.contains("\"lane\":\"express\""));
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-pty-write"),
        result: CommandResponse::PtyInputAccepted {
            pty_session_id: pty_id.clone(),
            accepted_bytes: SafeU64::from_u32(1),
            lane: PtyInputLane::Express,
        },
    })?;

    let resized = PtyDimensions {
        cols: 160,
        rows: 48,
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-pty-resize"),
        command: CommandRequest::ResizePtySession {
            pty_session_id: pty_id.clone(),
            dimensions: resized,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-pty-resize"),
        result: CommandResponse::PtySessionResized {
            pty_session_id: pty_id.clone(),
            dimensions: resized,
        },
    })?;

    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-pty-term"),
        command: CommandRequest::TerminatePtySession {
            pty_session_id: pty_id.clone(),
            force: false,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-pty-term"),
        result: CommandResponse::PtySessionTerminated {
            pty_session_id: pty_id.clone(),
            cleanup: ProcessCleanupStatus::Confirmed,
        },
    })?;

    // StreamTopic::PtyOutput (AppendOnlyLog) + OutputChunk (backpressure) + OSC 7501 + Exited
    let topic = StreamTopic::PtyOutput {
        pty_session_id: pty_id.clone(),
    };
    assert_eq!(topic.delivery_mode(), StreamDeliveryMode::AppendOnlyLog);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-pty-1"),
        topic,
        since_seq: Some(SafeU64::ZERO),
    })?;

    let events = [
        PtyStreamEvent::OutputChunk {
            pty_session_id: pty_id.clone(),
            seq: SafeU64::from_u32(1),
            data: "test result: ok.\r\n".to_owned(),
            backpressure: Some(PtyBackpressureNotice {
                dropped_bytes: SafeU64::from_u32(4_096),
                truncated: true,
                coalesced_chunks: 6,
            }),
            timestamp_ms: ts,
        },
        PtyStreamEvent::Osc7501 {
            seq: SafeU64::from_u32(2),
            event: Osc7501Event {
                pty_session_id: pty_id.clone(),
                phase: Osc7501CommandPhase::CommandCompleted,
                status_text: "cargo test passed".to_owned(),
                truncated: false,
                exit_code: Some(0),
                command_label: Some("cargo test -p hex-protocol".to_owned()),
                duration_ms: Some(SafeU64::from_u32(1_420)),
                observed_at_ms: ts,
            },
        },
        PtyStreamEvent::Exited {
            pty_session_id: pty_id,
            seq: SafeU64::from_u32(3),
            exit_code: Some(0),
            cleanup: ProcessCleanupStatus::Confirmed,
            timestamp_ms: ts,
        },
    ];
    for (idx, event) in events.into_iter().enumerate() {
        let seq = SafeU64::from_u32((idx + 1) as u32);
        let _ = roundtrip(&ServerFrame::StreamEvent {
            subscription_id: SubscriptionId::new("sub-pty-1"),
            daemon_instance_epoch: epoch,
            seq,
            payload: StreamPayload::PtyOutput { event },
        })?;
    }
    Ok(())
}

#[test]
fn d21_upgrade_phase_and_restart_recovery_roundtrip() -> TestResult {
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e50");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e51");
    let cmd_safe = CommandId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e52");
    let cmd_review = CommandId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e53");
    let cmd_retry = CommandId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e54");
    let action_id = ActionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e55");
    let digest = Sha256Hex::new("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let ts = SafeU64::new(1_765_700_500_000)?;

    // All 6 UpgradePhase states
    let phases = [
        UpgradePhase::Idle,
        UpgradePhase::Downloading {
            target_version: "0.2.0".to_owned(),
            started_at_ms: ts,
        },
        UpgradePhase::StagedVerified {
            target_version: "0.2.0".to_owned(),
            binary_digest: digest.clone(),
        },
        UpgradePhase::TrialBoot {
            target_version: "0.2.0".to_owned(),
            trial_started_at_ms: ts,
            activation_gate_ready: true,
        },
        UpgradePhase::Committed {
            active_version: "0.2.0".to_owned(),
            committed_at_ms: ts,
        },
        UpgradePhase::RolledBack {
            restored_version: "0.1.0".to_owned(),
            reason: UpgradeRollbackReason::TrialTimedOut {
                elapsed_ms: SafeU64::from_u32(15_000),
                timeout_ms: SafeU64::from_u32(15_000),
            },
            rolled_back_at_ms: ts,
        },
    ];
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-upgrade"),
        query: QueryRequest::GetUpgradeStatus,
    })?;
    for phase in phases {
        let _ = roundtrip(&ServerFrame::QueryResult {
            request_id: RequestId::new("q-upgrade"),
            result: QueryResponse::UpgradeStatus {
                status: UpgradeStatusSnapshot {
                    current_version: "0.1.0".to_owned(),
                    phase,
                    trial_timeout_ms: SafeU64::from_u32(15_000),
                    snapshot_precheck: Some(UpgradeSnapshotPrecheckSummary {
                        verified: true,
                        main_db_bytes: SafeU64::from_u32(1_048_576),
                        required_disk_bytes: SafeU64::from_u32(2_621_440),
                        available_disk_bytes: SafeU64::from_u32(100_000_000),
                        main_sha256: Some(digest.clone()),
                        has_wal_digest: true,
                        has_shm_digest: false,
                    }),
                    updated_at_ms: ts,
                },
            },
        })?;
    }

    // Recovery queue separating auto-resume safe vs OutcomeUnknown / PendingHumanApproval
    let safe_entry = RecoveryCheckpointSummary {
        command_id: cmd_safe,
        action_id: action_id.clone(),
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        attempt_count: 1,
        max_recovery_attempts: 3,
        status: RecoveryCheckpointStatus::Queued,
        disposition: RecoveryDispositionKind::AutoResumeSafe { next_attempt: 2 },
        has_unknown_external_write: false,
        has_pending_human_approval: false,
        idempotent_safe: true,
        summary: "Rebuild local message index".to_owned(),
    };
    let review_entry = RecoveryCheckpointSummary {
        command_id: cmd_review.clone(),
        action_id: action_id.clone(),
        session_id,
        turn_id,
        attempt_count: 1,
        max_recovery_attempts: 3,
        status: RecoveryCheckpointStatus::Review,
        disposition: RecoveryDispositionKind::OutcomeUnknownReview {
            reasons: vec![
                RecoveryHumanReviewReason::UnknownExternalWrite,
                RecoveryHumanReviewReason::PendingHumanApproval,
            ],
        },
        has_unknown_external_write: true,
        has_pending_human_approval: true,
        idempotent_safe: false,
        summary: "Unconfirmed external write requires human review".to_owned(),
    };

    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-recovery"),
        query: QueryRequest::ListRecoveryCheckpoints {
            include_terminal: false,
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-recovery"),
        result: QueryResponse::RecoveryCheckpointList {
            queue: RecoveryQueueSnapshot {
                auto_resume_safe_count: 1,
                human_review_required_count: 1,
                halted_count: 0,
                entries: vec![safe_entry, review_entry.clone()],
            },
        },
    })?;

    // One-click human resolution: ConfirmResume & Abandon
    for (decision, next_cmd) in [
        (RecoveryHumanDecision::ConfirmResume, Some(cmd_retry)),
        (RecoveryHumanDecision::Abandon, None),
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-recovery-resolve"),
            command: CommandRequest::ResolveRecoveryCheckpoint {
                command_id: cmd_review.clone(),
                action_id: action_id.clone(),
                decision,
                new_command_id: next_cmd,
            },
        })?;
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-recovery-resolve"),
            result: CommandResponse::RecoveryCheckpointResolved {
                entry: review_entry.clone(),
                applied_decision: decision,
            },
        })?;
    }
    Ok(())
}

#[test]
fn w2_browser_frame_chunk_roundtrip_and_wire_budget() -> TestResult {
    assert_eq!(MAX_BROWSER_FRAME_CHUNK_BYTES, 32_768);

    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e91");
    let sequence = SafeU64::from_u32(7);
    let max_bytes = SafeU64::new(MAX_BROWSER_FRAME_CHUNK_BYTES)?;
    let total_bytes = SafeU64::new(84_210)?;

    // Request roundtrip
    let req_json = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e92"),
        query: QueryRequest::ReadBrowserFrameChunk {
            session_id: session_id.clone(),
            sequence,
            offset: SafeU64::ZERO,
            max_bytes,
        },
    })?;
    assert!(req_json.contains("\"op\":\"read_browser_frame_chunk\""));

    // Full 32,768 B raw PNG chunk -> 43,692 base64 ASCII bytes (10,922 * 3 + 2 => 10,922 * 4 + 4).
    let expected_b64_len = (MAX_BROWSER_FRAME_CHUNK_BYTES as usize).div_ceil(3) * 4;
    assert_eq!(expected_b64_len, 43_692);
    let mut full_chunk_b64 = "A".repeat(expected_b64_len - 1);
    full_chunk_b64.push('=');
    assert_eq!(full_chunk_b64.len(), expected_b64_len);

    let full_chunk_frame = ServerFrame::QueryResult {
        request_id: RequestId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e92"),
        result: QueryResponse::BrowserFrameChunk {
            session_id: session_id.clone(),
            sequence,
            mime_type: "image/png".to_owned(),
            total_bytes,
            offset: SafeU64::ZERO,
            data_base64: full_chunk_b64,
            next_offset: Some(max_bytes),
            done: false,
        },
    };
    let full_chunk_json = roundtrip(&full_chunk_frame)?;
    let _ = writeln!(
        std::io::stdout(),
        "[hex-protocol] 32 KiB BrowserFrameChunk ServerFrame JSON = {} B (budget <= 53248 B < 65536 B)",
        full_chunk_json.len()
    );
    assert!(full_chunk_json.contains("\"op\":\"browser_frame_chunk\""));
    assert!(
        full_chunk_json.len() <= 52 * 1024,
        "32 KiB BrowserFrameChunk ServerFrame JSON ({} B) must stay <= 52 KiB (53,248 B)",
        full_chunk_json.len()
    );
    assert!(
        full_chunk_json.len() < 65_536,
        "32 KiB BrowserFrameChunk ServerFrame JSON ({} B) must stay strictly < 65,536 B UDS limit",
        full_chunk_json.len()
    );

    // Final chunk roundtrip (`next_offset: None`, `done: true`)
    let final_chunk_json = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e93"),
        result: QueryResponse::BrowserFrameChunk {
            session_id,
            sequence,
            mime_type: "image/png".to_owned(),
            total_bytes,
            offset: SafeU64::new(65_536)?,
            data_base64: "iVBORw0KGgo=".to_owned(),
            next_offset: None,
            done: true,
        },
    })?;
    assert!(final_chunk_json.contains("\"next_offset\":null"));
    assert!(final_chunk_json.contains("\"done\":true"));
    Ok(())
}

#[test]
fn w2_pty_termination_and_osc7501_absent_exit_code_semantics() -> TestResult {
    let pty_id = PtySessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e94");
    let epoch = SafeU64::from_u32(3);
    let ts = SafeU64::new(1_765_700_600_000)?;

    // PtySessionState distinguishes Running, Exited, and Terminated.
    let running_json = roundtrip(&PtySessionState::Running)?;
    let exited_json = roundtrip(&PtySessionState::Exited)?;
    let terminated_json = roundtrip(&PtySessionState::Terminated)?;
    assert_eq!(running_json, "\"running\"");
    assert_eq!(exited_json, "\"exited\"");
    assert_eq!(terminated_json, "\"terminated\"");

    // PtyStreamEvent::Exited distinguishes signal/active termination (`exit_code: None`)
    // from clean zero exit (`exit_code: Some(0)`).
    let terminated_event = ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-pty-term"),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(4),
        payload: StreamPayload::PtyOutput {
            event: PtyStreamEvent::Exited {
                pty_session_id: pty_id.clone(),
                seq: SafeU64::from_u32(4),
                exit_code: None,
                cleanup: ProcessCleanupStatus::Confirmed,
                timestamp_ms: ts,
            },
        },
    };
    let terminated_event_json = roundtrip(&terminated_event)?;
    assert!(terminated_event_json.contains("\"exit_code\":null"));

    let clean_exit_event = ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-pty-exit"),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(5),
        payload: StreamPayload::PtyOutput {
            event: PtyStreamEvent::Exited {
                pty_session_id: pty_id.clone(),
                seq: SafeU64::from_u32(5),
                exit_code: Some(0),
                cleanup: ProcessCleanupStatus::Confirmed,
                timestamp_ms: ts,
            },
        },
    };
    let clean_exit_json = roundtrip(&clean_exit_event)?;
    assert!(clean_exit_json.contains("\"exit_code\":0"));
    assert_ne!(terminated_event, clean_exit_event);

    // OSC 7501 CommandCompleted preserves absent numeric exit code as `None` (never fabricates `0`).
    let osc_absent = ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-pty-osc"),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(6),
        payload: StreamPayload::PtyOutput {
            event: PtyStreamEvent::Osc7501 {
                seq: SafeU64::from_u32(6),
                event: Osc7501Event {
                    pty_session_id: pty_id.clone(),
                    phase: Osc7501CommandPhase::CommandCompleted,
                    status_text: "completed without numeric code".to_owned(),
                    truncated: false,
                    exit_code: None,
                    command_label: Some("sleep 60".to_owned()),
                    duration_ms: None,
                    observed_at_ms: ts,
                },
            },
        },
    };
    let osc_absent_json = roundtrip(&osc_absent)?;
    assert!(osc_absent_json.contains("\"phase\":\"command_completed\""));
    assert!(osc_absent_json.contains("\"exit_code\":null"));

    let osc_zero = ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-pty-osc"),
        daemon_instance_epoch: epoch,
        seq: SafeU64::from_u32(6),
        payload: StreamPayload::PtyOutput {
            event: PtyStreamEvent::Osc7501 {
                seq: SafeU64::from_u32(6),
                event: Osc7501Event {
                    pty_session_id: pty_id,
                    phase: Osc7501CommandPhase::CommandCompleted,
                    status_text: "completed without numeric code".to_owned(),
                    truncated: false,
                    exit_code: Some(0),
                    command_label: Some("sleep 60".to_owned()),
                    duration_ms: None,
                    observed_at_ms: ts,
                },
            },
        },
    };
    assert_ne!(osc_absent, osc_zero);
    Ok(())
}

#[test]
fn w3_group1_model_services_roundtrip_and_zero_plaintext_secrets() -> TestResult {
    let ts = SafeU64::new(1_765_800_000_000)?;
    let service_id = ServiceId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e01");
    let draft_id = ServiceDraftId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e02");
    let receipt_id = CredentialReceiptId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e03");
    let cmd_id = CommandId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e04");

    let preset = ProviderPresetView {
        id: "openai".to_owned(),
        name: "OpenAI".to_owned(),
        protocol: ModelServiceProtocol::OpenAiResponses,
        default_base_url: "https://api.openai.com/v1".to_owned(),
        brand_key: "openai".to_owned(),
        category: ProviderPresetCategory::Cloud,
        docs_url: Some("https://platform.openai.com/docs".to_owned()),
        example_models: vec!["gpt-5.4".to_owned(), "o3".to_owned()],
    };
    let service = ServiceView {
        id: service_id.clone(),
        rev: SafeU64::from_u32(3),
        preset_id: Some("openai".to_owned()),
        brand_key: Some("openai".to_owned()),
        name: "OpenAI Production".to_owned(),
        protocol: ModelServiceProtocol::OpenAiResponses,
        endpoint_display: "https://api.openai.com/v1".to_owned(),
        enabled: true,
        key_state: ServiceKeyState::Stored {
            fingerprint_redacted: "sk-••••a9f2".to_owned(),
        },
        test_state: ServiceTestState::Reachable {
            checked_at_ms: ts,
            latency_ms: SafeU64::from_u32(142),
            model_count: 18,
        },
        model_count: 18,
        is_background_utility: false,
        is_image_generation: false,
    };

    // Queries
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-presets"),
        query: QueryRequest::ListProviderPresets,
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-presets"),
        result: QueryResponse::ProviderPresetList {
            revision: SafeU64::from_u32(1),
            presets: vec![preset],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-services"),
        query: QueryRequest::ListServices,
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-services"),
        result: QueryResponse::ServiceList {
            services: vec![service.clone()],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-service"),
        query: QueryRequest::GetService {
            service_id: service_id.clone(),
        },
    })?;
    let service_detail_json = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-service"),
        result: QueryResponse::ServiceDetail {
            service: service.clone(),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-service-models"),
        query: QueryRequest::FetchServiceModels {
            service_or_draft_id: service_id.as_str().to_owned(),
            cursor: Some("page-2".to_owned()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-service-models"),
        result: QueryResponse::ServiceModelPage {
            page: ServiceModelPage {
                revision: SafeU64::from_u32(2),
                models: vec![ModelDescriptor {
                    id: "gpt-5.4".to_owned(),
                    display_name: Some("GPT-5.4".to_owned()),
                    context_window: Some(200_000),
                    max_output_tokens: Some(32_768),
                    supports_tools: true,
                    supports_vision: true,
                    effort_spec: EffortSpec::Levels {
                        values: vec![
                            "low".to_owned(),
                            "medium".to_owned(),
                            "high".to_owned(),
                            "xhigh".to_owned(),
                        ],
                        default_value: Some("medium".to_owned()),
                    },
                }],
                next_cursor: None,
            },
        },
    })?;

    // Commands
    let prepare_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-prep-svc"),
        command: CommandRequest::PrepareService {
            draft: ServiceDraftInput {
                preset_id: Some("openai".to_owned()),
                brand_key: Some("openai".to_owned()),
                name: "OpenAI Production".to_owned(),
                protocol: ModelServiceProtocol::OpenAiResponses,
                base_url: "https://api.openai.com/v1".to_owned(),
                local_no_key: false,
            },
            expected_rev: None,
            target_service_id: None,
        },
    })?;
    assert!(
        !prepare_json.contains("target_service_id"),
        "PrepareService with target_service_id=None must omit `target_service_id` from wire JSON"
    );
    let prepare_update_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-prep-svc-upd"),
        command: CommandRequest::PrepareService {
            draft: ServiceDraftInput {
                preset_id: Some("openai".to_owned()),
                brand_key: Some("openai".to_owned()),
                name: "OpenAI Production".to_owned(),
                protocol: ModelServiceProtocol::OpenAiResponses,
                base_url: "https://api.openai.com/v1".to_owned(),
                local_no_key: false,
            },
            expected_rev: Some(SafeU64::from_u32(2)),
            target_service_id: Some(service_id.clone()),
        },
    })?;
    assert!(prepare_update_json.contains("\"target_service_id\""));
    let legacy_prepare_json = r#"{
        "type":"command",
        "request_id":"c-prep-legacy",
        "command":{
            "op":"prepare_service",
            "draft":{
                "preset_id":"openai",
                "brand_key":"openai",
                "name":"OpenAI Legacy",
                "protocol":"open_ai_responses",
                "base_url":"https://api.openai.com/v1",
                "local_no_key":false
            },
            "expected_rev":null
        }
    }"#;
    let decoded_legacy_prepare: ClientFrame = from_str(legacy_prepare_json)?;
    assert_eq!(
        decoded_legacy_prepare,
        ClientFrame::Command {
            request_id: RequestId::new("c-prep-legacy"),
            command: CommandRequest::PrepareService {
                draft: ServiceDraftInput {
                    preset_id: Some("openai".to_owned()),
                    brand_key: Some("openai".to_owned()),
                    name: "OpenAI Legacy".to_owned(),
                    protocol: ModelServiceProtocol::OpenAiResponses,
                    base_url: "https://api.openai.com/v1".to_owned(),
                    local_no_key: false,
                },
                expected_rev: None,
                target_service_id: None,
            },
        }
    );
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-prep-svc"),
        result: CommandResponse::ServicePrepared {
            prepared: PreparedServiceDraft {
                draft_id: draft_id.clone(),
                endpoint_preview: "https://api.openai.com/v1/responses".to_owned(),
                protocol: ModelServiceProtocol::OpenAiResponses,
                requires_credential_enrollment: true,
                expires_at_ms: SafeU64::new(ts.get() + 300_000)?,
            },
        },
    })?;
    let enroll_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-enroll"),
        command: CommandRequest::BeginCredentialEnrollment {
            draft_id: draft_id.clone(),
        },
    })?;
    let enroll_ack_json = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-enroll"),
        result: CommandResponse::CredentialEnrollmentStarted {
            challenge: CredentialEnrollmentChallenge {
                credential_receipt_id: receipt_id.clone(),
                draft_id: draft_id.clone(),
                keychain_service: "ai.hexagon.model-service".to_owned(),
                endpoint_preview: "https://api.openai.com/v1/responses".to_owned(),
                protocol: ModelServiceProtocol::OpenAiResponses,
                rev_binding: SafeU64::from_u32(1),
                expires_at_ms: SafeU64::new(ts.get() + 120_000)?,
            },
        },
    })?;
    let create_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-create-svc"),
        command: CommandRequest::CreateService {
            command_id: cmd_id.clone(),
            draft_id: draft_id.clone(),
            credential_receipt_id: Some(receipt_id.clone()),
            enabled: true,
        },
    })?;
    let update_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-update-svc"),
        command: CommandRequest::UpdateService {
            command_id: cmd_id.clone(),
            service_id: service_id.clone(),
            expected_rev: SafeU64::from_u32(3),
            draft_id,
            credential_receipt_id: Some(receipt_id),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-create-svc"),
        result: CommandResponse::ServiceSaved {
            service: service.clone(),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-enable-svc"),
        command: CommandRequest::SetServiceEnabled {
            command_id: cmd_id.clone(),
            service_id: service_id.clone(),
            expected_rev: SafeU64::from_u32(3),
            enabled: false,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-test-svc"),
        command: CommandRequest::TestService {
            service_or_draft_id: service_id.as_str().to_owned(),
            mode: ServiceTestMode::Catalog,
            model_id: Some("gpt-5.4".to_owned()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-test-svc"),
        result: CommandResponse::ServiceTested {
            result: ServiceProbeResult {
                service_or_draft_id: service_id.as_str().to_owned(),
                reachable: true,
                auth_ok: true,
                model_listed: Some(true),
                http_status: Some(200),
                elapsed_ms: SafeU64::from_u32(118),
                reason: None,
                verified_until_ms: None,
            },
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-bg-util"),
        command: CommandRequest::SetBackgroundUtilityRoute {
            command_id: cmd_id.clone(),
            service_id: Some(service_id.clone()),
            model_id: Some("gpt-5-mini".to_owned()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-bg-util"),
        result: CommandResponse::BackgroundUtilityRouteUpdated {
            service_id: Some(service_id.clone()),
            model_id: Some("gpt-5-mini".to_owned()),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-del-svc"),
        command: CommandRequest::DeleteService {
            command_id: cmd_id,
            service_id: service_id.clone(),
            expected_rev: SafeU64::from_u32(4),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-del-svc"),
        result: CommandResponse::ServiceDeleted {
            service_id: service_id.clone(),
        },
    })?;

    // All three ServiceKeyState variants including LocalNoKey & Missing
    let _ = roundtrip(&ServiceKeyState::Missing)?;
    let _ = roundtrip(&ServiceKeyState::LocalNoKey)?;
    let _ = roundtrip(&ServiceTestState::Untested)?;
    let _ = roundtrip(&ServiceTestState::Failed {
        checked_at_ms: ts,
        code: ErrorCode::AuthExpired,
        summary: "401 Unauthorized".to_owned(),
    })?;

    // StreamTopic::ServiceEvents + ServiceChanged
    assert_eq!(
        StreamTopic::ServiceEvents.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-services"),
        topic: StreamTopic::ServiceEvents,
        since_seq: None,
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-services"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::ServiceChanged {
            event: ServiceChangedEvent {
                kind: ServiceChangeKind::Created,
                service_id,
                rev: SafeU64::from_u32(1),
                service: Some(service),
                timestamp_ms: ts,
            },
        },
    })?;

    // Zero-plaintext-secret regression guard on Model Services payloads & TS definitions
    let forbidden_keys = [
        "\"api_key\"",
        "\"secret\"",
        "\"secret_key\"",
        "\"raw_key\"",
        "\"plaintext_key\"",
        "\"bearer_token\"",
        "\"access_token\"",
        "\"password\"",
        "\"authorization\"",
    ];
    for payload_json in [
        &service_detail_json,
        &prepare_json,
        &enroll_json,
        &enroll_ack_json,
        &create_json,
        &update_json,
    ] {
        for forbidden in forbidden_keys {
            assert!(
                !payload_json.contains(forbidden),
                "Model Services wire payload must never carry plaintext key field {forbidden}"
            );
        }
    }
    Ok(())
}

#[test]
fn w3_group2_brand_icons_and_cascading_model_effort_roundtrip() -> TestResult {
    let ts = SafeU64::new(1_765_800_100_000)?;
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e10");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e11");
    let from_backend = BackendId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e12");
    let to_backend = BackendId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e13");

    // All 4 EffortSpec variants
    for spec in [
        EffortSpec::Unknown,
        EffortSpec::Unsupported,
        EffortSpec::Levels {
            values: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            default_value: Some("medium".to_owned()),
        },
        EffortSpec::Budget {
            min: 1_024,
            max: 32_768,
            step: 1_024,
        },
    ] {
        let _ = roundtrip(&spec)?;
    }

    // Backward-compatibility: legacy AgentBackendStatus JSON without Wave 3 optional fields
    let legacy_backend_json = r#"{
        "backend_id":"01960c1a-7b2e-7a11-8f30-2a2b3c4d5e12",
        "host_id":{"kind":"local_host"},
        "display_name":"Claude Code",
        "kind":"acp",
        "capabilities":{"streaming":true,"native_tools":true,"mcp_injection":true,"session_resume":true,"multimodal_vision":true,"exact_usage_tokens":true,"quota_probe":true,"cua_compatible":false,"cancel_inflight":true},
        "orthogonal":{"installation":{"kind":"available","resolved_path":"/usr/local/bin/claude","version":"2.1.0","binary_fingerprint":null},"auth":"authenticated","protocol":{"kind":"acp"},"profile_name":null,"driver_version":"1.0","privilege_boundary":"local_user_privilege","inspected_at_ms":1765800100000},
        "ui_status":{"primary":"ready","sub_badges":[],"cooling_down_until_ms":null},
        "available_models":["claude-sonnet-4-6"],
        "quota":null,
        "credential_handle_id":null
    }"#;
    let decoded_legacy: AgentBackendStatus = from_str(legacy_backend_json)?;
    assert_eq!(decoded_legacy.brand_key, None);
    assert_eq!(decoded_legacy.product_icon_key, None);
    assert!(decoded_legacy.model_descriptors.is_empty());
    assert_eq!(
        decoded_legacy.steer_capability,
        SteerCapability::Unsupported
    );
    assert_eq!(decoded_legacy.available_models, vec!["claude-sonnet-4-6"]);

    let model_desc = ModelDescriptor {
        id: "claude-opus-4-6".to_owned(),
        display_name: Some("Claude Opus 4.6".to_owned()),
        context_window: Some(200_000),
        max_output_tokens: Some(32_000),
        supports_tools: true,
        supports_vision: true,
        effort_spec: EffortSpec::Levels {
            values: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            default_value: Some("high".to_owned()),
        },
    };
    let mut upgraded_backend = decoded_legacy;
    upgraded_backend.brand_key = Some("anthropic".to_owned());
    upgraded_backend.product_icon_key = Some("claude-code".to_owned());
    upgraded_backend.model_descriptors = vec![model_desc.clone()];
    let _ = roundtrip(&upgraded_backend)?;

    let selection = ResolvedModelSelection {
        session_id: session_id.clone(),
        bot_id: bot_id.clone(),
        rev: SafeU64::from_u32(2),
        saved_backend_id: from_backend.clone(),
        saved_model_id: "claude-sonnet-4-6".to_owned(),
        saved_effort: Some("medium".to_owned()),
        next_turn_backend_id: to_backend.clone(),
        next_turn_model_id: "gpt-5.4".to_owned(),
        next_turn_effort: Some("high".to_owned()),
        active_backend_id: Some(to_backend.clone()),
        active_model_id: Some("gpt-5.4".to_owned()),
        active_effort: Some("high".to_owned()),
        applied_policy: MidTurnSwitchPolicy::AbortAndHandoff,
        resolved_at_ms: ts,
    };
    let handoff = HandoffCapsule {
        from_backend_id: from_backend.clone(),
        from_model_id: "claude-sonnet-4-6".to_owned(),
        to_backend_id: to_backend.clone(),
        to_model_id: "gpt-5.4".to_owned(),
        to_effort: Some("high".to_owned()),
        goal_summary: "Finish Wave 3 protocol extensions".to_owned(),
        modified_files: vec!["crates/hex-protocol/src/frames.rs".to_owned()],
        verified_checks: vec!["cargo test -p hex-protocol".to_owned()],
        open_constraints: vec!["Keep standard Turn <= 4000 B".to_owned()],
        synced_through_seq: SafeU64::from_u32(42),
        created_at_ms: ts,
    };

    // Query ListAgentOptions
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-agent-opts"),
        query: QueryRequest::ListAgentOptions {
            session_id: Some(session_id.clone()),
            bot_id: bot_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-agent-opts"),
        result: QueryResponse::AgentOptions {
            options: BotAgentOptionsSnapshot {
                bot_id: bot_id.clone(),
                session_id: Some(session_id.clone()),
                chain_rev: SafeU64::from_u32(5),
                options: vec![AgentOptionEntry {
                    backend_id: from_backend,
                    display_name: "Claude Code".to_owned(),
                    brand_key: Some("anthropic".to_owned()),
                    product_icon_key: Some("claude-code".to_owned()),
                    kind: BackendKind::Acp,
                    selectable: true,
                    unavailable_reason: None,
                    models: vec![model_desc],
                    capability_rev: SafeU64::from_u32(1),
                }],
                active_selection: Some(selection.clone()),
            },
        },
    })?;

    // Command SelectTurnModel (both NextTurnOnly and AbortAndHandoff)
    for policy in [
        MidTurnSwitchPolicy::NextTurnOnly,
        MidTurnSwitchPolicy::AbortAndHandoff,
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-select-model"),
            command: CommandRequest::SelectTurnModel {
                session_id: session_id.clone(),
                bot_id: bot_id.clone(),
                backend_id: to_backend.clone(),
                model_id: "gpt-5.4".to_owned(),
                effort: Some("high".to_owned()),
                expected_rev: SafeU64::from_u32(1),
                policy,
            },
        })?;
    }
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-select-model"),
        result: CommandResponse::TurnModelSelected {
            resolution: Box::new(selection.clone()),
            handoff: Some(Box::new(handoff.clone())),
        },
    })?;

    // Stream ModelSelectionResolved
    let topic = StreamTopic::ModelSelection { session_id };
    assert_eq!(topic.delivery_mode(), StreamDeliveryMode::Snapshot);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-model-sel"),
        topic,
        since_seq: None,
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-model-sel"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::ModelSelectionResolved {
            selection: Box::new(selection),
            handoff: Some(Box::new(handoff)),
        },
    })?;
    Ok(())
}

#[test]
fn w3_group3_multi_window_quota_and_legacy_compat_roundtrip() -> TestResult {
    let ts = SafeU64::new(1_765_800_200_000)?;
    let backend_id = BackendId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e20");

    let windows = vec![
        QuotaWindow {
            backend_id: Some(backend_id.clone()),
            pool_ref: "anthropic:max-5x:default".to_owned(),
            metric: "usage_pct".to_owned(),
            window_id: "five_hour".to_owned(),
            duration_s: Some(SafeU64::from_u32(18_000)),
            remaining_bps: Some(6_800),
            reset_at_ms: Some(SafeU64::new(ts.get() + 7_200_000)?),
            observed_at_ms: ts,
            valid_until_ms: Some(SafeU64::new(ts.get() + 60_000)?),
            source: "claude_status_line".to_owned(),
            trust_tier: QuotaTrustTier::Authoritative,
            enforcement: QuotaEnforcement::SoftWarn,
            burn_rate_eta_s: Some(SafeU64::from_u32(2_280)),
        },
        QuotaWindow {
            backend_id: Some(backend_id.clone()),
            pool_ref: "anthropic:max-5x:default".to_owned(),
            metric: "usage_pct".to_owned(),
            window_id: "seven_day".to_owned(),
            duration_s: Some(SafeU64::from_u32(604_800)),
            remaining_bps: Some(4_100),
            reset_at_ms: Some(SafeU64::new(ts.get() + 250_000_000)?),
            observed_at_ms: ts,
            valid_until_ms: Some(SafeU64::new(ts.get() + 300_000)?),
            source: "local_jsonl_ledger".to_owned(),
            trust_tier: QuotaTrustTier::LocalLedger,
            enforcement: QuotaEnforcement::Informational,
            burn_rate_eta_s: None,
        },
        QuotaWindow {
            backend_id: None,
            pool_ref: "openai:pro:codex".to_owned(),
            metric: "usage_pct".to_owned(),
            window_id: "five_hour".to_owned(),
            duration_s: Some(SafeU64::from_u32(18_000)),
            remaining_bps: Some(1_200),
            reset_at_ms: None,
            observed_at_ms: ts,
            valid_until_ms: None,
            source: "sliding_estimate".to_owned(),
            trust_tier: QuotaTrustTier::Estimated,
            enforcement: QuotaEnforcement::HardStop,
            burn_rate_eta_s: Some(SafeU64::from_u32(900)),
        },
    ];

    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-quota-win"),
        query: QueryRequest::GetQuotaWindows {
            backend_id: Some(backend_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-quota-win"),
        result: QueryResponse::QuotaWindows {
            backend_id: Some(backend_id.clone()),
            windows: windows.clone(),
            observed_at_ms: ts,
        },
    })?;

    let topic = StreamTopic::QuotaWindows {
        backend_id: Some(backend_id.clone()),
    };
    assert_eq!(topic.delivery_mode(), StreamDeliveryMode::Snapshot);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-quota-win"),
        topic,
        since_seq: None,
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-quota-win"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::QuotaWindowsChanged {
            backend_id: Some(backend_id),
            windows,
            observed_at_ms: ts,
        },
    })?;
    Ok(())
}

#[test]
fn w3_group4_keep_awake_roundtrip() -> TestResult {
    let ts = SafeU64::new(1_765_800_300_000)?;
    for mode in [
        KeepAwakeMode::Off,
        KeepAwakeMode::AutoWhileActive,
        KeepAwakeMode::AlwaysOn,
    ] {
        let state = KeepAwakeState {
            mode,
            active_assertion: mode != KeepAwakeMode::Off,
            active_task_count: if mode == KeepAwakeMode::Off { 0 } else { 2 },
            expires_at_ms: Some(SafeU64::new(ts.get() + 3_600_000)?),
            last_error: None,
        };
        let _ = roundtrip(&ClientFrame::Query {
            request_id: RequestId::new("q-awake"),
            query: QueryRequest::GetKeepAwake,
        })?;
        let _ = roundtrip(&ServerFrame::QueryResult {
            request_id: RequestId::new("q-awake"),
            result: QueryResponse::KeepAwake {
                state: state.clone(),
            },
        })?;
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-awake"),
            command: CommandRequest::SetKeepAwakeMode {
                mode,
                ttl_ms: Some(SafeU64::from_u32(3_600_000)),
                reason: Some("Long-running cargo build".to_owned()),
            },
        })?;
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-awake"),
            result: CommandResponse::KeepAwakeUpdated {
                state: state.clone(),
            },
        })?;
        assert_eq!(
            StreamTopic::KeepAwake.delivery_mode(),
            StreamDeliveryMode::Snapshot
        );
        let _ = roundtrip(&ServerFrame::StreamEvent {
            subscription_id: SubscriptionId::new("sub-awake"),
            daemon_instance_epoch: SafeU64::from_u32(1),
            seq: SafeU64::from_u32(1),
            payload: StreamPayload::KeepAwakeChanged { state },
        })?;
    }
    Ok(())
}

#[test]
fn w3_group5_backend_update_detection_and_streaming_progress_roundtrip() -> TestResult {
    let ts = SafeU64::new(1_765_800_400_000)?;
    let backend_id = BackendId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e30");
    let plan_id = BackendUpdatePlanId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e31");
    let approval_receipt_id = ApprovalReceiptId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e32");
    let pin = Sha256Hex::new("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");

    for install_path_kind in [
        BackendInstallPathKind::Homebrew,
        BackendInstallPathKind::Npm,
        BackendInstallPathKind::AppBundleReadOnly,
        BackendInstallPathKind::NixOrMiseReadOnly,
        BackendInstallPathKind::Managed,
        BackendInstallPathKind::Unknown,
    ] {
        let _ = roundtrip(&install_path_kind)?;
    }

    let info = BackendUpdateInfo {
        backend_id: backend_id.clone(),
        installed_version: Some("0.125.0".to_owned()),
        latest_version: Some("0.127.0".to_owned()),
        channel: "github-releases".to_owned(),
        install_path_kind: BackendInstallPathKind::Homebrew,
        status: BackendUpdateStatus::UpdateAvailable,
        release_summary_lines: vec![
            "Added xhigh reasoning effort support".to_owned(),
            "Fixed ACP reconnect timeout".to_owned(),
        ],
        checked_at_ms: ts,
        reason: None,
    };

    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-upd"),
        query: QueryRequest::CheckBackendUpdate {
            backend_id: Some(backend_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-upd"),
        result: QueryResponse::BackendUpdateList {
            updates: vec![info],
        },
    })?;

    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-prep-upd"),
        command: CommandRequest::PrepareBackendUpdate {
            backend_id: backend_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-prep-upd"),
        result: CommandResponse::BackendUpdatePrepared {
            plan: BackendUpdatePlan {
                plan_id: plan_id.clone(),
                backend_id: backend_id.clone(),
                from_version: Some("0.125.0".to_owned()),
                target_version: "0.127.0".to_owned(),
                channel: "homebrew".to_owned(),
                install_path_kind: BackendInstallPathKind::Homebrew,
                expected_pin: pin.clone(),
                display_command: "brew upgrade codex".to_owned(),
                rollback_hint: "brew switch codex 0.125.0".to_owned(),
                runnable: true,
                expires_at_ms: SafeU64::new(ts.get() + 300_000)?,
            },
        },
    })?;

    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-confirm-upd"),
        command: CommandRequest::ConfirmBackendUpdate {
            plan_id: plan_id.clone(),
            expected_pin: pin,
            approval_receipt_id,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-confirm-upd"),
        result: CommandResponse::BackendUpdateConfirmed {
            plan_id: plan_id.clone(),
            backend_id: backend_id.clone(),
            started_at_ms: ts,
        },
    })?;

    let topic = StreamTopic::BackendUpdate {
        plan_id: plan_id.clone(),
    };
    assert_eq!(topic.delivery_mode(), StreamDeliveryMode::AppendOnlyLog);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-upd"),
        topic,
        since_seq: Some(SafeU64::ZERO),
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-upd"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::BackendUpdateProgress {
            event: BackendUpdateProgressEvent {
                plan_id,
                backend_id,
                seq: SafeU64::from_u32(1),
                stage: BackendUpdateStage::Installing,
                log_lines: vec!["==> Upgrading codex 0.125.0 -> 0.127.0".to_owned()],
                done: false,
                error: None,
                timestamp_ms: ts,
            },
        },
    })?;
    Ok(())
}

#[test]
fn w3_group6_projects_connectors_bot_overrides_look_around_and_needs_you_roundtrip() -> TestResult {
    let ts = SafeU64::new(1_765_800_500_000)?;
    let ws_scope_id = WorkspaceScopeId::new("git-1234567890abcdef");
    let dir_scope_id = WorkspaceScopeId::new("dir-fedcba0987654321");
    let digest = Sha256Hex::new("cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc");
    let project_id = ProjectId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e40");
    let connector_id = ConnectorId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e41");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e42");
    let chain_id = FallbackChainId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e43");
    let server_id = McpServerId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e44");
    let suggestion_id = LookAroundSuggestionId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e45");
    let entry_id = NeedsYouEntryId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e46");
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e47");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e48");
    let approval_receipt_id = ApprovalReceiptId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e49");

    // Projects (GitRepo + PlainFolder)
    let git_ws = WorkspaceScope::GitRepo {
        scope_id: ws_scope_id.clone(),
        common_dir_hash: digest.clone(),
        display_name: "hexagon".to_owned(),
        branch: Some("w3/proto".to_owned()),
        dirty_count: 1,
    };
    let folder_ws = WorkspaceScope::Directory {
        scope_id: dir_scope_id,
        dir_hash: digest.clone(),
        display_name: "notes".to_owned(),
    };
    let project_git = ProjectEntry {
        project_id: project_id.clone(),
        workspace: git_ws.clone(),
        kind: ProjectKind::GitRepo,
        display_name: "Hexagon".to_owned(),
        default_bot_id: Some(bot_id.clone()),
        rules_markdown: "Always run check-workspace-dag.py".to_owned(),
        pinned: true,
        archived: false,
        rev: SafeU64::from_u32(1),
        created_at_ms: ts,
        updated_at_ms: ts,
    };
    let project_folder = ProjectEntry {
        project_id: ProjectId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e4a"),
        workspace: folder_ws,
        kind: ProjectKind::PlainFolder,
        display_name: "Scratch Notes".to_owned(),
        default_bot_id: None,
        rules_markdown: String::new(),
        pinned: false,
        archived: false,
        rev: SafeU64::from_u32(1),
        created_at_ms: ts,
        updated_at_ms: ts,
    };
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-proj"),
        query: QueryRequest::ListProjects {
            include_archived: false,
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-proj"),
        result: QueryResponse::ProjectList {
            projects: vec![project_git.clone(), project_folder],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-add-proj"),
        command: CommandRequest::AddProject {
            workspace: git_ws,
            display_name: Some("Hexagon".to_owned()),
            default_bot_id: Some(bot_id.clone()),
            rules_markdown: Some("Run workspace checks".to_owned()),
            pinned: true,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-add-proj"),
        result: CommandResponse::ProjectAdded {
            project: project_git.clone(),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-upd-proj"),
        command: CommandRequest::UpdateProject {
            project_id: project_id.clone(),
            expected_rev: SafeU64::from_u32(1),
            display_name: Some("Hexagon Core".to_owned()),
            default_bot_id: Some(bot_id.clone()),
            rules_markdown: None,
            pinned: Some(true),
            archived: Some(false),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-upd-proj"),
        result: CommandResponse::ProjectUpdated {
            project: project_git,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-rm-proj"),
        command: CommandRequest::RemoveProject {
            project_id: project_id.clone(),
            expected_rev: SafeU64::from_u32(2),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-rm-proj"),
        result: CommandResponse::ProjectRemoved { project_id },
    })?;

    // Connectors (all 9 ConnectorKind variants)
    for kind in [
        ConnectorKind::GitHub,
        ConnectorKind::Slack,
        ConnectorKind::Linear,
        ConnectorKind::Google,
        ConnectorKind::Notion,
        ConnectorKind::Figma,
        ConnectorKind::Lark,
        ConnectorKind::Composio,
        ConnectorKind::CustomMcp,
    ] {
        let _ = roundtrip(&kind)?;
    }
    let connector = ConnectorView {
        id: connector_id.clone(),
        kind: ConnectorKind::GitHub,
        display_name: "GitHub".to_owned(),
        status: ConnectorStatus::Connected,
        account_display: Some("@andyzheng".to_owned()),
        avatar_hash: None,
        scopes: vec!["repo:read".to_owned(), "pull_requests:read".to_owned()],
        brand_key: "github".to_owned(),
        rev: SafeU64::from_u32(1),
    };
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-conn"),
        query: QueryRequest::ListConnectors,
    })?;
    // INV-GH-AVATAR-01/06: no new bytes for legacy views, only a local digest otherwise.
    assert_eq!(PROTOCOL_VERSION, 1);
    let legacy = roundtrip(&connector)?;
    assert!(!legacy.contains("avatar_hash"));
    let mut enriched: ConnectorView = from_str(&legacy)?;
    assert_eq!(enriched.avatar_hash, None);
    let hash = "a1".repeat(32);
    enriched.avatar_hash = Some(Sha256Hex::new(hash.clone()));
    let encoded = roundtrip(&enriched)?;
    assert_eq!(encoded.len() - legacy.len(), 81);
    assert!(encoded.contains(&hash));
    let list = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-conn"),
        result: QueryResponse::ConnectorList {
            connectors: vec![enriched; 9],
        },
    })?;
    assert!(list.len() < 65_536 - 1024);
    assert!(!list.contains("https:") && !list.contains("base64"));
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-conn-auth"),
        command: CommandRequest::PrepareConnectorAuth {
            connector_id: Some(connector_id.clone()),
            kind: ConnectorKind::Linear,
            requested_scopes: vec!["read".to_owned()],
            workspace_hint: Some("hexagon-team".to_owned()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-conn-auth"),
        result: CommandResponse::ConnectorAuthPrepared {
            plan: ConnectorAuthPlan {
                connector_id: connector_id.clone(),
                kind: ConnectorKind::Linear,
                challenge_id: "chg-linear-01".to_owned(),
                requested_scopes: vec!["read".to_owned()],
                auth_url_hint: Some("https://linear.app/oauth/authorize".to_owned()),
                uses_local_delegate: false,
                expires_at_ms: SafeU64::new(ts.get() + 300_000)?,
            },
        },
    })?;
    let complete_with_receipt = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-conn-complete"),
        command: CommandRequest::CompleteConnectorAuth {
            command_id: CommandId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e91"),
            connector_id: connector_id.clone(),
            challenge_id: "chg-linear-01".to_owned(),
            credential_receipt_id: Some(CredentialReceiptId::new(
                "01960c1a-7b2e-7a11-8f30-2a2b3c4d5e92",
            )),
        },
    })?;
    assert!(complete_with_receipt.contains("\"credential_receipt_id\""));
    let complete_without_receipt = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-conn-complete-local"),
        command: CommandRequest::CompleteConnectorAuth {
            command_id: CommandId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e93"),
            connector_id: connector_id.clone(),
            challenge_id: "chg-linear-01".to_owned(),
            credential_receipt_id: None,
        },
    })?;
    assert!(
        !complete_without_receipt.contains("credential_receipt_id"),
        "CompleteConnectorAuth with credential_receipt_id=None must omit field from wire JSON"
    );
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-conn-complete"),
        result: CommandResponse::ConnectorAuthCompleted { connector },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-conn-disc"),
        command: CommandRequest::DisconnectConnector {
            connector_id: connector_id.clone(),
            expected_rev: SafeU64::from_u32(1),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-conn-disc"),
        result: CommandResponse::ConnectorDisconnected {
            connector_id: connector_id.clone(),
        },
    })?;

    // Bot backward compatibility (legacy JSON without Wave 3 default fields)
    let legacy_bot_json = r#"{
        "bot_id":"01960c1a-7b2e-7a11-8f30-2a2b3c4d5e42",
        "display_name":"Reviewer",
        "color_token":"accent",
        "soul":{"markdown":"Review code","soul_rev":1,"estimated_tokens":12,"updated_at_ms":1765800500000},
        "fallback_chain_id":"01960c1a-7b2e-7a11-8f30-2a2b3c4d5e43",
        "tool_permissions":{"kind":"read_only"},
        "created_at_ms":1765800500000,
        "updated_at_ms":1765800500000
    }"#;
    let decoded_bot: Bot = from_str(legacy_bot_json)?;
    assert_eq!(decoded_bot.default_workspace_id, None);
    assert!(decoded_bot.capability_overrides.is_empty());
    assert_eq!(decoded_bot.estimated_mcp_context_tokens, 0);
    assert!(!decoded_bot.look_around.enabled);
    assert_eq!(decoded_bot.look_around.cadence, LookAroundCadence::Manual);

    // Bot with full Wave 3 capability overrides & Look-Around config
    let look_around_cfg = LookAroundConfig {
        enabled: true,
        cadence: LookAroundCadence::Every2Hours,
        focus_prompt: "Check failing CI checks and stale PRs".to_owned(),
        quiet_hours_utc: Some("23:00-07:00".to_owned()),
        max_suggestions_per_run: 3,
        last_run_at_ms: Some(ts),
    };
    let extended_bot = Bot {
        bot_id: bot_id.clone(),
        display_name: "Reviewer".to_owned(),
        color_token: "accent".to_owned(),
        soul: Soul {
            markdown: "Review code".to_owned(),
            soul_rev: SafeU64::from_u32(1),
            estimated_tokens: 12,
            updated_at_ms: ts,
        },
        fallback_chain_id: chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        created_at_ms: ts,
        updated_at_ms: ts,
        default_workspace_id: Some(ws_scope_id.clone()),
        capability_overrides: vec![
            CapabilityOverride {
                target: CapabilityOverrideTarget::Skill {
                    skill_name: "review-diff".to_owned(),
                },
                mode: CapabilityOverrideMode::ForceEnable,
            },
            CapabilityOverride {
                target: CapabilityOverrideTarget::Connector { connector_id },
                mode: CapabilityOverrideMode::Inherit,
            },
            CapabilityOverride {
                target: CapabilityOverrideTarget::McpServer {
                    server_id: server_id.clone(),
                },
                mode: CapabilityOverrideMode::ForceDisable,
            },
            CapabilityOverride {
                target: CapabilityOverrideTarget::McpTool {
                    server_id,
                    tool_name: "create_issue".to_owned(),
                },
                mode: CapabilityOverrideMode::ForceDisable,
            },
        ],
        estimated_mcp_context_tokens: 1_450,
        look_around: look_around_cfg.clone(),
        avatar: None,
        persona: None,
    };
    let _ = roundtrip(&extended_bot)?;

    // Look-Around queries & commands
    let suggestion = LookAroundSuggestion {
        suggestion_id: suggestion_id.clone(),
        bot_id: bot_id.clone(),
        workspace_scope_id: Some(ws_scope_id.clone()),
        title: "CI check failing on w3/proto".to_owned(),
        evidence_summary: "clippy warning in frames.rs".to_owned(),
        status: LookAroundSuggestionStatus::Pending,
        created_at_ms: ts,
    };
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-la"),
        query: QueryRequest::ListLookAroundSuggestions {
            bot_id: Some(bot_id.clone()),
            include_resolved: false,
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-la"),
        result: QueryResponse::LookAroundSuggestionList {
            suggestions: vec![suggestion.clone()],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-la-cfg"),
        command: CommandRequest::UpdateLookAroundConfig {
            bot_id: bot_id.clone(),
            config: look_around_cfg.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-la-cfg"),
        result: CommandResponse::LookAroundConfigUpdated {
            bot_id: bot_id.clone(),
            config: look_around_cfg,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-la-trig"),
        command: CommandRequest::TriggerLookAround {
            bot_id: bot_id.clone(),
            workspace_scope_id: Some(ws_scope_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-la-trig"),
        result: CommandResponse::LookAroundTriggered {
            bot_id: bot_id.clone(),
            run_ref_id: "la-run-01".to_owned(),
            started_at_ms: ts,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-la-disp"),
        command: CommandRequest::DispatchLookAroundSuggestion {
            suggestion_id: suggestion_id.clone(),
            target_session_id: Some(session_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-la-disp"),
        result: CommandResponse::LookAroundSuggestionDispatched {
            suggestion_id,
            session_id: session_id.clone(),
            turn_id: Some(turn_id.clone()),
        },
    })?;

    // Unified Needs You inbox (all 4 detail kinds + ListNeedsYou + ResolveNeedsYou)
    let needs_you_entries = vec![
        NeedsYouEntry {
            item_id: entry_id.clone(),
            title: "Approve pre-push hook".to_owned(),
            summary: "pre-push hook changed sha256".to_owned(),
            severity: NeedsYouSeverity::High,
            workspace_scope_id: Some(ws_scope_id.clone()),
            bot_id: Some(bot_id.clone()),
            detail: NeedsYouDetail::HookApproval {
                summary: HookApprovalRequestSummary {
                    plan_id: HookPlanId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e4b"),
                    worktree_id: WorktreeId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e4c"),
                    action: ScmHookActionKind::Push {
                        remote: "origin".to_owned(),
                    },
                    combined_digest: digest,
                    hooks: Vec::new(),
                    hooks_enabled_by_user: true,
                    expires_at_ms: Some(ts),
                },
            },
            requires_host_approval_receipt: true,
            rev: SafeU64::from_u32(1),
            created_at_ms: ts,
        },
        NeedsYouEntry {
            item_id: NeedsYouEntryId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e4d"),
            title: "Confirm restart recovery".to_owned(),
            summary: "OutcomeUnknown external write".to_owned(),
            severity: NeedsYouSeverity::High,
            workspace_scope_id: Some(ws_scope_id.clone()),
            bot_id: None,
            detail: NeedsYouDetail::RecoveryCheckpoint {
                entry: RecoveryCheckpointSummary {
                    command_id: CommandId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e4e"),
                    action_id: ActionId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e4f"),
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    attempt_count: 1,
                    max_recovery_attempts: 3,
                    status: RecoveryCheckpointStatus::Review,
                    disposition: RecoveryDispositionKind::OutcomeUnknownReview {
                        reasons: vec![RecoveryHumanReviewReason::UnknownExternalWrite],
                    },
                    has_unknown_external_write: true,
                    has_pending_human_approval: false,
                    idempotent_safe: false,
                    summary: "Verify external side effect".to_owned(),
                },
            },
            requires_host_approval_receipt: true,
            rev: SafeU64::from_u32(1),
            created_at_ms: ts,
        },
        NeedsYouEntry {
            item_id: NeedsYouEntryId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e50"),
            title: "Look-Around suggestion".to_owned(),
            summary: "CI check failing".to_owned(),
            severity: NeedsYouSeverity::Info,
            workspace_scope_id: Some(ws_scope_id.clone()),
            bot_id: Some(bot_id.clone()),
            detail: NeedsYouDetail::LookAroundSuggestion { suggestion },
            requires_host_approval_receipt: false,
            rev: SafeU64::from_u32(1),
            created_at_ms: ts,
        },
        NeedsYouEntry {
            item_id: NeedsYouEntryId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e51"),
            title: "Choose migration strategy".to_owned(),
            summary: "Pick one option to proceed".to_owned(),
            severity: NeedsYouSeverity::Medium,
            workspace_scope_id: Some(ws_scope_id.clone()),
            bot_id: Some(bot_id),
            detail: NeedsYouDetail::BotQuestion {
                session_id,
                turn_id: Some(turn_id),
                bot_id: BotId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e42"),
                question: "How should we handle legacy records?".to_owned(),
                options: vec![
                    NeedsYouOption {
                        option_id: "opt-1".to_owned(),
                        label: "Lazy backfill".to_owned(),
                        description: "Migrate on first read".to_owned(),
                        recommended: true,
                    },
                    NeedsYouOption {
                        option_id: "opt-2".to_owned(),
                        label: "Eager batch".to_owned(),
                        description: "Run one-shot migration".to_owned(),
                        recommended: false,
                    },
                ],
                allow_multiple: false,
            },
            requires_host_approval_receipt: false,
            rev: SafeU64::from_u32(1),
            created_at_ms: ts,
        },
    ];
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-ny"),
        query: QueryRequest::ListNeedsYou {
            workspace_scope_id: Some(ws_scope_id),
            include_resolved: false,
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-ny"),
        result: QueryResponse::NeedsYouList {
            entries: needs_you_entries,
        },
    })?;
    for decision in [
        NeedsYouDecision::Approve,
        NeedsYouDecision::Deny,
        NeedsYouDecision::Dismiss,
        NeedsYouDecision::SelectOptions {
            option_ids: vec!["opt-1".to_owned()],
        },
        NeedsYouDecision::ConfirmRecovery {
            decision: RecoveryHumanDecision::ConfirmResume,
            new_command_id: Some(CommandId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e52")),
        },
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-ny-res"),
            command: CommandRequest::ResolveNeedsYou {
                item_id: entry_id.clone(),
                decision,
                note: Some("Reviewed and approved".to_owned()),
                host_approval_receipt_id: Some(approval_receipt_id.clone()),
            },
        })?;
    }
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-ny-res"),
        result: CommandResponse::NeedsYouResolved {
            receipt: NeedsYouResolutionReceipt {
                item_id: entry_id,
                host_approval_receipt_id: Some(approval_receipt_id),
                resolved_at_ms: ts,
            },
        },
    })?;
    Ok(())
}

#[test]
fn w3_group7_conversation_working_state_roundtrip() -> TestResult {
    let ts = SafeU64::new(1_765_800_600_000)?;
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e60");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e61");
    let plan_id = ProposedPlanId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e62");

    // ProposedPlanCard + TimelineEntryKind::ProposedPlan + ReviewProposedPlan
    let plan_card = ProposedPlanCard {
        plan_id: plan_id.clone(),
        session_id: session_id.clone(),
        turn_id: Some(turn_id.clone()),
        title: "Implement Wave 3 protocol contracts".to_owned(),
        steps: vec![
            ProposedPlanStep {
                step_id: "s1".to_owned(),
                summary: "Add 7 protocol groups to hex-protocol".to_owned(),
                completed: true,
                evidence_summary: None,
            },
            ProposedPlanStep {
                step_id: "s2".to_owned(),
                summary: "Regenerate zero-drift TypeScript bindings".to_owned(),
                completed: false,
                evidence_summary: None,
            },
        ],
        status: ProposedPlanStatus::Approved,
        revision_note: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        workspace_scope_id: None,
    };
    let _ = roundtrip(&plan_card)?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-review-plan"),
        command: CommandRequest::ReviewProposedPlan {
            session_id: session_id.clone(),
            plan_id,
            approved: true,
            revision_note: Some("Looks crisp".to_owned()),
            transition_to_mode: None,
            host_approval_receipt_id: None,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-review-plan"),
        result: CommandResponse::ProposedPlanReviewed { plan: plan_card },
    })?;

    // GetTurnDiff + RevertTurnCheckpoint (working tree only)
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-diff"),
        query: QueryRequest::GetTurnDiff {
            session_id: session_id.clone(),
            turn_id: Some(turn_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-diff"),
        result: QueryResponse::TurnDiff {
            diff: TurnDiffSnapshot {
                session_id: session_id.clone(),
                turn_id: Some(turn_id.clone()),
                checkpoint_available: true,
                total_added_lines: 12,
                total_removed_lines: 2,
                files: vec![DiffFileEntry {
                    relative_path: "crates/hex-protocol/src/frames.rs".to_owned(),
                    added_lines: 12,
                    removed_lines: 2,
                    binary: false,
                    hunks: vec![DiffHunk {
                        hunk_id: "h1".to_owned(),
                        header: "@@ -10,4 +10,14 @@".to_owned(),
                        lines: vec![
                            DiffLine {
                                kind: DiffLineKind::Context,
                                old_line: Some(10),
                                new_line: Some(10),
                                text: "pub enum QueryRequest {".to_owned(),
                            },
                            DiffLine {
                                kind: DiffLineKind::Added,
                                old_line: None,
                                new_line: Some(11),
                                text: "    GetKeepAwake,".to_owned(),
                            },
                            DiffLine {
                                kind: DiffLineKind::Removed,
                                old_line: Some(11),
                                new_line: None,
                                text: "    // old".to_owned(),
                            },
                        ],
                    }],
                    current_sha256: None,
                }],
                generated_at_ms: ts,
            },
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-revert"),
        command: CommandRequest::RevertTurnCheckpoint {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-revert"),
        result: CommandResponse::TurnCheckpointReverted {
            session_id: session_id.clone(),
            turn_id,
            reverted_files: vec!["crates/hex-protocol/src/frames.rs".to_owned()],
            reverted_at_ms: ts,
        },
    })?;

    // CompactSessionContext + ContextUsage + legacy CanonicalSessionSnapshot compat
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-compact"),
        command: CommandRequest::CompactSessionContext {
            session_id: session_id.clone(),
            focus_hint: None,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-compact"),
        result: CommandResponse::SessionContextCompacted {
            session_id,
            before: ContextUsage {
                used_tokens: SafeU64::from_u32(168_000),
                window_tokens: SafeU64::from_u32(200_000),
                breakdown: None,
                auto_compact_threshold_pct: None,
                working_budget_tokens: None,
                cache_hit_rate_bps: None,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                cache_regression_warning: false,
            },
            after: ContextUsage {
                used_tokens: SafeU64::from_u32(42_000),
                window_tokens: SafeU64::from_u32(200_000),
                breakdown: None,
                auto_compact_threshold_pct: None,
                working_budget_tokens: None,
                cache_hit_rate_bps: None,
                cache_read_tokens: None,
                cache_creation_tokens: None,
                cache_regression_warning: false,
            },
            compacted_at_ms: ts,
        },
    })?;
    let legacy_snap_json = r#"{
        "summary":{
            "session_id":"01960c1a-7b2e-7a11-8f30-2a2b3c4d5e60",
            "host_id":{"kind":"local_host"},
            "title":"Legacy",
            "target":{"kind":"direct_bot","bot_id":"01960c1a-7b2e-7a11-8f30-2a2b3c4d5e42"},
            "workspace":{"kind":"unbound"},
            "last_seq":0,
            "is_running":false,
            "active_cua_state":null,
            "created_at_ms":1765800600000,
            "updated_at_ms":1765800600000
        },
        "from_seq":0,
        "head_seq":0,
        "truncated":false,
        "entries":[],
        "active_turns":[],
        "active_cua":null
    }"#;
    let mut decoded_snap: CanonicalSessionSnapshot = from_str(legacy_snap_json)?;
    assert_eq!(decoded_snap.context_usage, None);
    assert!(decoded_snap.proposed_plans.is_empty());
    decoded_snap.context_usage = Some(ContextUsage {
        used_tokens: SafeU64::from_u32(42_000),
        window_tokens: SafeU64::from_u32(200_000),
        breakdown: None,
        auto_compact_threshold_pct: None,
        working_budget_tokens: None,
        cache_hit_rate_bps: None,
        cache_read_tokens: None,
        cache_creation_tokens: None,
        cache_regression_warning: false,
    });
    decoded_snap.proposed_plans.push(ProposedPlanCard {
        plan_id: ProposedPlanId::new("01960c1a-7b2e-7a11-8f30-2a2b3c4d5e63"),
        session_id: decoded_snap.summary.session_id.clone(),
        turn_id: None,
        title: "Follow-up".to_owned(),
        steps: Vec::new(),
        status: ProposedPlanStatus::Pending,
        revision_note: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        workspace_scope_id: None,
    });
    let _ = roundtrip(&decoded_snap)?;
    Ok(())
}

#[test]
fn d29_6_reply_reference_roundtrip_and_legacy_compat() -> TestResult {
    assert_eq!(MAX_REPLY_EXCERPT_CHARS, 240);

    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-3a2b3c4d5e01");
    let reply = ReplyReference {
        target_session_id: session_id.clone(),
        target_seq: SafeU64::from_u32(42),
        author_display: "Rust Reviewer".to_owned(),
        excerpt: "Please keep wire frames under 4,000 B.".to_owned(),
    };
    assert!(reply.excerpt.chars().count() <= MAX_REPLY_EXCERPT_CHARS);

    // 1. SendMessage without reply_to omits the field on the wire.
    let send_without_reply = ClientFrame::Command {
        request_id: RequestId::new("c-send-plain"),
        command: CommandRequest::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: "Plain message".to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations: Vec::new(),
        },
    };
    let plain_json = roundtrip(&send_without_reply)?;
    assert!(
        !plain_json.contains("reply_to"),
        "SendMessage with reply_to=None must omit `reply_to` from wire JSON"
    );

    // 2. SendMessage with strongly-typed ReplyReference roundtrips cleanly and never uses message_id.
    let send_with_reply = ClientFrame::Command {
        request_id: RequestId::new("c-send-reply"),
        command: CommandRequest::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: "Confirmed, keeping standard Turn well below 4,000 B.".to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
            reply_to: Some(reply.clone()),
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations: Vec::new(),
        },
    };
    let reply_json = roundtrip(&send_with_reply)?;
    assert!(reply_json.contains("\"reply_to\""));
    assert!(reply_json.contains("\"target_session_id\""));
    assert!(reply_json.contains("\"target_seq\":42"));
    assert!(
        !reply_json.contains("message_id"),
        "D29-6 ReplyReference must not serialize string-concatenated message_id"
    );

    // 2b. String-concatenated legacy ReplyReference (`message_id`) MUST be rejected at deserialization.
    let rejected_string_reply_json = r#"{
        "message_id":"01960c1a-7b2e-7a11-8f30-3a2b3c4d5e01:42",
        "author_display":"Rust Reviewer",
        "excerpt":"Legacy string id"
    }"#;
    assert!(
        from_str::<ReplyReference>(rejected_string_reply_json).is_err(),
        "ReplyReference must reject string-concatenated message_id payloads"
    );

    // 3. Legacy SendMessage JSON omitting `reply_to` deserializes cleanly.
    let legacy_send_json = r#"{
        "type":"command",
        "request_id":"c-legacy-send",
        "command":{
            "op":"send_message",
            "session_id":"01960c1a-7b2e-7a11-8f30-3a2b3c4d5e01",
            "text":"Legacy client payload",
            "attachments":[],
            "mentions":[],
            "override_backend_id":null,
            "override_model_id":null
        }
    }"#;
    let decoded_send: ClientFrame = from_str(legacy_send_json)?;
    assert_eq!(
        decoded_send,
        ClientFrame::Command {
            request_id: RequestId::new("c-legacy-send"),
            command: CommandRequest::SendMessage {
                retire_queued_item_id: None,
                session_id: session_id.clone(),
                text: "Legacy client payload".to_owned(),
                attachments: Vec::new(),
                mentions: Vec::new(),
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: Vec::new(),
                reply_target: None,
                diff_annotations: Vec::new(),
            },
        }
    );

    // 4. TimelineEntryKind::UserMessage omits reply_to when None, roundtrips when Some,
    //    and deserializes legacy JSON without `reply_to`.
    let user_entry_none = TimelineEntry {
        seq: SafeU64::from_u32(1),
        session_id: session_id.clone(),
        timestamp_ms: SafeU64::new(1_765_800_700_000)?,
        kind: TimelineEntryKind::UserMessage {
            steered_turn_id: None,
            text: "No quote".to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            reply_to: None,
        },
    };
    let user_none_json = roundtrip(&user_entry_none)?;
    assert!(!user_none_json.contains("reply_to"));
    assert!(!user_none_json.contains("steered_turn_id"));

    let user_entry_reply = TimelineEntry {
        seq: SafeU64::from_u32(2),
        session_id: session_id.clone(),
        timestamp_ms: SafeU64::new(1_765_800_701_000)?,
        kind: TimelineEntryKind::UserMessage {
            steered_turn_id: None,
            text: "Quoted reply".to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            reply_to: Some(reply),
        },
    };
    let user_reply_json = roundtrip(&user_entry_reply)?;
    assert!(user_reply_json.contains("\"reply_to\""));
    assert!(user_reply_json.contains("\"target_session_id\""));
    assert!(user_reply_json.contains("\"target_seq\":42"));

    let legacy_user_entry_json = r#"{
        "seq":3,
        "session_id":"01960c1a-7b2e-7a11-8f30-3a2b3c4d5e01",
        "timestamp_ms":1765800702000,
        "kind":{
            "kind":"user_message",
            "text":"Legacy timeline entry",
            "attachments":[],
            "mentions":[]
        }
    }"#;
    let decoded_entry: TimelineEntry = from_str(legacy_user_entry_json)?;
    assert_eq!(
        decoded_entry,
        TimelineEntry {
            seq: SafeU64::from_u32(3),
            session_id,
            timestamp_ms: SafeU64::new(1_765_800_702_000)?,
            kind: TimelineEntryKind::UserMessage {
                steered_turn_id: None,
                text: "Legacy timeline entry".to_owned(),
                attachments: Vec::new(),
                mentions: Vec::new(),
                reply_to: None,
            },
        }
    );

    Ok(())
}

#[test]
fn w3_upsert_bot_optional_fields_roundtrip_and_legacy_compat() -> TestResult {
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-3a2b3c4d5e10");
    let chain_id = FallbackChainId::new("01960c1a-7b2e-7a11-8f30-3a2b3c4d5e11");
    let scope_id =
        WorkspaceScopeId::new("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    let connector_id = ConnectorId::new("01960c1a-7b2e-7a11-8f30-3a2b3c4d5e12");
    let ts = SafeU64::new(1_765_800_800_000)?;

    // 1. Populated Wave 3 optional fields roundtrip cleanly.
    let populated = ClientFrame::Command {
        request_id: RequestId::new("c-upsert-bot-full"),
        command: CommandRequest::UpsertBot {
            bot_id: Some(bot_id.clone()),
            display_name: "Architect".to_owned(),
            color_token: "accent".to_owned(),
            soul_markdown: "Keep protocol contracts tight.".to_owned(),
            fallback_chain_id: chain_id.clone(),
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            default_workspace_id: Some(scope_id.clone()),
            capability_overrides: Some(vec![CapabilityOverride {
                target: CapabilityOverrideTarget::Connector { connector_id },
                mode: CapabilityOverrideMode::ForceEnable,
            }]),
            look_around: Some(LookAroundConfig {
                enabled: true,
                cadence: LookAroundCadence::Every2Hours,
                focus_prompt: "Watch open PRs and failing checks.".to_owned(),
                quiet_hours_utc: Some("23:00-07:00".to_owned()),
                max_suggestions_per_run: 3,
                last_run_at_ms: Some(ts),
            }),
        },
    };
    let populated_json = roundtrip(&populated)?;
    assert!(populated_json.contains("\"default_workspace_id\""));
    assert!(populated_json.contains("\"capability_overrides\""));
    assert!(populated_json.contains("\"look_around\""));

    // 2. None values omit `capability_overrides` and `look_around` on the wire.
    let minimal = ClientFrame::Command {
        request_id: RequestId::new("c-upsert-bot-min"),
        command: CommandRequest::UpsertBot {
            bot_id: None,
            display_name: "Minimal".to_owned(),
            color_token: "neutral".to_owned(),
            soul_markdown: "Be concise.".to_owned(),
            fallback_chain_id: chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    };
    let minimal_json = roundtrip(&minimal)?;
    assert!(!minimal_json.contains("capability_overrides"));
    assert!(!minimal_json.contains("look_around"));

    // 3. Legacy UpsertBot JSON omitting all 3 new fields deserializes cleanly.
    let legacy_upsert_json = r#"{
        "type":"command",
        "request_id":"c-upsert-legacy",
        "command":{
            "op":"upsert_bot",
            "bot_id":"01960c1a-7b2e-7a11-8f30-3a2b3c4d5e10",
            "display_name":"Legacy Bot",
            "color_token":"accent",
            "soul_markdown":"Old payload",
            "fallback_chain_id":"01960c1a-7b2e-7a11-8f30-3a2b3c4d5e11",
            "tool_permissions":{"kind":"read_only"}
        }
    }"#;
    let decoded: ClientFrame = from_str(legacy_upsert_json)?;
    assert_eq!(
        decoded,
        ClientFrame::Command {
            request_id: RequestId::new("c-upsert-legacy"),
            command: CommandRequest::UpsertBot {
                bot_id: Some(bot_id),
                display_name: "Legacy Bot".to_owned(),
                color_token: "accent".to_owned(),
                soul_markdown: "Old payload".to_owned(),
                fallback_chain_id: chain_id,
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        }
    );

    Ok(())
}

#[test]
fn d29_8_workspace_ide_file_rpc_roundtrip() -> TestResult {
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-3a2b3c4d5e20");
    let scope_id =
        WorkspaceScopeId::new("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let sha_before =
        Sha256Hex::new("1111111111111111111111111111111111111111111111111111111111111111");
    let sha_after =
        Sha256Hex::new("2222222222222222222222222222222222222222222222222222222222222222");

    // 1. ListWorkspaceFiles query & response
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-ws-files"),
        query: QueryRequest::ListWorkspaceFiles {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_dir: Some("crates/hex-protocol/src".to_owned()),
            max_entries: Some(200),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-ws-files"),
        result: QueryResponse::WorkspaceFiles {
            scope_id: scope_id.clone(),
            entries: vec![
                WorkspaceFileEntry {
                    rel_path: "crates/hex-protocol/src".to_owned(),
                    name: "src".to_owned(),
                    is_dir: true,
                    size_bytes: None,
                    git_status: None,
                },
                WorkspaceFileEntry {
                    rel_path: "crates/hex-protocol/src/session.rs".to_owned(),
                    name: "session.rs".to_owned(),
                    is_dir: false,
                    size_bytes: Some(SafeU64::from_u32(13_820)),
                    git_status: Some("M".to_owned()),
                },
            ],
        },
    })?;

    // 2. ReadWorkspaceFile query & response
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-ws-read"),
        query: QueryRequest::ReadWorkspaceFile {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: "crates/hex-protocol/src/session.rs".to_owned(),
            max_bytes: Some(49_152),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-ws-read"),
        result: QueryResponse::WorkspaceFileContent {
            file: WorkspaceFileContent {
                rel_path: "crates/hex-protocol/src/session.rs".to_owned(),
                content_utf8: "pub const MAX_REPLY_EXCERPT_CHARS: usize = 240;\n".to_owned(),
                sha256: sha_before.clone(),
                size_bytes: SafeU64::from_u32(48),
                truncated: false,
            },
        },
    })?;

    // 3. WriteWorkspaceFile command & response (CAS + unconditional, hard-isolated from TurnCheckpoint)
    let write_cas_json = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-ws-write"),
        command: CommandRequest::WriteWorkspaceFile {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: "README.md".to_owned(),
            content_utf8: "# Hexagon\n".to_owned(),
            expected_sha256: Some(sha_before),
        },
    })?;
    assert!(!write_cas_json.contains("turn_id"));
    assert!(!write_cas_json.contains("checkpoint"));
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-ws-write-new"),
        command: CommandRequest::WriteWorkspaceFile {
            session_id,
            scope_id,
            rel_path: "NOTES.md".to_owned(),
            content_utf8: "hello\n".to_owned(),
            expected_sha256: None,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-ws-write"),
        result: CommandResponse::WorkspaceFileWritten {
            result: WorkspaceFileWriteResult {
                rel_path: "README.md".to_owned(),
                sha256: sha_after,
                bytes_written: SafeU64::from_u32(10),
            },
        },
    })?;

    // 4. Missing mandatory `session_id` MUST be rejected during deserialization for all 3 RPCs.
    let missing_list_session = r#"{
        "type":"query",
        "request_id":"q-ws-missing-session",
        "query":{
            "op":"list_workspace_files",
            "scope_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "rel_dir":null,
            "max_entries":50
        }
    }"#;
    assert!(
        from_str::<ClientFrame>(missing_list_session).is_err(),
        "ListWorkspaceFiles without mandatory session_id must fail deserialization"
    );

    let missing_read_session = r#"{
        "type":"query",
        "request_id":"q-ws-read-missing-session",
        "query":{
            "op":"read_workspace_file",
            "scope_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "rel_path":"README.md",
            "max_bytes":49152
        }
    }"#;
    assert!(
        from_str::<ClientFrame>(missing_read_session).is_err(),
        "ReadWorkspaceFile without mandatory session_id must fail deserialization"
    );

    let missing_write_session = r#"{
        "type":"command",
        "request_id":"c-ws-write-missing-session",
        "command":{
            "op":"write_workspace_file",
            "scope_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "rel_path":"README.md",
            "content_utf8":"blocked",
            "expected_sha256":null
        }
    }"#;
    assert!(
        from_str::<ClientFrame>(missing_write_session).is_err(),
        "WriteWorkspaceFile without mandatory session_id must fail deserialization"
    );

    let ts = export_typescript()?;
    assert!(ts.contains("export type ReplyReference ="));
    assert!(ts.contains("target_session_id: SessionId"));
    assert!(ts.contains("target_seq: SafeU64"));
    assert!(ts.contains("export type WorkspaceFileEntry ="));
    assert!(ts.contains("export type WorkspaceFileContent ="));
    assert!(ts.contains("export type WorkspaceFileWriteResult ="));
    assert!(ts.contains("list_workspace_files"));
    assert!(ts.contains("read_workspace_file"));
    assert!(ts.contains("write_workspace_file"));
    assert!(ts.contains("complete_connector_auth"));
    assert!(ts.contains("connector_auth_completed"));
    assert!(ts.contains("target_service_id?: ServiceId | null"));

    Ok(())
}

#[test]
fn w32a_legacy_json_backward_compatibility() -> TestResult {
    // 1. Legacy SessionSummary omitting all Wave 3.2A fields
    let legacy_summary_json = r#"{
        "session_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e01",
        "host_id":{"kind":"local_host"},
        "title":"Legacy Session",
        "target":{"kind":"direct_bot","bot_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e02"},
        "workspace":{"kind":"unbound"},
        "last_seq":5,
        "is_running":false,
        "active_cua_state":null,
        "created_at_ms":1765800000000,
        "updated_at_ms":1765800001000
    }"#;
    let summary: SessionSummary = from_str(legacy_summary_json)?;
    assert!(!summary.pinned);
    assert!(!summary.archived);
    assert!(!summary.is_instant);
    assert!(!summary.has_needs_you);
    assert_eq!(
        summary.permission_mode,
        SessionPermissionMode::ControlledApproval
    );
    assert_eq!(summary.parent_session_id, None);
    assert_eq!(summary.forked_from_seq, None);
    assert_eq!(summary.avatar_hash, None);

    // 1b. Legacy CreateSession omitting `is_instant` and ListSessions omitting `include_archived`
    let legacy_create_session_json = r#"{
        "op":"create_session",
        "target":{"kind":"direct_bot","bot_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e02"},
        "workspace":{"kind":"unbound"},
        "title":null
    }"#;
    let create_cmd: CommandRequest = from_str(legacy_create_session_json)?;
    match create_cmd {
        CommandRequest::CreateSession { is_instant, .. } => assert!(!is_instant),
        other => return Err(format!("unexpected command variant: {other:?}").into()),
    }

    let legacy_list_sessions_json = r#"{
        "op":"list_sessions",
        "search":null,
        "limit":20
    }"#;
    let list_q: QueryRequest = from_str(legacy_list_sessions_json)?;
    match list_q {
        QueryRequest::ListSessions {
            include_archived, ..
        } => assert!(!include_archived),
        other => return Err(format!("unexpected query variant: {other:?}").into()),
    }

    // 2. Legacy ToolReceiptSummary omitting `payload`
    let legacy_receipt_json = r#"{
        "call_id":"call-legacy",
        "tool_name":"read_file",
        "tier":"read_chip",
        "status":"committed",
        "summary":"Read README.md",
        "digest":null,
        "affected_target":"README.md"
    }"#;
    let receipt: ToolReceiptSummary = from_str(legacy_receipt_json)?;
    assert_eq!(receipt.payload, None);

    // 3. Legacy ContextUsage omitting `breakdown`, `auto_compact_threshold_pct`, `working_budget_tokens`, and W32B2 cache fields
    let legacy_ctx_json = r#"{"used_tokens":12000,"window_tokens":128000}"#;
    let ctx: ContextUsage = from_str(legacy_ctx_json)?;
    assert_eq!(ctx.breakdown, None);
    assert_eq!(ctx.auto_compact_threshold_pct, None);
    assert_eq!(ctx.working_budget_tokens, None);
    assert_eq!(ctx.cache_hit_rate_bps, None);
    assert_eq!(ctx.cache_read_tokens, None);
    assert_eq!(ctx.cache_creation_tokens, None);
    assert!(!ctx.cache_regression_warning);

    // 4. Legacy Bot omitting `avatar`
    let legacy_bot_json = r##"{
        "bot_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e02",
        "display_name":"Legacy Bot",
        "color_token":"accent",
        "soul":{"markdown":"# Bot","soul_rev":1,"estimated_tokens":4,"updated_at_ms":1765800000000},
        "fallback_chain_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e03",
        "tool_permissions":{"kind":"read_only"},
        "created_at_ms":1765800000000,
        "updated_at_ms":1765800000000
    }"##;
    let bot: Bot = from_str(legacy_bot_json)?;
    assert_eq!(bot.avatar, None);

    // 5. Legacy Group omitting `avatar`
    let legacy_group_json = r#"{
        "group_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e04",
        "display_name":"Legacy Group",
        "color_token":"blue",
        "member_bot_ids":["01960c1a-7b2e-7a11-8f30-4a2b3c4d5e02"],
        "policy":{"routing_mode":{"kind":"smart_route","max_active_bots":2},"max_bot_hops":3},
        "created_at_ms":1765800000000,
        "updated_at_ms":1765800000000
    }"#;
    let group: Group = from_str(legacy_group_json)?;
    assert_eq!(group.avatar, None);

    // 6. Legacy SendMessage omitting `reply_to`, `attachment_tokens`, `reply_target`
    let legacy_send_json = r#"{
        "op":"send_message",
        "session_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e01",
        "text":"hello",
        "attachments":[],
        "mentions":[],
        "override_backend_id":null,
        "override_model_id":null
    }"#;
    let send_cmd: CommandRequest = from_str(legacy_send_json)?;
    match send_cmd {
        CommandRequest::SendMessage {
            reply_to,
            attachment_tokens,
            reply_target,
            ..
        } => {
            assert_eq!(reply_to, None);
            assert!(attachment_tokens.is_empty());
            assert_eq!(reply_target, None);
        }
        other => return Err(format!("unexpected command variant: {other:?}").into()),
    }

    // 7. Legacy CompactSessionContext omitting `focus_hint`
    let legacy_compact_json = r#"{
        "op":"compact_session_context",
        "session_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e01"
    }"#;
    let compact_cmd: CommandRequest = from_str(legacy_compact_json)?;
    assert_eq!(
        compact_cmd,
        CommandRequest::CompactSessionContext {
            session_id: SessionId::new("01960c1a-7b2e-7a11-8f30-4a2b3c4d5e01"),
            focus_hint: None,
        }
    );

    // 8. Legacy TimelineEntryKind::AssistantMessage & StreamDeltaEvent::TurnStarted omitting `routing_rationale`
    let legacy_assistant_json = r#"{
        "kind":"assistant_message",
        "bot_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e02",
        "turn_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e05",
        "attempt_epoch":1,
        "backend_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e06",
        "model_id":"claude-sonnet-4-6",
        "text":"Legacy reply",
        "reasoning_summary":null,
        "tool_receipts":[]
    }"#;
    let entry_kind: TimelineEntryKind = from_str(legacy_assistant_json)?;
    assert!(!roundtrip(&entry_kind)?.contains("full_text_"));
    match entry_kind {
        TimelineEntryKind::AssistantMessage {
            routing_rationale,
            full_text_bytes,
            full_text_sha256,
            ..
        } => assert_eq!(
            (routing_rationale, full_text_bytes, full_text_sha256),
            (None, None, None)
        ),
        other => return Err(format!("unexpected timeline kind: {other:?}").into()),
    }

    let legacy_turn_started_json = r#"{
        "kind":"turn_started",
        "session_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e01",
        "turn_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e05",
        "bot_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e02",
        "attempt_epoch":1,
        "backend_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e06",
        "model_id":"claude-sonnet-4-6",
        "seq":2,
        "timestamp_ms":1765800001000
    }"#;
    let delta: StreamDeltaEvent = from_str(legacy_turn_started_json)?;
    match delta {
        StreamDeltaEvent::TurnStarted {
            routing_rationale, ..
        } => assert_eq!(routing_rationale, None),
        other => return Err(format!("unexpected delta: {other:?}").into()),
    }

    // 9. Legacy ServiceView & partial ModelDescriptor
    let legacy_service_json = r#"{
        "id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e07",
        "rev":1,
        "preset_id":"openai",
        "brand_key":"openai",
        "name":"OpenAI",
        "protocol":"open_ai_responses",
        "endpoint_display":"https://api.openai.com/v1",
        "enabled":true,
        "key_state":{"kind":"local_no_key"},
        "test_state":{"kind":"untested"},
        "model_count":4,
        "is_background_utility":false
    }"#;
    let service: ServiceView = from_str(legacy_service_json)?;
    assert!(!service.is_image_generation);

    let legacy_model_json = r#"{"id":"gpt-5.4"}"#;
    let model: ModelDescriptor = from_str(legacy_model_json)?;
    assert_eq!(model.id, "gpt-5.4");
    assert_eq!(model.context_window, None);
    assert!(!model.supports_tools);
    assert!(!model.supports_vision);
    assert_eq!(model.effort_spec, EffortSpec::Unknown);

    let legacy_probe_json = r#"{
        "service_or_draft_id":"01960c1a-7b2e-7a11-8f30-4a2b3c4d5e07",
        "reachable":true,
        "auth_ok":true,
        "model_listed":true,
        "http_status":200,
        "elapsed_ms":120,
        "reason":null
    }"#;
    let probe: ServiceProbeResult = from_str(legacy_probe_json)?;
    assert_eq!(probe.verified_until_ms, None);

    Ok(())
}

#[test]
fn w32a_all_8_groups_roundtrip_and_contracts() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MAX_MEDIA_CHUNK_BYTES, 32_768);
    assert_eq!(MAX_BROWSER_FRAME_CHUNK_BYTES, MAX_MEDIA_CHUNK_BYTES);
    assert_eq!(MAX_AVATAR_TOTAL_BYTES, 2 * 1024 * 1024);

    let ts = SafeU64::new(1_765_900_000_000)?;
    let cmd_id = CommandId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e99");
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e01");
    let parent_session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e00");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e02");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e03");
    let group_id = GroupId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e04");
    let backend_id = BackendId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e05");
    let service_id = ServiceId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e06");
    let scope_id = WorkspaceScopeId::new("git-".to_owned() + &"a".repeat(64));
    let preview_hash = Sha256Hex::new("b".repeat(64));
    let avatar_hash = Sha256Hex::new("c".repeat(64));
    let approval_id = ToolApprovalId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e07");
    let receipt_id = ApprovalReceiptId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e08");
    let attach_token = AttachmentToken::new("att_tok_01960c1a7b2e7a118f30");
    let server_id = McpServerId::new("mcp-docs-01");

    // Group 1: D38 StagedAsset + AttachmentPurpose + AttachmentToken + ReadAttachmentPreview
    let _ = roundtrip(&AttachmentPurpose::ComposerAttachment)?;
    let _ = roundtrip(&AttachmentPurpose::AvatarUpload)?;
    let staged_img = MessageAttachment::StagedAsset {
        attachment_id: "asset-img-1".to_owned(),
        asset_kind: AttachmentKind::Image,
        display_name: "mockup.png".to_owned(),
        mime_type: "image/png".to_owned(),
        byte_len: SafeU64::from_u32(184_320),
        width: Some(1440),
        height: Some(900),
        preview_hash: Some(preview_hash.clone()),
        folder_file_count: None,
        folder_truncated: false,
    };
    let staged_img_json = roundtrip(&staged_img)?;
    assert!(
        staged_img_json.len() < 1024,
        "StagedAsset wire reference must remain < 1 KiB (got {} B)",
        staged_img_json.len()
    );
    let staged_doc = MessageAttachment::StagedAsset {
        attachment_id: "asset-doc-1".to_owned(),
        asset_kind: AttachmentKind::Document,
        display_name: "spec.pdf".to_owned(),
        mime_type: "application/pdf".to_owned(),
        byte_len: SafeU64::from_u32(512_000),
        width: None,
        height: None,
        preview_hash: None,
        folder_file_count: None,
        folder_truncated: false,
    };
    let _ = roundtrip(&staged_doc)?;
    let staged_folder = MessageAttachment::StagedAsset {
        attachment_id: "asset-dir-1".to_owned(),
        asset_kind: AttachmentKind::Folder,
        display_name: "design-kit".to_owned(),
        mime_type: "inode/directory".to_owned(),
        byte_len: SafeU64::from_u32(2_048_000),
        width: None,
        height: None,
        preview_hash: None,
        folder_file_count: Some(42),
        folder_truncated: true,
    };
    let _ = roundtrip(&staged_folder)?;
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-att-preview"),
        query: QueryRequest::ReadAttachmentPreview {
            preview_hash: preview_hash.clone(),
            offset: SafeU64::ZERO,
            max_bytes: SafeU64::new(MAX_MEDIA_CHUNK_BYTES)?,
        },
    })?;

    // Group 1b: StagedAsset is authoritatively projected into TimelineEntryKind::UserMessage
    let _ = roundtrip(&TimelineEntryKind::UserMessage {
        steered_turn_id: None,
        text: "Review the attached mockup, spec, and folder".to_owned(),
        attachments: vec![staged_img, staged_doc, staged_folder],
        mentions: vec![bot_id.clone()],
        reply_to: None,
    })?;

    // Group 2: D35-4 ReplyTarget + routing_rationale
    // Security & D40 contract: inbound SendMessage passes attachment_tokens only (no StagedAsset).
    for target in [
        ReplyTarget::Smart,
        ReplyTarget::All,
        ReplyTarget::SingleBot {
            bot_id: bot_id.clone(),
        },
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-send-w32a"),
            command: CommandRequest::SendMessage {
                retire_queued_item_id: None,
                session_id: session_id.clone(),
                text: "Review the attached mockup".to_owned(),
                attachments: Vec::new(),
                mentions: vec![bot_id.clone()],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![attach_token.clone()],
                reply_target: Some(target),
                diff_annotations: Vec::new(),
            },
        })?;
    }
    let _ = roundtrip(&TimelineEntryKind::AssistantMessage {
        interrupted: false,
        full_text_bytes: None,
        full_text_sha256: None,
        bot_id: bot_id.clone(),
        turn_id: turn_id.clone(),
        attempt_epoch: SafeU64::from_u32(1),
        backend_id: backend_id.clone(),
        model_id: "claude-sonnet-4-6".to_owned(),
        text: "Routed to design reviewer.".to_owned(),
        reasoning_summary: None,
        tool_receipts: Vec::new(),
        routing_rationale: Some("Selected UI reviewer for visual mockup".to_owned()),
    })?;

    // Group 3: D35-5 SessionPermissionMode, D39-4 SessionSummary meta, D32 HandoffSession
    assert_eq!(
        SessionPermissionMode::default(),
        SessionPermissionMode::ControlledApproval
    );
    for mode in [
        SessionPermissionMode::ReadOnlyPlan,
        SessionPermissionMode::ControlledApproval,
        SessionPermissionMode::WorkspaceAuto,
        SessionPermissionMode::FullAutonomy,
    ] {
        let needs_receipt = matches!(
            mode,
            SessionPermissionMode::WorkspaceAuto | SessionPermissionMode::FullAutonomy
        );
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-perm"),
            command: CommandRequest::SetSessionPermissionMode {
                session_id: session_id.clone(),
                mode,
                host_approval_receipt_id: needs_receipt.then(|| receipt_id.clone()),
            },
        })?;
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-perm"),
            result: CommandResponse::SessionPermissionModeUpdated {
                session_id: session_id.clone(),
                mode,
            },
        })?;
    }
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-create-instant"),
        command: CommandRequest::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("Quick Chat".to_owned()),
            is_instant: true,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-list-archived"),
        query: QueryRequest::ListSessions {
            search: None,
            limit: Some(50),
            include_archived: true,
        },
    })?;
    let rich_summary = SessionSummary {
        session_id: session_id.clone(),
        host_id: ExecutionHostId::local(),
        title: "Pinned Audit".to_owned(),
        target: SessionTarget::GroupChat {
            group_id: group_id.clone(),
        },
        workspace: WorkspaceScope::Unbound,
        last_seq: SafeU64::from_u32(12),
        is_running: false,
        active_cua_state: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        pinned: true,
        archived: false,
        is_instant: false,
        has_needs_you: true,
        permission_mode: SessionPermissionMode::WorkspaceAuto,
        parent_session_id: Some(parent_session_id),
        forked_from_seq: None,
        avatar_hash: Some(avatar_hash.clone()),
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-meta"),
        command: CommandRequest::UpdateSessionMeta {
            session_id: session_id.clone(),
            title: Some("Pinned Audit".to_owned()),
            pinned: Some(true),
            archived: Some(false),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-meta"),
        result: CommandResponse::SessionMetaUpdated {
            summary: rich_summary.clone(),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-handoff"),
        command: CommandRequest::HandoffSession {
            command_id: cmd_id.clone(),
            session_id: session_id.clone(),
            focus_hint: Some("Carry over failing test diagnosis only".to_owned()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-handoff"),
        result: CommandResponse::SessionHandedOff {
            summary: rich_summary,
            capsule: Box::new(HandoffCapsule {
                from_backend_id: backend_id.clone(),
                from_model_id: "claude-sonnet-4-6".to_owned(),
                to_backend_id: backend_id,
                to_model_id: "claude-sonnet-4-6".to_owned(),
                to_effort: Some("high".to_owned()),
                goal_summary: "Continue focused test fix".to_owned(),
                modified_files: vec!["crates/hex-protocol/src/session.rs".to_owned()],
                verified_checks: vec!["cargo check".to_owned()],
                open_constraints: vec!["PROTOCOL_VERSION = 1".to_owned()],
                synced_through_seq: SafeU64::from_u32(12),
                created_at_ms: ts,
            }),
        },
    })?;

    // Group 4: D36-3 Rich ToolReceiptPayload + ResolveToolApproval + NeedsYouDetail::ToolApproval
    let payloads = [
        ToolReceiptPayload::Explore {
            op: "grep".to_owned(),
            path: Some("crates/hex-protocol/src".to_owned()),
            pattern: Some("SafeU64".to_owned()),
            match_count: Some(14),
            excerpt: Some("pub struct SafeU64".to_owned()),
        },
        ToolReceiptPayload::FileEdit {
            path: "crates/hex-protocol/src/session.rs".to_owned(),
            added: 24,
            removed: 2,
            diff_excerpt: Some("+pub enum ReplyTarget".to_owned()),
        },
        ToolReceiptPayload::Bash {
            command: "cargo test -p hex-protocol".to_owned(),
            cwd: Some("crates/hex-protocol".to_owned()),
            exit_code: Some(0),
            duration_ms: Some(SafeU64::from_u32(1_420)),
            stdout_tail: Some("28 passed".to_owned()),
            stderr_tail: None,
        },
        ToolReceiptPayload::Mcp {
            server: "github".to_owned(),
            tool: "list_pull_requests".to_owned(),
            input_summary: Some("state=open".to_owned()),
            output_summary: Some("3 PRs".to_owned()),
        },
        ToolReceiptPayload::Approval {
            approval_id: approval_id.clone(),
            tool_name: "bash".to_owned(),
            target: "git push origin main".to_owned(),
            tier: AutonomyTier::L2,
            requires_host_approval_receipt: true,
            resolution: Some(ToolApprovalResolution::ApprovedOnce),
            guardian_verdict: None,
            guardian_source: None,
            guardian_risk_note: None,
        },
    ];
    for (idx, payload) in payloads.into_iter().enumerate() {
        let _ = roundtrip(&ToolReceiptSummary {
            call_id: format!("call-rich-{idx}"),
            tool_name: "tool".to_owned(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status: ToolExecutionStatus::Committed,
            summary: "Structured receipt".to_owned(),
            digest: None,
            affected_target: None,
            payload: Some(payload),
        })?;
    }
    for resolution in [
        ToolApprovalResolution::ApprovedOnce,
        ToolApprovalResolution::ApprovedSession,
        ToolApprovalResolution::Rejected,
    ] {
        let _ = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("c-resolve-tool"),
            command: CommandRequest::ResolveToolApproval {
                session_id: session_id.clone(),
                approval_id: approval_id.clone(),
                resolution,
                note: Some("Verified command target".to_owned()),
                host_approval_receipt_id: Some(receipt_id.clone()),
            },
        })?;
        let _ = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("c-resolve-tool"),
            result: CommandResponse::ToolApprovalResolved {
                session_id: session_id.clone(),
                approval_id: approval_id.clone(),
                resolution,
                resolved_at_ms: ts,
            },
        })?;
    }
    let _ = roundtrip(&NeedsYouDetail::ToolApproval {
        session_id: session_id.clone(),
        turn_id: Some(turn_id),
        approval_id,
        tool_name: "bash".to_owned(),
        target: "rm -rf target".to_owned(),
        tier: AutonomyTier::L2,
        requires_host_approval_receipt: true,
    })?;

    // Group 5: D32 ContextBreakdown + SetContextPolicy + CompactSessionContext.focus_hint
    let rich_ctx = ContextUsage {
        used_tokens: SafeU64::from_u32(84_000),
        window_tokens: SafeU64::from_u32(200_000),
        breakdown: Some(ContextBreakdown {
            system_rules: SafeU64::from_u32(6_000),
            mcp_schemas: SafeU64::from_u32(12_000),
            memory: SafeU64::from_u32(8_000),
            conversation: SafeU64::from_u32(50_000),
            output_reserve: SafeU64::from_u32(8_000),
        }),
        auto_compact_threshold_pct: Some(75),
        working_budget_tokens: Some(SafeU64::from_u32(150_000)),
        cache_hit_rate_bps: None,
        cache_read_tokens: None,
        cache_creation_tokens: None,
        cache_regression_warning: false,
    };
    let _ = roundtrip(&rich_ctx)?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-compact-hint"),
        command: CommandRequest::CompactSessionContext {
            session_id: session_id.clone(),
            focus_hint: Some("Preserve API contract decisions".to_owned()),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-ctx-policy"),
        command: CommandRequest::SetContextPolicy {
            session_id: session_id.clone(),
            auto_compact_threshold_pct: Some(80),
            working_budget_tokens: Some(SafeU64::from_u32(160_000)),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-ctx-policy"),
        result: CommandResponse::ContextPolicyUpdated {
            session_id,
            auto_compact_threshold_pct: Some(80),
            working_budget_tokens: Some(SafeU64::from_u32(160_000)),
        },
    })?;

    // Group 6: D31+D39 Avatars + AI Image Gen Route
    let avatar_spec = AvatarSpec {
        hash: avatar_hash.clone(),
        mime_type: "image/webp".to_owned(),
        updated_at_ms: ts,
    };
    let image_route = ModelRoute {
        service_id: service_id.clone(),
        model_id: "gpt-image-1".to_owned(),
    };
    let bot_target = AvatarTarget::Bot {
        bot_id: bot_id.clone(),
    };
    let group_target = AvatarTarget::Group {
        group_id: group_id.clone(),
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-upload-avatar"),
        command: CommandRequest::UploadAvatar {
            target: bot_target.clone(),
            attachment_token: attach_token,
            crop: Some(AvatarCrop {
                x: 0.1,
                y: 0.1,
                size: 0.8,
            }),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-upload-avatar"),
        result: CommandResponse::AvatarUpdated {
            target: bot_target.clone(),
            avatar: avatar_spec.clone(),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-del-avatar"),
        command: CommandRequest::DeleteAvatar {
            target: group_target.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-del-avatar"),
        result: CommandResponse::AvatarDeleted {
            target: group_target,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-read-avatar"),
        query: QueryRequest::ReadAvatar {
            avatar_hash: avatar_hash.clone(),
            offset: SafeU64::ZERO,
            max_bytes: SafeU64::new(MAX_MEDIA_CHUNK_BYTES)?,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-img-route"),
        command: CommandRequest::SetImageGenerationRoute {
            command_id: cmd_id.clone(),
            route: Some(image_route.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-img-route"),
        result: CommandResponse::ImageGenerationRouteUpdated {
            route: Some(image_route.clone()),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-gen-avatar"),
        command: CommandRequest::GenerateAvatar {
            command_id: cmd_id,
            target: bot_target.clone(),
            prompt: Some("Minimalist geometric hexagon owl".to_owned()),
        },
    })?;
    let _ = roundtrip(&Group {
        group_id,
        display_name: "Design Council".to_owned(),
        color_token: "accent".to_owned(),
        member_bot_ids: vec![bot_id.clone()],
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 2 },
            max_bot_hops: 3,
        },
        created_at_ms: ts,
        updated_at_ms: ts,
        avatar: Some(avatar_spec),
    })?;

    // Group 7: AppSettings + MCP/Skill/Memory CRUD
    let defaults = AppSettings::default();
    assert_eq!(defaults.default_autonomy_tier, AutonomyTier::L1);
    assert!(!defaults.apfs_external_cache_enabled);
    assert!(defaults.require_hook_sha256_verification);
    assert!(defaults.anti_poisoning_guard_enabled);
    assert_eq!(defaults.update_check_cadence, UpdateCheckCadence::Daily);
    assert!(defaults.low_battery_guard_enabled);
    assert!(defaults.completion_sound_enabled);
    assert_eq!(defaults.default_auto_compact_threshold_pct, 80);
    assert_eq!(defaults.image_generation_route, None);
    assert_eq!(defaults.send_shortcut_mode, SendShortcutMode::Enter);
    assert_eq!(defaults.spend_guardrails, SpendGuardrails::default());
    assert!(defaults.close_to_tray);
    assert!(!defaults.launch_at_login);
    assert_eq!(defaults.preferred_editor, None);
    assert_eq!(defaults.preferred_terminal, None);

    let mut settings = defaults;
    settings.image_generation_route = Some(image_route);
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-settings"),
        query: QueryRequest::GetAppSettings,
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-settings"),
        result: QueryResponse::AppSettings {
            settings: settings.clone(),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-settings"),
        command: CommandRequest::UpdateAppSettings {
            patch: AppSettingsPatch {
                default_autonomy_tier: Some(AutonomyTier::L2),
                apfs_external_cache_enabled: Some(true),
                require_hook_sha256_verification: Some(true),
                anti_poisoning_guard_enabled: Some(true),
                update_check_cadence: Some(UpdateCheckCadence::Weekly),
                low_battery_guard_enabled: Some(false),
                completion_sound_enabled: Some(true),
                default_auto_compact_threshold_pct: Some(70),
                ..AppSettingsPatch::default()
            },
            host_approval_receipt_id: Some(receipt_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-settings"),
        result: CommandResponse::AppSettingsUpdated { settings },
    })?;

    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-add-mcp-stdio"),
        command: CommandRequest::AddMcpServer {
            name: "docs-mcp".to_owned(),
            transport: McpServerTransportSpec::Stdio {
                command: "npx".to_owned(),
                args: vec![
                    "-y".to_owned(),
                    "@modelcontextprotocol/server-docs".to_owned(),
                ],
                env_keys: vec!["DOCS_LOCALE".to_owned()],
            },
            workspace_scope_id: Some(scope_id.clone()),
            shared_across_sessions: true,
            idle_timeout_ms: Some(SafeU64::from_u32(300_000)),
            max_rss_bytes: Some(SafeU64::from_u32(256 * 1024 * 1024)),
            secret_refs: vec![SecretRefDescriptor {
                scheme: SecretRefScheme::Keychain,
                redacted_label: "keychain:docs-mcp".to_owned(),
                credential_handle_id: Some(CredentialHandleId::new("handle-1")),
            }],
            host_approval_receipt_id: Some(receipt_id.clone()),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-add-mcp-http"),
        command: CommandRequest::AddMcpServer {
            name: "remote-mcp".to_owned(),
            transport: McpServerTransportSpec::StreamableHttp {
                endpoint_url: "https://mcp.example.invalid/v1".to_owned(),
            },
            workspace_scope_id: None,
            shared_across_sessions: false,
            idle_timeout_ms: None,
            max_rss_bytes: None,
            secret_refs: Vec::new(),
            host_approval_receipt_id: Some(receipt_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-add-mcp-stdio"),
        result: CommandResponse::McpServerAdded {
            server: McpServerSummary {
                server_id: server_id.clone(),
                name: "docs-mcp".to_owned(),
                server_fingerprint: preview_hash.clone(),
                workspace_scope_id: Some(scope_id.clone()),
                enabled: true,
                shared_across_sessions: true,
                state: McpServerState::Dormant,
                cached_tool_count: 0,
                cached_tools: Vec::new(),
                idle_timeout_ms: SafeU64::from_u32(300_000),
                scale_to_zero_remaining_ms: None,
                observed_rss_bytes: SafeU64::ZERO,
                max_rss_bytes: SafeU64::from_u32(256 * 1024 * 1024),
                spawn_count: SafeU64::ZERO,
                secret_refs: Vec::new(),
                lazy_search_active: false,
                exposed_schema_bytes: None,
            },
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-rm-mcp"),
        command: CommandRequest::RemoveMcpServer {
            server_id: server_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-rm-mcp"),
        result: CommandResponse::McpServerRemoved { server_id },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-create-skill"),
        command: CommandRequest::CreateSkill {
            name: "rust-audit".to_owned(),
            trigger_description: "Audit Rust workspace invariants".to_owned(),
            scope: SkillScope::Workspace {
                workspace_scope_id: scope_id.clone(),
            },
            body_markdown: "# Rust Audit\nRun clippy and DAG checks.".to_owned(),
            slash_command: Some(SlashCommandSummary {
                command: "/rust-audit".to_owned(),
                description: "Run workspace audit".to_owned(),
                target: SlashCommandTarget::Skill {
                    skill_name: "rust-audit".to_owned(),
                },
                min_autonomy: AutonomyTier::L1,
            }),
            lifecycle_hook: None,
            host_approval_receipt_id: Some(receipt_id),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-create-skill"),
        result: CommandResponse::SkillCreated {
            skill: SkillManifestSummary {
                name: "rust-audit".to_owned(),
                trigger_description: "Audit Rust workspace invariants".to_owned(),
                scope: SkillScope::Workspace {
                    workspace_scope_id: scope_id.clone(),
                },
                content_digest: preview_hash,
                revision: SafeU64::from_u32(1),
                slash_command: None,
                lifecycle_hook: None,
            },
        },
    })?;
    let scope = SkillScope::Workspace {
        workspace_scope_id: scope_id.clone(),
    };
    assert!(
        roundtrip(&CommandRequest::DeleteSkill {
            name: "rust-audit".into(),
            scope: scope.clone(),
        })?
        .contains("delete_skill")
    );
    assert!(
        roundtrip(&CommandResponse::SkillDeleted {
            name: "rust-audit".into(),
            scope,
        })?
        .contains("skill_deleted")
    );
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-dedupe"),
        command: CommandRequest::DedupeMemories {
            workspace_scope_id: Some(scope_id),
            bot_id: Some(bot_id),
            dry_run: true,
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-dedupe"),
        result: CommandResponse::MemoriesDeduped {
            removed_count: 3,
            merged_count: 2,
            dry_run: true,
        },
    })?;

    // Group 8: D34 ModelDescriptor & ServiceView capability metadata
    let _ = roundtrip(&ModelDescriptor {
        id: "claude-opus-4-6".to_owned(),
        display_name: Some("Claude Opus 4.6".to_owned()),
        context_window: Some(200_000),
        max_output_tokens: Some(32_000),
        supports_tools: true,
        supports_vision: true,
        effort_spec: EffortSpec::Levels {
            values: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            default_value: Some("medium".to_owned()),
        },
    })?;
    let verified_until = SafeU64::new(1_765_986_400_000)?;
    let _ = roundtrip(&ServiceView {
        id: service_id.clone(),
        rev: SafeU64::from_u32(2),
        preset_id: Some("openai".to_owned()),
        brand_key: Some("openai".to_owned()),
        name: "OpenAI Images".to_owned(),
        protocol: ModelServiceProtocol::OpenAiResponses,
        endpoint_display: "https://api.openai.com/v1".to_owned(),
        enabled: true,
        key_state: ServiceKeyState::Stored {
            fingerprint_redacted: "sk-••••91ab".to_owned(),
        },
        test_state: ServiceTestState::Verified {
            checked_at_ms: ts,
            latency_ms: SafeU64::from_u32(185),
            model_id: "gpt-5.4".to_owned(),
            verified_until_ms: verified_until,
        },
        model_count: 2,
        is_background_utility: false,
        is_image_generation: true,
    })?;
    let _ = roundtrip(&ServiceProbeResult {
        service_or_draft_id: service_id.as_str().to_owned(),
        reachable: true,
        auth_ok: true,
        model_listed: Some(true),
        http_status: Some(200),
        elapsed_ms: SafeU64::from_u32(185),
        reason: None,
        verified_until_ms: Some(verified_until),
    })?;
    let _ = roundtrip(&ServiceChangedEvent {
        kind: ServiceChangeKind::ImageGenerationChanged,
        service_id,
        rev: SafeU64::from_u32(3),
        service: None,
        timestamp_ms: ts,
    })?;

    let ts = export_typescript()?;
    for symbol in [
        "export type AttachmentToken = string;",
        "export type AttachmentPurpose =",
        "export type AttachmentKind =",
        "export type ReplyTarget =",
        "export type SessionPermissionMode =",
        "export type ToolApprovalId = string;",
        "export type ToolApprovalResolution =",
        "export type ToolReceiptPayload =",
        "export type ContextBreakdown =",
        "export type AvatarTarget =",
        "export type AvatarCrop =",
        "export type AvatarSpec =",
        "export type ModelRoute =",
        "export type UpdateCheckCadence =",
        "export type SendShortcutMode =",
        "export type SpendGuardrails =",
        "export type OptionalStringPatch =",
        "export type AppSettings =",
        "export type AppSettingsPatch =",
        "export type McpServerTransportSpec =",
    ] {
        assert!(
            ts.contains(symbol),
            "generated TypeScript bindings missing expected symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn w32a_media_chunks_32kib_wire_budget() -> TestResult {
    assert_eq!(MAX_MEDIA_CHUNK_BYTES, 32_768);
    let expected_b64_len = (MAX_MEDIA_CHUNK_BYTES as usize).div_ceil(3) * 4;
    assert_eq!(expected_b64_len, 43_692);

    let mut full_chunk_b64 = "A".repeat(expected_b64_len - 1);
    full_chunk_b64.push('=');
    assert_eq!(full_chunk_b64.len(), expected_b64_len);

    let max_bytes = SafeU64::new(MAX_MEDIA_CHUNK_BYTES)?;
    let total_bytes = SafeU64::new(196_608)?;
    let digest = Sha256Hex::new("d".repeat(64));

    // 1. 32 KiB AvatarChunk frame size <= 52 KiB < 65,536 B
    let avatar_chunk_frame = ServerFrame::QueryResult {
        request_id: RequestId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e91"),
        result: QueryResponse::AvatarChunk {
            avatar_hash: digest.clone(),
            mime_type: "image/webp".to_owned(),
            total_bytes,
            offset: SafeU64::ZERO,
            data_base64: full_chunk_b64.clone(),
            next_offset: Some(max_bytes),
            done: false,
        },
    };
    let avatar_json = roundtrip(&avatar_chunk_frame)?;
    let _ = writeln!(
        std::io::stdout(),
        "[hex-protocol] 32 KiB AvatarChunk ServerFrame JSON = {} B (budget <= 53248 B < 65536 B)",
        avatar_json.len()
    );
    assert!(avatar_json.len() <= 52 * 1024);
    assert!(avatar_json.len() < 65_536);

    // 2. 32 KiB AttachmentPreviewChunk frame size <= 52 KiB < 65,536 B
    let preview_chunk_frame = ServerFrame::QueryResult {
        request_id: RequestId::new("01960c1a-7b2e-7a11-8f30-5a2b3c4d5e92"),
        result: QueryResponse::AttachmentPreviewChunk {
            preview_hash: digest,
            mime_type: "image/png".to_owned(),
            total_bytes,
            offset: SafeU64::ZERO,
            data_base64: full_chunk_b64,
            next_offset: Some(max_bytes),
            done: false,
        },
    };
    let preview_json = roundtrip(&preview_chunk_frame)?;
    let _ = writeln!(
        std::io::stdout(),
        "[hex-protocol] 32 KiB AttachmentPreviewChunk ServerFrame JSON = {} B (budget <= 53248 B < 65536 B)",
        preview_json.len()
    );
    assert!(preview_json.len() <= 52 * 1024);
    assert!(preview_json.len() < 65_536);

    Ok(())
}

#[test]
fn w32a_d41_app_settings_backward_compat_and_roundtrip() -> TestResult {
    assert_eq!(MIN_TOOL_STEPS_PER_TURN, 1);
    assert_eq!(DEFAULT_MAX_TOOL_STEPS_PER_TURN, 32);
    assert_eq!(MAX_TOOL_STEPS_PER_TURN, 200);
    assert_eq!(SendShortcutMode::default(), SendShortcutMode::Enter);

    // 1. Legacy AppSettings JSON without any D41 fields must deserialize cleanly to defaults.
    let legacy_settings_json = r#"{
        "default_autonomy_tier": "l1",
        "apfs_external_cache_enabled": true,
        "require_hook_sha256_verification": true,
        "anti_poisoning_guard_enabled": true,
        "update_check_cadence": "weekly",
        "low_battery_guard_enabled": false,
        "completion_sound_enabled": true,
        "default_auto_compact_threshold_pct": 75
    }"#;
    let decoded_legacy: AppSettings = from_str(legacy_settings_json)?;
    assert_eq!(decoded_legacy.default_autonomy_tier, AutonomyTier::L1);
    assert!(decoded_legacy.apfs_external_cache_enabled);
    assert_eq!(
        decoded_legacy.update_check_cadence,
        UpdateCheckCadence::Weekly
    );
    assert!(!decoded_legacy.low_battery_guard_enabled);
    assert_eq!(decoded_legacy.default_auto_compact_threshold_pct, 75);
    assert_eq!(decoded_legacy.image_generation_route, None);
    assert_eq!(decoded_legacy.send_shortcut_mode, SendShortcutMode::Enter);
    assert_eq!(decoded_legacy.spend_guardrails, SpendGuardrails::default());
    assert_eq!(
        decoded_legacy.spend_guardrails.max_tool_steps_per_turn,
        DEFAULT_MAX_TOOL_STEPS_PER_TURN
    );
    assert!(decoded_legacy.spend_guardrails.group_loop_breaker_enabled);
    assert!(decoded_legacy.close_to_tray);
    assert!(!decoded_legacy.launch_at_login);
    assert_eq!(decoded_legacy.preferred_editor, None);
    assert_eq!(decoded_legacy.preferred_terminal, None);

    // Empty object also restores all defaults cleanly.
    let decoded_empty_settings: AppSettings = from_str("{}")?;
    assert_eq!(decoded_empty_settings, AppSettings::default());

    // 2. Legacy AppSettingsPatch JSON without D41 fields must deserialize cleanly.
    let legacy_patch_json = r#"{
        "update_check_cadence": "manual",
        "default_auto_compact_threshold_pct": 85
    }"#;
    let decoded_legacy_patch: AppSettingsPatch = from_str(legacy_patch_json)?;
    assert_eq!(
        decoded_legacy_patch.update_check_cadence,
        Some(UpdateCheckCadence::Manual)
    );
    assert_eq!(
        decoded_legacy_patch.default_auto_compact_threshold_pct,
        Some(85)
    );
    assert_eq!(decoded_legacy_patch.send_shortcut_mode, None);
    assert_eq!(decoded_legacy_patch.spend_guardrails, None);
    assert_eq!(decoded_legacy_patch.close_to_tray, None);
    assert_eq!(decoded_legacy_patch.launch_at_login, None);
    assert_eq!(decoded_legacy_patch.preferred_editor, None);
    assert_eq!(decoded_legacy_patch.preferred_terminal, None);

    let decoded_empty_guardrails: SpendGuardrails = from_str("{}")?;
    assert_eq!(decoded_empty_guardrails, SpendGuardrails::default());

    // 3. Full D41 AppSettings & SpendGuardrails roundtrip with exact SafeU64 micro-USD values.
    let guardrails = SpendGuardrails {
        daily_warn_micro_usd: Some(SafeU64::new(5_500_000)?),
        daily_hard_cap_micro_usd: Some(SafeU64::new(25_000_000)?),
        monthly_hard_cap_micro_usd: Some(SafeU64::new(250_000_000)?),
        max_tool_steps_per_turn: 64,
        group_loop_breaker_enabled: false,
    };
    let full_settings = AppSettings {
        send_shortcut_mode: SendShortcutMode::CmdEnter,
        spend_guardrails: guardrails,
        close_to_tray: false,
        launch_at_login: true,
        preferred_editor: Some("cursor".to_owned()),
        preferred_terminal: Some("ghostty".to_owned()),
        ..AppSettings::default()
    };
    let settings_json = roundtrip(&full_settings)?;
    assert!(settings_json.contains(r#""send_shortcut_mode":"cmd_enter""#));
    assert!(settings_json.contains(r#""daily_warn_micro_usd":5500000"#));
    assert!(settings_json.contains(r#""daily_hard_cap_micro_usd":25000000"#));
    assert!(settings_json.contains(r#""monthly_hard_cap_micro_usd":250000000"#));
    assert!(settings_json.contains(r#""max_tool_steps_per_turn":64"#));
    assert!(settings_json.contains(r#""group_loop_breaker_enabled":false"#));
    assert!(settings_json.contains(r#""close_to_tray":false"#));
    assert!(settings_json.contains(r#""launch_at_login":true"#));
    assert!(settings_json.contains(r#""preferred_editor":"cursor""#));
    assert!(settings_json.contains(r#""preferred_terminal":"ghostty""#));

    // 4. OptionalStringPatch::Set / Clear wire format and AppSettingsPatch frame roundtrip.
    let set_patch = OptionalStringPatch::Set {
        value: "zed".to_owned(),
    };
    let set_json = roundtrip(&set_patch)?;
    assert_eq!(set_json, r#"{"op":"set","value":"zed"}"#);

    let clear_patch = OptionalStringPatch::Clear;
    let clear_json = roundtrip(&clear_patch)?;
    assert_eq!(clear_json, r#"{"op":"clear"}"#);

    let update_frame = ClientFrame::Command {
        request_id: RequestId::new("c-d41-settings"),
        command: CommandRequest::UpdateAppSettings {
            patch: AppSettingsPatch {
                send_shortcut_mode: Some(SendShortcutMode::CmdEnter),
                spend_guardrails: Some(guardrails),
                close_to_tray: Some(false),
                launch_at_login: Some(true),
                preferred_editor: Some(set_patch),
                preferred_terminal: Some(clear_patch),
                ..AppSettingsPatch::default()
            },
            host_approval_receipt_id: Some(ApprovalReceiptId::new(
                "01960c1a-7b2e-7a11-8f30-5a2b3c4d5e99",
            )),
        },
    };
    let _ = roundtrip(&update_frame)?;

    // 5. SafeU64 overflow in SpendGuardrails fails closed during deserialization.
    let overflow_guardrails: Result<SpendGuardrails, _> =
        from_str(r#"{"daily_hard_cap_micro_usd":9007199254740992}"#);
    assert!(
        overflow_guardrails.is_err(),
        "SpendGuardrails micro-USD fields must fail closed above MAX_SAFE_JS_INTEGER"
    );

    Ok(())
}

#[test]
fn w32b1_legacy_json_backward_compatibility() -> TestResult {
    // 1. SessionSummary without `forked_from_seq` deserializes cleanly to None.
    let legacy_summary_json = r#"{
        "session_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e01",
        "host_id":{"kind":"local_host"},
        "title":"Pre-W32B1 Session",
        "target":{"kind":"direct_bot","bot_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e02"},
        "workspace":{"kind":"unbound"},
        "last_seq":4,
        "is_running":false,
        "active_cua_state":null,
        "created_at_ms":1765900000000,
        "updated_at_ms":1765900001000,
        "parent_session_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e00"
    }"#;
    let summary: SessionSummary = from_str(legacy_summary_json)?;
    assert_eq!(summary.forked_from_seq, None);
    assert_eq!(
        summary.parent_session_id,
        Some(SessionId::new("01960c1a-7b2e-7a11-8f30-6a2b3c4d5e00"))
    );

    // 2. Minimal GroupTask omitting all optional / defaulted fields.
    let minimal_task_json = r#"{
        "task_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e10",
        "group_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e11",
        "title":"Review protocol",
        "status":"planned",
        "rev":1,
        "created_at_ms":1765900000000,
        "updated_at_ms":1765900000000
    }"#;
    let task: GroupTask = from_str(minimal_task_json)?;
    assert_eq!(task.done_means, "");
    assert_eq!(task.priority, GroupTaskPriority::Medium);
    assert_eq!(task.session_id, None);
    assert_eq!(task.owner_bot_id, None);
    assert_eq!(task.linked_turn_id, None);
    assert_eq!(task.linked_needs_you_id, None);
    assert!(task.linked_rel_paths.is_empty());
    assert_eq!(task.comment_count, 0);
    assert_eq!(task.active_tool_summary, None);
    assert_eq!(task.started_at_ms, None);

    // 3. Minimal requests omitting all `#[serde(default)]` fields.
    let list_tasks: QueryRequest = from_str(r#"{"op":"list_group_tasks"}"#)?;
    assert_eq!(
        list_tasks,
        QueryRequest::ListGroupTasks {
            group_id: None,
            session_id: None,
            include_closed: false,
            limit: None,
            offset: None,
        }
    );

    let search: QueryRequest = from_str(r#"{"op":"search_history","query":"权限"}"#)?;
    assert_eq!(
        search,
        QueryRequest::SearchHistory {
            query: "权限".to_owned(),
            session_id: None,
            workspace_scope_id: None,
            include_archived: false,
            limit: None,
            offset: None,
        }
    );

    let export_md: QueryRequest = from_str(
        r#"{"op":"export_session_markdown","session_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e01"}"#,
    )?;
    assert_eq!(
        export_md,
        QueryRequest::ExportSessionMarkdown {
            session_id: SessionId::new("01960c1a-7b2e-7a11-8f30-6a2b3c4d5e01"),
            include_tool_summaries: false,
            offset: None,
            max_bytes: None,
        }
    );

    let create_task: CommandRequest = from_str(
        r#"{"op":"create_group_task","group_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e11","title":"Ship W32B1"}"#,
    )?;
    assert_eq!(
        create_task,
        CommandRequest::CreateGroupTask {
            group_id: GroupId::new("01960c1a-7b2e-7a11-8f30-6a2b3c4d5e11"),
            session_id: None,
            title: "Ship W32B1".to_owned(),
            done_means: String::new(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: Vec::new(),
        }
    );

    let edit_regen: CommandRequest = from_str(
        r#"{"op":"edit_and_regenerate","command_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e20","session_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e01","target_user_seq":3,"new_text":"Updated prompt"}"#,
    )?;
    assert_eq!(
        edit_regen,
        CommandRequest::EditAndRegenerate {
            command_id: CommandId::new("01960c1a-7b2e-7a11-8f30-6a2b3c4d5e20"),
            session_id: SessionId::new("01960c1a-7b2e-7a11-8f30-6a2b3c4d5e01"),
            target_user_seq: SafeU64::from_u32(3),
            new_text: "Updated prompt".to_owned(),
            reply_target: None,
            mentions: Vec::new(),
            attachment_tokens: Vec::new(),
        }
    );

    // 4. Minimal WorkspaceContextPolicySnapshot defaults builtin_shield_active = true.
    let policy: WorkspaceContextPolicySnapshot = from_str(
        r#"{
            "session_id":"01960c1a-7b2e-7a11-8f30-6a2b3c4d5e01",
            "total_instruction_tokens":0,
            "hexignore_status":{"kind":"absent"},
            "shielded_entry_count":0
        }"#,
    )?;
    assert!(policy.builtin_shield_active);
    assert!(policy.instruction_files.is_empty());
    assert!(!policy.scan_truncated);
    assert_eq!(policy.workspace_scope_id, None);

    // 5. StreamTopic::GroupTasks omitting group_id deserializes to None.
    let topic: StreamTopic = from_str(r#"{"kind":"group_tasks"}"#)?;
    assert_eq!(topic, StreamTopic::GroupTasks { group_id: None });

    Ok(())
}

#[test]
fn w32b1_group_tasks_rpc_and_stream_roundtrip() -> TestResult {
    assert_eq!(GroupTaskStatus::default(), GroupTaskStatus::Planned);
    assert_eq!(GroupTaskPriority::default(), GroupTaskPriority::Medium);
    assert!(GroupTaskStatus::Done.is_closed());
    assert!(GroupTaskStatus::Cancelled.is_closed());
    assert!(!GroupTaskStatus::Planned.is_closed());
    assert!(!GroupTaskStatus::InProgress.is_closed());
    assert!(!GroupTaskStatus::NeedsYou.is_closed());

    let group_id = GroupId::new("01960c1a-7b2e-7a11-8f30-7a2b3c4d5e01");
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-7a2b3c4d5e02");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-7a2b3c4d5e03");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-7a2b3c4d5e04");
    let needs_you_id = NeedsYouEntryId::new("01960c1a-7b2e-7a11-8f30-7a2b3c4d5e05");
    let task_id = GroupTaskId::new("01960c1a-7b2e-7a11-8f30-7a2b3c4d5e06");
    let comment_id = GroupTaskCommentId::new("01960c1a-7b2e-7a11-8f30-7a2b3c4d5e07");
    let ts = SafeU64::new(1_765_900_100_000)?;

    let task = GroupTask {
        task_id: task_id.clone(),
        group_id: group_id.clone(),
        session_id: Some(session_id.clone()),
        title: "Verify FTS5 privacy shield".to_owned(),
        done_means: "Zero secrets indexed and CJK 1-2 char queries hit".to_owned(),
        status: GroupTaskStatus::InProgress,
        priority: GroupTaskPriority::High,
        owner_bot_id: Some(bot_id.clone()),
        linked_turn_id: Some(turn_id.clone()),
        linked_needs_you_id: Some(needs_you_id),
        linked_rel_paths: vec!["crates/hex-protocol/src/group_tasks.rs".to_owned()],
        rev: SafeU64::from_u32(2),
        comment_count: 1,
        created_at_ms: ts,
        updated_at_ms: ts,
        active_tool_summary: Some("Reading workspace files".to_owned()),
        started_at_ms: Some(ts),
    };

    let comment = GroupTaskComment {
        comment_id: comment_id.clone(),
        task_id: task_id.clone(),
        author_kind: GroupTaskCommentAuthorKind::User,
        author_bot_id: None,
        author_display: "User".to_owned(),
        body: "Please keep single frames under 45 KiB.".to_owned(),
        reply_to_comment_id: None,
        created_at_ms: ts,
    };

    // Queries + responses
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-list-gt"),
        query: QueryRequest::ListGroupTasks {
            group_id: Some(group_id.clone()),
            session_id: Some(session_id.clone()),
            include_closed: false,
            limit: Some(MAX_GROUP_TASK_PAGE_LIMIT),
            offset: Some(0),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-list-gt"),
        result: QueryResponse::GroupTaskList {
            tasks: vec![task.clone()],
            total_count: SafeU64::from_u32(1),
            has_more: false,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-get-gt"),
        query: QueryRequest::GetGroupTask {
            task_id: task_id.clone(),
            comment_limit: Some(20),
            comment_offset: Some(0),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-get-gt"),
        result: QueryResponse::GroupTaskDetail {
            task: task.clone(),
            comments: vec![comment.clone()],
            has_more_comments: false,
        },
    })?;

    // Commands + responses
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-create-gt"),
        command: CommandRequest::CreateGroupTask {
            group_id: group_id.clone(),
            session_id: Some(session_id.clone()),
            title: task.title.clone(),
            done_means: task.done_means.clone(),
            status: GroupTaskStatus::Planned,
            priority: GroupTaskPriority::High,
            owner_bot_id: Some(bot_id.clone()),
            linked_turn_id: Some(turn_id),
            linked_rel_paths: task.linked_rel_paths.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-create-gt"),
        result: CommandResponse::GroupTaskSaved { task: task.clone() },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-update-gt"),
        command: CommandRequest::UpdateGroupTask {
            task_id: task_id.clone(),
            expected_rev: SafeU64::from_u32(1),
            title: Some("Updated task title".to_owned()),
            done_means: None,
            status: Some(GroupTaskStatus::NeedsYou),
            priority: Some(GroupTaskPriority::Low),
            owner_bot_id: Some(OptionalStringPatch::Set {
                value: bot_id.as_str().to_owned(),
            }),
            linked_turn_id: Some(OptionalStringPatch::Clear),
            linked_rel_paths: Some(vec!["README.md".to_owned()]),
            force_reason: None,
            host_approval_receipt_id: None,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-comment-gt"),
        command: CommandRequest::AddGroupTaskComment {
            task_id: task_id.clone(),
            body: comment.body.clone(),
            reply_to_comment_id: Some(comment_id),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-comment-gt"),
        result: CommandResponse::GroupTaskCommentAdded {
            comment: comment.clone(),
            task_rev: SafeU64::from_u32(3),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-delete-gt"),
        command: CommandRequest::DeleteGroupTask {
            task_id: task_id.clone(),
            expected_rev: SafeU64::from_u32(3),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-delete-gt"),
        result: CommandResponse::GroupTaskDeleted {
            task_id: task_id.clone(),
        },
    })?;

    // Append-only stream topic + event budget (< 8 KiB)
    let topic = StreamTopic::GroupTasks {
        group_id: Some(group_id.clone()),
    };
    assert_eq!(topic.delivery_mode(), StreamDeliveryMode::AppendOnlyLog);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-gt-1"),
        topic,
        since_seq: Some(SafeU64::ZERO),
    })?;
    let event_json = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-gt-1"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::GroupTaskChanged {
            event: GroupTaskChangedEvent {
                kind: GroupTaskChangeKind::CommentAdded,
                task_id,
                group_id,
                session_id: Some(session_id),
                task: Some(task),
                comment: Some(comment),
                updated_at_ms: ts,
            },
        },
    })?;
    assert!(
        event_json.len() < 8 * 1024,
        "GroupTaskChanged stream event must stay well under 8 KiB, got {} B",
        event_json.len()
    );

    // SafeU64 overflow fails closed on expected_rev.
    let overflow_update: Result<CommandRequest, _> =
        from_str(r#"{"op":"update_group_task","task_id":"t1","expected_rev":9007199254740992}"#);
    assert!(overflow_update.is_err());

    Ok(())
}

#[test]
fn w32b1_search_session_ops_and_workspace_policy_roundtrip() -> TestResult {
    // 1. TextHighlightRange UTF-16 boundary validation (ASCII, CJK, emoji surrogate pairs).
    let ascii = "Hello world";
    assert!(
        TextHighlightRange {
            start_utf16: 0,
            end_utf16: 5
        }
        .is_valid_for_text(ascii)
    );
    assert!(
        !TextHighlightRange {
            start_utf16: 5,
            end_utf16: 5
        }
        .is_valid_for_text(ascii)
    );
    assert!(
        !TextHighlightRange {
            start_utf16: 6,
            end_utf16: 5
        }
        .is_valid_for_text(ascii)
    );
    assert!(
        !TextHighlightRange {
            start_utf16: 0,
            end_utf16: 12
        }
        .is_valid_for_text(ascii)
    );

    let emoji_cjk = "🚀权限测试";
    // "🚀" is 2 UTF-16 code units (indices 0..2); "权" is 2..3; "限" is 3..4; total = 6.
    assert!(
        TextHighlightRange {
            start_utf16: 0,
            end_utf16: 2
        }
        .is_valid_for_text(emoji_cjk)
    );
    assert!(
        TextHighlightRange {
            start_utf16: 2,
            end_utf16: 4
        }
        .is_valid_for_text(emoji_cjk)
    );
    assert!(
        TextHighlightRange {
            start_utf16: 0,
            end_utf16: 6
        }
        .is_valid_for_text(emoji_cjk)
    );
    assert!(
        !TextHighlightRange {
            start_utf16: 1,
            end_utf16: 4
        }
        .is_valid_for_text(emoji_cjk),
        "must reject start_utf16 splitting a surrogate pair"
    );
    assert!(
        !TextHighlightRange {
            start_utf16: 0,
            end_utf16: 1
        }
        .is_valid_for_text(emoji_cjk),
        "must reject end_utf16 splitting a surrogate pair"
    );

    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-8a2b3c4d5e01");
    let child_id = SessionId::new("01960c1a-7b2e-7a11-8f30-8a2b3c4d5e02");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-8a2b3c4d5e03");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-8a2b3c4d5e04");
    let scope_id = WorkspaceScopeId::new(format!("dir-{}", "a".repeat(64)));
    let digest = Sha256Hex::new("b".repeat(64));
    let ts = SafeU64::new(1_765_900_200_000)?;

    // 2. SearchHistory query + response
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-search"),
        query: QueryRequest::SearchHistory {
            query: "权限".to_owned(),
            session_id: Some(session_id.clone()),
            workspace_scope_id: Some(scope_id.clone()),
            include_archived: true,
            limit: Some(DEFAULT_HISTORY_SEARCH_LIMIT),
            offset: Some(0),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-search"),
        result: QueryResponse::HistorySearchResults {
            hits: vec![HistorySearchHit {
                session_id: session_id.clone(),
                session_title: "Security Review".to_owned(),
                target: SessionTarget::DirectBot {
                    bot_id: bot_id.clone(),
                },
                workspace_scope_id: Some(scope_id.clone()),
                doc_kind: HistorySearchDocKind::AssistantMessage,
                seq: SafeU64::from_u32(7),
                bot_id: Some(bot_id.clone()),
                snippet: emoji_cjk.to_owned(),
                highlight_ranges: vec![TextHighlightRange {
                    start_utf16: 2,
                    end_utf16: 4,
                }],
                timestamp_ms: ts,
            }],
            total_hits: SafeU64::from_u32(1),
            has_more: false,
            elapsed_ms: SafeU64::from_u32(3),
        },
    })?;

    // 3. Session deep management RPCs (Fork, EditAndRegenerate, RetryLastTurn, DeleteSession, ExportMarkdown)
    let forked_summary = SessionSummary {
        session_id: child_id.clone(),
        host_id: ExecutionHostId::local(),
        title: "Security Review (Fork)".to_owned(),
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: WorkspaceScope::Unbound,
        last_seq: SafeU64::from_u32(5),
        is_running: false,
        active_cua_state: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        pinned: false,
        archived: false,
        is_instant: false,
        has_needs_you: false,
        permission_mode: SessionPermissionMode::ControlledApproval,
        parent_session_id: Some(session_id.clone()),
        forked_from_seq: Some(SafeU64::from_u32(5)),
        avatar_hash: None,
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-fork"),
        command: CommandRequest::ForkSession {
            command_id: CommandId::new("01960c1a-7b2e-7a11-8f30-8a2b3c4d5e10"),
            source_session_id: session_id.clone(),
            up_to_seq: SafeU64::from_u32(5),
            title: Some("Security Review (Fork)".to_owned()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-fork"),
        result: CommandResponse::SessionForked {
            session: forked_summary.clone(),
            source_session_id: session_id.clone(),
            forked_at_seq: SafeU64::from_u32(5),
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-edit-regen"),
        command: CommandRequest::EditAndRegenerate {
            command_id: CommandId::new("01960c1a-7b2e-7a11-8f30-8a2b3c4d5e11"),
            session_id: session_id.clone(),
            target_user_seq: SafeU64::from_u32(6),
            new_text: "Re-evaluate with strict shield".to_owned(),
            reply_target: Some(ReplyTarget::SingleBot {
                bot_id: bot_id.clone(),
            }),
            mentions: vec![bot_id],
            attachment_tokens: vec![AttachmentToken::new("tok-01")],
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-edit-regen"),
        result: CommandResponse::SessionEditedAndRegenerated {
            branch_session: forked_summary,
            source_session_id: session_id.clone(),
            branched_before_seq: SafeU64::from_u32(5),
            user_entry_seq: SafeU64::from_u32(6),
            dispatched_turn_ids: vec![turn_id.clone()],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-retry"),
        command: CommandRequest::RetryLastTurn {
            command_id: CommandId::new("01960c1a-7b2e-7a11-8f30-8a2b3c4d5e12"),
            session_id: session_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-retry"),
        result: CommandResponse::LastTurnRetried {
            session_id: session_id.clone(),
            user_entry_seq: SafeU64::from_u32(6),
            dispatched_turn_ids: vec![turn_id],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-delete-session"),
        command: CommandRequest::DeleteSession {
            session_id: child_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-delete-session"),
        result: CommandResponse::SessionDeleted {
            session_id: child_id,
        },
    })?;

    // 4. ExportSessionMarkdown 32 KiB chunk stays strictly under 48 KiB (< 65,536 B UDS cap).
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-export-md"),
        query: QueryRequest::ExportSessionMarkdown {
            session_id: session_id.clone(),
            include_tool_summaries: true,
            offset: Some(SafeU64::ZERO),
            max_bytes: Some(SafeU64::new(MAX_MEDIA_CHUNK_BYTES)?),
        },
    })?;
    let md_chunk_json = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-export-md"),
        result: QueryResponse::SessionMarkdownChunk {
            session_id: session_id.clone(),
            suggested_filename: "security-review.md".to_owned(),
            content_sha256: digest.clone(),
            total_bytes: SafeU64::new(65_536)?,
            offset: SafeU64::ZERO,
            markdown_chunk: "m".repeat(MAX_MEDIA_CHUNK_BYTES as usize),
            next_offset: Some(SafeU64::new(MAX_MEDIA_CHUNK_BYTES)?),
            done: false,
        },
    })?;
    assert!(
        md_chunk_json.len() <= 48 * 1024,
        "32 KiB SessionMarkdownChunk frame must stay <= 48 KiB, got {} B",
        md_chunk_json.len()
    );

    // 5. GetWorkspaceContextPolicy + all HexignoreStatus / InstructionFileStatus variants
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-policy"),
        query: QueryRequest::GetWorkspaceContextPolicy {
            session_id: session_id.clone(),
        },
    })?;
    let _ = roundtrip(&HexignoreStatus::Absent)?;
    let _ = roundtrip(&HexignoreStatus::Error {
        reason: "symlink rejected".to_owned(),
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-policy"),
        result: QueryResponse::WorkspaceContextPolicy {
            policy: WorkspaceContextPolicySnapshot {
                session_id,
                workspace_scope_id: Some(scope_id),
                instruction_files: vec![
                    DiscoveredInstructionFile {
                        rel_path: "AGENTS.md".to_owned(),
                        status: InstructionFileStatus::Loaded,
                        byte_len: SafeU64::from_u32(1024),
                        included_bytes: SafeU64::from_u32(1024),
                        estimated_tokens: SafeU64::from_u32(256),
                        sha256: Some(digest),
                    },
                    DiscoveredInstructionFile {
                        rel_path: "CLAUDE.md".to_owned(),
                        status: InstructionFileStatus::Deduplicated,
                        byte_len: SafeU64::from_u32(1024),
                        included_bytes: SafeU64::ZERO,
                        estimated_tokens: SafeU64::ZERO,
                        sha256: None,
                    },
                    DiscoveredInstructionFile {
                        rel_path: ".cursorrules".to_owned(),
                        status: InstructionFileStatus::IgnoredByHexignore,
                        byte_len: SafeU64::from_u32(256),
                        included_bytes: SafeU64::ZERO,
                        estimated_tokens: SafeU64::ZERO,
                        sha256: None,
                    },
                ],
                total_instruction_tokens: SafeU64::from_u32(256),
                hexignore_status: HexignoreStatus::Active { rule_count: 4 },
                builtin_shield_active: true,
                shielded_entry_count: SafeU64::from_u32(12),
                scan_truncated: false,
            },
        },
    })?;

    // 6. Exported TypeScript bindings include all Wave 3.2B-1 symbols.
    let ts = export_typescript()?;
    for symbol in [
        "export type GroupTaskId = string;",
        "export type GroupTaskCommentId = string;",
        "export type GroupTaskStatus =",
        "export type GroupTaskPriority =",
        "export type GroupTaskCommentAuthorKind =",
        "export type GroupTask =",
        "export type GroupTaskComment =",
        "export type GroupTaskChangeKind =",
        "export type GroupTaskChangedEvent =",
        "export type HistorySearchDocKind =",
        "export type TextHighlightRange =",
        "export type HistorySearchHit =",
        "export type HexignoreStatus =",
        "export type InstructionFileStatus =",
        "export type DiscoveredInstructionFile =",
        "export type WorkspaceContextPolicySnapshot =",
    ] {
        assert!(
            ts.contains(symbol),
            "generated TypeScript bindings missing expected symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn w32b2_context_usage_prompt_cache_fields_compat_and_roundtrip() -> TestResult {
    fn assert_copy_eq_hash<T: Copy + Eq + core::hash::Hash>() {}
    assert_copy_eq_hash::<ContextUsage>();

    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MIN_SUPPORTED_PROTOCOL_VERSION, 1);
    assert_eq!(MAX_CACHE_HIT_RATE_BPS, 10_000);

    // 1. Minimal legacy JSON (only `used_tokens` & `window_tokens`) deserializes cleanly.
    let minimal_legacy = r#"{"used_tokens":12000,"window_tokens":128000}"#;
    let decoded_minimal: ContextUsage = from_str(minimal_legacy)?;
    assert_eq!(decoded_minimal.used_tokens, SafeU64::from_u32(12_000));
    assert_eq!(decoded_minimal.window_tokens, SafeU64::from_u32(128_000));
    assert_eq!(decoded_minimal.breakdown, None);
    assert_eq!(decoded_minimal.auto_compact_threshold_pct, None);
    assert_eq!(decoded_minimal.working_budget_tokens, None);
    assert_eq!(decoded_minimal.cache_hit_rate_bps, None);
    assert_eq!(decoded_minimal.cache_read_tokens, None);
    assert_eq!(decoded_minimal.cache_creation_tokens, None);
    assert!(!decoded_minimal.cache_regression_warning);

    // 2. Pre-W32B2 JSON with `breakdown` & policy omits all 4 cache fields and deserializes to defaults.
    let breakdown_legacy = r#"{
        "used_tokens":84000,
        "window_tokens":200000,
        "breakdown":{
            "system_rules":6000,
            "mcp_schemas":12000,
            "memory":8000,
            "conversation":50000,
            "output_reserve":8000
        },
        "auto_compact_threshold_pct":75,
        "working_budget_tokens":150000
    }"#;
    let decoded_breakdown: ContextUsage = from_str(breakdown_legacy)?;
    assert!(decoded_breakdown.breakdown.is_some());
    assert_eq!(decoded_breakdown.auto_compact_threshold_pct, Some(75));
    assert_eq!(
        decoded_breakdown.working_budget_tokens,
        Some(SafeU64::from_u32(150_000))
    );
    assert_eq!(decoded_breakdown.cache_hit_rate_bps, None);
    assert_eq!(decoded_breakdown.cache_read_tokens, None);
    assert_eq!(decoded_breakdown.cache_creation_tokens, None);
    assert!(!decoded_breakdown.cache_regression_warning);

    // 3. Default cache fields are omitted on the wire (zero extra bytes when absent / false).
    let minimal_wire = roundtrip(&decoded_minimal)?;
    assert!(!minimal_wire.contains("cache_hit_rate_bps"));
    assert!(!minimal_wire.contains("cache_read_tokens"));
    assert!(!minimal_wire.contains("cache_creation_tokens"));
    assert!(!minimal_wire.contains("cache_regression_warning"));

    // 4. Populated cache fields roundtrip with exact values (including bps bounds and warning=true).
    let populated = ContextUsage {
        used_tokens: SafeU64::from_u32(48_000),
        window_tokens: SafeU64::from_u32(200_000),
        breakdown: decoded_breakdown.breakdown,
        auto_compact_threshold_pct: Some(80),
        working_budget_tokens: Some(SafeU64::from_u32(160_000)),
        cache_hit_rate_bps: Some(8_520),
        cache_read_tokens: Some(SafeU64::from_u32(12_400)),
        cache_creation_tokens: Some(SafeU64::from_u32(1_200)),
        cache_regression_warning: true,
    };
    let populated_wire = roundtrip(&populated)?;
    assert!(populated_wire.contains(r#""cache_hit_rate_bps":8520"#));
    assert!(populated_wire.contains(r#""cache_read_tokens":12400"#));
    assert!(populated_wire.contains(r#""cache_creation_tokens":1200"#));
    assert!(populated_wire.contains(r#""cache_regression_warning":true"#));

    let boundary_bps = ContextUsage {
        cache_hit_rate_bps: Some(MAX_CACHE_HIT_RATE_BPS),
        cache_regression_warning: false,
        ..populated
    };
    let boundary_wire = roundtrip(&boundary_bps)?;
    assert!(boundary_wire.contains(r#""cache_hit_rate_bps":10000"#));
    assert!(!boundary_wire.contains("cache_regression_warning"));

    let zero_bps = ContextUsage {
        cache_hit_rate_bps: Some(0),
        cache_read_tokens: Some(SafeU64::ZERO),
        cache_creation_tokens: Some(SafeU64::from_u32(2_048)),
        cache_regression_warning: true,
        ..decoded_minimal
    };
    let _ = roundtrip(&zero_bps)?;

    // 5. D15 SafeU64 overflow in cache token fields fails closed.
    let overflow_read =
        r#"{"used_tokens":1,"window_tokens":10,"cache_read_tokens":9007199254740992}"#;
    assert!(from_str::<ContextUsage>(overflow_read).is_err());
    let overflow_create =
        r#"{"used_tokens":1,"window_tokens":10,"cache_creation_tokens":9007199254740992}"#;
    assert!(from_str::<ContextUsage>(overflow_create).is_err());

    // 6. Exported TypeScript bindings include all 4 optional fields on `ContextUsage`.
    let ts = export_typescript()?;
    for snippet in [
        "cache_hit_rate_bps?: number | null,",
        "cache_read_tokens?: SafeU64 | null,",
        "cache_creation_tokens?: SafeU64 | null,",
        "cache_regression_warning?: boolean,",
    ] {
        assert!(
            ts.contains(snippet),
            "generated TypeScript bindings missing ContextUsage field `{snippet}`"
        );
    }

    Ok(())
}

#[test]
fn w33a_steer_and_diff_hunk_contracts_and_compat() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MIN_SUPPORTED_PROTOCOL_VERSION, 1);
    assert_eq!(MAX_STEER_TEXT_BYTES, 32 * 1024);
    assert_eq!(MAX_STEER_ATTACHMENT_TOKENS, 8);
    assert_eq!(MAX_DIFF_ANNOTATIONS_PER_MESSAGE, 16);
    assert_eq!(MAX_DIFF_ANNOTATION_COMMENT_BYTES, 1_024);
    assert_eq!(MAX_DIFF_ANNOTATION_PATH_BYTES, 512);
    assert_eq!(SteerCapability::default(), SteerCapability::Unsupported);

    let ts = SafeU64::new(1_766_000_000_000)?;
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-9a2b3c4d5e01");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-9a2b3c4d5e02");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-9a2b3c4d5e03");
    let digest_a = Sha256Hex::new("a".repeat(64));
    let digest_b = Sha256Hex::new("b".repeat(64));

    // 1. Legacy JSON backward-compatibility: omitting W33A fields deserializes cleanly to defaults.
    let legacy_backend_json = r#"{
        "backend_id":"01960c1a-7b2e-7a11-8f30-9a2b3c4d5e10",
        "host_id":{"kind":"local_host"},
        "display_name":"Direct LLM",
        "kind":"direct_llm",
        "capabilities":{"streaming":true,"native_tools":true,"mcp_injection":false,"session_resume":true,"multimodal_vision":true,"exact_usage_tokens":true,"quota_probe":false,"cua_compatible":false,"cancel_inflight":true},
        "orthogonal":{"installation":{"kind":"available","resolved_path":null,"version":null,"binary_fingerprint":null},"auth":"authenticated","protocol":{"kind":"unknown"},"profile_name":null,"driver_version":"1.0","privilege_boundary":"local_user_privilege","inspected_at_ms":1766000000000},
        "ui_status":{"primary":"ready","sub_badges":[],"cooling_down_until_ms":null},
        "available_models":["claude-sonnet-4-6"],
        "quota":null,
        "credential_handle_id":null
    }"#;
    let decoded_backend: AgentBackendStatus = from_str(legacy_backend_json)?;
    assert_eq!(
        decoded_backend.steer_capability,
        SteerCapability::Unsupported
    );

    let legacy_diff_entry_json = r#"{
        "relative_path":"crates/hex-protocol/src/frames.rs",
        "added_lines":4,
        "removed_lines":1,
        "binary":false,
        "hunks":[]
    }"#;
    let decoded_diff_entry: DiffFileEntry = from_str(legacy_diff_entry_json)?;
    assert_eq!(decoded_diff_entry.current_sha256, None);
    let diff_entry_none_wire = roundtrip(&decoded_diff_entry)?;
    assert!(
        !diff_entry_none_wire.contains("current_sha256"),
        "DiffFileEntry with current_sha256=None must omit field on the wire"
    );

    let legacy_send_json = r#"{
        "op":"send_message",
        "session_id":"01960c1a-7b2e-7a11-8f30-9a2b3c4d5e01",
        "text":"Legacy message payload",
        "attachments":[],
        "mentions":[],
        "override_backend_id":null,
        "override_model_id":null
    }"#;
    let decoded_send: CommandRequest = from_str(legacy_send_json)?;
    match &decoded_send {
        CommandRequest::SendMessage {
            diff_annotations, ..
        } => assert!(diff_annotations.is_empty()),
        other => return Err(format!("unexpected command variant: {other:?}").into()),
    }
    let send_empty_wire = roundtrip(&decoded_send)?;
    assert!(
        !send_empty_wire.contains(r#""diff_annotations""#),
        "SendMessage with empty diff_annotations must omit field on the wire"
    );

    // 2. All SteerCapability & SteerDisposition variants roundtrip with snake_case wire tags.
    for (cap, expected) in [
        (
            SteerCapability::ActiveToolBoundary,
            r#""active_tool_boundary""#,
        ),
        (
            SteerCapability::OverlappingPrompt,
            r#""overlapping_prompt""#,
        ),
        (SteerCapability::CancelAndRequeue, r#""cancel_and_requeue""#),
        (SteerCapability::Unsupported, r#""unsupported""#),
    ] {
        assert_eq!(roundtrip(&cap)?, expected);
    }
    for (disp, expected) in [
        (SteerDisposition::Injected, r#""injected""#),
        (
            SteerDisposition::QueuedAfterActive,
            r#""queued_after_active""#,
        ),
        (
            SteerDisposition::InterruptedForRequeue,
            r#""interrupted_for_requeue""#,
        ),
        (SteerDisposition::Unknown, r#""unknown""#),
    ] {
        assert_eq!(roundtrip(&disp)?, expected);
    }

    // 3. SteerTurn command, TurnSteered ack, and StreamDeltaEvent::TurnSteered roundtrip (zero duplicate command_id).
    let steer_plain = ClientFrame::Command {
        request_id: RequestId::new("c-steer-plain"),
        command: CommandRequest::SteerTurn {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            text: "Keep existing API signature intact.".to_owned(),
            attachment_tokens: Vec::new(),
        },
    };
    let steer_plain_wire = roundtrip(&steer_plain)?;
    assert!(!steer_plain_wire.contains("command_id"));
    assert!(!steer_plain_wire.contains("attachment_tokens"));

    let steer_with_att = ClientFrame::Command {
        request_id: RequestId::new("c-steer-att"),
        command: CommandRequest::SteerTurn {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            text: "Use the attached spec instead.".to_owned(),
            attachment_tokens: vec![AttachmentToken::new("tok_steer_01")],
        },
    };
    let steer_att_wire = roundtrip(&steer_with_att)?;
    assert!(steer_att_wire.contains(r#""op":"steer_turn""#));
    assert!(steer_att_wire.contains(r#""attachment_tokens":["tok_steer_01"]"#));

    let ack_min = ServerFrame::CommandAck {
        request_id: RequestId::new("c-steer-plain"),
        result: CommandResponse::TurnSteered {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            disposition: SteerDisposition::Injected,
            steer_seq: None,
            reason: None,
        },
    };
    let ack_min_wire = roundtrip(&ack_min)?;
    assert!(!ack_min_wire.contains("steer_seq"));
    assert!(!ack_min_wire.contains("reason"));

    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-steer-att"),
        result: CommandResponse::TurnSteered {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            disposition: SteerDisposition::Unknown,
            steer_seq: Some(SafeU64::from_u32(7)),
            reason: Some("ACP 1500ms grace window expired".to_owned()),
        },
    })?;

    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-timeline"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(21),
        payload: StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnSteered {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                bot_id,
                attempt_epoch: SafeU64::from_u32(1),
                seq: SafeU64::from_u32(21),
                disposition: SteerDisposition::Injected,
                preview: "Keep existing API signature intact.".to_owned(),
                timestamp_ms: ts,
            },
        },
    })?;

    // 4. RevertTurnHunk, TurnHunkReverted, DiffFileEntry.current_sha256, and SendMessage.diff_annotations roundtrip.
    let revert_hunk = ClientFrame::Command {
        request_id: RequestId::new("c-revert-hunk"),
        command: CommandRequest::RevertTurnHunk {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            rel_path: "crates/hex-protocol/src/session.rs".to_owned(),
            hunk_index: 0,
            expected_sha256: digest_a.clone(),
        },
    };
    let revert_hunk_wire = roundtrip(&revert_hunk)?;
    assert!(revert_hunk_wire.contains(r#""op":"revert_turn_hunk""#));
    assert!(!revert_hunk_wire.contains("command_id"));

    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-revert-hunk"),
        result: CommandResponse::TurnHunkReverted {
            session_id: session_id.clone(),
            turn_id,
            rel_path: "crates/hex-protocol/src/session.rs".to_owned(),
            hunk_index: 0,
            new_sha256: digest_b.clone(),
            reverted_at_ms: ts,
        },
    })?;

    let populated_diff_entry = DiffFileEntry {
        relative_path: "crates/hex-protocol/src/session.rs".to_owned(),
        added_lines: 10,
        removed_lines: 2,
        binary: false,
        hunks: Vec::new(),
        current_sha256: Some(digest_b),
    };
    let diff_entry_wire = roundtrip(&populated_diff_entry)?;
    assert!(diff_entry_wire.contains("current_sha256"));

    let ann_with_hunk = DiffAnnotationRef {
        rel_path: "crates/hex-protocol/src/frames.rs".to_owned(),
        hunk_id: Some("hunk-0".to_owned()),
        side: DiffAnnotationSide::New,
        start_line: 120,
        end_line: 125,
        comment: "Prefer SafeU64 for wire timestamps.".to_owned(),
    };
    let ann_without_hunk = DiffAnnotationRef {
        rel_path: "crates/hex-desktop/src/bridge.rs".to_owned(),
        hunk_id: None,
        side: DiffAnnotationSide::Old,
        start_line: 43,
        end_line: 43,
        comment: "Keep SteerTurn out of execution() slow bucket.".to_owned(),
    };
    let ann_no_hunk_wire = roundtrip(&ann_without_hunk)?;
    assert!(!ann_no_hunk_wire.contains("hunk_id"));

    let send_with_annotations = ClientFrame::Command {
        request_id: RequestId::new("c-send-diff-ann"),
        command: CommandRequest::SendMessage {
            retire_queued_item_id: None,
            session_id,
            text: "Please address the two inline diff comments.".to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: Vec::new(),
            reply_target: None,
            diff_annotations: vec![ann_with_hunk, ann_without_hunk],
        },
    };
    let send_ann_wire = roundtrip(&send_with_annotations)?;
    assert!(send_ann_wire.contains(r#""diff_annotations""#));
    assert!(send_ann_wire.contains(r#""side":"new""#));
    assert!(send_ann_wire.contains(r#""side":"old""#));

    // 5. D15 SafeU64 overflow in new W33A fields fails closed.
    let overflow_turn_steered = r#"{
        "op":"turn_steered",
        "session_id":"01960c1a-7b2e-7a11-8f30-9a2b3c4d5e01",
        "turn_id":"01960c1a-7b2e-7a11-8f30-9a2b3c4d5e02",
        "disposition":"injected",
        "steer_seq":9007199254740992
    }"#;
    assert!(from_str::<CommandResponse>(overflow_turn_steered).is_err());

    let overflow_hunk_reverted = format!(
        r#"{{"op":"turn_hunk_reverted","session_id":"01960c1a-7b2e-7a11-8f30-9a2b3c4d5e01","turn_id":"01960c1a-7b2e-7a11-8f30-9a2b3c4d5e02","rel_path":"src/lib.rs","hunk_index":0,"new_sha256":"{}","reverted_at_ms":9007199254740992}}"#,
        "c".repeat(64)
    );
    assert!(from_str::<CommandResponse>(&overflow_hunk_reverted).is_err());

    // 6. Exported TypeScript bindings include all Wave 3.3A symbols.
    let ts_bindings = export_typescript()?;
    for symbol in [
        "export type SteerCapability =",
        "export type SteerDisposition =",
        "export type DiffAnnotationSide =",
        "export type DiffAnnotationRef =",
        "steer_capability?: SteerCapability,",
        "current_sha256?: Sha256Hex | null,",
        "diff_annotations?: DiffAnnotationRef[]",
        r#"op: "steer_turn""#,
        r#"op: "turn_steered""#,
        r#"op: "revert_turn_hunk""#,
        r#"op: "turn_hunk_reverted""#,
        r#"kind: "turn_steered""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing W33A symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn w33b_guardian_mcp_lazy_and_session_draft_contracts_and_compat() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MIN_SUPPORTED_PROTOCOL_VERSION, 1);
    assert_eq!(MAX_GUARDIAN_RISK_NOTE_BYTES, 512);
    assert_eq!(MAX_SESSION_DRAFT_TEXT_BYTES, 32 * 1024);
    assert_eq!(MAX_SESSION_DRAFT_STASHED_BYTES, 32 * 1024);
    assert_eq!(MAX_SESSION_DRAFT_COMBINED_BYTES, 48 * 1024);
    assert_eq!(MAX_SESSION_DRAFT_ATTACHMENTS, 8);
    assert_eq!(MAX_SESSION_DRAFT_TOKEN_BYTES, 128);

    let ts = SafeU64::new(1_766_100_000_000)?;
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01");
    let approval_id = ToolApprovalId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02");
    let sha_a = "a".repeat(64);
    let sha_b = "b".repeat(64);

    // 1. Legacy JSON backward-compatibility: omitting W33B fields deserializes cleanly to defaults.
    let legacy_approval_json = r#"{
        "kind":"approval",
        "approval_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
        "tool_name":"bash",
        "target":"rg foo | head -n 5",
        "tier":"l1",
        "requires_host_approval_receipt":false
    }"#;
    let decoded_approval: ToolReceiptPayload = from_str(legacy_approval_json)?;
    match &decoded_approval {
        ToolReceiptPayload::Approval {
            resolution,
            guardian_verdict,
            guardian_source,
            guardian_risk_note,
            ..
        } => {
            assert_eq!(*resolution, None);
            assert_eq!(*guardian_verdict, None);
            assert_eq!(*guardian_source, None);
            assert_eq!(*guardian_risk_note, None);
        }
        other => return Err(format!("unexpected ToolReceiptPayload: {other:?}").into()),
    }
    let legacy_approval_wire = roundtrip(&decoded_approval)?;
    assert!(!legacy_approval_wire.contains("guardian_verdict"));
    assert!(!legacy_approval_wire.contains("guardian_source"));
    assert!(!legacy_approval_wire.contains("guardian_risk_note"));

    let legacy_mcp_json = format!(
        r#"{{
            "server_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e03",
            "name":"github-mcp",
            "server_fingerprint":"{sha_a}",
            "workspace_scope_id":null,
            "enabled":true,
            "shared_across_sessions":true,
            "state":{{"kind":"dormant"}},
            "cached_tool_count":0,
            "cached_tools":[],
            "idle_timeout_ms":300000,
            "scale_to_zero_remaining_ms":null,
            "observed_rss_bytes":0,
            "max_rss_bytes":268435456,
            "spawn_count":0,
            "secret_refs":[]
        }}"#
    );
    let decoded_mcp: McpServerSummary = from_str(&legacy_mcp_json)?;
    assert!(!decoded_mcp.lazy_search_active);
    assert_eq!(decoded_mcp.exposed_schema_bytes, None);
    let legacy_mcp_wire = roundtrip(&decoded_mcp)?;
    assert!(!legacy_mcp_wire.contains("exposed_schema_bytes"));

    let minimal_save_draft_json = r#"{
        "op":"save_session_draft",
        "session_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
        "text":"Draft in progress"
    }"#;
    let decoded_save: CommandRequest = from_str(minimal_save_draft_json)?;
    match &decoded_save {
        CommandRequest::SaveSessionDraft {
            attachment_tokens,
            retained_attachment_ids,
            stashed_text,
            ..
        } => {
            assert!(attachment_tokens.is_empty());
            assert!(retained_attachment_ids.is_empty());
            assert_eq!(*stashed_text, None);
        }
        other => return Err(format!("unexpected CommandRequest: {other:?}").into()),
    }
    let minimal_save_wire = roundtrip(&decoded_save)?;
    assert!(!minimal_save_wire.contains("command_id"));
    assert!(!minimal_save_wire.contains("attachment_tokens"));
    assert!(!minimal_save_wire.contains("retained_attachment_ids"));
    assert!(!minimal_save_wire.contains("stashed_text"));

    let minimal_saved_ack_json = r#"{
        "op":"session_draft_saved",
        "session_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
        "updated_at_ms":1766100000000,
        "attachment_count":0
    }"#;
    let decoded_saved: CommandResponse = from_str(minimal_saved_ack_json)?;
    match decoded_saved {
        CommandResponse::SessionDraftSaved { cleared, .. } => assert!(!cleared),
        other => return Err(format!("unexpected CommandResponse: {other:?}").into()),
    }

    let minimal_draft_json = format!(
        r#"{{
            "session_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
            "text":"hello",
            "attachments":[{{
                "attachment_id":"{sha_a}",
                "asset_kind":"document",
                "display_name":"spec.md",
                "mime_type":"text/markdown",
                "byte_len":1024
            }}],
            "updated_at_ms":1766100000000
        }}"#
    );
    let decoded_draft: SessionDraft = from_str(&minimal_draft_json)?;
    assert_eq!(decoded_draft.stashed_text, None);
    assert_eq!(decoded_draft.attachments.len(), 1);
    assert!(!decoded_draft.attachments[0].folder_truncated);
    assert!(!decoded_draft.attachments[0].missing);
    assert_eq!(decoded_draft.attachments[0].resend_token, None);

    // 2. All GuardianVerdictKind & GuardianReviewSource variants roundtrip with snake_case tags.
    for (verdict, expected) in [
        (GuardianVerdictKind::AllowLowRisk, r#""allow_low_risk""#),
        (
            GuardianVerdictKind::EscalateNeedsYou,
            r#""escalate_needs_you""#,
        ),
        (GuardianVerdictKind::DenyPolicy, r#""deny_policy""#),
    ] {
        assert_eq!(roundtrip(&verdict)?, expected);
    }
    for (source, expected) in [
        (
            GuardianReviewSource::DeterministicRule,
            r#""deterministic_rule""#,
        ),
        (
            GuardianReviewSource::PrewarmedGuardian,
            r#""prewarmed_guardian""#,
        ),
        (
            GuardianReviewSource::FailClosedFallback,
            r#""fail_closed_fallback""#,
        ),
    ] {
        assert_eq!(roundtrip(&source)?, expected);
    }

    // Guardian annotations never fabricate human resolution (`resolution: None`).
    let guardian_approval = ToolReceiptPayload::Approval {
        approval_id,
        tool_name: "bash".to_owned(),
        target: "rg pattern src/ | head -n 20".to_owned(),
        tier: AutonomyTier::L1,
        requires_host_approval_receipt: false,
        resolution: None,
        guardian_verdict: Some(GuardianVerdictKind::EscalateNeedsYou),
        guardian_source: Some(GuardianReviewSource::FailClosedFallback),
        guardian_risk_note: Some("Guardian 400ms timeout; fail-closed to human review".to_owned()),
    };
    let guardian_wire = roundtrip(&guardian_approval)?;
    assert!(guardian_wire.contains(r#""guardian_verdict":"escalate_needs_you""#));
    assert!(guardian_wire.contains(r#""guardian_source":"fail_closed_fallback""#));
    assert!(!guardian_wire.contains(r#""resolution""#));

    // 3. Populated McpServerSummary lazy_search_active & exposed_schema_bytes roundtrip.
    let lazy_mcp = McpServerSummary {
        lazy_search_active: true,
        exposed_schema_bytes: Some(SafeU64::from_u32(68_400)),
        ..decoded_mcp
    };
    let lazy_mcp_wire = roundtrip(&lazy_mcp)?;
    assert!(lazy_mcp_wire.contains(r#""lazy_search_active":true"#));
    assert!(lazy_mcp_wire.contains(r#""exposed_schema_bytes":68400"#));

    // 4. GetSessionDraft / SessionDraft / SaveSessionDraft / SessionDraftSaved roundtrip.
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-draft"),
        query: QueryRequest::GetSessionDraft {
            session_id: session_id.clone(),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-draft"),
        result: QueryResponse::SessionDraft { draft: None },
    })?;
    let populated_draft = SessionDraft {
        queued_messages: vec![],
        session_id: session_id.clone(),
        text: "Investigate lock hierarchy".to_owned(),
        stashed_text: Some("Stashed follow-up note".to_owned()),
        attachments: vec![
            SessionDraftAttachment {
                attachment_id: sha_a.clone(),
                asset_kind: AttachmentKind::Image,
                display_name: "diagram.png".to_owned(),
                mime_type: "image/png".to_owned(),
                byte_len: SafeU64::from_u32(42_000),
                width: Some(1280),
                height: Some(720),
                preview_hash: Some(Sha256Hex::new(sha_b.clone())),
                folder_file_count: None,
                folder_truncated: false,
                missing: false,
                resend_token: Some(AttachmentToken::new("tok_persisted_01")),
            },
            SessionDraftAttachment {
                attachment_id: sha_b.clone(),
                asset_kind: AttachmentKind::Document,
                display_name: "deleted.pdf".to_owned(),
                mime_type: "application/pdf".to_owned(),
                byte_len: SafeU64::from_u32(12_345),
                width: None,
                height: None,
                preview_hash: None,
                folder_file_count: None,
                folder_truncated: false,
                missing: true,
                resend_token: None,
            },
        ],
        updated_at_ms: ts,
        revision: SafeU64::ZERO,
        writer_window_id: String::new(),
    };
    let draft_resp_wire = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-draft-hit"),
        result: QueryResponse::SessionDraft {
            draft: Some(populated_draft),
        },
    })?;
    assert!(draft_resp_wire.contains(r#""missing":true"#));
    assert!(draft_resp_wire.contains(r#""resend_token":"tok_persisted_01""#));

    let save_cmd = ClientFrame::Command {
        request_id: RequestId::new("c-save-draft"),
        command: CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: session_id.clone(),
            text: "Investigate lock hierarchy".to_owned(),
            attachment_tokens: vec![AttachmentToken::new("tok_new_01")],
            retained_attachment_ids: vec![sha_a.clone()],
            stashed_text: Some("Stashed note".to_owned()),
            base_revision: None,
            window_id: None,
        },
    };
    let save_wire = roundtrip(&save_cmd)?;
    assert!(save_wire.contains(r#""op":"save_session_draft""#));
    assert!(!save_wire.contains("command_id"));

    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-save-draft"),
        result: CommandResponse::SessionDraftSaved {
            session_id: session_id.clone(),
            updated_at_ms: ts,
            attachment_count: 2,
            cleared: false,
            revision: SafeU64::from_u32(1),
            writer_window_id: String::new(),
        },
    })?;
    let cleared_wire = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-clear-draft"),
        result: CommandResponse::SessionDraftSaved {
            session_id: session_id.clone(),
            updated_at_ms: ts,
            attachment_count: 0,
            cleared: true,
            revision: SafeU64::from_u32(2),
            writer_window_id: String::new(),
        },
    })?;
    assert!(cleared_wire.contains(r#""cleared":true"#));

    // 5. Full-load 48 KiB combined text + 8 attachments stays strictly < 65,536 B UDS frame cap.
    let full_save_tokens = ClientFrame::Command {
        request_id: RequestId::new("c-save-draft-full-tokens"),
        command: CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: session_id.clone(),
            text: "a".repeat(MAX_SESSION_DRAFT_TEXT_BYTES),
            attachment_tokens: (0..MAX_SESSION_DRAFT_ATTACHMENTS)
                .map(|i| AttachmentToken::new(format!("tok_{i:02}_{}", "t".repeat(120))))
                .collect(),
            retained_attachment_ids: Vec::new(),
            stashed_text: Some(
                "b".repeat(MAX_SESSION_DRAFT_COMBINED_BYTES - MAX_SESSION_DRAFT_TEXT_BYTES),
            ),
            base_revision: None,
            window_id: None,
        },
    };
    let full_save_tokens_wire = roundtrip(&full_save_tokens)?;
    assert!(
        full_save_tokens_wire.len() < 65_536,
        "48 KiB full-load SaveSessionDraft (8 max tokens) frame = {} B must be < 65,536 B",
        full_save_tokens_wire.len()
    );

    let full_save_retained = ClientFrame::Command {
        request_id: RequestId::new("c-save-draft-full-retained"),
        command: CommandRequest::SaveSessionDraft {
            queued_messages: vec![],
            session_id: session_id.clone(),
            text: "a".repeat(MAX_SESSION_DRAFT_TEXT_BYTES),
            attachment_tokens: Vec::new(),
            retained_attachment_ids: (0..MAX_SESSION_DRAFT_ATTACHMENTS)
                .map(|i| format!("{i:064x}"))
                .collect(),
            stashed_text: Some(
                "b".repeat(MAX_SESSION_DRAFT_COMBINED_BYTES - MAX_SESSION_DRAFT_TEXT_BYTES),
            ),
            base_revision: None,
            window_id: None,
        },
    };
    let full_save_retained_wire = roundtrip(&full_save_retained)?;
    assert!(
        full_save_retained_wire.len() < 65_536,
        "48 KiB full-load SaveSessionDraft (8 retained SHAs) frame = {} B must be < 65,536 B",
        full_save_retained_wire.len()
    );

    let full_get_draft_resp = ServerFrame::QueryResult {
        request_id: RequestId::new("q-draft-full"),
        result: QueryResponse::SessionDraft {
            draft: Some(SessionDraft {
                queued_messages: vec![],
                session_id,
                text: "a".repeat(MAX_SESSION_DRAFT_TEXT_BYTES),
                stashed_text: Some(
                    "b".repeat(MAX_SESSION_DRAFT_COMBINED_BYTES - MAX_SESSION_DRAFT_TEXT_BYTES),
                ),
                attachments: (0..MAX_SESSION_DRAFT_ATTACHMENTS)
                    .map(|i| SessionDraftAttachment {
                        attachment_id: format!("{i:064x}"),
                        asset_kind: AttachmentKind::Image,
                        display_name: format!("screenshot_{i:02}.png"),
                        mime_type: "image/png".to_owned(),
                        byte_len: SafeU64::from_u32(1_048_576),
                        width: Some(1920),
                        height: Some(1080),
                        preview_hash: Some(Sha256Hex::new(sha_b.clone())),
                        folder_file_count: None,
                        folder_truncated: false,
                        missing: false,
                        resend_token: Some(AttachmentToken::new(format!(
                            "tok_{i:02}_{}",
                            "r".repeat(120)
                        ))),
                    })
                    .collect(),
                updated_at_ms: ts,
                revision: SafeU64::from_u32(3),
                writer_window_id: "win-1".to_owned(),
            }),
        },
    };
    let full_get_draft_wire = roundtrip(&full_get_draft_resp)?;
    assert!(
        full_get_draft_wire.len() < 65_536,
        "48 KiB full-load SessionDraft response frame = {} B must be < 65,536 B",
        full_get_draft_wire.len()
    );

    // 6. D15 SafeU64 overflow in new W33B fields fails closed.
    let overflow_mcp = format!(
        r#"{{
            "server_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e03",
            "name":"github-mcp",
            "server_fingerprint":"{sha_a}",
            "workspace_scope_id":null,
            "enabled":true,
            "shared_across_sessions":true,
            "state":{{"kind":"dormant"}},
            "cached_tool_count":0,
            "cached_tools":[],
            "idle_timeout_ms":300000,
            "scale_to_zero_remaining_ms":null,
            "observed_rss_bytes":0,
            "max_rss_bytes":268435456,
            "spawn_count":0,
            "secret_refs":[],
            "exposed_schema_bytes":9007199254740992
        }}"#
    );
    assert!(from_str::<McpServerSummary>(&overflow_mcp).is_err());

    let overflow_draft_saved = r#"{
        "op":"session_draft_saved",
        "session_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
        "updated_at_ms":9007199254740992,
        "attachment_count":0
    }"#;
    assert!(from_str::<CommandResponse>(overflow_draft_saved).is_err());

    let overflow_draft_att = format!(
        r#"{{
            "attachment_id":"{sha_a}",
            "asset_kind":"document",
            "display_name":"doc.txt",
            "mime_type":"text/plain",
            "byte_len":9007199254740992
        }}"#
    );
    assert!(from_str::<SessionDraftAttachment>(&overflow_draft_att).is_err());

    // 7. Exported TypeScript bindings include all Wave 3.3B symbols and fields.
    let ts_bindings = export_typescript()?;
    for symbol in [
        "export type GuardianVerdictKind =",
        "export type GuardianReviewSource =",
        "export type SessionDraftAttachment =",
        "export type SessionDraft =",
        "guardian_verdict?: GuardianVerdictKind | null;",
        "guardian_source?: GuardianReviewSource | null;",
        "guardian_risk_note?: string | null",
        "lazy_search_active?: boolean,",
        "exposed_schema_bytes?: SafeU64 | null,",
        "missing?: boolean,",
        "resend_token?: AttachmentToken | null,",
        r#"op: "get_session_draft""#,
        r#"op: "session_draft""#,
        r#"op: "save_session_draft""#,
        r#"op: "session_draft_saved""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing W33B symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn w34a_additive_protocol_roundtrip_bounds_and_zero_proxy() -> TestResult {
    let sha_a = Sha256Hex::new("a".repeat(64));
    let sha_b = Sha256Hex::new("b".repeat(64));
    let sid_1 = SessionId::new("01960c1a-7b2e-7a11-8f30-bb2b3c4d5e01");
    let sid_2 = SessionId::new("01960c1a-7b2e-7a11-8f30-bb2b3c4d5e02");
    let scope_id = WorkspaceScopeId::new(format!("git-{}", "c".repeat(64)));
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-bb2b3c4d5e03");
    let backend_id = BackendId::new("01960c1a-7b2e-7a11-8f30-bb2b3c4d5e04");
    let receipt = ApprovalReceiptId::new("01960c1a-7b2e-7a11-8f30-bb2b3c4d5e05");

    // 1. Backwards-compatible minimal JSON decoding (optional fields omitted).
    let minimal_avail: AppUpdateAvailability = from_str(
        r#"{"current_version":"3.4.0","update_available":false,"min_protocol_version":1,"channel":"stable","checked_at_ms":1700000000000}"#,
    )?;
    assert_eq!(minimal_avail.latest_version, None);
    assert!(minimal_avail.release_notes.is_empty());
    assert!(!minimal_avail.blocked_rolled_back);

    let minimal_resume: UiResumeState = from_str(r#"{"updated_at_ms":1700000000100}"#)?;
    assert!(minimal_resume.open_session_ids.is_empty());
    assert_eq!(minimal_resume.active_session_id, None);
    assert_eq!(minimal_resume.split_session_id, None);

    let minimal_query_audit: QueryRequest = from_str(r#"{"op":"query_audit_log","limit":25}"#)?;
    assert_eq!(
        minimal_query_audit,
        QueryRequest::QueryAuditLog {
            filter: AuditLogFilter::default(),
            before_ms: None,
            limit: 25,
        }
    );

    let minimal_prepare: CommandRequest = from_str(&format!(
        r#"{{"op":"prepare_app_update_restart","target_version":"3.5.0","expected_sha256":"{sha_a}"}}"#
    ))?;
    assert!(matches!(
        minimal_prepare,
        CommandRequest::PrepareAppUpdateRestart {
            host_approval_receipt_id: None,
            ..
        }
    ));

    // 2. Roundtrip all W34A QueryRequest / QueryResponse / CommandRequest / CommandResponse / Stream frames.
    let queries = vec![
        QueryRequest::CheckAppUpdate,
        QueryRequest::GetUiResumeState,
        QueryRequest::RefreshQuotaWindows {
            backend_id: Some(backend_id.clone()),
        },
        QueryRequest::GetStorageSummary,
        QueryRequest::QueryAuditLog {
            filter: AuditLogFilter {
                category: Some(AuditEventCategory::AppUpgrade),
                session_id: Some(sid_1.clone()),
                search: Some("rollback".into()),
            },
            before_ms: Some(SafeU64::new(1_700_000_000_000)?),
            limit: MAX_AUDIT_LOG_PAGE_LIMIT,
        },
        QueryRequest::ExportConfigBackup,
        QueryRequest::PreviewConfigBackupImport {
            payload_json: r#"{"schema_version":1,"settings":{}}"#.into(),
            mode: ConfigImportMode::Merge,
        },
        QueryRequest::ScanEcosystemConfigs {
            workspace_scope_id: Some(scope_id.clone()),
        },
        QueryRequest::ListSlashCommands {
            workspace_scope_id: Some(scope_id.clone()),
            bot_id: Some(bot_id.clone()),
        },
    ];
    for q in &queries {
        let frame = ClientFrame::Query {
            request_id: RequestId::new("req-w34a-q"),
            query: q.clone(),
        };
        let wire = roundtrip(&frame)?;
        assert!(wire.len() < 65_536);
    }

    let summary = StorageSummary {
        total_bytes: SafeU64::new(10_485_760)?,
        reclaimable_bytes: SafeU64::new(2_097_152)?,
        daemon_rss_bytes: SafeU64::new(18_874_368)?,
        buckets: vec![StorageBucketUsage {
            kind: StorageBucketKind::Spool,
            bytes: SafeU64::new(2_097_152)?,
            file_count: 14,
            reclaimable_bytes: SafeU64::new(2_097_152)?,
        }],
        collected_at_ms: SafeU64::new(1_700_000_000_200)?,
    };

    let upgrade_status = UpgradeStatusSnapshot {
        current_version: "3.4.0".into(),
        phase: UpgradePhase::StagedVerified {
            target_version: "3.5.0".into(),
            binary_digest: sha_a.clone(),
        },
        trial_timeout_ms: SafeU64::from_u32(30_000),
        snapshot_precheck: None,
        updated_at_ms: SafeU64::new(1_700_000_000_300)?,
    };

    let query_responses = vec![
        QueryResponse::AppUpdateInfo {
            info: AppUpdateAvailability {
                current_version: "3.4.0".into(),
                latest_version: Some("3.5.0".into()),
                update_available: true,
                release_notes: vec!["Ed25519 hot upgrade".into()],
                published_at_ms: Some(SafeU64::new(1_700_000_000_000)?),
                payload_bytes: Some(SafeU64::new(42_000_000)?),
                payload_sha256: Some(sha_a.clone()),
                min_protocol_version: 1,
                channel: "stable".into(),
                blocked_rolled_back: false,
                checked_at_ms: SafeU64::new(1_700_000_000_100)?,
            },
        },
        QueryResponse::UiResumeState {
            state: UiResumeState {
                active_session_id: Some(sid_1.clone()),
                open_session_ids: vec![sid_1.clone(), sid_2.clone()],
                split_session_id: Some(sid_2.clone()),
                updated_at_ms: SafeU64::new(1_700_000_000_200)?,
            },
        },
        QueryResponse::StorageSummary {
            summary: summary.clone(),
        },
        QueryResponse::AuditLogPage {
            entries: vec![AuditLogEntry {
                entry_id: "audit-1".into(),
                category: AuditEventCategory::StorageCleanup,
                severity: NeedsYouSeverity::Info,
                session_id: None,
                title: "Cleaned spool cache".into(),
                detail: "Removed 14 spool files".into(),
                outcome: "succeeded".into(),
                created_at_ms: SafeU64::new(1_700_000_000_250)?,
            }],
            next_before_ms: Some(SafeU64::new(1_700_000_000_250)?),
            has_more: false,
        },
        QueryResponse::ConfigBackupExported {
            backup: ConfigBackupExport {
                schema_version: 1,
                exported_at_ms: SafeU64::new(1_700_000_000_260)?,
                checksum_sha256: sha_b.clone(),
                redacted: true,
                secret_fields_omitted: true,
                payload_json: r#"{"schema_version":1}"#.into(),
            },
        },
        QueryResponse::ConfigBackupPreview {
            preview: ConfigImportPreview {
                valid: true,
                settings_changes: 2,
                bots_added: 1,
                groups_added: 0,
                chains_added: 1,
                services_added: 0,
                requires_host_approval: true,
                warnings: vec!["autonomy raised".into()],
            },
        },
        QueryResponse::EcosystemScanResult {
            items: vec![EcosystemImportItem {
                item_id: "eco-1".into(),
                source: EcosystemSourceKind::ClaudeCode,
                kind: EcosystemItemKind::McpServer,
                name: "github".into(),
                diff_status: EcosystemDiffStatus::Conflict,
                redacted_secret_keys: vec!["GITHUB_TOKEN".into()],
                summary: "GitHub MCP server".into(),
            }],
            ai_conflict_hint: Some("Keep workspace entry".into()),
            scanned_at_ms: SafeU64::new(1_700_000_000_270)?,
        },
        QueryResponse::SlashCommandCatalog {
            commands: vec![SlashCommandEntry {
                command: "review".into(),
                source: SlashCommandSource::WorkspaceCommand,
                description: "Review staged diff".into(),
                argument_hint: Some("<branch>".into()),
                content_digest: sha_a.clone(),
                min_autonomy: AutonomyTier::L0,
            }],
        },
    ];
    for r in &query_responses {
        let frame = ServerFrame::QueryResult {
            request_id: RequestId::new("req-w34a-qr"),
            result: r.clone(),
        };
        let wire = roundtrip(&frame)?;
        assert!(wire.len() < 65_536);
    }

    let commands = vec![
        CommandRequest::SaveUiResumeState {
            state: UiResumeState {
                active_session_id: Some(sid_1.clone()),
                open_session_ids: vec![sid_1.clone()],
                split_session_id: None,
                updated_at_ms: SafeU64::new(1_700_000_000_300)?,
            },
        },
        CommandRequest::StartAppUpdateDownload {
            target_version: "3.5.0".into(),
            expected_sha256: sha_a.clone(),
        },
        CommandRequest::CancelAppUpdate,
        CommandRequest::PrepareAppUpdateRestart {
            target_version: "3.5.0".into(),
            expected_sha256: sha_a.clone(),
            host_approval_receipt_id: Some(receipt.clone()),
        },
        CommandRequest::CleanStorage {
            targets: vec![
                StorageCleanupTarget::SpoolCache,
                StorageCleanupTarget::OldSnapshots,
            ],
        },
        CommandRequest::ApplyConfigBackupImport {
            payload_json: r#"{"schema_version":1}"#.into(),
            mode: ConfigImportMode::ReplaceSettings,
            host_approval_receipt_id: Some(receipt.clone()),
        },
        CommandRequest::ApplyEcosystemImport {
            workspace_scope_id: Some(scope_id.clone()),
            selected_item_ids: vec!["eco-1".into()],
            overwrite_conflicts: true,
            host_approval_receipt_id: Some(receipt),
        },
        CommandRequest::ExpandSlashCommand {
            workspace_scope_id: Some(scope_id),
            bot_id: Some(bot_id),
            command: "review".into(),
            raw_arguments: "main".into(),
        },
    ];
    for c in &commands {
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-w34a-c"),
            command: c.clone(),
        };
        let wire = roundtrip(&frame)?;
        assert!(wire.len() < 65_536);
    }

    let command_responses = vec![
        CommandResponse::UiResumeStateSaved {
            updated_at_ms: SafeU64::new(1_700_000_000_301)?,
        },
        CommandResponse::AppUpdateDownloadStarted {
            target_version: "3.5.0".into(),
        },
        CommandResponse::AppUpdateCancelled {
            status: upgrade_status.clone(),
        },
        CommandResponse::AppUpdateRestartPrepared {
            target_version: "3.5.0".into(),
            binary_digest: sha_a.clone(),
            snapshot_precheck: UpgradeSnapshotPrecheckSummary {
                verified: true,
                main_db_bytes: SafeU64::new(1_048_576)?,
                required_disk_bytes: SafeU64::new(2_621_440)?,
                available_disk_bytes: SafeU64::new(100_000_000)?,
                main_sha256: Some(sha_b.clone()),
                has_wal_digest: true,
                has_shm_digest: true,
            },
        },
        CommandResponse::StorageCleaned {
            freed_bytes: SafeU64::new(2_097_152)?,
            removed_files: 14,
            summary,
        },
        CommandResponse::ConfigBackupImported {
            applied_settings: true,
            bots_imported: 1,
            groups_imported: 0,
            services_imported: 1,
        },
        CommandResponse::EcosystemImported {
            imported_count: 1,
            skipped_count: 0,
            pending_keychain_bindings: vec!["GITHUB_TOKEN".into()],
        },
        CommandResponse::SlashCommandExpanded {
            expanded_prompt: "Review diff against main".into(),
            command: "review".into(),
            content_digest: sha_a.clone(),
        },
    ];
    for r in &command_responses {
        let frame = ServerFrame::CommandAck {
            request_id: RequestId::new("req-w34a-ca"),
            result: r.clone(),
        };
        let wire = roundtrip(&frame)?;
        assert!(wire.len() < 65_536);
    }

    // 3. StreamTopic::AppUpdate -> StreamPayload::AppUpdateProgress roundtrip & Snapshot mode.
    assert_eq!(
        StreamTopic::AppUpdate.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );
    let sub = ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-app-update"),
        topic: StreamTopic::AppUpdate,
        since_seq: None,
    };
    roundtrip(&sub)?;
    let stream_ev = ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-app-update"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::AppUpdateProgress {
            event: AppUpdateProgressEvent {
                status: upgrade_status,
                downloaded_bytes: SafeU64::new(21_000_000)?,
                total_bytes: Some(SafeU64::new(42_000_000)?),
                timestamp_ms: SafeU64::new(1_700_000_000_400)?,
            },
        },
    };
    let stream_wire = roundtrip(&stream_ev)?;
    assert!(stream_wire.len() < 65_536);

    // 4. Max-bound wire budget checks (< 64 KiB UDS frame limit).
    let max_open: Vec<SessionId> = (0..MAX_UI_RESUME_OPEN_SESSIONS)
        .map(|i| SessionId::new(format!("01960c1a-7b2e-7a11-8f30-bb2b3c4d{:04x}", i)))
        .collect();
    let max_resume = UiResumeState {
        active_session_id: max_open.first().cloned(),
        open_session_ids: max_open,
        split_session_id: None,
        updated_at_ms: SafeU64::new(1_700_000_000_500)?,
    };
    let max_resume_json = roundtrip(&max_resume)?;
    assert!(max_resume_json.len() <= MAX_UI_RESUME_STATE_BYTES);

    let max_backup_frame = ServerFrame::QueryResult {
        request_id: RequestId::new("req-backup-max"),
        result: QueryResponse::ConfigBackupExported {
            backup: ConfigBackupExport {
                schema_version: 1,
                exported_at_ms: SafeU64::new(1_700_000_000_600)?,
                checksum_sha256: sha_b,
                redacted: true,
                secret_fields_omitted: true,
                payload_json: "x".repeat(MAX_CONFIG_BACKUP_PAYLOAD_BYTES),
            },
        },
    };
    let max_backup_wire = roundtrip(&max_backup_frame)?;
    assert!(
        max_backup_wire.len() < 56 * 1024,
        "44 KiB ConfigBackupExport frame = {} B must stay < 56 KiB",
        max_backup_wire.len()
    );

    let max_slash_frame = ServerFrame::CommandAck {
        request_id: RequestId::new("req-slash-max"),
        result: CommandResponse::SlashCommandExpanded {
            expanded_prompt: "y".repeat(MAX_SLASH_COMMAND_EXPANDED_BYTES),
            command: "review".into(),
            content_digest: sha_a,
        },
    };
    let max_slash_wire = roundtrip(&max_slash_frame)?;
    assert!(max_slash_wire.len() < 65_536);

    // 5. D15 SafeU64 overflow fails closed.
    assert!(from_str::<UiResumeState>(r#"{"updated_at_ms":9007199254740992}"#).is_err());
    assert!(
        from_str::<QueryRequest>(
            r#"{"op":"query_audit_log","before_ms":9007199254740992,"limit":10}"#
        )
        .is_err()
    );

    // 6. Exported TypeScript bindings include all W34A symbols and strictly zero `proxy`.
    let ts_bindings = export_typescript()?;
    assert!(
        !ts_bindings.to_ascii_lowercase().contains("proxy"),
        "D41 protocol contract forbids any proxy fields"
    );
    for symbol in [
        "export type AppUpdateAvailability =",
        "export type AppUpdateProgressEvent =",
        "export type UiResumeState =",
        "export type StorageBucketKind =",
        "export type StorageBucketUsage =",
        "export type StorageCleanupTarget =",
        "export type StorageSummary =",
        "export type AuditEventCategory =",
        "export type AuditLogFilter =",
        "export type AuditLogEntry =",
        "export type ConfigBackupExport =",
        "export type ConfigImportMode =",
        "export type ConfigImportPreview =",
        "export type EcosystemSourceKind =",
        "export type EcosystemItemKind =",
        "export type EcosystemDiffStatus =",
        "export type EcosystemImportItem =",
        "export type SlashCommandSource =",
        "export type SlashCommandEntry =",
        r#"op: "check_app_update""#,
        r#"op: "get_ui_resume_state""#,
        r#"op: "refresh_quota_windows""#,
        r#"op: "get_storage_summary""#,
        r#"op: "query_audit_log""#,
        r#"op: "export_config_backup""#,
        r#"op: "preview_config_backup_import""#,
        r#"op: "scan_ecosystem_configs""#,
        r#"op: "list_slash_commands""#,
        r#"op: "save_ui_resume_state""#,
        r#"op: "start_app_update_download""#,
        r#"op: "cancel_app_update""#,
        r#"op: "prepare_app_update_restart""#,
        r#"op: "clean_storage""#,
        r#"op: "apply_config_backup_import""#,
        r#"op: "apply_ecosystem_import""#,
        r#"op: "expand_slash_command""#,
        r#"kind: "app_update""#,
        r#"channel: "app_update_progress""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing W34A symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn w34b_voice_stt_and_active_runs_contracts_compat_and_bounds() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MIN_SUPPORTED_PROTOCOL_VERSION, 1);
    assert_eq!(MAX_VOICE_AUDIO_BYTES, 10 * 1024 * 1024);
    assert_eq!(MAX_VOICE_DURATION_MS, 300_000);
    assert_eq!(MAX_VOICE_CUSTOM_HOTWORDS, 50);
    assert_eq!(MAX_VOICE_HOTWORD_BYTES, 64);
    assert_eq!(MAX_VOICE_TRANSCRIPT_BYTES, 16 * 1024);
    assert_eq!(MAX_ACTIVE_RUNS, 64);
    assert_eq!(MAX_ACTIVE_RUNS_FRAME_BYTES, 16 * 1024);

    // 1. Legacy JSON & `{}` backward compatibility for AppSettings / AppSettingsPatch / VoiceSettings.
    let empty_settings: AppSettings = from_str("{}")?;
    assert_eq!(empty_settings, AppSettings::default());
    assert_eq!(empty_settings.voice, VoiceSettings::default());
    assert_eq!(empty_settings.voice.language_hint, "auto");
    assert_eq!(empty_settings.voice.enabled_track, None);
    assert_eq!(empty_settings.voice.active_engine, None);
    assert!(empty_settings.voice.custom_hotwords.is_empty());
    assert!(!empty_settings.voice.ai_polish_enabled);

    let legacy_settings_without_voice = r#"{"default_autonomy_tier":"l1","close_to_tray":true}"#;
    let decoded_legacy: AppSettings = from_str(legacy_settings_without_voice)?;
    assert_eq!(decoded_legacy.voice, VoiceSettings::default());

    let empty_patch: AppSettingsPatch = from_str("{}")?;
    assert_eq!(empty_patch.voice, None);

    let empty_voice: VoiceSettings = from_str("{}")?;
    assert_eq!(empty_voice, VoiceSettings::default());

    let populated_voice = VoiceSettings {
        enabled_track: Some(VoiceTrack::Local),
        active_engine: Some(SttEngineId::SenseVoiceSmallLocal),
        language_hint: "zh-CN".to_owned(),
        custom_hotwords: vec!["Hexagon".to_owned(), "Tauri".to_owned()],
        ai_polish_enabled: true,
    };
    let voice_wire = roundtrip(&populated_voice)?;
    assert!(voice_wire.contains(r#""enabled_track":"local""#));
    assert!(voice_wire.contains(r#""active_engine":"sense_voice_small_local""#));
    let _ = roundtrip(&AppSettings {
        voice: populated_voice.clone(),
        ..AppSettings::default()
    })?;
    let _ = roundtrip(&AppSettingsPatch {
        voice: Some(populated_voice),
        ..AppSettingsPatch::default()
    })?;

    // 2. AttachmentPurpose::VoiceAudio + all SttEngineId & VoiceTrack variants.
    let purpose_wire = roundtrip(&AttachmentPurpose::VoiceAudio)?;
    assert_eq!(purpose_wire, r#""voice_audio""#);
    for (engine, track) in [
        (SttEngineId::SenseVoiceSmallLocal, VoiceTrack::Local),
        (SttEngineId::WhisperLargeV3TurboLocal, VoiceTrack::Local),
        (SttEngineId::AppleSpeechAnalyzer, VoiceTrack::Local),
        (SttEngineId::GroqWhisperTurbo, VoiceTrack::Cloud),
        (SttEngineId::BailianAsr, VoiceTrack::Cloud),
        (SttEngineId::OpenAiTranscribe, VoiceTrack::Cloud),
        (SttEngineId::DoubaoAsr, VoiceTrack::Cloud),
    ] {
        assert_eq!(engine.track(), track);
        let _ = roundtrip(&engine)?;
    }

    let phases = [
        SttModelDownloadPhase::NotInstalled,
        SttModelDownloadPhase::Downloading {
            downloaded_bytes: SafeU64::new(12_000_000)?,
            total_bytes: Some(SafeU64::new(240_000_000)?),
        },
        SttModelDownloadPhase::Verifying,
        SttModelDownloadPhase::Ready {
            installed_bytes: SafeU64::new(240_000_000)?,
        },
        SttModelDownloadPhase::Failed {
            reason: "checksum mismatch".to_owned(),
        },
    ];
    for phase in &phases {
        let _ = roundtrip(phase)?;
    }

    let model_status = SttModelStatus {
        engine_id: SttEngineId::SenseVoiceSmallLocal,
        display_name: "SenseVoice Small (Local)".to_owned(),
        approx_bytes: SafeU64::new(240_000_000)?,
        phase: SttModelDownloadPhase::Ready {
            installed_bytes: SafeU64::new(240_000_000)?,
        },
        worker_warm: true,
        idle_unload_in_secs: Some(60),
        available_on_host: true,
    };

    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01");
    let scope_id = WorkspaceScopeId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e03");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e04");
    let group_id = GroupId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e05");
    let task_id = GroupTaskId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e06");

    let active_run = ActiveRunEntry {
        session_id: session_id.clone(),
        turn_id,
        bot_id,
        group_id: Some(group_id),
        group_task_id: Some(task_id),
        session_title: "Voice & Active Runs".to_owned(),
        current_tool_name: Some("run_shell".to_owned()),
        phase: ActiveRunPhase::ToolExecuting,
        started_at_ms: SafeU64::new(1_700_000_100_000)?,
        updated_at_ms: SafeU64::new(1_700_000_105_000)?,
        ttft_ms: None,
    };
    for phase in [
        ActiveRunPhase::Thinking,
        ActiveRunPhase::Streaming,
        ActiveRunPhase::ToolExecuting,
        ActiveRunPhase::WaitingApproval,
        ActiveRunPhase::Compacting,
    ] {
        let _ = roundtrip(&phase)?;
    }

    // 3. Full Query/Command/Stream frame roundtrips (< 64 KiB).
    for q in [QueryRequest::ListSttModels, QueryRequest::ListActiveRuns] {
        let wire = roundtrip(&ClientFrame::Query {
            request_id: RequestId::new("req-w34b-q"),
            query: q,
        })?;
        assert!(wire.len() < 65_536);
    }
    for qr in [
        QueryResponse::SttModelList {
            models: vec![model_status.clone()],
        },
        QueryResponse::ActiveRunList {
            runs: vec![active_run.clone()],
            snapshot_at_ms: SafeU64::new(1_700_000_105_100)?,
        },
    ] {
        let wire = roundtrip(&ServerFrame::QueryResult {
            request_id: RequestId::new("req-w34b-qr"),
            result: qr,
        })?;
        assert!(wire.len() < 65_536);
    }

    let commands = [
        CommandRequest::StartSttModelDownload {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        },
        CommandRequest::CancelSttModelDownload {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        },
        CommandRequest::DeleteSttModel {
            engine_id: SttEngineId::WhisperLargeV3TurboLocal,
        },
        CommandRequest::TranscribeVoice {
            audio_token: "voice_tok_01".to_owned(),
            session_id: Some(session_id),
            workspace_scope_id: Some(scope_id),
            engine_id: SttEngineId::SenseVoiceSmallLocal,
            language_hint: Some("zh-CN".to_owned()),
            ai_polish: true,
        },
        CommandRequest::CancelVoiceTranscription {
            audio_token: "voice_tok_01".to_owned(),
        },
    ];
    for c in &commands {
        let wire = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("req-w34b-c"),
            command: c.clone(),
        })?;
        assert!(wire.len() < 65_536);
    }

    let transcription = VoiceTranscriptionResult {
        raw_text: "hello hexagon".to_owned(),
        polished_text: Some("Hello, Hexagon.".to_owned()),
        used_polish: true,
        fallback_reason: None,
        engine_id: SttEngineId::SenseVoiceSmallLocal,
        duration_ms: SafeU64::new(3_400)?,
        latency_ms: SafeU64::new(420)?,
    };
    let command_responses = [
        CommandResponse::SttModelDownloadStarted {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        },
        CommandResponse::SttModelDownloadCancelled {
            engine_id: SttEngineId::SenseVoiceSmallLocal,
        },
        CommandResponse::SttModelDeleted {
            engine_id: SttEngineId::WhisperLargeV3TurboLocal,
            freed_bytes: SafeU64::new(800_000_000)?,
        },
        CommandResponse::VoiceTranscribed {
            result: transcription,
        },
        CommandResponse::VoiceTranscriptionCancelled,
    ];
    for cr in &command_responses {
        let wire = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("req-w34b-cr"),
            result: cr.clone(),
        })?;
        assert!(wire.len() < 65_536);
    }

    assert_eq!(
        StreamTopic::SttModelDownload.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );
    assert_eq!(
        StreamTopic::ActiveRuns.delivery_mode(),
        StreamDeliveryMode::Snapshot
    );
    for topic in [StreamTopic::SttModelDownload, StreamTopic::ActiveRuns] {
        let _ = roundtrip(&ClientFrame::Subscribe {
            subscription_id: SubscriptionId::new("sub-w34b"),
            topic,
            since_seq: None,
        })?;
    }
    for payload in [
        StreamPayload::SttModelProgress {
            status: model_status,
        },
        StreamPayload::ActiveRunsChanged {
            runs: vec![active_run],
            snapshot_at_ms: SafeU64::new(1_700_000_105_200)?,
        },
    ] {
        let wire = roundtrip(&ServerFrame::StreamEvent {
            subscription_id: SubscriptionId::new("sub-w34b"),
            daemon_instance_epoch: SafeU64::from_u32(1),
            seq: SafeU64::from_u32(1),
            payload,
        })?;
        assert!(wire.len() < 65_536);
    }

    // 4. Max-bound transcript wire size (< 64 KiB) & SafeU64 overflow rejection.
    let max_transcript_frame = ServerFrame::CommandAck {
        request_id: RequestId::new("req-voice-max"),
        result: CommandResponse::VoiceTranscribed {
            result: VoiceTranscriptionResult {
                raw_text: "a".repeat(MAX_VOICE_TRANSCRIPT_BYTES),
                polished_text: Some("b".repeat(MAX_VOICE_TRANSCRIPT_BYTES)),
                used_polish: true,
                fallback_reason: None,
                engine_id: SttEngineId::GroqWhisperTurbo,
                duration_ms: SafeU64::new(MAX_VOICE_DURATION_MS)?,
                latency_ms: SafeU64::from_u32(1_200),
            },
        },
    };
    let max_transcript_wire = roundtrip(&max_transcript_frame)?;
    assert!(
        max_transcript_wire.len() < 65_536,
        "max VoiceTranscribed frame must stay < 64 KiB, got {} B",
        max_transcript_wire.len()
    );

    assert!(
        from_str::<SttModelDownloadPhase>(r#"{"kind":"ready","installed_bytes":9007199254740992}"#)
            .is_err()
    );
    assert!(
        from_str::<QueryResponse>(
            r#"{"op":"active_run_list","runs":[],"snapshot_at_ms":9007199254740992}"#
        )
        .is_err()
    );

    // 5. TypeScript bindings contain all W34B symbols and zero `proxy`.
    let ts_bindings = export_typescript()?;
    assert!(
        !ts_bindings.to_ascii_lowercase().contains("proxy"),
        "D41 protocol contract forbids any proxy fields"
    );
    for symbol in [
        "export type VoiceTrack =",
        "export type SttEngineId =",
        "export type SttModelDownloadPhase =",
        "export type SttModelStatus =",
        "export type VoiceSettings =",
        "export type VoiceTranscriptionResult =",
        "export type ActiveRunPhase =",
        "export type ActiveRunEntry =",
        r#""voice_audio""#,
        r#"op: "list_stt_models""#,
        r#"op: "list_active_runs""#,
        r#"op: "stt_model_list""#,
        r#"op: "active_run_list""#,
        r#"op: "start_stt_model_download""#,
        r#"op: "cancel_stt_model_download""#,
        r#"op: "delete_stt_model""#,
        r#"op: "transcribe_voice""#,
        r#"op: "cancel_voice_transcription""#,
        r#"op: "stt_model_download_started""#,
        r#"op: "stt_model_download_cancelled""#,
        r#"op: "stt_model_deleted""#,
        r#"op: "voice_transcribed""#,
        r#"op: "voice_transcription_cancelled""#,
        r#"kind: "stt_model_download""#,
        r#"kind: "active_runs""#,
        r#"channel: "stt_model_progress""#,
        r#"channel: "active_runs_changed""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing W34B symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn ade_p0_contracts_compat_bounds_and_zero_proxy() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MIN_SUPPORTED_PROTOCOL_VERSION, 1);
    assert_eq!(MAX_CHUNKED_FILE_BYTES, 2_097_152);
    assert_eq!(MAX_FILE_CHUNK_BYTES, 32_768);
    assert_eq!(MAX_FILE_CHUNK_BASE64_BYTES, 43_692);
    assert_eq!(MAX_UDS_FRAME_BYTES, 65_536);
    assert_eq!(MAX_PTY_INPUT_BYTES, 16_384);
    assert_eq!(MAX_GITHUB_CHECK_LOG_BYTES, 16_384);
    assert_eq!(MAX_GITHUB_AUTO_FIX_ATTEMPTS, 2);
    assert_eq!(MAX_MANAGED_PROCESSES_PER_SESSION, 4);
    assert_eq!(MAX_MANAGED_PROCESS_LOG_RING_BYTES, 262_144);
    assert_eq!(MAX_MANAGED_PROCESS_LOG_READ_BYTES, 16_384);

    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e10");
    let scope_id = WorkspaceScopeId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e11");
    let worktree_id = WorktreeId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e12");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e13");
    let plan_id = ProposedPlanId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e14");
    let receipt_id = ApprovalReceiptId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e15");
    let upload_id = WorkspaceUploadId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e16");
    let proc_id = ManagedProcessId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e17");
    let sha_a = Sha256Hex::new("a".repeat(64));
    let sha_b = Sha256Hex::new("b".repeat(64));
    let ts = SafeU64::new(1_765_700_000_000)?;
    let account_scope = ScmAccountScope {
        host: "github.com".to_owned(),
        account_id: "acct-1".to_owned(),
    };

    // 1. Legacy JSON backward compatibility (`#[serde(default)]` additive fields omitted).
    let legacy_check_run: GitHubCheckRunSummary = from_str(
        r#"{"run_id":9001,"pipeline_id":"ci","trigger_event":"pull_request","check_name":"lint","attempt":1,"started_at_ms":1765700000000,"status":"completed"}"#,
    )?;
    assert_eq!(legacy_check_run.conclusion, None);
    let legacy_check_json = roundtrip(&legacy_check_run)?;
    assert!(!legacy_check_json.contains("conclusion"));

    let legacy_pty: PtySessionSummary = from_str(
        r#"{"pty_session_id":"p-1","session_id":null,"workspace_scope_id":null,"dimensions":{"cols":80,"rows":24},"state":"running","started_at_ms":1765700000000}"#,
    )?;
    assert_eq!(legacy_pty.title, None);
    assert!(!legacy_pty.raw_ansi);
    let legacy_pty_json = roundtrip(&legacy_pty)?;
    assert!(!legacy_pty_json.contains("\"title\""));

    let interactive_pty = PtySessionSummary {
        title: Some("zsh · dev".to_owned()),
        raw_ansi: true,
        ..legacy_pty
    };
    let interactive_pty_json = roundtrip(&interactive_pty)?;
    assert!(interactive_pty_json.contains("\"raw_ansi\":true"));

    let legacy_memory: MemoryEntry = from_str(
        r#"{"memory_id":"m-1","scope":{"kind":"user_preference"},"kind":"convention","source":"manual","content":"Use cargo test","provenance":null,"confidence":1.0,"pinned":true,"supersedes":null,"tombstoned_at_ms":null,"undo_deadline_ms":null,"created_at_ms":10,"updated_at_ms":20}"#,
    )?;
    assert_eq!(legacy_memory.source_turn_id, None);
    let turn_memory = MemoryEntry {
        source_turn_id: Some(turn_id),
        ..legacy_memory
    };
    let turn_memory_json = roundtrip(&turn_memory)?;
    assert!(turn_memory_json.contains("source_turn_id"));

    let legacy_review: CommandRequest = from_str(
        r#"{"op":"review_proposed_plan","session_id":"s-1","plan_id":"p-1","approved":true,"revision_note":null}"#,
    )?;
    assert!(matches!(
        legacy_review,
        CommandRequest::ReviewProposedPlan {
            transition_to_mode: None,
            host_approval_receipt_id: None,
            ..
        }
    ));
    let mode_review = CommandRequest::ReviewProposedPlan {
        session_id: session_id.clone(),
        plan_id: plan_id.clone(),
        approved: true,
        revision_note: None,
        transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
        host_approval_receipt_id: Some(receipt_id.clone()),
    };
    let mode_review_json = roundtrip(&mode_review)?;
    assert!(mode_review_json.contains("\"transition_to_mode\":\"workspace_auto\""));
    assert!(mode_review_json.contains("\"host_approval_receipt_id\""));

    let legacy_plan_card: ProposedPlanCard = from_str(
        r#"{"plan_id":"p-legacy","session_id":"s-1","turn_id":null,"title":"Legacy Plan","steps":[{"step_id":"s1","summary":"Read repo","completed":true}],"status":"approved","revision_note":null,"created_at_ms":10,"updated_at_ms":20}"#,
    )?;
    assert_eq!(legacy_plan_card.workspace_scope_id, None);
    assert_eq!(legacy_plan_card.steps[0].evidence_summary, None);
    let legacy_plan_json = roundtrip(&legacy_plan_card)?;
    assert!(!legacy_plan_json.contains("workspace_scope_id"));
    assert!(!legacy_plan_json.contains("evidence_summary"));

    let enriched_plan_card = ProposedPlanCard {
        plan_id,
        session_id: session_id.clone(),
        turn_id: None,
        title: "Anchored Plan".to_owned(),
        steps: vec![ProposedPlanStep {
            step_id: "s1".to_owned(),
            summary: "Run tests".to_owned(),
            completed: true,
            evidence_summary: Some("cargo test exit 0".to_owned()),
        }],
        status: ProposedPlanStatus::Approved,
        revision_note: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        workspace_scope_id: Some(scope_id.clone()),
    };
    let enriched_plan_json = roundtrip(&enriched_plan_card)?;
    assert!(enriched_plan_json.contains("\"workspace_scope_id\""));
    assert!(enriched_plan_json.contains("\"evidence_summary\":\"cargo test exit 0\""));

    // 2. All 9 `CheckRunConclusion` states roundtrip with exact snake_case tags.
    let all_conclusions = [
        (CheckRunConclusion::Success, "\"success\""),
        (CheckRunConclusion::Failure, "\"failure\""),
        (CheckRunConclusion::Neutral, "\"neutral\""),
        (CheckRunConclusion::Cancelled, "\"cancelled\""),
        (CheckRunConclusion::TimedOut, "\"timed_out\""),
        (CheckRunConclusion::ActionRequired, "\"action_required\""),
        (CheckRunConclusion::Skipped, "\"skipped\""),
        (CheckRunConclusion::Stale, "\"stale\""),
        (CheckRunConclusion::Unknown, "\"unknown\""),
    ];
    for (conclusion, expected_json) in all_conclusions {
        let encoded = roundtrip(&conclusion)?;
        assert_eq!(encoded, expected_json);
        let summary = GitHubCheckRunSummary {
            run_id: SafeU64::from_u32(42),
            pipeline_id: "ci".to_owned(),
            trigger_event: "pull_request".to_owned(),
            check_name: "unit".to_owned(),
            attempt: 1,
            started_at_ms: ts,
            status: CheckRunStatus::Completed,
            conclusion: Some(conclusion),
        };
        let _ = roundtrip(&summary)?;
    }

    // 3. P0-8 GitHub closure, P0-10 2 MiB chunked IDE, and P0-3 Managed Dev Server roundtrips.
    let queries = [
        QueryRequest::ResolveWorkspaceGitRemote {
            workspace_scope_id: scope_id.clone(),
        },
        QueryRequest::FetchGitHubFailedCheckLogs {
            account_scope: account_scope.clone(),
            repository: "acme/web".to_owned(),
            run_id: SafeU64::from_u32(77),
            max_bytes: Some(MAX_GITHUB_CHECK_LOG_BYTES),
        },
        QueryRequest::ReadWorkspaceFileChunk {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/app.tsx".to_owned(),
            offset_bytes: SafeU64::ZERO,
            max_bytes: MAX_FILE_CHUNK_BYTES,
        },
        QueryRequest::ListManagedProcesses {
            session_id: session_id.clone(),
        },
        QueryRequest::ReadManagedProcessLog {
            session_id: session_id.clone(),
            proc_id: proc_id.clone(),
            cursor: SafeU64::ZERO,
            max_bytes: Some(MAX_MANAGED_PROCESS_LOG_READ_BYTES),
        },
        QueryRequest::ListManagedPorts {
            session_id: session_id.clone(),
        },
    ];
    for q in &queries {
        let wire = roundtrip(&ClientFrame::Query {
            request_id: RequestId::new("req-ade-p0-q"),
            query: q.clone(),
        })?;
        assert!(wire.len() <= MAX_UDS_FRAME_BYTES);
    }

    let managed_proc = ManagedProcessSummary {
        proc_id: proc_id.clone(),
        session_id: session_id.clone(),
        workspace_scope_id: scope_id.clone(),
        run_ref_id: "runref-01".to_owned(),
        command_preview: "npm run dev".to_owned(),
        cwd_rel: Some("ui".to_owned()),
        status: ManagedProcessStatus::Ready,
        port_hint: Some(5173),
        listening_ports: vec![5173],
        exit_code: None,
        started_at_ms: ts,
        updated_at_ms: ts,
    };
    for status in [
        ManagedProcessStatus::Starting,
        ManagedProcessStatus::Running,
        ManagedProcessStatus::Ready,
        ManagedProcessStatus::Stopping,
        ManagedProcessStatus::Exited,
        ManagedProcessStatus::Failed,
        ManagedProcessStatus::Terminated,
    ] {
        let _ = roundtrip(&status)?;
    }

    let query_responses = [
        QueryResponse::WorkspaceGitRemote {
            workspace_scope_id: scope_id.clone(),
            remote: Some(GitRemoteInfo {
                host: "github.com".to_owned(),
                owner: "acme".to_owned(),
                repo: "web".to_owned(),
                remote_name: "origin".to_owned(),
            }),
        },
        QueryResponse::GitHubFailedCheckLogs {
            account_scope: account_scope.clone(),
            repository: "acme/web".to_owned(),
            run_id: SafeU64::from_u32(77),
            log_excerpt: "error[E0308]: mismatched types".to_owned(),
            truncated: false,
            redacted: true,
            fetched_at_ms: ts,
        },
        QueryResponse::WorkspaceFileChunk {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/app.tsx".to_owned(),
            chunk_base64: "QQ==".to_owned(),
            offset_bytes: SafeU64::ZERO,
            chunk_bytes: 1,
            total_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES)?,
            sha256: sha_a.clone(),
            eof: false,
        },
        QueryResponse::ManagedProcessList {
            session_id: session_id.clone(),
            processes: vec![managed_proc.clone()],
            max_per_session: MAX_MANAGED_PROCESSES_PER_SESSION,
        },
        QueryResponse::ManagedProcessLog {
            session_id: session_id.clone(),
            proc_id: proc_id.clone(),
            cursor: SafeU64::ZERO,
            next_cursor: SafeU64::from_u32(128),
            dropped_bytes: SafeU64::ZERO,
            log_chunk: "VITE ready on http://localhost:5173\n".to_owned(),
            redacted: true,
            eof: false,
        },
        QueryResponse::ManagedPortList {
            session_id: session_id.clone(),
            ports: vec![ManagedPortSummary {
                port: 5173,
                host: "127.0.0.1".to_owned(),
                protocol: "tcp".to_owned(),
                session_id: session_id.clone(),
                proc_id: Some(proc_id.clone()),
                run_ref_id: Some("runref-01".to_owned()),
                observed_at_ms: ts,
            }],
            scanned_at_ms: ts,
        },
    ];
    for qr in &query_responses {
        let wire = roundtrip(&ServerFrame::QueryResult {
            request_id: RequestId::new("req-ade-p0-qr"),
            result: qr.clone(),
        })?;
        assert!(wire.len() <= MAX_UDS_FRAME_BYTES);
    }

    // 4. Max-size 32 KiB Base64 chunk (32,768 raw B -> 43,691 'A' + '=' = 43,692 B) stays strictly beneath 64 KiB UDS frame limit.
    let mut max_chunk_b64 = "A".repeat(MAX_FILE_CHUNK_BASE64_BYTES - 1);
    max_chunk_b64.push('=');
    assert_eq!(max_chunk_b64.len(), MAX_FILE_CHUNK_BASE64_BYTES);
    let max_append_frame = ClientFrame::Command {
        request_id: RequestId::new("req-chunk-max"),
        command: CommandRequest::AppendWorkspaceFileChunk {
            session_id: session_id.clone(),
            upload_id: upload_id.clone(),
            offset_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES - u64::from(MAX_FILE_CHUNK_BYTES))?,
            chunk_base64: max_chunk_b64.clone(),
        },
    };
    let max_append_wire = roundtrip(&max_append_frame)?;
    assert!(
        max_append_wire.len() < MAX_UDS_FRAME_BYTES,
        "max 32 KiB AppendWorkspaceFileChunk frame = {} B must stay < 64 KiB",
        max_append_wire.len()
    );

    let max_read_chunk_frame = ServerFrame::QueryResult {
        request_id: RequestId::new("req-read-chunk-max"),
        result: QueryResponse::WorkspaceFileChunk {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/large.ts".to_owned(),
            chunk_base64: max_chunk_b64,
            offset_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES - u64::from(MAX_FILE_CHUNK_BYTES))?,
            chunk_bytes: MAX_FILE_CHUNK_BYTES,
            total_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES)?,
            sha256: sha_a.clone(),
            eof: true,
        },
    };
    let max_read_chunk_wire = roundtrip(&max_read_chunk_frame)?;
    assert!(
        max_read_chunk_wire.len() < MAX_UDS_FRAME_BYTES,
        "max 32 KiB WorkspaceFileChunk frame = {} B must stay < 64 KiB",
        max_read_chunk_wire.len()
    );

    // 5. All new CommandRequest / CommandResponse variants roundtrip cleanly.
    let commands = [
        CommandRequest::CreateGitHubPullRequest {
            workspace_scope_id: scope_id.clone(),
            worktree_id: worktree_id.clone(),
            title: "feat: complete P0 closure".to_owned(),
            body: "Summary of verified changes.".to_owned(),
            base_branch: "main".to_owned(),
            draft: true,
            host_approval_receipt_id: Some(receipt_id),
        },
        CommandRequest::WatchGitHubPullRequest {
            session_id: session_id.clone(),
            account_scope: account_scope.clone(),
            repository: "acme/web".to_owned(),
            pr_number: SafeU64::from_u32(128),
            auto_fix_max_attempts: MAX_GITHUB_AUTO_FIX_ATTEMPTS,
        },
        CommandRequest::BeginWorkspaceFileWrite {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/large.ts".to_owned(),
            total_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES)?,
            expected_sha256: Some(sha_a.clone()),
        },
        CommandRequest::CommitWorkspaceFileWrite {
            session_id: session_id.clone(),
            upload_id: upload_id.clone(),
            expected_sha256: Some(sha_a.clone()),
            content_sha256: sha_b.clone(),
        },
        CommandRequest::StartManagedProcess {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            command: "npm run dev".to_owned(),
            ready_pattern: Some("Local:".to_owned()),
            port_hint: Some(5173),
            cwd_rel: Some("ui".to_owned()),
        },
        CommandRequest::StopManagedProcess {
            session_id: session_id.clone(),
            proc_id: proc_id.clone(),
        },
    ];
    for c in &commands {
        let wire = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("req-ade-p0-c"),
            command: c.clone(),
        })?;
        assert!(wire.len() <= MAX_UDS_FRAME_BYTES);
    }

    let command_responses = [
        CommandResponse::GitHubPullRequestCreated {
            workspace_scope_id: scope_id,
            worktree_id,
            repository: "acme/web".to_owned(),
            pr_number: SafeU64::from_u32(128),
            url: "https://github.com/acme/web/pull/128".to_owned(),
            head_ref: "feat/p0".to_owned(),
            base_ref: "main".to_owned(),
            draft: true,
            created_at_ms: ts,
        },
        CommandResponse::GitHubPullRequestWatched {
            session_id: session_id.clone(),
            account_scope,
            repository: "acme/web".to_owned(),
            pr_number: SafeU64::from_u32(128),
            auto_fix_max_attempts: MAX_GITHUB_AUTO_FIX_ATTEMPTS,
            watch_generation: SafeU64::from_u32(1),
            watched_at_ms: ts,
        },
        CommandResponse::WorkspaceFileWriteBegun {
            upload_id: upload_id.clone(),
            max_chunk_bytes: MAX_FILE_CHUNK_BYTES,
            expires_at_ms: ts,
        },
        CommandResponse::WorkspaceFileChunkAppended {
            upload_id,
            received_bytes: SafeU64::from_u32(MAX_FILE_CHUNK_BYTES),
        },
        CommandResponse::WorkspaceFileWriteCommitted {
            rel_path: "src/large.ts".to_owned(),
            sha256: sha_b,
            bytes_written: SafeU64::new(MAX_CHUNKED_FILE_BYTES)?,
        },
        CommandResponse::ManagedProcessStarted {
            process: managed_proc,
            initial_log: "starting dev server...\n".to_owned(),
            ready: true,
        },
        CommandResponse::ManagedProcessStopped {
            session_id,
            proc_id,
            cleanup: ProcessCleanupStatus::Confirmed,
            stopped_at_ms: ts,
        },
    ];
    for cr in &command_responses {
        let wire = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("req-ade-p0-cr"),
            result: cr.clone(),
        })?;
        assert!(wire.len() <= MAX_UDS_FRAME_BYTES);
    }

    // 6. D15 SafeU64 overflow fails closed on new ADE-P0 frames.
    assert!(
        from_str::<QueryRequest>(
            r#"{"op":"fetch_git_hub_failed_check_logs","account_scope":{"host":"github.com","account_id":"a"},"repository":"o/r","run_id":9007199254740992}"#
        )
        .is_err()
    );
    assert!(
        from_str::<CommandRequest>(
            r#"{"op":"begin_workspace_file_write","session_id":"s","workspace_scope_id":"w","rel_path":"a.txt","total_bytes":9007199254740992}"#
        )
        .is_err()
    );

    // 7. TypeScript bindings contain all ADE-P0 symbols and strictly zero `proxy`.
    let ts_bindings = export_typescript()?;
    assert!(
        !ts_bindings.to_ascii_lowercase().contains("proxy"),
        "D41 protocol contract forbids any proxy fields"
    );
    for symbol in [
        "export type CheckRunConclusion =",
        "export type GitRemoteInfo =",
        "export type WorkspaceUploadId = string;",
        "export type ManagedProcessId = string;",
        "export type ManagedProcessStatus =",
        "export type ManagedProcessSummary =",
        "export type ManagedPortSummary =",
        r#"op: "resolve_workspace_git_remote""#,
        r#"op: "fetch_git_hub_failed_check_logs""#,
        r#"op: "read_workspace_file_chunk""#,
        r#"op: "list_managed_processes""#,
        r#"op: "read_managed_process_log""#,
        r#"op: "list_managed_ports""#,
        r#"op: "workspace_git_remote""#,
        r#"op: "git_hub_failed_check_logs""#,
        r#"op: "workspace_file_chunk""#,
        r#"op: "managed_process_list""#,
        r#"op: "managed_process_log""#,
        r#"op: "managed_port_list""#,
        r#"op: "create_git_hub_pull_request""#,
        r#"op: "watch_git_hub_pull_request""#,
        r#"op: "begin_workspace_file_write""#,
        r#"op: "append_workspace_file_chunk""#,
        r#"op: "commit_workspace_file_write""#,
        r#"op: "start_managed_process""#,
        r#"op: "stop_managed_process""#,
        r#"op: "git_hub_pull_request_created""#,
        r#"op: "git_hub_pull_request_watched""#,
        r#"op: "workspace_file_write_begun""#,
        r#"op: "workspace_file_chunk_appended""#,
        r#"op: "workspace_file_write_committed""#,
        r#"op: "managed_process_started""#,
        r#"op: "managed_process_stopped""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing ADE-P0 symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn w35_hiring_voice_contracts_compat_bounds_and_zero_proxy() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MAX_VOICE_SYNTH_PCM_BYTES, 24 * 1024);
    assert_eq!(MAX_VOICE_SYNTH_BASE64_BYTES, 32 * 1024);
    assert_eq!(MAX_VOICE_TTS_EVENT_BYTES, 256);
    assert_eq!(BARGE_IN_SHIELD_MS, 120);
    assert_eq!(SPEECH_OUT_IDLE_STOP_SECS, 30);
    assert_eq!(MAX_PERSONA_STYLE_BYTES, 1_024);
    assert_eq!(MIN_BOT_SPEECH_RATE, -50);
    assert_eq!(MAX_BOT_SPEECH_RATE, 100);
    assert_eq!(MIN_BOT_EMOTION_SCALE_TENTHS, 10);
    assert_eq!(MAX_BOT_EMOTION_SCALE_TENTHS, 15);
    assert_eq!(MAX_HIRING_SWAPS, 8);

    // 1. Pre-step W34B-DOUBAO-ASR-ENUM serde & track.
    assert_eq!(roundtrip(&SttEngineId::DoubaoAsr)?, r#""doubao_asr""#);
    assert_eq!(SttEngineId::DoubaoAsr.track(), VoiceTrack::Cloud);

    // 2. Bot backward-compat JSON without `persona` & AppSettings without `speech_output`.
    let legacy_bot_json = r#"{"bot_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e10","display_name":"Legacy","color_token":"accent","soul":{"markdown":"WorkSoul","soul_rev":1,"estimated_tokens":4,"updated_at_ms":100},"fallback_chain_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d5e11","tool_permissions":{"kind":"read_only"},"created_at_ms":100,"updated_at_ms":100}"#;
    let decoded_bot: Bot = from_str(legacy_bot_json)?;
    assert_eq!(decoded_bot.persona, None);
    let legacy_settings: AppSettings = from_str("{}")?;
    assert_eq!(
        legacy_settings.speech_output,
        SpeechOutputSettings::default()
    );
    assert!(legacy_settings.speech_output.allow_local_tts_fallback);

    // 3. PersonaOverlay 1024 B & BotVoiceProfile range validation.
    let valid_profile = BotVoiceProfile {
        tts_engine: TtsEngineId::DoubaoTts3,
        doubao_resource_id: Some(DoubaoTtsResourceId::SeedTts30),
        speaker_id: Some("zh_female_test_01".to_owned()),
        speech_rate: 10,
        loudness_rate: 0,
        emotion_scale_tenths: 12,
        tone_hint: Some("calm and concise".to_owned()),
    };
    assert!(valid_profile.validate());
    assert!(!TtsEngineId::DoubaoTts3.is_local());
    assert!(TtsEngineId::AppleSpeechSynthesizer.is_local());
    assert_eq!(
        DoubaoTtsResourceId::SeedTts30.wire_resource_id(),
        "seed-tts-3.0"
    );
    assert_eq!(
        DoubaoTtsResourceId::SeedTts20.wire_resource_id(),
        "seed-tts-2.0"
    );

    let mut bad_rate = valid_profile.clone();
    bad_rate.speech_rate = 101;
    assert!(!bad_rate.validate());
    let mut bad_rate_low = valid_profile.clone();
    bad_rate_low.speech_rate = -51;
    assert!(!bad_rate_low.validate());
    let mut bad_emotion_high = valid_profile.clone();
    bad_emotion_high.emotion_scale_tenths = 16;
    assert!(!bad_emotion_high.validate());
    let mut bad_emotion_low = valid_profile.clone();
    bad_emotion_low.emotion_scale_tenths = 9;
    assert!(!bad_emotion_low.validate());

    let valid_persona = PersonaOverlay {
        enabled: true,
        calm_mode: false,
        style_markdown: "x".repeat(MAX_PERSONA_STYLE_BYTES),
        voice_profile: Some(valid_profile.clone()),
        persona_rev: SafeU64::from_u32(1),
    };
    assert!(valid_persona.validate());
    let _ = roundtrip(&valid_persona)?;
    let mut oversized_persona = valid_persona.clone();
    oversized_persona.style_markdown = "x".repeat(MAX_PERSONA_STYLE_BYTES + 1);
    assert!(!oversized_persona.validate());

    // 4. VoiceSynthChunk size bounds (<= 24 KiB PCM / <= 32 KiB Base64).
    let valid_chunk = VoiceSynthChunk {
        session_id: "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e20".to_owned(),
        utterance_seq: SafeU64::from_u32(1),
        chunk_index: 0,
        is_final: false,
        sample_rate_hz: VOICE_SYNTH_SAMPLE_RATE_HZ,
        channels: VOICE_SYNTH_CHANNELS,
        bits_per_sample: VOICE_SYNTH_BITS_PER_SAMPLE,
        pcm_byte_len: MAX_VOICE_SYNTH_PCM_BYTES as u32,
        pcm_base64: "A".repeat(MAX_VOICE_SYNTH_BASE64_BYTES),
        diagnostic_code: None,
    };
    assert!(valid_chunk.validate_bounds());
    let chunk_wire = roundtrip(&valid_chunk)?;
    assert!(chunk_wire.len() < 65_536);

    let mut oversized_pcm = valid_chunk.clone();
    oversized_pcm.pcm_byte_len = (MAX_VOICE_SYNTH_PCM_BYTES + 2) as u32;
    assert!(!oversized_pcm.validate_bounds());
    let mut oversized_b64 = valid_chunk;
    oversized_b64.pcm_base64 = "A".repeat(MAX_VOICE_SYNTH_BASE64_BYTES + 4);
    assert!(!oversized_b64.validate_bounds());

    // 5. All W35 Query/Command/Stream frames roundtrip (< 64 KiB) + AppendOnlyLog delivery.
    let hiring_id = HiringId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e30");
    let candidate_id = HiringCandidateId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e31");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e32");
    let group_id = GroupId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e33");
    let scope_id = WorkspaceScopeId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e34");
    let turn_id = TurnId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e35");
    let cmd_id = CommandId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e36");
    let receipt_id = CredentialReceiptId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e37");
    let challenge_id = SpeechChallengeId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e38");
    let ts = SafeU64::new(1_765_800_000_000)?;

    let candidate = HiringCandidateProfile {
        candidate_id,
        ordinal: 1,
        display_name: "Lin".to_owned(),
        color_token: "accent".to_owned(),
        work_soul_summary: "Rust async and audio security reviewer".to_owned(),
        work_soul_markdown: "# WorkSoul\nReview async safety.".to_owned(),
        persona: Some(valid_persona.clone()),
        recommended_backend_id: None,
        recommended_model_id: Some("claude-sonnet-4-5".to_owned()),
        recommended_skills: vec!["security-review".to_owned()],
        recommended_mcp_servers: vec![],
    };
    let review = HiringPeerReviewEntry {
        reviewer_bot_id: bot_id.clone(),
        reviewer_name: "Senior Reviewer".to_owned(),
        verdict: HiringPeerVerdictKind::RecommendHire,
        summary: "Strong ownership of boundaries.".to_owned(),
        risk_points: vec!["Check latency under load".to_owned()],
        follow_up_questions: vec!["How do you prevent AEC feedback?".to_owned()],
        created_at_ms: ts,
    };
    let session = HiringSessionView {
        hiring_id: hiring_id.clone(),
        state: HiringState::Interviewing,
        role_intent: "Rust audio reviewer".to_owned(),
        workspace_scope_id: Some(scope_id.clone()),
        target_group_id: Some(group_id.clone()),
        prestudy_status: PreStudyStatus::Completed {
            scanned_files: 12,
            estimated_tokens: 4_200,
        },
        prestudy_summary: Some("Read core audio and wire modules.".to_owned()),
        current_candidate: Some(candidate.clone()),
        interview_turns: vec![HiringInterviewMessage {
            turn_id: turn_id.clone(),
            role: "user".to_owned(),
            text: "How would you handle barge-in?".to_owned(),
            interrupted: false,
            created_at_ms: ts,
        }],
        peer_reviews: vec![review.clone()],
        swap_count: 0,
        max_swaps: MAX_HIRING_SWAPS,
        negative_tags: vec![],
        offer_bot_id: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        expires_at_ms: SafeU64::new(ts.get() + 86_400_000)?,
    };
    let speech_cfg = SpeechConfigView {
        stt_provider_key_states: vec![SpeechProviderKeyEntry {
            provider: SpeechCredentialProvider::DoubaoSpeech,
            key_state: ServiceKeyState::Stored {
                fingerprint_redacted: "ref-0123456789ab".to_owned(),
            },
        }],
        tts_engine: Some(TtsEngineId::DoubaoTts3),
        doubao_config: DoubaoSpeechConfig {
            asr_resource_id: Some("volc.bigasr.auc_turbo".to_owned()),
            tts_resource_id: DoubaoTtsResourceId::SeedTts30,
            default_speaker_id: Some("zh_female_test_01".to_owned()),
            use_sse_fallback: false,
        },
        allow_local_tts_fallback: true,
    };

    for q in [
        QueryRequest::GetActiveHiringSession,
        QueryRequest::GetSpeechConfig,
    ] {
        let wire = roundtrip(&ClientFrame::Query {
            request_id: RequestId::new("req-w35-q"),
            query: q,
        })?;
        assert!(wire.len() < 65_536);
    }
    for qr in [
        QueryResponse::ActiveHiringSession {
            session: Some(Box::new(session.clone())),
        },
        QueryResponse::SpeechConfig {
            config: speech_cfg.clone(),
        },
    ] {
        let wire = roundtrip(&ServerFrame::QueryResult {
            request_id: RequestId::new("req-w35-qr"),
            result: qr,
        })?;
        assert!(wire.len() < 65_536);
    }

    let cmds = [
        CommandRequest::StartHiringSession {
            role_intent: "Rust audio reviewer".to_owned(),
            workspace_scope_id: Some(scope_id),
            target_group_id: Some(group_id.clone()),
            preferred_backend_id: None,
        },
        CommandRequest::SendInterviewTurn {
            hiring_id: hiring_id.clone(),
            text: "Explain stop-before-switch AEC.".to_owned(),
            voice_audio_token: None,
            speak_reply: true,
        },
        CommandRequest::SwapHiringCandidate {
            hiring_id: hiring_id.clone(),
            negative_tags: vec![CandidateRejectTag::TooVerbose],
            note: Some("Prefer tighter engineering answers".to_owned()),
        },
        CommandRequest::RequestHiringPeerReview {
            hiring_id: hiring_id.clone(),
            reviewer_bot_ids: vec![bot_id.clone()],
            focus_question: Some("Verify thread safety".to_owned()),
        },
        CommandRequest::ExtendHiringOffer {
            command_id: cmd_id,
            hiring_id: hiring_id.clone(),
            display_name: Some("Lin".to_owned()),
            work_soul_override: None,
            persona: Some(valid_persona.clone()),
            target_group_id: Some(group_id),
            fallback_chain_id: None,
            capability_overrides: vec![],
            import_interview_summary: true,
        },
        CommandRequest::CancelHiringSession {
            hiring_id: hiring_id.clone(),
            reason: HiringCancelReason::UserCancelled,
        },
        CommandRequest::UpdateBotPersona {
            bot_id: bot_id.clone(),
            expected_persona_rev: Some(SafeU64::from_u32(1)),
            persona: Some(valid_persona),
        },
        CommandRequest::PrepareSpeechCredential {
            provider: SpeechCredentialProvider::DoubaoSpeech,
        },
        CommandRequest::SaveSpeechConfig {
            receipt_id: Some(receipt_id.clone()),
            patch: SpeechConfigPatch {
                tts_engine: Some(TtsEngineId::DoubaoTts3),
                doubao_config: Some(speech_cfg.doubao_config.clone()),
                allow_local_tts_fallback: Some(true),
            },
        },
        CommandRequest::TestSpeechRoute {
            kind: SpeechRouteTestKind::Tts,
            tts_resource_id: Some(DoubaoTtsResourceId::SeedTts30),
            speaker_id: Some("zh_female_test_01".to_owned()),
        },
        CommandRequest::CancelVoiceSynthesis {
            session_id: hiring_id.as_str().to_owned(),
            utterance_seq: SafeU64::from_u32(4),
        },
    ];
    for c in &cmds {
        let wire = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("req-w35-c"),
            command: c.clone(),
        })?;
        assert!(wire.len() < 65_536);
    }

    let crs = [
        CommandResponse::HiringSessionUpdated {
            session: Box::new(session),
        },
        CommandResponse::InterviewTurnAccepted {
            hiring_id: hiring_id.clone(),
            turn_id: turn_id.clone(),
            utterance_seq: SafeU64::from_u32(1),
        },
        CommandResponse::HiringPeerReviewStarted {
            hiring_id: hiring_id.clone(),
            reviewer_count: 1,
        },
        CommandResponse::HiringOfferAccepted {
            bot: decoded_bot.clone(),
            group: None,
        },
        CommandResponse::HiringSessionClosed {
            hiring_id: hiring_id.clone(),
            reason: HiringCancelReason::UserCancelled,
        },
        CommandResponse::BotUpdated { bot: decoded_bot },
        CommandResponse::SpeechCredentialPrepared {
            challenge: SpeechCredentialChallenge {
                challenge_id,
                credential_receipt_id: receipt_id,
                provider: SpeechCredentialProvider::DoubaoSpeech,
                keychain_service: "dev.hexagon.daemon".to_owned(),
                expires_at_ms: SafeU64::new(ts.get() + 300_000)?,
            },
        },
        CommandResponse::SpeechConfigSaved { config: speech_cfg },
        CommandResponse::SpeechRouteTested {
            result: SpeechRouteProbeResult {
                kind: SpeechRouteTestKind::Tts,
                ok: false,
                diagnostic_code: SpeechDiagnosticCode::ResourceSpeakerMismatch,
                latency_ms: SafeU64::from_u32(180),
                summary: Some("Switch resource_id to seed-tts-2.0".to_owned()),
            },
        },
        CommandResponse::VoiceSynthesisCancelled {
            session_id: hiring_id.as_str().to_owned(),
            utterance_seq: SafeU64::from_u32(4),
        },
    ];
    for cr in &crs {
        let wire = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("req-w35-cr"),
            result: cr.clone(),
        })?;
        assert!(wire.len() < 65_536);
    }

    let topic = StreamTopic::Hiring {
        hiring_id: hiring_id.clone(),
    };
    assert_eq!(topic.delivery_mode(), StreamDeliveryMode::AppendOnlyLog);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-w35"),
        topic,
        since_seq: Some(SafeU64::ZERO),
    })?;
    for event in [
        HiringStreamEvent::PreStudyProgress {
            hiring_id: hiring_id.clone(),
            seq: SafeU64::from_u32(1),
            status: PreStudyStatus::Running {
                scanned_files: 4,
                elapsed_ms: SafeU64::from_u32(1_200),
            },
            step_label: "Cargo.toml".to_owned(),
        },
        HiringStreamEvent::CandidateReady {
            hiring_id: hiring_id.clone(),
            seq: SafeU64::from_u32(2),
            candidate: Box::new(candidate),
        },
        HiringStreamEvent::InterviewDelta {
            hiring_id: hiring_id.clone(),
            seq: SafeU64::from_u32(3),
            turn_id: turn_id.clone(),
            delta: "Stop engine before toggling voiceProcessing.".to_owned(),
        },
        HiringStreamEvent::PeerReviewVerdict {
            hiring_id: hiring_id.clone(),
            seq: SafeU64::from_u32(4),
            review,
        },
        HiringStreamEvent::TtsStateChanged {
            hiring_id: hiring_id.clone(),
            seq: SafeU64::from_u32(5),
            state: TtsStreamState::FallbackLocal {
                utterance_seq: SafeU64::from_u32(1),
                reason: "missing_cloud_key".to_owned(),
                fallback_text: Some("Using local speech synthesis.".to_owned()),
            },
        },
    ] {
        let wire = roundtrip(&ServerFrame::StreamEvent {
            subscription_id: SubscriptionId::new("sub-w35"),
            daemon_instance_epoch: SafeU64::from_u32(1),
            seq: SafeU64::from_u32(1),
            payload: StreamPayload::HiringEvent { event },
        })?;
        assert!(wire.len() < 65_536);
    }

    // 6. SafeU64 overflow rejection on W35 fields.
    assert!(
        from_str::<PersonaOverlay>(r#"{"enabled":true,"persona_rev":9007199254740992}"#).is_err()
    );
    assert!(
        from_str::<CommandRequest>(
            r#"{"op":"cancel_voice_synthesis","session_id":"s","utterance_seq":9007199254740992}"#
        )
        .is_err()
    );

    // 7. TypeScript export contains all W35 symbols & zero `proxy`.
    let ts_bindings = export_typescript()?;
    assert!(
        !ts_bindings.to_ascii_lowercase().contains("proxy"),
        "D41 protocol contract forbids any proxy fields"
    );
    for symbol in [
        r#""doubao_asr""#,
        "export type TtsEngineId =",
        "export type DoubaoTtsResourceId =",
        "export type SpeechDiagnosticCode =",
        "export type SpeechCredentialProvider =",
        "export type BotVoiceProfile =",
        "export type PersonaOverlay =",
        "export type SpeechConfigView =",
        "export type VoiceSynthChunk =",
        "export type HiringId = string;",
        "export type HiringState =",
        "export type PreStudyStatus =",
        "export type CandidateRejectTag =",
        "export type HiringCancelReason =",
        "export type HiringSessionView =",
        "export type HiringStreamEvent =",
        r#"op: "get_active_hiring_session""#,
        r#"op: "get_speech_config""#,
        r#"op: "start_hiring_session""#,
        r#"op: "send_interview_turn""#,
        r#"op: "swap_hiring_candidate""#,
        r#"op: "request_hiring_peer_review""#,
        r#"op: "extend_hiring_offer""#,
        r#"op: "cancel_hiring_session""#,
        r#"op: "update_bot_persona""#,
        r#"op: "prepare_speech_credential""#,
        r#"op: "save_speech_config""#,
        r#"op: "test_speech_route""#,
        r#"op: "cancel_voice_synthesis""#,
        r#"kind: "hiring""#,
        r#"channel: "hiring_event""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing W35 symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn d58_native_execution_mode_readiness_and_recovery_actions_roundtrip() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(
        NativeExecutionMode::default(),
        NativeExecutionMode::Tier2LocalLoginDirect
    );
    assert_eq!(
        AppSettings::default().native_execution_mode,
        NativeExecutionMode::Tier2LocalLoginDirect
    );
    assert_eq!(AppSettingsPatch::default().native_execution_mode, None);

    // 1. Legacy JSON backward-compatibility: missing native_execution_mode -> Tier2LocalLoginDirect.
    let legacy_settings: AppSettings = from_str(
        r#"{
            "default_autonomy_tier":"l1",
            "apfs_external_cache_enabled":false,
            "require_hook_sha256_verification":true,
            "anti_poisoning_guard_enabled":true,
            "update_check_cadence":"daily",
            "low_battery_guard_enabled":true,
            "completion_sound_enabled":true,
            "default_auto_compact_threshold_pct":80
        }"#,
    )?;
    assert_eq!(
        legacy_settings.native_execution_mode,
        NativeExecutionMode::Tier2LocalLoginDirect
    );
    assert_eq!(
        from_str::<AppSettings>("{}")?.native_execution_mode,
        NativeExecutionMode::Tier2LocalLoginDirect
    );
    assert_eq!(
        from_str::<AppSettingsPatch>("{}")?.native_execution_mode,
        None
    );

    // 2. Legacy AgentBackendStatus JSON without dispatch_readiness -> None.
    let legacy_backend_json = r#"{
        "backend_id":"01960c1a-7b2e-7a11-8f30-2a2b3c4d5e12",
        "host_id":{"kind":"local_host"},
        "display_name":"Agy",
        "kind":"acp",
        "capabilities":{"streaming":true,"native_tools":true,"mcp_injection":true,"session_resume":true,"multimodal_vision":true,"exact_usage_tokens":true,"quota_probe":true,"cua_compatible":false,"cancel_inflight":true},
        "orthogonal":{"installation":{"kind":"available","resolved_path":"/usr/local/bin/agy","version":"1.6.1","binary_fingerprint":null},"auth":"authenticated","protocol":{"kind":"acp"},"profile_name":null,"driver_version":"1.0","privilege_boundary":"local_user_privilege","inspected_at_ms":1765800100000},
        "ui_status":{"primary":"ready","sub_badges":[],"cooling_down_until_ms":null},
        "available_models":["gemini-4-neon"],
        "quota":null,
        "credential_handle_id":null
    }"#;
    let decoded_backend: AgentBackendStatus = from_str(legacy_backend_json)?;
    assert_eq!(decoded_backend.dispatch_readiness, None);

    // 3. NativeExecutionMode snake_case wire roundtrip.
    for (mode, expected_wire) in [
        (
            NativeExecutionMode::Tier1ZeroNetRelay,
            r#""tier1_zero_net_relay""#,
        ),
        (
            NativeExecutionMode::Tier2LocalLoginDirect,
            r#""tier2_local_login_direct""#,
        ),
    ] {
        assert_eq!(roundtrip(&mode)?, expected_wire);
    }

    // 4. BackendDispatchReadiness full snake_case wire roundtrip.
    for (readiness, expected_wire) in [
        (BackendDispatchReadiness::ReadyDirect, r#""ready_direct""#),
        (BackendDispatchReadiness::ReadyRelay, r#""ready_relay""#),
        (BackendDispatchReadiness::ReadyDemo, r#""ready_demo""#),
        (
            BackendDispatchReadiness::NeedsDirectOrRelay,
            r#""needs_direct_or_relay""#,
        ),
        (BackendDispatchReadiness::NeedsLogin, r#""needs_login""#),
        (BackendDispatchReadiness::NotInstalled, r#""not_installed""#),
        (
            BackendDispatchReadiness::QuotaExhausted,
            r#""quota_exhausted""#,
        ),
    ] {
        assert_eq!(roundtrip(&readiness)?, expected_wire);
        let mut backend = decoded_backend.clone();
        backend.dispatch_readiness = Some(readiness);
        let wire = roundtrip(&backend)?;
        assert!(wire.contains(expected_wire));
    }

    // 5. ErrorRecoveryAction D58 zero-arg variants wire roundtrip.
    for (action, expected_wire) in [
        (
            ErrorRecoveryAction::OpenPermissionsSettings,
            r#"{"kind":"open_permissions_settings"}"#,
        ),
        (
            ErrorRecoveryAction::BindWorkspace,
            r#"{"kind":"bind_workspace"}"#,
        ),
    ] {
        assert_eq!(roundtrip(&action)?, expected_wire);
        let err = ProtocolError::new(ErrorCode::PolicyHardRefusal, "tier1 native blocked")
            .with_recovery_action(action);
        let wire = roundtrip(&err)?;
        assert!(wire.contains(expected_wire));
    }

    // 6. Populated AppSettings & AppSettingsPatch roundtrip.
    let tier2_settings = AppSettings {
        native_execution_mode: NativeExecutionMode::Tier2LocalLoginDirect,
        ..AppSettings::default()
    };
    let settings_wire = roundtrip(&tier2_settings)?;
    assert!(settings_wire.contains(r#""native_execution_mode":"tier2_local_login_direct""#));

    let tier2_patch = AppSettingsPatch {
        native_execution_mode: Some(NativeExecutionMode::Tier2LocalLoginDirect),
        ..AppSettingsPatch::default()
    };
    let patch_wire = roundtrip(&tier2_patch)?;
    assert!(patch_wire.contains(r#""native_execution_mode":"tier2_local_login_direct""#));

    // 7. TypeScript export contains all D58 symbols.
    let ts_bindings = export_typescript()?;
    for symbol in [
        "export type NativeExecutionMode =",
        r#""tier1_zero_net_relay""#,
        r#""tier2_local_login_direct""#,
        "export type BackendDispatchReadiness =",
        r#""ready_direct""#,
        r#""ready_relay""#,
        r#""ready_demo""#,
        r#""needs_direct_or_relay""#,
        r#""needs_login""#,
        r#""not_installed""#,
        r#""quota_exhausted""#,
        r#"{ kind: "open_permissions_settings" }"#,
        r#"{ kind: "bind_workspace" }"#,
        "native_execution_mode",
        "dispatch_readiness",
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing D58 symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn d81_delete_speech_credential_wire_format_and_roundtrip() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);

    let providers = [
        (SpeechCredentialProvider::DoubaoSpeech, "doubao_speech"),
        (SpeechCredentialProvider::GroqStt, "groq_stt"),
        (SpeechCredentialProvider::BailianAsr, "bailian_asr"),
        (SpeechCredentialProvider::OpenAiSpeech, "open_ai_speech"),
        (SpeechCredentialProvider::ElevenLabs, "eleven_labs"),
    ];

    for (provider, wire_provider) in providers {
        let cmd = CommandRequest::DeleteSpeechCredential { provider };
        let cmd_wire = roundtrip(&cmd)?;
        assert_eq!(
            cmd_wire,
            format!(r#"{{"op":"delete_speech_credential","provider":"{wire_provider}"}}"#)
        );

        let frame_wire = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("req-d81-del-speech"),
            command: cmd,
        })?;
        assert!(frame_wire.contains(r#""op":"delete_speech_credential""#));
        assert!(frame_wire.len() < 65_536);
    }

    let config = SpeechConfigView {
        stt_provider_key_states: vec![SpeechProviderKeyEntry {
            provider: SpeechCredentialProvider::DoubaoSpeech,
            key_state: ServiceKeyState::Missing,
        }],
        tts_engine: None,
        doubao_config: DoubaoSpeechConfig::default(),
        allow_local_tts_fallback: true,
    };
    let resp = CommandResponse::SpeechCredentialDeleted {
        config: config.clone(),
    };
    let resp_wire = roundtrip(&resp)?;
    assert!(resp_wire.contains(r#""op":"speech_credential_deleted""#));
    assert!(resp_wire.contains(r#""config":{"#));

    let ack_wire = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("req-d81-del-speech"),
        result: resp,
    })?;
    assert!(ack_wire.contains(r#""op":"speech_credential_deleted""#));
    assert!(ack_wire.len() < 65_536);

    // Negative control: unknown provider value is rejected fail-closed.
    assert!(
        from_str::<CommandRequest>(
            r#"{"op":"delete_speech_credential","provider":"unknown_provider"}"#
        )
        .is_err()
    );

    let ts_bindings = export_typescript()?;
    for symbol in [
        r#"op: "delete_speech_credential""#,
        r#"op: "speech_credential_deleted""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing D81 symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn v38_git_ide_protocol_roundtrip_defaults_and_bounds() -> TestResult {
    assert_eq!(PROTOCOL_VERSION, 1);

    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e91");
    let scope_id = WorkspaceScopeId::new(format!("git-{}", "a".repeat(64)));
    let receipt_id = ApprovalReceiptId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e92");
    let sha = Sha256Hex::new("b".repeat(64));
    let ts = SafeU64::new(1_766_000_000_000)?;
    let batch_id = ImportBatchId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e93");

    // 1. Minimal legacy/default JSON deserialization (`#[serde(default)]` compatibility).
    let minimal_status: GitWorkingStatus = from_str(&format!(
        r#"{{"workspace_scope_id":"{}"}}"#,
        scope_id.as_str()
    ))?;
    assert_eq!(minimal_status.repo_state, GitRepoState::Clean);
    assert!(minimal_status.entries.is_empty());
    assert!(!minimal_status.truncated);

    let minimal_diag: WorkspaceDiagnosticsSnapshot = from_str(&format!(
        r#"{{"workspace_scope_id":"{}"}}"#,
        scope_id.as_str()
    ))?;
    assert_eq!(minimal_diag.revision, SafeU64::ZERO);
    assert!(minimal_diag.diagnostics.is_empty());

    let minimal_switch: CommandRequest = from_str(&format!(
        r#"{{"op":"switch_git_branch","session_id":"{}","workspace_scope_id":"{}","branch_name":"main"}}"#,
        session_id.as_str(),
        scope_id.as_str()
    ))?;
    assert_eq!(
        minimal_switch,
        CommandRequest::SwitchGitBranch {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            branch_name: "main".to_owned(),
            stash_dirty: false,
        }
    );

    // 2. Queries + QueryResponses roundtrip (`< 48 KiB`).
    let queries = [
        QueryRequest::GetGitWorkingStatus {
            workspace_scope_id: scope_id.clone(),
        },
        QueryRequest::GetGitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/lib.rs".to_owned(),
            staged: true,
        },
        QueryRequest::ListGitBranches {
            workspace_scope_id: scope_id.clone(),
            limit: Some(50),
        },
        QueryRequest::GetGitCommitLog {
            workspace_scope_id: scope_id.clone(),
            cursor: None,
            limit: Some(25),
        },
        QueryRequest::ListGitStashes {
            workspace_scope_id: scope_id.clone(),
        },
        QueryRequest::QuickOpenFiles {
            workspace_scope_id: scope_id.clone(),
            query: "lib.rs".to_owned(),
            limit: Some(20),
            active_session_id: Some(session_id.clone()),
        },
        QueryRequest::SearchWorkspaceCode {
            workspace_scope_id: scope_id.clone(),
            query: "fn main".to_owned(),
            is_regex: false,
            case_sensitive: true,
            include_glob: Some("src/**".to_owned()),
            exclude_glob: None,
            max_matches: Some(100),
        },
        QueryRequest::GetWorkspaceDiagnostics {
            workspace_scope_id: scope_id.clone(),
        },
        QueryRequest::InspectWorkspaceEntryForTrash {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: "src/old.rs".to_owned(),
        },
    ];
    for q in &queries {
        let wire = roundtrip(&ClientFrame::Query {
            request_id: RequestId::new("req-v38-q"),
            query: q.clone(),
        })?;
        assert!(wire.len() <= MAX_V38_RESPONSE_PAYLOAD_BYTES);
    }

    let query_responses = [
        QueryResponse::GitWorkingStatus {
            status: GitWorkingStatus {
                workspace_scope_id: scope_id.clone(),
                branch: Some("main".to_owned()),
                head_oid: Some("1234567890abcdef".to_owned()),
                upstream: Some("origin/main".to_owned()),
                ahead: 1,
                behind: 0,
                repo_state: GitRepoState::Clean,
                entries: vec![GitStatusEntry {
                    rel_path: "src/lib.rs".to_owned(),
                    orig_rel_path: None,
                    staged: Some(GitFileStatusKind::Modified),
                    unstaged: None,
                    untracked: false,
                }],
                truncated: false,
                observed_at_ms: ts,
            },
        },
        QueryResponse::GitWorkingDiff {
            workspace_scope_id: scope_id.clone(),
            staged: true,
            entry: DiffFileEntry {
                relative_path: "src/lib.rs".to_owned(),
                added_lines: 2,
                removed_lines: 1,
                binary: false,
                hunks: Vec::new(),
                current_sha256: Some(sha.clone()),
            },
            truncated: false,
        },
        QueryResponse::GitBranchList {
            workspace_scope_id: scope_id.clone(),
            branches: vec![GitBranchEntry {
                name: "main".to_owned(),
                is_current: true,
                is_remote: false,
                head_oid: Some("1234567".to_owned()),
                upstream: Some("origin/main".to_owned()),
                ahead: 0,
                behind: 0,
                worktree_label: None,
            }],
            truncated: false,
        },
        QueryResponse::GitCommitLog {
            workspace_scope_id: scope_id.clone(),
            commits: vec![GitCommitEntry {
                oid: "a".repeat(40),
                short_oid: "aaaaaaa".to_owned(),
                subject: "feat: initial".to_owned(),
                author_name: "Dev".to_owned(),
                committed_at_ms: ts,
                parent_oids: Vec::new(),
            }],
            next_cursor: None,
            has_more: false,
        },
        QueryResponse::GitStashList {
            workspace_scope_id: scope_id.clone(),
            stashes: vec![GitStashEntry {
                index: 0,
                stash_ref: "stash@{0}".to_owned(),
                message: "hexagon-auto-stash".to_owned(),
                branch: Some("main".to_owned()),
                created_at_ms: ts,
            }],
        },
        QueryResponse::QuickOpenFileList {
            workspace_scope_id: scope_id.clone(),
            hits: vec![QuickOpenFileHit {
                rel_path: "src/lib.rs".to_owned(),
                score: 95,
                highlight_ranges: vec![TextHighlightRange {
                    start_utf16: 4,
                    end_utf16: 10,
                }],
                in_active_turn: true,
            }],
            indexed_files: 42,
            elapsed_ms: SafeU64::from_u32(3),
        },
        QueryResponse::WorkspaceCodeSearchResults {
            workspace_scope_id: scope_id.clone(),
            matches: vec![WorkspaceCodeMatch {
                rel_path: "src/main.rs".to_owned(),
                line_number: 1,
                column_utf16: 0,
                line_text: "fn main() {}".to_owned(),
                highlight_ranges: vec![TextHighlightRange {
                    start_utf16: 0,
                    end_utf16: 7,
                }],
            }],
            truncated: false,
            elapsed_ms: SafeU64::from_u32(12),
        },
        QueryResponse::WorkspaceDiagnostics {
            snapshot: WorkspaceDiagnosticsSnapshot {
                workspace_scope_id: scope_id.clone(),
                revision: SafeU64::from_u32(1),
                diagnostics: vec![WorkspaceDiagnosticEntry {
                    rel_path: "src/lib.rs".to_owned(),
                    line: 10,
                    column: 5,
                    end_line: Some(10),
                    end_column: Some(12),
                    severity: WorkspaceDiagSeverity::Error,
                    toolchain: WorkspaceDiagToolchain::Rust,
                    code: Some("E0308".to_owned()),
                    message: "mismatched types".to_owned(),
                }],
                error_count: 1,
                warning_count: 0,
                truncated: false,
                root_cause_summary: None,
                updated_at_ms: ts,
            },
        },
        QueryResponse::WorkspaceEntryTrashInfo {
            scope_id: scope_id.clone(),
            info: TrashInspectResult {
                rel_path: "src/old.rs".to_owned(),
                is_dir: false,
                is_symlink: false,
                descendant_count: 0,
                count_capped: false,
            },
        },
    ];
    for qr in &query_responses {
        let wire = roundtrip(&ServerFrame::QueryResult {
            request_id: RequestId::new("req-v38-qr"),
            result: qr.clone(),
        })?;
        assert!(wire.len() <= MAX_V38_RESPONSE_PAYLOAD_BYTES);
    }

    // 3. Commands + CommandResponses roundtrip.
    let commands = [
        CommandRequest::StageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["src/lib.rs".to_owned()],
        },
        CommandRequest::UnstageGitPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["src/lib.rs".to_owned()],
        },
        CommandRequest::ApplyGitHunkIndex {
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/lib.rs".to_owned(),
            hunk_patch: "@@ -1,1 +1,1 @@\n-a\n+b\n".to_owned(),
            reverse: false,
            expected_file_sha256: sha.clone(),
        },
        CommandRequest::DiscardGitWorkingPaths {
            workspace_scope_id: scope_id.clone(),
            rel_paths: vec!["src/lib.rs".to_owned()],
            include_untracked: false,
            host_approval_receipt_id: Some(receipt_id.clone()),
        },
        CommandRequest::CreateGitCommit {
            workspace_scope_id: scope_id.clone(),
            message: "feat: add v3.8 protocol".to_owned(),
            amend: false,
            skip_hooks: false,
            hook_approval_receipt_id: Some(receipt_id.clone()),
        },
        CommandRequest::RunGitStashOp {
            workspace_scope_id: scope_id.clone(),
            stash_op: GitStashOp::Push {
                message: Some("wip".to_owned()),
                include_untracked: true,
            },
        },
        CommandRequest::RunGitStashOp {
            workspace_scope_id: scope_id.clone(),
            stash_op: GitStashOp::Drop {
                index: 0,
                host_approval_receipt_id: Some(receipt_id.clone()),
            },
        },
        CommandRequest::RunGitSyncOp {
            workspace_scope_id: scope_id.clone(),
            sync_op: GitSyncOp::Push {
                force_with_lease: true,
                set_upstream: false,
            },
            host_approval_receipt_id: Some(receipt_id),
        },
        CommandRequest::DraftGitCommitIntent {
            workspace_scope_id: scope_id.clone(),
        },
        CommandRequest::SwitchGitBranch {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            branch_name: "feature/v38".to_owned(),
            stash_dirty: true,
        },
        CommandRequest::CreateGitBranch {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            branch_name: "feature/new".to_owned(),
            start_point: Some("main".to_owned()),
            checkout: true,
        },
        CommandRequest::CreateWorkspaceEntry {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            rel_path: "src/new.rs".to_owned(),
            kind: WorkspaceEntryKind::File,
        },
        CommandRequest::RenameWorkspaceEntry {
            session_id: session_id.clone(),
            scope_id: scope_id.clone(),
            from_rel_path: "src/new.rs".to_owned(),
            to_rel_path: "src/renamed.rs".to_owned(),
        },
    ];
    for c in &commands {
        let wire = roundtrip(&ClientFrame::Command {
            request_id: RequestId::new("req-v38-c"),
            command: c.clone(),
        })?;
        assert!(wire.len() <= MAX_V38_RESPONSE_PAYLOAD_BYTES);
    }

    let command_responses = [
        CommandResponse::GitPathsStaged {
            workspace_scope_id: scope_id.clone(),
            affected_paths: vec!["src/lib.rs".to_owned()],
        },
        CommandResponse::GitPathsUnstaged {
            workspace_scope_id: scope_id.clone(),
            affected_paths: vec!["src/lib.rs".to_owned()],
        },
        CommandResponse::GitHunkIndexApplied {
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/lib.rs".to_owned(),
            reverse: false,
            new_file_sha256: sha.clone(),
        },
        CommandResponse::GitWorkingPathsDiscarded {
            workspace_scope_id: scope_id.clone(),
            discarded_paths: vec!["src/lib.rs".to_owned()],
        },
        CommandResponse::GitCommitCreated {
            workspace_scope_id: scope_id.clone(),
            commit: GitCommitEntry {
                oid: "c".repeat(40),
                short_oid: "ccccccc".to_owned(),
                subject: "feat: add v3.8 protocol".to_owned(),
                author_name: "Dev".to_owned(),
                committed_at_ms: ts,
                parent_oids: Vec::new(),
            },
        },
        CommandResponse::GitStashOpCompleted {
            workspace_scope_id: scope_id.clone(),
            stash_ref: Some("stash@{0}".to_owned()),
            remaining_count: 1,
        },
        CommandResponse::GitSyncOpCompleted {
            workspace_scope_id: scope_id.clone(),
            sync_op: GitSyncOp::Fetch,
            summary: "Fetched origin".to_owned(),
            completed_at_ms: ts,
        },
        CommandResponse::GitCommitIntentDrafted {
            draft: GitCommitDraft {
                workspace_scope_id: scope_id.clone(),
                subject: "feat(v38): wire protocol".to_owned(),
                body: String::new(),
                clusters: vec![GitCommitHunkCluster {
                    label: "protocol".to_owned(),
                    rel_paths: vec!["crates/hex-protocol/src/v38_git_ide.rs".to_owned()],
                    rationale: "Additive DTOs".to_owned(),
                }],
                diagnostics_passed: true,
                generated_at_ms: ts,
            },
        },
        CommandResponse::GitBranchSwitched {
            result: GitBranchSwitchResult {
                workspace_scope_id: scope_id.clone(),
                branch_name: "feature/v38".to_owned(),
                head_oid: Some("1234567".to_owned()),
                stash_ref: Some("stash@{0}".to_owned()),
            },
        },
        CommandResponse::GitBranchCreated {
            workspace_scope_id: scope_id.clone(),
            branch: GitBranchEntry {
                name: "feature/new".to_owned(),
                is_current: true,
                is_remote: false,
                head_oid: Some("1234567".to_owned()),
                upstream: None,
                ahead: 0,
                behind: 0,
                worktree_label: None,
            },
            checked_out: true,
        },
        CommandResponse::WorkspaceEntryCreated {
            scope_id: scope_id.clone(),
            rel_path: "src/new.rs".to_owned(),
            kind: WorkspaceEntryKind::File,
        },
        CommandResponse::WorkspaceEntryRenamed {
            scope_id: scope_id.clone(),
            from_rel_path: "src/new.rs".to_owned(),
            to_rel_path: "src/renamed.rs".to_owned(),
        },
    ];
    for cr in &command_responses {
        let wire = roundtrip(&ServerFrame::CommandAck {
            request_id: RequestId::new("req-v38-cr"),
            result: cr.clone(),
        })?;
        assert!(wire.len() <= MAX_V38_RESPONSE_PAYLOAD_BYTES);
    }

    // 4. StreamTopic::WorkspaceDiagnostics (Snapshot) + private TrashProof + Drop Import DTOs.
    let diag_topic = StreamTopic::WorkspaceDiagnostics {
        workspace_scope_id: scope_id.clone(),
    };
    assert_eq!(diag_topic.delivery_mode(), StreamDeliveryMode::Snapshot);
    let _ = roundtrip(&ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new("sub-v38-diag"),
        topic: diag_topic,
        since_seq: None,
    })?;
    let _ = roundtrip(&ServerFrame::StreamEvent {
        subscription_id: SubscriptionId::new("sub-v38-diag"),
        daemon_instance_epoch: SafeU64::from_u32(1),
        seq: SafeU64::from_u32(1),
        payload: StreamPayload::WorkspaceDiagnostics {
            snapshot: minimal_diag,
        },
    })?;

    let _ = roundtrip(&TrashProof {
        canonical_path: "/tmp/example/file.txt".to_owned(),
        dev: SafeU64::from_u32(1),
        ino: SafeU64::from_u32(2),
        parent_dev: SafeU64::from_u32(1),
        parent_ino: SafeU64::from_u32(3),
        is_dir: false,
        is_symlink: true,
    })?;
    let _ = roundtrip(&StageDroppedImportResult {
        batch_id: batch_id.clone(),
        session_id: session_id.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "src".to_owned(),
        auto_committed: false,
        imported_count: 1,
        conflicts: vec![StagedDropConflict {
            rel_path: "src/a.txt".to_owned(),
            expected_sha256: sha.clone(),
            is_dir: false,
        }],
        skipped_protected_count: 1,
        skipped_symlink_count: 1,
        expires_at_ms: ts,
    })?;
    let decision = CommitDroppedImportDecision {
        rel_path: "src/a.txt".to_owned(),
        resolution: DropConflictResolution::KeepBoth,
        expected_sha256: Some(sha),
    };
    let _ = roundtrip(&decision)?;
    let _ = roundtrip(&CommitDroppedImportRequest {
        batch_id: batch_id.clone(),
        session_id,
        scope_id,
        default_action: Some(DropConflictResolution::Skip),
        overrides: vec![decision],
    })?;
    let _ = roundtrip(&CommitDroppedImportResult {
        batch_id,
        imported_count: 2,
        skipped_protected_count: 1,
        skipped_symlink_count: 1,
        conflict_aborted_paths: Vec::new(),
    })?;

    // 5. SafeU64 overflow rejection.
    assert!(
        from_str::<GitWorkingStatus>(
            r#"{"workspace_scope_id":"git-1","observed_at_ms":9007199254740992}"#
        )
        .is_err()
    );
    assert!(
        from_str::<TrashProof>(
            r#"{"canonical_path":"/a","dev":9007199254740992,"ino":1,"parent_dev":1,"parent_ino":2}"#
        )
        .is_err()
    );

    // 6. TypeScript export contains all v3.8 renderer symbols, NEVER leaks TrashProof/canonical_path.
    let ts_bindings = export_typescript()?;
    assert!(
        !ts_bindings.contains("export type TrashProof"),
        "TrashProof carries canonical_path and MUST NOT enter renderer TS bindings"
    );
    for symbol in [
        "export type GitWorkingStatus =",
        "export type GitBranchSwitchResult =",
        "export type QuickOpenFileHit =",
        "export type WorkspaceCodeMatch =",
        "export type WorkspaceDiagnosticsSnapshot =",
        "export type WorkspaceEntryKind =",
        "export type TrashInspectResult =",
        "export type ImportBatchId = string;",
        "export type DropConflictResolution =",
        "export type StageDroppedImportResult =",
        "export type CommitDroppedImportResult =",
        r#"op: "switch_git_branch""#,
        r#"op: "create_git_branch""#,
        r#"op: "create_workspace_entry""#,
        r#"op: "rename_workspace_entry""#,
        r#"op: "inspect_workspace_entry_for_trash""#,
        r#"kind: "workspace_diagnostics""#,
        r#"channel: "workspace_diagnostics""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing v3.8 symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn v38_session_rotation_protocol_roundtrip_compat_and_size_caps() -> TestResult {
    let sid = SessionId::new("01960000-0000-7000-8000-000000000001");
    let bid = BotId::new("01960000-0000-7000-8000-000000000002");
    let bid2 = BotId::new("01960000-0000-7000-8000-000000000003");
    let cmd_id = CommandId::new("01960000-0000-7000-8000-000000000004");
    let rot_id = UuidV7::new("01960000-0000-7000-8000-000000000005");
    let ctx_epoch_id = UuidV7::new("01960000-0000-7000-8000-000000000006");
    let parent_ctx_epoch_id = UuidV7::new("01960000-0000-7000-8000-000000000007");
    let cap_id = UuidV7::new("01960000-0000-7000-8000-000000000008");
    let sha = Sha256Hex::new("a".repeat(64));

    // 1. Default policy (§1.6: compaction_limit=Some(3), threshold_pct=None) + null non-bounceback + legacy compat.
    let default_policy = EpochRotationPolicy::default();
    assert_eq!(default_policy.compaction_limit, Some(3));
    assert_eq!(default_policy.threshold_pct, None);
    assert_eq!(default_policy.turn_limit, None);
    assert!(default_policy.milestone_remind);
    assert_eq!(default_policy.action, EpochPolicyAction::Remind);
    assert_eq!(
        default_policy.default_inherit_mode,
        EpochInheritMode::HandoffCapsule
    );
    assert!(default_policy.is_valid());
    assert_eq!(from_str::<EpochRotationPolicy>("{}")?, default_policy);

    let disabled_limits = EpochRotationPolicy {
        compaction_limit: None,
        threshold_pct: None,
        turn_limit: Some(30),
        milestone_remind: false,
        action: EpochPolicyAction::AutoRotate,
        default_inherit_mode: EpochInheritMode::MemoryOnly,
    };
    assert!(disabled_limits.is_valid());
    let disabled_json = roundtrip(&disabled_limits)?;
    assert!(
        disabled_json.contains(r#""compaction_limit":null"#),
        "explicit None compaction_limit must serialize as null: {disabled_json}"
    );
    assert!(
        disabled_json.contains(r#""threshold_pct":null"#),
        "explicit None threshold_pct must serialize as null: {disabled_json}"
    );
    let reparsed_disabled: EpochRotationPolicy = from_str(&disabled_json)?;
    assert_eq!(reparsed_disabled.compaction_limit, None);
    assert_eq!(reparsed_disabled.threshold_pct, None);
    let disabled_threshold = disabled_limits;

    let bad_compaction_zero = EpochRotationPolicy {
        compaction_limit: Some(0),
        ..default_policy
    };
    assert!(!bad_compaction_zero.is_valid());
    let bad_compaction_high = EpochRotationPolicy {
        compaction_limit: Some(21),
        ..default_policy
    };
    assert!(!bad_compaction_high.is_valid());
    let bad_threshold = EpochRotationPolicy {
        threshold_pct: Some(49),
        ..default_policy
    };
    assert!(!bad_threshold.is_valid());
    let bad_turn_limit = EpochRotationPolicy {
        turn_limit: Some(0),
        ..default_policy
    };
    assert!(!bad_turn_limit.is_valid());

    let legacy_settings: AppSettings = from_str("{}")?;
    assert_eq!(legacy_settings.default_epoch_policy, default_policy);

    // 2. Supporting DTOs roundtrip & default compat.
    let digest = EpochCapsuleDigest {
        goal: "Ship lossless in-place session rotation".into(),
        approved_plan_ref: "plan-v38".into(),
        architecture_decisions: vec!["Preserve session_id and wire_timeline".into()],
        touched_files: vec!["crates/hex-protocol/src/v38_session_rotation.rs".into()],
        verified_tests: vec!["cargo test -p hex-protocol --locked".into()],
        open_issues: vec!["Wire Wave 2 runtime".into()],
        receipts: vec![EpochCapsuleReceipt {
            tool_name: "apply_patch".into(),
            summary: "Added protocol DTOs".into(),
            affected_target: Some("crates/hex-protocol/src/v38_session_rotation.rs".into()),
            digest: Some(sha.clone()),
        }],
    };
    let _ = roundtrip(&digest)?;
    assert_eq!(
        from_str::<EpochCapsuleDigest>("{}")?,
        EpochCapsuleDigest::default()
    );

    let capsule = EpochCapsuleView {
        capsule_id: cap_id.clone(),
        session_id: sid.clone(),
        bot_id: bid.clone(),
        context_epoch_id: ctx_epoch_id.clone(),
        source_through_seq: SafeU64::new(42)?,
        generation_source: CapsuleGenerationSource::SpeculativeReuse,
        focus_hint: Some("Keep API contracts intact".into()),
        digest: digest.clone(),
        capsule_sha256: sha.clone(),
        user_edited: false,
        revision: SafeU64::new(1)?,
        updated_at_ms: SafeU64::new(1_766_000_000_000)?,
    };
    let _ = roundtrip(&capsule)?;

    let summary = BotContextEpochSummary {
        context_epoch_id: ctx_epoch_id.clone(),
        session_id: sid.clone(),
        bot_id: bid.clone(),
        epoch_no: 2,
        rotation_id: Some(rot_id.clone()),
        parent_context_epoch_id: Some(parent_ctx_epoch_id.clone()),
        boundary_seq: SafeU64::new(43)?,
        inherit_mode: EpochInheritMode::HandoffCapsule,
        capsule_id: Some(cap_id.clone()),
        inject_memory: true,
        status: ContextEpochStatus::Active,
        title: Some("Phase 2 Verification".into()),
        archived_in_ui: false,
        created_at_ms: SafeU64::new(1_766_000_000_000)?,
        compaction_count: 2,
    };
    let _ = roundtrip(&summary)?;

    let usage = BotContextUsageEntry {
        bot_id: bid.clone(),
        context_epoch_id: Some(ctx_epoch_id.clone()),
        epoch_no: 2,
        used_tokens: SafeU64::new(12_400)?,
        window_tokens: SafeU64::new(200_000)?,
        used_pct: 6,
        turns_in_context_epoch: 3,
        measurement_source: "provider_usage".into(),
        compaction_count: 2,
    };
    let _ = roundtrip(&usage)?;

    // 3. TimelineEntryKind::ContextEpochDivider roundtrip + < 1.2 KiB typical cap.
    let divider_entry = TimelineEntry {
        seq: SafeU64::new(43)?,
        session_id: sid.clone(),
        timestamp_ms: SafeU64::new(1_766_000_000_000)?,
        kind: TimelineEntryKind::ContextEpochDivider {
            rotation_id: rot_id.as_str().to_owned(),
            scope: EpochRotationScope::SelectedBots {
                bot_ids: vec![bid.clone(), bid2.clone()],
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            epoch_no: 2,
            capsule_id: Some(cap_id.as_str().to_owned()),
            tokens_before: Some(SafeU64::new(172_000)?),
            tokens_after: Some(SafeU64::new(14_000)?),
            measurement_source: "provider_usage".into(),
            trigger_source: EpochTriggerSource::ManualUi,
            undo_state: EpochUndoState::Available,
        },
    };
    let divider_json = roundtrip(&divider_entry)?;
    assert!(
        divider_json.len() < 1_200,
        "typical ContextEpochDivider should stay < 1.2 KiB, got {} B",
        divider_json.len()
    );

    // 4. All 5 commands & 5 responses roundtrip.
    let commands = [
        CommandRequest::RotateContextEpoch {
            command_id: cmd_id.clone(),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bid.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: Some("Continue refactoring auth module".into()),
            trigger_source: EpochTriggerSource::SlashCommand,
            carry_over_prompt: Some("Run the unit test suite next".into()),
        },
        CommandRequest::UndoEpochRotation {
            command_id: cmd_id.clone(),
            session_id: sid.clone(),
            rotation_id: rot_id.clone(),
        },
        CommandRequest::UpdateEpochCapsule {
            session_id: sid.clone(),
            capsule_id: cap_id.clone(),
            expected_revision: SafeU64::new(1)?,
            digest: digest.clone(),
        },
        CommandRequest::SetEpochPolicy {
            session_id: Some(sid.clone()),
            policy: disabled_threshold,
        },
        CommandRequest::SetEpochPolicy {
            session_id: None,
            policy: default_policy,
        },
        CommandRequest::ManageContextEpoch {
            session_id: sid.clone(),
            context_epoch_id: ctx_epoch_id.clone(),
            action: EpochManageAction::Rename {
                title: "Refactor phase".into(),
            },
        },
        CommandRequest::ManageContextEpoch {
            session_id: sid.clone(),
            context_epoch_id: ctx_epoch_id.clone(),
            action: EpochManageAction::SetArchivedInUi { archived: true },
        },
        CommandRequest::ManageContextEpoch {
            session_id: sid.clone(),
            context_epoch_id: ctx_epoch_id.clone(),
            action: EpochManageAction::SnoozeReminder,
        },
    ];
    for command in commands {
        let frame = ClientFrame::Command {
            request_id: RequestId::new("req-v38-rot"),
            command,
        };
        let _ = roundtrip(&frame)?;
    }

    let cmd_responses = [
        CommandResponse::ContextEpochRotated {
            rotation_id: rot_id.clone(),
            session_id: sid.clone(),
            divider_seq: SafeU64::new(43)?,
            active_epochs: vec![summary.clone()],
            tokens_before: Some(SafeU64::new(172_000)?),
            tokens_after: Some(SafeU64::new(14_000)?),
        },
        CommandResponse::ContextEpochReverted {
            session_id: sid.clone(),
            rotation_id: rot_id.clone(),
            restored_epochs: vec![summary.clone()],
            native_resume_status: "restored".into(),
        },
        CommandResponse::EpochCapsuleUpdated {
            capsule: capsule.clone(),
        },
        CommandResponse::EpochPolicyUpdated {
            session_id: Some(sid.clone()),
            policy: disabled_threshold,
        },
        CommandResponse::ContextEpochManaged {
            session_id: sid.clone(),
            context_epoch: Some(summary.clone()),
        },
    ];
    for result in cmd_responses {
        let frame = ServerFrame::CommandAck {
            request_id: RequestId::new("req-v38-rot"),
            result,
        };
        let encoded = roundtrip(&frame)?;
        assert!(encoded.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES);
    }

    // 5. All 3 queries & 3 responses roundtrip.
    let queries = [
        QueryRequest::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
        QueryRequest::GetEpochCapsule {
            session_id: sid.clone(),
            capsule_id: cap_id.clone(),
        },
        QueryRequest::GetEpochPolicy {
            session_id: Some(sid.clone()),
        },
        QueryRequest::GetEpochPolicy { session_id: None },
    ];
    for query in queries {
        let frame = ClientFrame::Query {
            request_id: RequestId::new("req-v38-rot-q"),
            query,
        };
        let _ = roundtrip(&frame)?;
    }

    let query_responses = [
        QueryResponse::ContextEpochList {
            session_id: sid.clone(),
            room_boundary_seq: SafeU64::new(43)?,
            epochs: vec![summary.clone()],
            member_usage: vec![usage],
        },
        QueryResponse::EpochCapsuleDetail { capsule },
        QueryResponse::EpochPolicyDetail {
            effective: disabled_threshold,
            room_override: Some(disabled_threshold),
            global_default: default_policy,
        },
    ];
    for result in query_responses {
        let frame = ServerFrame::QueryResult {
            request_id: RequestId::new("req-v38-rot-q"),
            result,
        };
        let encoded = roundtrip(&frame)?;
        assert!(encoded.len() <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES);
    }

    // 6. All 4 StreamDeltaEvent variants roundtrip.
    let deltas = [
        StreamDeltaEvent::ContextEpochRotated {
            session_id: sid.clone(),
            rotation_id: rot_id.clone(),
            divider_seq: SafeU64::new(43)?,
            seq: SafeU64::new(100)?,
        },
        StreamDeltaEvent::ContextEpochReverted {
            session_id: sid.clone(),
            rotation_id: rot_id.clone(),
            seq: SafeU64::new(101)?,
        },
        StreamDeltaEvent::EpochReminderSuggested {
            session_id: sid.clone(),
            bot_ids: vec![bid.clone()],
            used_pct: 74,
            reason: "Usage reached 74% threshold".into(),
            seq: SafeU64::new(102)?,
        },
        StreamDeltaEvent::RotationConfirmSuggested {
            session_id: sid.clone(),
            proposal_id: "01960000-0000-7000-8000-000000000009".into(),
            scope: EpochRotationScope::WholeRoom,
            inherit_mode: EpochInheritMode::CleanSlate,
            focus_hint: Some("Start fresh debugging session".into()),
            carry_over_prompt: Some("Inspect failing test".into()),
            confidence_bps: 7_800,
            reason: "Natural language rotation request requires confirmation".into(),
            seq: SafeU64::new(103)?,
        },
    ];
    for (idx, delta) in deltas.into_iter().enumerate() {
        let frame = ServerFrame::StreamEvent {
            subscription_id: SubscriptionId::new("sub-v38-rot"),
            daemon_instance_epoch: SafeU64::new(1)?,
            seq: SafeU64::new(100 + idx as u64)?,
            payload: StreamPayload::SessionDelta { delta },
        };
        let _ = roundtrip(&frame)?;
    }

    // 7. SafeU64 overflow rejection.
    assert!(
        from_str::<BotContextUsageEntry>(
            r#"{"bot_id":"b1","epoch_no":1,"used_tokens":9007199254740992}"#
        )
        .is_err()
    );
    assert!(
        from_str::<EpochCapsuleView>(
            r#"{"capsule_id":"c1","session_id":"s1","bot_id":"b1","context_epoch_id":"e1","capsule_sha256":"aaaa","revision":9007199254740992}"#
        )
        .is_err()
    );

    // 8. Generated TypeScript bindings include all v3.8 session-rotation symbols.
    let ts_bindings = export_typescript()?;
    for symbol in [
        "export type EpochInheritMode =",
        "export type EpochRotationScope =",
        "export type EpochTriggerSource =",
        "export type EpochUndoState =",
        "export type CapsuleGenerationSource =",
        "export type EpochPolicyAction =",
        "export type ContextEpochStatus =",
        "export type EpochRotationPolicy =",
        "export type EpochManageAction =",
        "export type EpochCapsuleReceipt =",
        "export type EpochCapsuleDigest =",
        "export type EpochCapsuleView =",
        "export type BotContextEpochSummary =",
        "export type BotContextUsageEntry =",
        "default_epoch_policy?: EpochRotationPolicy",
        r#"kind: "context_epoch_divider""#,
        r#"op: "rotate_context_epoch""#,
        r#"op: "undo_epoch_rotation""#,
        r#"op: "update_epoch_capsule""#,
        r#"op: "set_epoch_policy""#,
        r#"op: "manage_context_epoch""#,
        r#"op: "list_context_epochs""#,
        r#"op: "get_epoch_capsule""#,
        r#"op: "get_epoch_policy""#,
        r#"op: "context_epoch_rotated""#,
        r#"op: "context_epoch_reverted""#,
        r#"op: "epoch_capsule_updated""#,
        r#"op: "epoch_policy_updated""#,
        r#"op: "context_epoch_managed""#,
        r#"op: "context_epoch_list""#,
        r#"op: "epoch_capsule_detail""#,
        r#"op: "epoch_policy_detail""#,
        r#"kind: "context_epoch_rotated""#,
        r#"kind: "context_epoch_reverted""#,
        r#"kind: "epoch_reminder_suggested""#,
        r#"kind: "rotation_confirm_suggested""#,
    ] {
        assert!(
            ts_bindings.contains(symbol),
            "generated TypeScript bindings missing v3.8 session rotation symbol `{symbol}`"
        );
    }

    Ok(())
}

#[test]
fn p1bc_proto_roundtrip_legacy_compat_and_ts_exports() -> TestResult {
    let scope_id = WorkspaceScopeId::new("ws-p1bc-scope");
    let session_id = SessionId::new("0196a111-1111-7111-8111-111111111111");
    let turn_id = TurnId::new("0196a222-2222-7222-8222-222222222222");
    let bot_id = BotId::new("0196a333-3333-7333-8333-333333333333");
    let backend_id = BackendId::new("0196a444-4444-7444-8444-444444444444");
    let task_id = GroupTaskId::new("0196a555-5555-7555-8555-555555555555");
    let wizard_id = UuidV7::new("0196a666-6666-7666-8666-666666666666");
    let bubble_id = UuidV7::new("0196a777-7777-7777-8777-777777777777");
    let lease_id = UuidV7::new("0196a888-8888-7888-8888-888888888888");
    let server_id = McpServerId::new("mcp-ext-github");
    let sha = Sha256Hex::new("a".repeat(64));

    // 1. Legacy JSON compatibility: UpdateGroupTask without `force_reason` -> None
    let legacy_update_json = format!(
        r#"{{"type":"command","request_id":"req-legacy-gt","command":{{"op":"update_group_task","task_id":"{}","expected_rev":2,"status":"in_progress"}}}}"#,
        task_id.as_str()
    );
    let decoded_update: ClientFrame = from_str(&legacy_update_json)?;
    assert!(matches!(
        decoded_update,
        ClientFrame::Command {
            command: CommandRequest::UpdateGroupTask {
                force_reason: None,
                host_approval_receipt_id: None,
                ..
            },
            ..
        }
    ));

    // Legacy AgentBackendStatus without `execution_readiness` -> None
    let legacy_backend_json = format!(
        r#"{{"backend_id":"{}","host_id":{{"kind":"local_host"}},"display_name":"opencode","kind":"acp","capabilities":{{"streaming":true,"native_tools":true,"mcp_injection":true,"session_resume":true,"multimodal_vision":false,"exact_usage_tokens":true,"quota_probe":false,"cua_compatible":false,"cancel_inflight":true}},"orthogonal":{{"installation":{{"kind":"missing"}},"auth":"signed_out","protocol":{{"kind":"unknown"}},"profile_name":null,"driver_version":"0.1.0","privilege_boundary":"local_user_privilege","inspected_at_ms":100}},"ui_status":{{"primary":"not_installed","sub_badges":[],"cooling_down_until_ms":null}},"available_models":[],"quota":null,"credential_handle_id":null}}"#,
        backend_id.as_str()
    );
    let decoded_backend: AgentBackendStatus = from_str(&legacy_backend_json)?;
    assert_eq!(decoded_backend.execution_readiness, None);

    // 2. GroupTaskStatus::Waiting + CloseActor + all 7 GroupTaskCloseBlockReason variants
    assert!(!GroupTaskStatus::Waiting.is_closed());
    let _ = roundtrip(&GroupTaskStatus::Waiting)?;
    let _ = roundtrip(&CloseActor::Human)?;
    let _ = roundtrip(&CloseActor::Bot)?;
    for reason in [
        GroupTaskCloseBlockReason::ActiveChildTurns { count: 2 },
        GroupTaskCloseBlockReason::UnresolvedNeedsYou { count: 1 },
        GroupTaskCloseBlockReason::UnresolvedAskWizards { count: 1 },
        GroupTaskCloseBlockReason::UnresolvedFailedBranches { count: 3 },
        GroupTaskCloseBlockReason::BlockingOpenPrs { count: 1 },
        GroupTaskCloseBlockReason::LastLinkedTurnNotCompleted,
        GroupTaskCloseBlockReason::DependencyQueryFailed {
            source: "github_pr_check".to_owned(),
        },
    ] {
        let _ = roundtrip(&reason)?;
    }

    // 3. All 5 BackendExecutionReadiness variants
    for readiness in [
        BackendExecutionReadiness::Ready,
        BackendExecutionReadiness::AuthRequired {
            login_hint: "Run `opencode acp --login`".to_owned(),
        },
        BackendExecutionReadiness::InstallRequired,
        BackendExecutionReadiness::Experimental {
            caveat: "Preview driver".to_owned(),
        },
        BackendExecutionReadiness::UnsupportedUpstream {
            reason: "Shared devin daemon isolation unverified".to_owned(),
        },
    ] {
        let mut status = decoded_backend.clone();
        status.execution_readiness = Some(readiness);
        let _ = roundtrip(&status)?;
    }

    // 4. P1-3 External MCP + P1-4 User Hooks frames
    let mcp_cfg = McpServerConfig {
        server_id: server_id.clone(),
        display_name: "GitHub MCP".to_owned(),
        transport_kind: McpTransportKind::StreamableHttp,
        endpoint_or_cmd: "https://mcp.example.com/v1".to_owned(),
        args: vec![],
        env_keys: vec![],
        oauth_secret_ref: Some(SecretRefDescriptor {
            scheme: SecretRefScheme::Keychain,
            redacted_label: "keychain:mcp-ext-github".to_owned(),
            credential_handle_id: Some(CredentialHandleId::new("cred-handle-1")),
        }),
        protocol_era: McpProtocolEra::Era20260728,
        oauth_status: McpOAuthStatus::Authorized {
            granted_scopes: vec!["repo:read".to_owned()],
            expires_at_ms: Some(SafeU64::from_u32(99_000)),
            revocation_epoch: SafeU64::from_u32(1),
        },
        revocation_epoch: SafeU64::from_u32(1),
        workspace_scope_id: Some(scope_id.clone()),
        enabled: true,
        updated_at_ms: SafeU64::from_u32(10_000),
    };
    let mcp_approval = McpWorkspaceApproval {
        workspace_scope_id: scope_id.clone(),
        rel_path: ".mcp.json".to_owned(),
        dev: SafeU64::from_u32(1),
        ino: SafeU64::from_u32(2),
        sha256: sha.clone(),
        status: WorkspaceConfigApprovalStatus::PendingApproval,
        approved_at_ms: None,
        approval_receipt_id: None,
        server_names: vec!["github".to_owned()],
    };
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-ext-mcp"),
        query: QueryRequest::ListExternalMcpServers {
            workspace_scope_id: Some(scope_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-ext-mcp"),
        result: QueryResponse::ExternalMcpServerList {
            servers: vec![mcp_cfg.clone()],
            workspace_approvals: vec![mcp_approval.clone()],
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-oauth-start"),
        command: CommandRequest::StartMcpOAuth {
            server_id: server_id.clone(),
            redirect_uri: "http://127.0.0.1:43210/callback".to_owned(),
            extra_scopes: vec!["issues:write".to_owned()],
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("c-oauth-start"),
        result: CommandResponse::McpOAuthStarted {
            result: McpOAuthStartResult {
                server_id: server_id.clone(),
                authorize_url: "https://auth.example.com/authorize?state=abc".to_owned(),
                state: "state-opaque-123".to_owned(),
                expected_issuer: Some("https://auth.example.com".to_owned()),
                requested_scopes: vec!["repo:read".to_owned(), "issues:write".to_owned()],
                expires_at_ms: SafeU64::from_u32(180_000),
            },
        },
    })?;

    let hook_spec = UserToolHookSpec {
        hook_id: "hook-lint-pre".to_owned(),
        scope: UserHookScope::Workspace {
            workspace_scope_id: scope_id.clone(),
        },
        event: UserHookEvent::PreToolUse,
        tool_matcher_glob: "write_*".to_owned(),
        path_matcher_glob: Some("src/**/*.rs".to_owned()),
        command: "/usr/bin/env".to_owned(),
        args: vec!["true".to_owned()],
        timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
        on_failure: UserHookFailurePolicy::FailClosed,
        run_async: false,
        enabled: true,
        expected_digest: Some(sha.clone()),
        description: Some("Guard writes".to_owned()),
    };
    let hook_approval = HookWorkspaceApproval {
        workspace_scope_id: scope_id.clone(),
        rel_path: ".hexagon/hooks.json".to_owned(),
        dev: SafeU64::from_u32(1),
        ino: SafeU64::from_u32(3),
        sha256: sha.clone(),
        status: WorkspaceConfigApprovalStatus::Approved,
        approved_at_ms: Some(SafeU64::from_u32(20_000)),
        approval_receipt_id: None,
        hook_ids: vec!["hook-lint-pre".to_owned()],
    };
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("q-hooks"),
        query: QueryRequest::ListUserHooks {
            workspace_scope_id: Some(scope_id.clone()),
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("q-hooks"),
        result: QueryResponse::UserHookList {
            hooks: vec![hook_spec.clone()],
            workspace_approvals: vec![hook_approval],
        },
    })?;

    // 5. P1-5 AskWizard + QuestionBubble + StreamDeltaEvent variants
    let wizard = AskWizardView {
        wizard_id: wizard_id.clone(),
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        bot_id: Some(bot_id.clone()),
        state: AskWizardState::Drafted,
        questions: vec![AskWizardQuestion {
            question_id: "q1".to_owned(),
            header: "Database".to_owned(),
            prompt: "Choose migration mode".to_owned(),
            options: vec![
                AskWizardOption {
                    option_id: "opt1".to_owned(),
                    label: "Idempotent rebuild".to_owned(),
                    description: Some("Preserves rows".to_owned()),
                    recommended: true,
                },
                AskWizardOption {
                    option_id: "opt2".to_owned(),
                    label: "Abort".to_owned(),
                    description: None,
                    recommended: false,
                },
            ],
            multi_select: false,
            allow_custom_text: true,
            context_refs: vec![WizardContextRef {
                rel_path: "crates/hex-daemon/src/upgrade/mod.rs".to_owned(),
                line_start: Some(392),
                line_end: Some(466),
                label: Some("needs_schema".to_owned()),
            }],
        }],
        draft_answers: vec![AskWizardDraftAnswer {
            question_id: "q1".to_owned(),
            selected_option_ids: vec!["opt1".to_owned()],
            custom_text: None,
        }],
        created_at_ms: SafeU64::from_u32(1000),
        expires_at_ms: SafeU64::from_u32(301_000),
        updated_at_ms: SafeU64::from_u32(2000),
        needs_you_item_id: None,
    };
    let bubble = QuestionBubbleView {
        bubble_id: bubble_id.clone(),
        parent_session_id: session_id.clone(),
        child_task_id: task_id.clone(),
        child_session_id: None,
        workspace_scope_id: Some(scope_id.clone()),
        bubble_epoch: SafeU64::from_u32(1),
        kind: QuestionBubbleKind::ProductOrRiskDecision,
        state: QuestionBubbleState::Pending,
        question: "Should we deploy to staging?".to_owned(),
        evidence_refs: vec![],
        answer_text: None,
        created_at_ms: SafeU64::from_u32(1000),
        updated_at_ms: SafeU64::from_u32(1000),
    };
    for delta in [
        StreamDeltaEvent::QuestionWizardOpened {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            wizard: Box::new(wizard.clone()),
            seq: SafeU64::from_u32(10),
        },
        StreamDeltaEvent::QuestionWizardUpdated {
            session_id: session_id.clone(),
            wizard_id: wizard_id.clone(),
            state: AskWizardState::Submitted,
            needs_you_item_id: None,
            seq: SafeU64::from_u32(11),
        },
        StreamDeltaEvent::QuestionBubbleOpened {
            session_id: session_id.clone(),
            bubble: Box::new(bubble.clone()),
            seq: SafeU64::from_u32(12),
        },
        StreamDeltaEvent::QuestionBubbleResolved {
            session_id: session_id.clone(),
            bubble_id: bubble_id.clone(),
            child_task_id: task_id.clone(),
            bubble_epoch: SafeU64::from_u32(2),
            state: QuestionBubbleState::AnsweredByHuman,
            seq: SafeU64::from_u32(13),
        },
    ] {
        let _ = roundtrip(&delta)?;
    }

    // 6. P1-6B D61 CLI Interop Lease + Manifest + TimelineEntryKind::CliInteropDelta
    let summary = CliInteropReconcileSummary {
        lease_id: lease_id.clone(),
        auth_or_config_only: false,
        new_turns_detected: 2,
        goal: Some("Reconciled CLI edit".to_owned()),
        edits: vec!["src/main.rs".to_owned()],
        pending: vec![],
        auth_changed: false,
        claude_context_epoch_recommended: true,
        synced_through_seq: Some(SafeU64::from_u32(42)),
        timeline_entry_seq: Some(SafeU64::from_u32(43)),
        reconciled_at_ms: SafeU64::from_u32(50_000),
    };
    let _ = roundtrip(&TimelineEntryKind::CliInteropDelta {
        lease_id: lease_id.clone(),
        backend_id: backend_id.clone(),
        handoff_mode: CliInteropHandoffMode::ExclusiveLeaseHandoff,
        summary: summary.clone(),
    })?;
    let manifest = CliAdapterManifest {
        manifest_id: "aider-local".to_owned(),
        display_name: "Aider".to_owned(),
        bin_path: "/opt/homebrew/bin/aider".to_owned(),
        bin_sha256: Some(sha),
        new_args: vec!["--no-auto-commits".to_owned()],
        resume_args: vec!["--restore-chat-history".to_owned()],
        session_id_regex: Some("^ses_[a-z0-9]+$".to_owned()),
        transcript_glob: Some(".aider.chat.history.md".to_owned()),
        env_allowlist: vec!["LANG".to_owned()],
        supports_slash_escape: true,
        enabled: true,
        updated_at_ms: SafeU64::from_u32(50_000),
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("c-manifest"),
        command: CommandRequest::UpsertCliAdapterManifest {
            manifest,
            host_approval_receipt_id: None,
        },
    })?;

    // 7. TS export symbol coverage
    let ts = export_typescript()?;
    for sym in [
        "export type McpServerConfig =",
        "export type McpOAuthStartResult =",
        "export type UserToolHookSpec =",
        "export type AskWizardView =",
        "export type QuestionBubbleView =",
        "export type BackendExecutionReadiness =",
        "export type GroupTaskCloseBlockReason =",
        "export type CloseActor =",
        "export type CliInteropLeaseView =",
        "export type CliAdapterManifest =",
        r#""waiting""#,
        r#"execution_readiness?: BackendExecutionReadiness | null"#,
        r#"force_reason?: string | null"#,
        r#"kind: "cli_interop_delta""#,
        r#"kind: "question_wizard_opened""#,
        r#"kind: "question_bubble_resolved""#,
        r#"op: "list_external_mcp_servers""#,
        r#"op: "start_mcp_oauth""#,
        r#"op: "synthesize_user_hook_draft""#,
        r#"op: "submit_ask_wizard""#,
        r#"op: "switch_to_cli_pty""#,
        r#"op: "upsert_cli_adapter_manifest""#,
    ] {
        assert!(
            ts.contains(sym),
            "generated TS bindings missing P1BC symbol `{sym}`"
        );
    }

    Ok(())
}

#[test]
fn ade_core_p2_all_roundtrip_legacy_compat_and_zero_proxy() -> TestResult {
    let session_id = SessionId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d6001");
    let bot_id = BotId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d6002");
    let backend_id = BackendId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d6003");
    let scope_id = WorkspaceScopeId::new("ws-p2-main");
    let linked_scope_id = WorkspaceScopeId::new("ws-p2-shared");
    let worktree_id = WorktreeId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d6004");
    let clone_id = UuidV7::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d6005");
    let set_id = UuidV7::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d6006");
    let sha = Sha256Hex::new("c".repeat(64));
    let ts = SafeU64::new(1_766_500_000_000)?;

    // 1. P2-A: LSP, RepoMap, VerifyPulse, ShadowPrecompact roundtrips & defaults
    let pos = LspPosition {
        line: 42,
        character: 8,
    };
    let loc = LspLocation {
        rel_path: "src/lib.rs".to_owned(),
        range: LspRange {
            start: pos,
            end: LspPosition {
                line: 42,
                character: 20,
            },
        },
        preview: Some("pub fn compile()".to_owned()),
    };
    let _ = roundtrip(&ClientFrame::Query {
        request_id: RequestId::new("p2a-def"),
        query: QueryRequest::LspGotoDefinition {
            workspace_scope_id: scope_id.clone(),
            rel_path: "src/main.rs".to_owned(),
            position: pos,
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2a-def"),
        result: QueryResponse::LspLocations {
            workspace_scope_id: scope_id.clone(),
            locations: vec![loc],
            truncated: false,
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2a-hover"),
        result: QueryResponse::LspHoverResult {
            workspace_scope_id: scope_id.clone(),
            result: LspHoverResult {
                rel_path: "src/main.rs".to_owned(),
                position: pos,
                contents_markdown: Some("`fn main()`".to_owned()),
                range: None,
                language_id: Some(LspLanguageId::Rust),
            },
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2a-lsp-status"),
        result: QueryResponse::LspHostStatus {
            status: LspHostStatus {
                max_live_lsps: MAX_LIVE_LSPS,
                active_count: 1,
                instances: vec![LspInstanceSummary {
                    workspace_scope_id: scope_id.clone(),
                    language_id: LspLanguageId::Rust,
                    state: LspInstanceState::Warm,
                    rss_bytes: SafeU64::from_u32(128_000_000),
                    effective_ttl_ms: SafeU64::from_u32(180_000),
                    last_used_at_ms: Some(ts),
                }],
                symbol_cache_bytes: SafeU64::from_u32(64_000),
                updated_at_ms: ts,
            },
        },
    })?;
    let repo_map = RepoMapSnapshot {
        workspace_scope_id: scope_id.clone(),
        head_oid: "deadbeef".to_owned(),
        tracked_tree_digest: Some(sha.clone()),
        static_segment: RepoMapSegment {
            kind: RepoMapSegmentKind::StaticL1,
            content: "src/lib.rs: pub fn run()".to_owned(),
            estimated_tokens: 120,
            file_count: 12,
        },
        dynamic_segment: Some(RepoMapSegment {
            kind: RepoMapSegmentKind::DynamicL3,
            content: "src/main.rs: fn main()".to_owned(),
            estimated_tokens: 40,
            file_count: 2,
        }),
        total_estimated_tokens: 160,
        used_warm_lsp: false,
        generated_at_ms: ts,
    };
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2a-map"),
        result: QueryResponse::RepoMapSnapshot { snapshot: repo_map },
    })?;
    let pulse = VerifyPulseEnvelope {
        session_id: session_id.clone(),
        workspace_scope_id: Some(scope_id.clone()),
        workspace_edit_gen: SafeU64::from_u32(7),
        trust: ContentTrust::UntrustedWebContent,
        cards: vec![RootCauseCard {
            trust: ContentTrust::UntrustedWebContent,
            primary: VerifyPulseDiagnostic {
                layer: VerifyPulseLayer::Server,
                at_ms: ts,
                path: "/api/items/:id".to_owned(),
                code_or_status: "500".to_owned(),
                message: "panic in handler".to_owned(),
                fingerprint: sha.clone(),
            },
            correlated_browser_symptoms: vec![VerifyPulseDiagnostic {
                layer: VerifyPulseLayer::Browser,
                at_ms: ts,
                path: "/api/items/:id".to_owned(),
                code_or_status: "500".to_owned(),
                message: "HTTP 500".to_owned(),
                fingerprint: sha.clone(),
            }],
        }],
        circuit_breaker: VerifyPulseCircuitBreakerState::Tripped {
            repeated_rounds: 2,
            fingerprints: vec![sha.clone()],
        },
        rendered_l3_bytes: 512,
        updated_at_ms: ts,
    };
    let shadow = ShadowPrecompactStatus {
        session_id: session_id.clone(),
        bot_id: bot_id.clone(),
        profile: ProviderCacheProfile::Anthropic1h,
        phase: ShadowPrecompactPhase::Ready,
        trigger_at_ms: SafeU64::from_u32(3_240_000),
        cache_expires_at_ms: SafeU64::from_u32(3_600_000),
        source_through_seq: SafeU64::from_u32(99),
        workspace_generation: SafeU64::from_u32(4),
        capsule_sha256: Some(sha.clone()),
        updated_at_ms: ts,
    };
    let _ = roundtrip(&StreamDeltaEvent::VerifyPulseUpdated {
        session_id: session_id.clone(),
        envelope: Box::new(pulse),
        seq: SafeU64::from_u32(1),
    })?;
    let _ = roundtrip(&StreamDeltaEvent::ShadowPrecompactReady {
        session_id: session_id.clone(),
        status: Box::new(shadow),
        seq: SafeU64::from_u32(2),
    })?;

    // 2. P2-B: Visual closed-loop, Worktree pool, Safe clone, WorkspaceSet, Threads, Doctor
    let frame_id = FrameId {
        session_id: session_id.clone(),
        target_generation: SafeU64::from_u32(1),
        document_epoch: SafeU64::from_u32(5),
        sequence: SafeU64::from_u32(9),
    };
    let picked = PickedElement {
        trust: ContentTrust::UntrustedWebContent,
        frame_id: frame_id.clone(),
        document_epoch: SafeU64::from_u32(5),
        css_selector: "button.primary".to_owned(),
        fallback_locator: Some("role=button[name='Save']".to_owned()),
        source_hint: Some("src/App.tsx:18".to_owned()),
        tag: "button".to_owned(),
        bbox: ViewportBbox {
            x: 10.0,
            y: 20.0,
            width: 120.0,
            height: 36.0,
        },
        attributes: vec![BrowserAttributePair {
            name: "class".to_owned(),
            value: "primary".to_owned(),
        }],
        computed_styles: vec![BrowserAttributePair {
            name: "color".to_owned(),
            value: "rgb(255, 255, 255)".to_owned(),
        }],
        style_sheet_id: Some("ss-1".to_owned()),
        requires_human_confirmation: true,
    };
    let css_patch = CssDiffPatch {
        trust: ContentTrust::UntrustedWebContent,
        document_epoch: SafeU64::from_u32(5),
        entries: vec![CssDiffEntry {
            ref_index: 1,
            selector: "button.primary".to_owned(),
            source_hint: Some("src/App.tsx:18".to_owned()),
            property: "border-radius".to_owned(),
            before: "4px".to_owned(),
            after: "8px".to_owned(),
        }],
        inline_style_fallback: false,
        requires_human_confirmation: true,
    };
    let bundle = MultiElementAnnotationBundle {
        trust: ContentTrust::UntrustedWebContent,
        document_epoch: SafeU64::from_u32(5),
        elements: vec![picked],
        css_diffs: Some(css_patch.clone()),
        brush: Some(BrushAnnotationLayer {
            trust: ContentTrust::UntrustedWebContent,
            document_epoch: SafeU64::from_u32(5),
            screenshot_ref: sha.clone(),
            strokes: vec![BrushStroke {
                kind: BrushStrokeKind::Arrow,
                points: vec![
                    BrushPoint {
                        x_permille: 100,
                        y_permille: 120,
                    },
                    BrushPoint {
                        x_permille: 240,
                        y_permille: 260,
                    },
                ],
                anchored_element_indices: vec![1],
            }],
            requires_human_confirmation: true,
        }),
        cursor_trace: Some(SparseCursorTrace {
            trust: ContentTrust::UntrustedWebContent,
            document_epoch: SafeU64::from_u32(5),
            samples: vec![CursorSample {
                t_ms: 0,
                x_permille: 100,
                y_permille: 120,
                kind: CursorSampleKind::Click,
                target_ref_idx: Some(1),
            }],
            keyframes: vec![
                SemanticKeyframe {
                    t_ms: 0,
                    reason: SemanticKeyframeReason::Click,
                    asset_ref: sha.clone(),
                },
                SemanticKeyframe {
                    t_ms: 500,
                    reason: SemanticKeyframeReason::DomChange,
                    asset_ref: sha.clone(),
                },
                SemanticKeyframe {
                    t_ms: 1_000,
                    reason: SemanticKeyframeReason::RouteChange,
                    asset_ref: sha.clone(),
                },
            ],
            requires_human_confirmation: true,
        }),
        requires_human_confirmation: true,
    };
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("p2b-bundle"),
        command: CommandRequest::SubmitVisualAnnotationBundle {
            session_id: session_id.clone(),
            bundle: Box::new(bundle),
            human_confirmed: true,
        },
    })?;
    let _ = roundtrip(&ClientFrame::Command {
        request_id: RequestId::new("p2b-css-revert"),
        command: CommandRequest::RevertBrowserCssEdits {
            session_id: session_id.clone(),
            expected_document_epoch: SafeU64::from_u32(5),
            target: CssRevertTarget::Single {
                ref_index: 1,
                property: "border-radius".to_owned(),
            },
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2b-pool"),
        result: QueryResponse::WorktreePoolStatus {
            workspace_scope_id: scope_id.clone(),
            slots: vec![WorktreePoolSlotView {
                slot_id: "slot-0".to_owned(),
                workspace_scope_id: scope_id.clone(),
                state: WorktreePoolSlotState::StandbyWarm,
                leased_worktree_id: Some(worktree_id.clone()),
                cow_seeded: true,
                updated_at_ms: ts,
            }],
            low_disk_paused: false,
        },
    })?;
    let _ = roundtrip(&StreamDeltaEvent::CloneProgress {
        session_id: session_id.clone(),
        event: CloneProgressEvent {
            clone_id: clone_id.clone(),
            stage: CloneProgressStage::ReceivingObjects,
            percent: 45,
            message: "Receiving objects 45%".to_owned(),
            workspace: None,
            updated_at_ms: ts,
        },
        seq: SafeU64::from_u32(3),
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2b-sets"),
        result: QueryResponse::WorkspaceSetList {
            sets: vec![WorkspaceSetView {
                set_id: set_id.clone(),
                display_name: "Core + Shared".to_owned(),
                primary_scope_id: scope_id.clone(),
                linked_roots: vec![LinkedWorkspaceRoot {
                    alias: "shared".to_owned(),
                    workspace_scope_id: linked_scope_id,
                    display_name: "shared-lib".to_owned(),
                    read_only: true,
                }],
                created_at_ms: ts,
                updated_at_ms: ts,
            }],
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2b-threads"),
        result: QueryResponse::UnifiedThreadList {
            rows: vec![UnifiedThreadRow {
                session_id: session_id.clone(),
                title: "Refactor auth".to_owned(),
                workspace_scope_id: Some(scope_id.clone()),
                workspace_label: "hexagon".to_owned(),
                worktree_branch: Some("feat/auth".to_owned()),
                backend_id: Some(backend_id),
                status_facet: ThreadStatusFacet::Running,
                has_needs_you: false,
                has_verify_alert: false,
                active_epoch_no: 2,
                updated_at_ms: ts,
            }],
            next_cursor: None,
            has_more: false,
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2b-doctor"),
        result: QueryResponse::DoctorReport {
            report: DoctorReport {
                checks: vec![DoctorCheckItem {
                    check_id: "connection".to_owned(),
                    domain: DoctorDomain::NetworkConnectivity,
                    severity: DoctorSeverity::Ok,
                    plain_cause_i18n_key: "doctor.ready".to_owned(),
                    impact_i18n_key: "doctor.noImpact".to_owned(),
                    suggested_fix_id: Some(AllowlistedFixId::RefreshProbeCache),
                    detail_redacted: String::new(),
                }],
                ai_guidance_markdown: None,
                generated_at_ms: ts,
            },
        },
    })?;

    // 3. P2-C: Secret providers, Account hot-switch, Multi-window Draft CAS & legacy compat
    let secret_ref = SecretRefView {
        provider: SecretProviderKind::OnePasswordCli,
        uri: "op://Work/Anthropic/credential".to_owned(),
        redacted_label: "op://Work/Anthropic/credential".to_owned(),
    };
    let profile = AccountProfileView {
        account_id: "acct-anthropic-1".to_owned(),
        provider: "anthropic".to_owned(),
        display_label: "Work Org".to_owned(),
        secret_ref: secret_ref.clone(),
        cli_home_rel: Some("acct-1".to_owned()),
        priority: 1,
        enabled: true,
        health: AccountHealth::SoftWarn {
            remaining_bps: 1_500,
        },
        cooldown_until_ms: None,
        updated_at_ms: ts,
    };
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2c-accts"),
        result: QueryResponse::AccountProfileList {
            profiles: vec![profile],
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2c-preview"),
        result: QueryResponse::AccountSwitchPreview {
            preview: AccountSwitchPreview {
                session_id: session_id.clone(),
                bot_id: bot_id.clone(),
                from_account_id: "acct-anthropic-1".to_owned(),
                to_account_id: "acct-anthropic-2".to_owned(),
                requires_user_confirm: true,
                est_cache_rebuild_tokens: SafeU64::from_u32(42_000),
                est_cost_microusd: SafeU64::from_u32(126_000),
                has_shadow_draft: true,
                action_digest: Some(sha.clone()),
            },
        },
    })?;
    let _ = roundtrip(&ServerFrame::QueryResult {
        request_id: RequestId::new("p2c-secrets"),
        result: QueryResponse::SecretProviderStatus {
            providers: vec![SecretProviderStatusEntry {
                provider: SecretProviderKind::OnePasswordCli,
                available: true,
                active_lease_count: 0,
                lease_epoch: SafeU64::from_u32(3),
                last_zeroize_reason: Some(SecretLeaseZeroizeReason::ScreenLocked),
                last_zeroized_at_ms: Some(ts),
            }],
        },
    })?;
    let _ = roundtrip(&ServerFrame::CommandAck {
        request_id: RequestId::new("p2c-conflict"),
        result: CommandResponse::SessionDraftConflict {
            conflict: DraftConflict {
                server_queued_messages: vec![],
                session_id: session_id.clone(),
                server_revision: SafeU64::from_u32(5),
                server_text: "Latest text from window B".to_owned(),
                server_stashed_text: None,
                server_writer_window_id: "win-b".to_owned(),
                server_updated_at_ms: ts,
            },
        },
    })?;
    let _ = roundtrip(&StreamDeltaEvent::SessionDraftUpdated {
        session_id: session_id.clone(),
        revision: SafeU64::from_u32(5),
        writer_window_id: "win-b".to_owned(),
        updated_at_ms: ts,
        cleared: false,
        seq: SafeU64::from_u32(4),
    })?;

    // 4. Legacy missing-field JSON compatibility for additive P2 fields
    let legacy_save: CommandRequest = from_str(
        r#"{"op":"save_session_draft","session_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d6001","text":"hi"}"#,
    )?;
    match legacy_save {
        CommandRequest::SaveSessionDraft {
            base_revision,
            window_id,
            ..
        } => {
            assert_eq!(base_revision, None);
            assert_eq!(window_id, None);
        }
        other => return Err(format!("unexpected legacy SaveSessionDraft: {other:?}").into()),
    }
    let legacy_draft: SessionDraft = from_str(
        r#"{"session_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d6001","text":"hi","updated_at_ms":1000}"#,
    )?;
    assert_eq!(legacy_draft.revision, SafeU64::ZERO);
    assert_eq!(legacy_draft.writer_window_id, "");

    let legacy_saved: CommandResponse = from_str(
        r#"{"op":"session_draft_saved","session_id":"01960c1a-7b2e-7a11-8f30-aa2b3c4d6001","updated_at_ms":1000,"attachment_count":0}"#,
    )?;
    match legacy_saved {
        CommandResponse::SessionDraftSaved {
            revision,
            writer_window_id,
            ..
        } => {
            assert_eq!(revision, SafeU64::ZERO);
            assert_eq!(writer_window_id, "");
        }
        other => return Err(format!("unexpected legacy SessionDraftSaved: {other:?}").into()),
    }

    let minimal_bundle: MultiElementAnnotationBundle = from_str(r#"{"document_epoch":5}"#)?;
    assert_eq!(minimal_bundle.trust, ContentTrust::UntrustedWebContent);
    assert!(minimal_bundle.requires_human_confirmation);

    // 5. TypeScript export coverage + D41 zero-proxy invariant
    let ts_bindings = export_typescript()?;
    assert!(
        !ts_bindings.to_ascii_lowercase().contains("proxy"),
        "D41 protocol contract forbids any proxy fields"
    );
    for sym in [
        "export type LspLanguageId =",
        "export type RepoMapSnapshot =",
        "export type VerifyPulseEnvelope =",
        "export type ShadowPrecompactStatus =",
        "export type PickedElement =",
        "export type CssDiffPatch =",
        "export type MultiElementAnnotationBundle =",
        "export type BrushAnnotationLayer =",
        "export type SparseCursorTrace =",
        "export type WorktreePoolSlotView =",
        "export type CloneProgressEvent =",
        "export type WorkspaceSetView =",
        "export type UnifiedThreadRow =",
        "export type DoctorReport =",
        "export type SecretRefView =",
        "export type AccountProfileView =",
        "export type AccountSwitchPreview =",
        "export type SecretLeaseZeroizeReason =",
        "export type DraftConflict =",
        r#"kind: "verify_pulse_updated""#,
        r#"kind: "shadow_precompact_ready""#,
        r#"kind: "clone_progress""#,
        r#"kind: "session_draft_updated""#,
        r#"op: "session_draft_conflict""#,
    ] {
        assert!(
            ts_bindings.contains(sym),
            "generated TS bindings missing P2 symbol `{sym}`"
        );
    }

    Ok(())
}

#[test]
fn inv_v414_sec6_timeline_wire() -> TestResult {
    let steer = r#"{"kind":"user_message","text":"more","attachments":[],"mentions":[],"steered_turn_id":"01960c1a-7b30-7a11-8f30-1a2b3c4d5e02"}"#;
    let value: TimelineEntryKind = from_str(steer)?;
    assert!(roundtrip(&value)?.contains("01960c1a-7b30-7a11-8f30-1a2b3c4d5e02"));
    Ok(())
}
