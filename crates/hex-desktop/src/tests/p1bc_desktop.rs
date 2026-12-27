//! Stage 1 unit tests for P1BC-PROTO-DESKTOP:
//! - Ephemeral one-shot OAuth 2.1 `127.0.0.1:0` loopback listener (RFC 9207 `iss`/`state`,
//!   favicon resilience, timeout/cancel teardown, 0 plaintext code leakage in Debug)
//! - `WakeMonitor` atomic `wake_epoch` & `150ms` `race_wake_reconnect`
//! - `bridge::validation`, `rpc`, `v3`, and `streams` coverage for all P1B/P1C/D61 frames

use crate::{
    bridge::{self, Lane},
    events,
    oauth_callback::{
        MAX_ACTIVE_OAUTH_LISTENERS, OAuthCallbackError, OAuthCallbackListener,
        OAuthListenerRegistry, parse_callback_request,
    },
    rpc, streams,
    wake_monitor::{WAKE_RACE_WINDOW, WakeMonitor, WakeRaceOutcome, race_wake_reconnect},
};
use hex_protocol::*;
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
};

type Test = std::result::Result<(), Box<dyn std::error::Error>>;

fn v7(n: u8) -> String {
    format!("0196a111-1111-7111-8111-1111111111{n:02x}")
}

#[tokio::test]
async fn oauth_callback_one_shot_accepts_valid_rfc9207_and_closes_port() -> Test {
    let listener = OAuthCallbackListener::bind()
        .await
        .map_err(|e| format!("{e:?}"))?;
    let port = listener.port();
    assert!(listener.redirect_uri().starts_with("http://127.0.0.1:"));
    let (_tx, rx) = watch::channel(false);

    let wait = tokio::spawn(listener.wait_once(
        "state-xyz-999".to_owned(),
        Some("https://auth.example.com".to_owned()),
        Duration::from_secs(5),
        rx,
    ));

    // Favicon request should receive 404 without terminating the one-shot listener.
    let mut fav = TcpStream::connect(("127.0.0.1", port)).await?;
    fav.write_all(b"GET /favicon.ico HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await?;
    let mut fav_resp = Vec::new();
    fav.read_to_end(&mut fav_resp).await?;
    assert!(String::from_utf8_lossy(&fav_resp).starts_with("HTTP/1.1 404"));

    // Valid callback with RFC 9207 iss + state succeeds.
    let mut cb = TcpStream::connect(("127.0.0.1", port)).await?;
    cb.write_all(
        b"GET /callback?code=secret-auth-code-42&state=state-xyz-999&iss=https%3A%2F%2Fauth.example.com HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await?;
    let mut cb_resp = Vec::new();
    cb.read_to_end(&mut cb_resp).await?;
    let resp_str = String::from_utf8_lossy(&cb_resp);
    assert!(resp_str.starts_with("HTTP/1.1 200 OK"));
    assert!(resp_str.contains("Cache-Control: no-store"));
    assert!(resp_str.contains("Content-Security-Policy: default-src 'none'; sandbox"));

    let payload = wait.await?.map_err(|e| format!("{e:?}"))?;
    assert_eq!(payload.code.as_str(), "secret-auth-code-42");
    assert_eq!(payload.state, "state-xyz-999");
    assert_eq!(payload.issuer.as_deref(), Some("https://auth.example.com"));

    // Debug representation must NEVER leak the authorization code.
    let dbg = format!("{payload:?}");
    assert!(!dbg.contains("secret-auth-code-42"));
    assert!(dbg.contains("[REDACTED]"));

    // Port must be closed immediately after one-shot completion.
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    Ok(())
}

#[tokio::test]
async fn oauth_callback_rejects_bad_state_issuer_and_honors_cancel_and_timeout() -> Test {
    // State mismatch
    let raw_bad_state = b"GET /callback?code=abc&state=wrong HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    assert_eq!(
        parse_callback_request(raw_bad_state, "expected", None),
        Err(OAuthCallbackError::StateMismatch)
    );

    // RFC 9207 issuer mismatch
    let raw_bad_iss =
        b"GET /callback?code=abc&state=ok&iss=https%3A%2F%2Fevil.example HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    assert_eq!(
        parse_callback_request(raw_bad_iss, "ok", Some("https://auth.example.com")),
        Err(OAuthCallbackError::IssuerMismatch)
    );

    // Missing RFC 9207 issuer when expected
    let raw_no_iss = b"GET /callback?code=abc&state=ok HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    assert_eq!(
        parse_callback_request(raw_no_iss, "ok", Some("https://auth.example.com")),
        Err(OAuthCallbackError::IssuerMismatch)
    );

    // Cancel teardown
    let listener = OAuthCallbackListener::bind()
        .await
        .map_err(|e| format!("{e:?}"))?;
    let port = listener.port();
    let (tx, rx) = watch::channel(false);
    let wait = tokio::spawn(listener.wait_once("s1".to_owned(), None, Duration::from_secs(60), rx));
    let _ = tx.send(true);
    assert_eq!(wait.await?, Err(OAuthCallbackError::Cancelled));
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

    // Timeout teardown
    let listener2 = OAuthCallbackListener::bind()
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (_tx2, rx2) = watch::channel(false);
    let res = listener2
        .wait_once("s2".to_owned(), None, Duration::from_millis(25), rx2)
        .await;
    assert_eq!(res, Err(OAuthCallbackError::Timeout));
    Ok(())
}

#[tokio::test]
async fn wake_monitor_increments_epoch_and_races_within_150ms_window() -> Test {
    assert_eq!(WAKE_RACE_WINDOW, Duration::from_millis(150));
    let monitor = WakeMonitor::new();
    let notify = monitor.notify_handle();
    let waiter = tokio::spawn(async move {
        notify.notified().await;
    });
    tokio::task::yield_now().await;

    monitor.mark_will_sleep();
    assert!(monitor.is_sleeping());
    let e1 = monitor.record_wake();
    assert_eq!(e1, 1);
    assert!(!monitor.is_sleeping());
    assert_eq!(monitor.current_epoch(), 1);
    waiter.await?;

    // Monotonic native sync ignores stale/equal epochs and advances on higher ones.
    assert_eq!(monitor.sync_native_state(1, false), None);
    assert_eq!(monitor.sync_native_state(4, false), Some(4));
    assert_eq!(monitor.current_epoch(), 4);

    // Host::notify_system_wake increments the Host's internal WakeMonitor epoch.
    let host = crate::host::Host::new(std::path::PathBuf::new(), std::path::PathBuf::new());
    assert_eq!(host.notify_system_wake(), 1);
    assert_eq!(host.wake_monitor().current_epoch(), 1);

    // Case 1: fast healthy old probe keeps existing socket.
    let kept: WakeRaceOutcome<u32> = race_wake_reconnect(
        async { true },
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Some(99)
        },
        WAKE_RACE_WINDOW,
    )
    .await;
    assert_eq!(kept, WakeRaceOutcome::KeptExisting);

    // Case 2: stalled old probe (>150ms) replaced immediately after 150ms window with fresh socket.
    let replaced: WakeRaceOutcome<u32> = race_wake_reconnect(
        async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            true
        },
        async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Some(42)
        },
        Duration::from_millis(50),
    )
    .await;
    assert_eq!(replaced, WakeRaceOutcome::Replaced(42));

    // Case 3: failed old probe + failed fresh dial -> BothFailed.
    let failed: WakeRaceOutcome<u32> =
        race_wake_reconnect(async { false }, async { None }, WAKE_RACE_WINDOW).await;
    assert_eq!(failed, WakeRaceOutcome::BothFailed);
    Ok(())
}

#[test]
fn p1bc_validation_pairing_timeouts_and_streams_are_enforced() -> Test {
    let sid = SessionId::new(v7(1));
    let tid = TurnId::new(v7(2));
    let wid = UuidV7::new(v7(3));
    let bid = UuidV7::new(v7(4));
    let lid = UuidV7::new(v7(5));
    let bot = BotId::new(v7(6));
    let task = GroupTaskId::new(v7(7));
    let sha = Sha256Hex::new("b".repeat(64));
    let scope = WorkspaceScopeId::new("ws-p1bc-test");

    // 1. Renderer cannot forge host_approval_receipt_id on sensitive P1BC commands.
    let forged_mcp = CommandRequest::UpsertExternalMcpServer {
        input: McpServerDraftInput {
            server_id: None,
            display_name: "Docs".to_owned(),
            transport_kind: McpTransportKind::StreamableHttp,
            endpoint_or_cmd: "https://mcp.example.com".to_owned(),
            args: vec![],
            env_keys: vec![],
            oauth_secret_ref: None,
            protocol_era: McpProtocolEra::Auto,
            workspace_scope_id: None,
            enabled: true,
        },
        host_approval_receipt_id: Some(ApprovalReceiptId::new(v7(9))),
    };
    assert!(bridge::renderer_command(&forged_mcp).is_err());

    let forged_manifest = CommandRequest::UpsertCliAdapterManifest {
        manifest: CliAdapterManifest {
            manifest_id: "custom-cli".to_owned(),
            display_name: "Custom CLI".to_owned(),
            bin_path: "/usr/local/bin/custom-cli".to_owned(),
            bin_sha256: Some(sha.clone()),
            new_args: vec![],
            resume_args: vec![],
            session_id_regex: None,
            transcript_glob: None,
            env_allowlist: vec![],
            supports_slash_escape: false,
            enabled: true,
            updated_at_ms: SafeU64::ZERO,
        },
        host_approval_receipt_id: Some(ApprovalReceiptId::new(v7(10))),
    };
    assert!(bridge::renderer_command(&forged_manifest).is_err());

    // 2. Slow P1BC commands enter extended execution/reply_budget buckets.
    let synth = ClientFrame::Command {
        request_id: RequestId::new("req-synth"),
        command: CommandRequest::SynthesizeUserHookDraft {
            prompt: "Block rm -rf before bash runs".to_owned(),
            workspace_scope_id: Some(scope.clone()),
        },
    };
    assert!(Lane::Command.validate(&synth).is_ok());
    assert!(bridge::execution(&synth));
    assert_eq!(bridge::reply_budget(&synth), Duration::from_secs(30));

    let switch_cli = ClientFrame::Command {
        request_id: RequestId::new("req-cli"),
        command: CommandRequest::SwitchToCliPty {
            session_id: sid.clone(),
            bot_id: bot.clone(),
            manifest_id: None,
            cols: Some(120),
            rows: Some(40),
        },
    };
    assert!(Lane::Command.validate(&switch_cli).is_ok());
    assert!(bridge::execution(&switch_cli));

    // 3. Reject invalid PreToolUse async hook and blank force_reason on UpdateGroupTask.
    let bad_hook = ClientFrame::Command {
        request_id: RequestId::new("req-bad-hook"),
        command: CommandRequest::UpsertUserHook {
            spec: UserToolHookSpec {
                hook_id: "h1".to_owned(),
                scope: UserHookScope::UserGlobal,
                event: UserHookEvent::PreToolUse,
                tool_matcher_glob: "*".to_owned(),
                path_matcher_glob: None,
                command: "/bin/true".to_owned(),
                args: vec![],
                timeout_ms: DEFAULT_HOOK_TIMEOUT_MS,
                on_failure: UserHookFailurePolicy::FailClosed,
                run_async: true,
                enabled: true,
                expected_digest: None,
                description: None,
            },
            host_approval_receipt_id: None,
        },
    };
    assert!(Lane::Command.validate(&bad_hook).is_err());

    let blank_force = ClientFrame::Command {
        request_id: RequestId::new("req-blank-force"),
        command: CommandRequest::UpdateGroupTask {
            task_id: task.clone(),
            expected_rev: SafeU64::from_u32(1),
            title: None,
            done_means: None,
            status: Some(GroupTaskStatus::Done),
            priority: None,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: None,
            force_reason: Some("   ".to_owned()),
            host_approval_receipt_id: None,
        },
    };
    assert!(Lane::Command.validate(&blank_force).is_err());

    // 4. Pairing & StreamDeltaEvent checks for AskWizard + QuestionBubble + CliInteropDelta.
    let wizard = AskWizardView {
        wizard_id: wid.clone(),
        session_id: sid.clone(),
        turn_id: tid.clone(),
        bot_id: Some(bot.clone()),
        state: AskWizardState::Pending,
        questions: vec![AskWizardQuestion {
            question_id: "q1".to_owned(),
            header: "Deploy".to_owned(),
            prompt: "Target environment?".to_owned(),
            options: vec![
                AskWizardOption {
                    option_id: "staging".to_owned(),
                    label: "Staging".to_owned(),
                    description: None,
                    recommended: true,
                },
                AskWizardOption {
                    option_id: "prod".to_owned(),
                    label: "Production".to_owned(),
                    description: None,
                    recommended: false,
                },
            ],
            multi_select: false,
            allow_custom_text: false,
            context_refs: vec![],
        }],
        draft_answers: vec![],
        created_at_ms: SafeU64::from_u32(10),
        expires_at_ms: SafeU64::from_u32(310_000),
        updated_at_ms: SafeU64::from_u32(10),
        needs_you_item_id: None,
    };
    let bubble = QuestionBubbleView {
        bubble_id: bid.clone(),
        parent_session_id: sid.clone(),
        child_task_id: task.clone(),
        child_session_id: None,
        workspace_scope_id: Some(scope),
        bubble_epoch: SafeU64::from_u32(1),
        kind: QuestionBubbleKind::FactualClarification,
        state: QuestionBubbleState::Pending,
        question: "Which module owns this table?".to_owned(),
        evidence_refs: vec![],
        answer_text: None,
        created_at_ms: SafeU64::from_u32(10),
        updated_at_ms: SafeU64::from_u32(10),
    };

    assert!(rpc::query(
        &QueryRequest::GetAskWizard {
            wizard_id: wid.clone()
        },
        &QueryResponse::AskWizardDetail {
            wizard: Some(Box::new(wizard.clone()))
        },
    ));
    assert!(rpc::command(
        &CommandRequest::CancelAskWizard {
            wizard_id: wid.clone()
        },
        &CommandResponse::AskWizardUpdated {
            wizard: Box::new(wizard.clone())
        },
    ));

    let topic = StreamTopic::SessionTimeline {
        session_id: sid.clone(),
    };
    assert!(streams::matches_topic(
        &topic,
        &StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::QuestionWizardOpened {
                session_id: sid.clone(),
                turn_id: tid,
                wizard: Box::new(wizard),
                seq: SafeU64::from_u32(1),
            }
        },
        SafeU64::from_u32(1),
    ));
    assert!(streams::matches_topic(
        &topic,
        &StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::QuestionBubbleOpened {
                session_id: sid.clone(),
                bubble: Box::new(bubble),
                seq: SafeU64::from_u32(2),
            }
        },
        SafeU64::from_u32(2),
    ));
    assert!(streams::matches_topic(
        &topic,
        &StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::QuestionBubbleResolved {
                session_id: sid.clone(),
                bubble_id: bid,
                child_task_id: task,
                bubble_epoch: SafeU64::from_u32(2),
                state: QuestionBubbleState::Superseded,
                seq: SafeU64::from_u32(3),
            }
        },
        SafeU64::from_u32(3),
    ));

    let cli_entry = TimelineEntry {
        seq: SafeU64::from_u32(9),
        session_id: sid,
        timestamp_ms: SafeU64::from_u32(100),
        kind: TimelineEntryKind::CliInteropDelta {
            lease_id: lid.clone(),
            backend_id: BackendId::new(v7(8)),
            handoff_mode: CliInteropHandoffMode::ExclusiveLeaseHandoff,
            summary: CliInteropReconcileSummary {
                lease_id: lid,
                auth_or_config_only: false,
                new_turns_detected: 1,
                goal: Some("Ran quick fix in CLI".to_owned()),
                edits: vec!["src/lib.rs".to_owned()],
                pending: vec![],
                auth_changed: false,
                claude_context_epoch_recommended: false,
                synced_through_seq: Some(SafeU64::from_u32(8)),
                timeline_entry_seq: Some(SafeU64::from_u32(9)),
                reconciled_at_ms: SafeU64::from_u32(100),
            },
        },
    };
    assert!(rpc::timeline(&cli_entry));
    Ok(())
}

#[test]
fn p1bc_r2_system_wake_allowlisted_and_direct_start_oauth_blocked() -> Test {
    // P0-1: hex://system-wake is allowlisted in events::allowed.
    assert!(events::allowed(
        events::SYSTEM_WAKE,
        &tauri::EventTarget::Any
    ));
    assert!(events::allowed(
        events::SYSTEM_WAKE,
        &tauri::EventTarget::labeled("main"),
    ));
    assert!(!events::allowed(
        events::SYSTEM_WAKE,
        &tauri::EventTarget::labeled("other"),
    ));

    // P1-1: Renderer MUST NOT call CommandRequest::StartMcpOAuth directly via hex_command,
    // while trusted host dispatch (Lane::Command.validate) still accepts valid loopback redirect_uri.
    let direct_oauth = CommandRequest::StartMcpOAuth {
        server_id: McpServerId::new("mcp-srv-1"),
        redirect_uri: "http://127.0.0.1:43210/callback".to_owned(),
        extra_scopes: vec!["repo:read".to_owned()],
    };
    assert!(bridge::renderer_command(&direct_oauth).is_err());
    let host_frame = ClientFrame::Command {
        request_id: RequestId::new("req-host-oauth"),
        command: direct_oauth,
    };
    assert!(Lane::Command.validate(&host_frame).is_ok());
    Ok(())
}

#[tokio::test]
async fn p1bc_r2_oauth_registry_bounds_and_noise_slowloris_tolerance() -> Test {
    // P1-2: Bounded registry (<= 4 global cap, same-server cancel+replace, token-checked finish).
    let reg = OAuthListenerRegistry::default();
    let s1 = McpServerId::new("srv-1");
    let (tok1a, rx1a) = reg.register(s1.clone()).map_err(|e| format!("{e:?}"))?;
    let (tok1b, rx1b) = reg.register(s1.clone()).map_err(|e| format!("{e:?}"))?;
    assert!(
        *rx1a.borrow(),
        "replacing same server_id must cancel previous listener"
    );
    assert!(!*rx1b.borrow());
    assert_eq!(reg.active_count(), 1);
    reg.finish(&s1, tok1a); // stale token must not remove replacement
    assert_eq!(reg.active_count(), 1);

    for idx in 2..=MAX_ACTIVE_OAUTH_LISTENERS {
        let _ = reg
            .register(McpServerId::new(format!("srv-{idx}")))
            .map_err(|e| format!("{e:?}"))?;
    }
    assert_eq!(reg.active_count(), MAX_ACTIVE_OAUTH_LISTENERS);
    let overflow = reg.register(McpServerId::new("srv-overflow"));
    assert!(matches!(overflow, Err(err) if err.code == ErrorCode::RateLimited));
    reg.finish(&s1, tok1b);
    assert_eq!(reg.active_count(), MAX_ACTIVE_OAUTH_LISTENERS - 1);

    // P1-3: Non-/callback (404), non-GET (405), and silent Slowloris peer do not kill listener.
    let listener = OAuthCallbackListener::bind()
        .await
        .map_err(|e| format!("{e:?}"))?;
    let port = listener.port();
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let (_close_tx, close_rx) = watch::channel(false);
    let wait = tokio::spawn(listener.wait_once_with_shutdown(
        "state-r2".to_owned(),
        None,
        Duration::from_secs(5),
        Duration::from_millis(60),
        cancel_rx,
        close_rx,
    ));

    // 1. Silent Slowloris client connects and writes nothing; 60ms read timeout drops it.
    let _slowloris = TcpStream::connect(("127.0.0.1", port)).await?;
    tokio::time::sleep(Duration::from_millis(90)).await;

    // 2. Non-/callback noise (/apple-touch-icon.png -> 404) & non-GET (HEAD /callback -> 405).
    let mut icon = TcpStream::connect(("127.0.0.1", port)).await?;
    icon.write_all(b"GET /apple-touch-icon.png HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await?;
    let mut icon_resp = Vec::new();
    icon.read_to_end(&mut icon_resp).await?;
    assert!(String::from_utf8_lossy(&icon_resp).starts_with("HTTP/1.1 404"));

    let mut head = TcpStream::connect(("127.0.0.1", port)).await?;
    head.write_all(b"HEAD /callback?code=x&state=state-r2 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
        .await?;
    let mut head_resp = Vec::new();
    head.read_to_end(&mut head_resp).await?;
    assert!(String::from_utf8_lossy(&head_resp).starts_with("HTTP/1.1 405"));

    // 3. Valid /callback still succeeds after Slowloris + 404 + 405 noise.
    let mut ok_cb = TcpStream::connect(("127.0.0.1", port)).await?;
    ok_cb
        .write_all(
            b"GET /callback?code=code-r2-ok&state=state-r2 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        )
        .await?;
    let mut ok_resp = Vec::new();
    ok_cb.read_to_end(&mut ok_resp).await?;
    let ok_text = String::from_utf8_lossy(&ok_resp);
    assert!(ok_text.starts_with("HTTP/1.1 200 OK"));
    assert!(ok_text.contains("Content-Security-Policy: default-src 'none'; sandbox"));
    let payload = wait.await?.map_err(|e| format!("{e:?}"))?;
    assert_eq!(payload.code.as_str(), "code-r2-ok");

    // 4. App shutdown signal immediately cancels active listener.
    let listener2 = OAuthCallbackListener::bind()
        .await
        .map_err(|e| format!("{e:?}"))?;
    let (_c_tx, c_rx) = watch::channel(false);
    let (close_tx, close_rx) = watch::channel(false);
    let wait2 = tokio::spawn(listener2.wait_once_with_shutdown(
        "s-close".to_owned(),
        None,
        Duration::from_secs(30),
        Duration::from_secs(5),
        c_rx,
        close_rx,
    ));
    let _ = close_tx.send(true);
    assert_eq!(wait2.await?, Err(OAuthCallbackError::Cancelled));
    Ok(())
}

#[test]
fn workspace_mcp_is_native_only_and_never_accepts_renderer_receipts() {
    for (path, receipt, accepted) in [
        (".mcp.json", None, true),
        (".mcp.json", Some(ApprovalReceiptId::new(v7(1))), false),
        ("other.json", None, false),
    ] {
        let command = CommandRequest::ApproveWorkspaceMcpConfig {
            workspace_scope_id: WorkspaceScopeId::new(format!("dir-{}", "b".repeat(64))),
            rel_path: path.into(),
            expected_sha256: Sha256Hex::new("a".repeat(64)),
            host_approval_receipt_id: receipt,
        };
        assert!(bridge::renderer_command(&command).is_err());
        assert!(crate::approval::review::handles(&command));
        let frame = ClientFrame::Command {
            request_id: RequestId::new(v7(2)),
            command,
        };
        let body = tauri::ipc::InvokeBody::Json(serde_json::json!({"frame":frame}));
        assert_eq!(
            crate::approval::intent("hex_native_command", &body).is_ok(),
            accepted
        );
    }
}

#[test]
fn executable_hook_and_force_require_native_review() -> Test {
    for command in [
        CommandRequest::ApproveWorkspaceHookConfig {
            workspace_scope_id: WorkspaceScopeId::new(format!("dir-{}", "b".repeat(64))),
            rel_path: ".hexagon/hooks.json".into(),
            expected_sha256: Sha256Hex::new("a".repeat(64)),
            host_approval_receipt_id: None,
        },
        CommandRequest::UpsertUserHook {
            spec: serde_json::from_value(
                serde_json::json!({"hook_id":"demo","command":"/usr/bin/true","scope":{"kind":"user_global"},"event":"pre_tool_use","tool_matcher_glob":"*","enabled":true,"on_failure":"fail_closed"}),
            )?,
            host_approval_receipt_id: None,
        },
        CommandRequest::UpdateGroupTask {
            task_id: v7(1).into(),
            expected_rev: SafeU64::from_u32(1),
            title: None,
            done_means: None,
            status: Some(GroupTaskStatus::Done),
            priority: None,
            owner_bot_id: None,
            linked_turn_id: None,
            linked_rel_paths: None,
            force_reason: Some("exception".into()),
            host_approval_receipt_id: None,
        },
    ] {
        assert!(bridge::renderer_command(&command).is_err());
        assert!(crate::approval::review::handles(&command));
        let frame = ClientFrame::Command {
            request_id: RequestId::new(v7(2)),
            command,
        };
        let mut input = serde_json::json!({"frame":frame});
        let check = |v| {
            crate::approval::intent("hex_native_command", &tauri::ipc::InvokeBody::Json(v)).is_ok()
        };
        assert!(check(input.clone()));
        if input["frame"]["command"]["op"] == "approve_workspace_hook_config" {
            let mut wrong = input.clone();
            wrong["frame"]["command"]["rel_path"] = serde_json::json!(".hexagon/other.json");
            assert!(!check(wrong));
        }
        input["frame"]["command"]["host_approval_receipt_id"] = serde_json::json!(v7(3));
        assert!(!check(input));
    }
    Ok(())
}
