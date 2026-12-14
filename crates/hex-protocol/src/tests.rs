//! Unit tests for `hex-protocol`: CI zero-drift TS export, standard Turn <= 4,000 B
//! wire budget, D09 three-axis UI derivation, D15 `SafeU64` bounds, and contract invariants.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

use crate::test_json::{from_str, to_string};
use crate::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn bindings_ts_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/protocol-ts/src/bindings.ts")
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
    assert_eq!(first, second, "TypeScript export must be byte-deterministic");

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
            session_id: session_id.clone(),
            text: "Inspect Cargo.toml and summarize the workspace crate layers.".to_owned(),
            attachments: Vec::new(),
            mentions: Vec::new(),
            override_backend_id: None,
            override_model_id: None,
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
    for frame in [&ack_frame, &started, &tool_read, &delta_1, &delta_2, &completed] {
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
    assert!(!ExecutionHostId::RemoteHost {
        host_id: "mac-studio-01".to_owned()
    }
    .is_local());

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
            session_id: session_id.clone(),
            text: "Fix button alignment".to_owned(),
            attachments: vec![MessageAttachment::ElementAnnotation { annotation }],
            mentions: vec![bot_id.clone()],
            override_backend_id: None,
            override_model_id: None,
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
    assert_eq!(ProtocolVersionInfo::current().daemon_instance_epoch, SafeU64::ZERO);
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

    for term in blacklisted_terms {
        assert!(
            !ts.contains(term),
            "generated TypeScript bindings must not contain blacklisted term `{term}`"
        );
    }

    let forbidden_secret_fields = [
        "api_key:",
        "access_token:",
        "refresh_token:",
        "secret_key:",
        "bearer_token:",
        "password:",
    ];
    for field in forbidden_secret_fields {
        assert!(
            !ts.contains(field),
            "protocol DTOs must never expose plaintext credential field `{field}`"
        );
    }

    // Also audit all non-test protocol Rust source files for blacklisted terms.
    let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    for file_name in [
        "lib.rs",
        "primitives.rs",
        "session.rs",
        "bot_group.rs",
        "backend_telemetry.rs",
        "cua_browser.rs",
        "frames.rs",
    ] {
        let content = fs::read_to_string(src_dir.join(file_name))?;
        for term in blacklisted_terms {
            assert!(
                !content.contains(term),
                "source file `{file_name}` must not contain blacklisted term `{term}`"
            );
        }
    }

    // Also audit `packages/protocol-ts/src/index.ts` for blacklisted terms and duplicate type definitions.
    let ts_index_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/protocol-ts/src/index.ts");
    let ts_index = fs::read_to_string(&ts_index_path)?;
    assert!(
        ts_index.contains("export type * from \"./bindings\";"),
        "index.ts must re-export generated types from ./bindings"
    );
    assert!(
        !ts_index.contains("export interface ") && !ts_index.contains("export type ClientFrame"),
        "index.ts must not duplicate generated domain types"
    );
    for term in blacklisted_terms {
        assert!(
            !ts_index.contains(term),
            "packages/protocol-ts/src/index.ts must not contain blacklisted term `{term}`"
        );
    }

    Ok(())
}
