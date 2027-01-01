//! D83 Demo v3.8.1 desktop cure regression suite (`INV-D83-01`, `INV-D83-03`, `INV-D83-04` parity).
//!
//! Covers:
//! 1. `P0-1A` Exact Known-Field Sentinel Probe (`approval/fields.rs` + `approval.rs`):
//!    - `rotate_context_epoch.{focus_hint: null, carry_over_prompt: null}` accepted;
//!    - `set_epoch_policy.{session_id: null, policy: { turn_limit: null, ... }}` accepted;
//!    - Nested array DTO omitted `null`/`[]` (`send_message.diff_annotations[i].hunk_id`,
//!      `update_epoch_capsule.digest.receipts[i].{affected_target, digest}`, etc.) accepted;
//!    - Previously omitted top-level/nested DTO fields (`create_group_task`, `fork_session`,
//!      `save_session_draft`, `update_app_settings.patch.native_execution_mode`) accepted;
//!    - Unknown `"evil": null` / `"evil": []` at top-level, nested object, and array element
//!      positions fail-closed rejected;
//!    - Non-null / non-empty-array omitted values rejected;
//!    - Anti-DoS `MAX_OMITTED_PROBES = 32` accepts 32 valid omitted probes and rejects 33.
//! 2. `P0-2` Lock-Free Trusted Origin Cache + GCD Main-Queue Modal Trampoline:
//!    - `Desktop.trusted_origin` starts `false`, turns `true` only on trusted `Finished`,
//!      stays `true` when rejecting an untrusted external URL, resets `false` on `Started`
//!      and window destroy/reset; `trust::trusted_cached` tracks it lock-free;
//!    - `native.m` and `drag.m` trampoline off-main calls via GCD main queue with
//!      `@autoreleasepool`, `dispatch_semaphore_wait`, zero `dispatch_release` (ARC), and
//!      atomic `focus` check inside the main-queue block;
//!    - `events.rs::Listeners::script` reads `trust::trusted_cached` (zero cross-thread `view.url()`).
//! 3. `P1-1` Desktop parity: `rpc::timeline()` accepts blank-text `AssistantMessage` carrying
//!    committed `tool_receipts`.

use super::*;
use hex_protocol::{QueryRequest as Q, QueryResponse as S, SessionId};
use serde_json::{Value, json};
use tauri::{Url, ipc::InvokeBody, webview::PageLoadEvent};

fn frame_body(command: Value) -> InvokeBody {
    InvokeBody::Json(json!({
        "frame": {
            "type": "command",
            "request_id": "d83-req",
            "command": command
        }
    }))
}

fn desktop_for(m: &Mock) -> Desktop {
    let host = Arc::new(Host::new(PathBuf::new(), PathBuf::new()));
    host.ready.send_replace(Some(m.peer.clone()));
    Desktop::new(host, Shortcut::default())
}

// ---------------------------------------------------------------------------
// 1. P0-1A (INV-D83-01): Exact Known-Field Sentinel Probe
// ---------------------------------------------------------------------------

#[test]
fn d83_p0_1a_accepts_all_valid_omitted_nulls_and_empty_arrays_across_top_and_nested_dtos() {
    let valid_commands = [
        // Exact Demo v3.8.1 P0-1A trigger payloads:
        json!({
            "op": "rotate_context_epoch",
            "command_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "scope": { "kind": "whole_room" },
            "inherit_mode": "handoff_capsule",
            "focus_hint": null,
            "trigger_source": "manual_ui",
            "carry_over_prompt": null
        }),
        json!({
            "op": "set_epoch_policy",
            "session_id": null,
            "policy": {
                "compaction_limit": 3,
                "threshold_pct": null,
                "turn_limit": null,
                "milestone_remind": true,
                "action": "remind",
                "default_inherit_mode": "handoff_capsule"
            }
        }),
        // Nested array DTO omitted `null` & `[]`:
        json!({
            "op": "send_message",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "text": "review diff",
            "attachments": [],
            "mentions": [],
            "reply_to": null,
            "reply_target": null,
            "attachment_tokens": [],
            "diff_annotations": [
                {
                    "rel_path": "src/main.rs",
                    "side": "new",
                    "start_line": 10,
                    "end_line": 12,
                    "hunk_id": null,
                    "comment": "check bounds"
                }
            ]
        }),
        json!({
            "op": "update_epoch_capsule",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "capsule_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e03",
            "expected_revision": 1,
            "digest": {
                "goal": "Ship v3.8.1",
                "approved_plan_ref": "",
                "architecture_decisions": [],
                "touched_files": [],
                "verified_tests": [],
                "open_issues": [],
                "receipts": [
                    {
                        "tool_name": "native_command",
                        "summary": "ls -la",
                        "affected_target": null,
                        "digest": null
                    }
                ]
            }
        }),
        // Previously omitted CommandRequest & nested DTO fields from full-repo audit:
        json!({
            "op": "create_group_task",
            "group_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e04",
            "session_id": null,
            "title": "Fix P0",
            "done_means": "All gates pass",
            "priority": "high",
            "owner_bot_id": null,
            "linked_turn_id": null,
            "linked_rel_paths": []
        }),
        json!({
            "op": "fork_session",
            "command_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e09",
            "source_session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "up_to_seq": 4,
            "title": null
        }),
        json!({
            "op": "save_session_draft",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "text": "draft",
            "attachment_tokens": [],
            "retained_attachment_ids": [],
            "stashed_text": null
        }),
        json!({
            "op": "update_app_settings",
            "patch": {
                "native_execution_mode": null
            },
            "host_approval_receipt_id": null
        }),
    ];

    for cmd in valid_commands {
        let body = frame_body(cmd.clone());
        assert!(
            approval::native_frame(&body).is_ok(),
            "valid command with omitted null/[] must pass native_frame: {cmd}"
        );
    }
}

#[test]
fn d83_p0_1a_rejects_unknown_null_empty_array_and_non_null_omitted_keys() {
    let invalid_commands = [
        // Top-level unknown null / empty array / scalar:
        json!({
            "op": "rotate_context_epoch",
            "command_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "scope": { "kind": "whole_room" },
            "inherit_mode": "handoff_capsule",
            "focus_hint": null,
            "trigger_source": "manual_ui",
            "carry_over_prompt": null,
            "evil": null
        }),
        json!({
            "op": "rotate_context_epoch",
            "command_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "scope": { "kind": "whole_room" },
            "inherit_mode": "handoff_capsule",
            "focus_hint": null,
            "trigger_source": "manual_ui",
            "carry_over_prompt": null,
            "evil": []
        }),
        // Nested object unknown null / []:
        json!({
            "op": "set_epoch_policy",
            "session_id": null,
            "policy": {
                "compaction_limit": 3,
                "threshold_pct": null,
                "turn_limit": null,
                "milestone_remind": true,
                "action": "remind",
                "default_inherit_mode": "handoff_capsule",
                "evil": null
            }
        }),
        json!({
            "op": "set_epoch_policy",
            "session_id": null,
            "policy": {
                "compaction_limit": 3,
                "threshold_pct": null,
                "turn_limit": null,
                "milestone_remind": true,
                "action": "remind",
                "default_inherit_mode": "handoff_capsule",
                "evil": []
            }
        }),
        // Nested array element unknown null / []:
        json!({
            "op": "send_message",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "text": "review diff",
            "attachments": [],
            "mentions": [],
            "diff_annotations": [
                {
                    "rel_path": "src/main.rs",
                    "side": "new",
                    "start_line": 1,
                    "end_line": 2,
                    "hunk_id": null,
                    "comment": "ok",
                    "evil": null
                }
            ]
        }),
        json!({
            "op": "send_message",
            "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "text": "review diff",
            "attachments": [],
            "mentions": [],
            "diff_annotations": [
                {
                    "rel_path": "src/main.rs",
                    "side": "new",
                    "start_line": 1,
                    "end_line": 2,
                    "hunk_id": null,
                    "comment": "ok",
                    "evil": []
                }
            ]
        }),
        // Non-null, non-empty-array unknown value:
        json!({
            "op": "fork_session",
            "command_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e09",
            "source_session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
            "up_to_seq": 1,
            "title": null,
            "evil": "injected"
        }),
    ];

    for cmd in invalid_commands {
        let body = frame_body(cmd.clone());
        let err = approval::native_frame(&body);
        assert!(
            matches!(
                err,
                Err(ProtocolError {
                    code: ErrorCode::Unauthorized,
                    ..
                })
            ),
            "unknown field must fail closed with Unauthorized: {cmd} -> {err:?}"
        );
    }
}

#[test]
fn d83_p0_1a_enforces_max_omitted_probes_dos_cap() {
    let make_receipts = |count: usize| -> Vec<Value> {
        (0..count)
            .map(|i| {
                json!({
                    "tool_name": "native_command",
                    "summary": format!("cmd {i}"),
                    "affected_target": null,
                    "digest": null
                })
            })
            .collect()
    };

    // 16 receipts * 2 omitted null fields = exactly 32 omitted probes -> allowed.
    let at_cap = frame_body(json!({
        "op": "update_epoch_capsule",
        "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
        "capsule_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e03",
        "expected_revision": 1,
        "digest": {
            "goal": "cap check",
            "approved_plan_ref": "",
            "architecture_decisions": [],
            "touched_files": [],
            "verified_tests": [],
            "open_issues": [],
            "receipts": make_receipts(16)
        }
    }));
    assert!(
        approval::native_frame(&at_cap).is_ok(),
        "exactly 32 valid omitted probes should be accepted"
    );

    // 17 receipts * 2 omitted null fields = 34 omitted probes > 32 -> fail-closed Unauthorized.
    let over_cap = frame_body(json!({
        "op": "update_epoch_capsule",
        "session_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02",
        "capsule_id": "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e03",
        "expected_revision": 1,
        "digest": {
            "goal": "over cap check",
            "approved_plan_ref": "",
            "architecture_decisions": [],
            "touched_files": [],
            "verified_tests": [],
            "open_issues": [],
            "receipts": make_receipts(17)
        }
    }));
    assert!(
        matches!(
            approval::native_frame(&over_cap),
            Err(ProtocolError {
                code: ErrorCode::Unauthorized,
                ..
            })
        ),
        "34 omitted probes must exceed MAX_OMITTED_PROBES (32) and fail closed with Unauthorized"
    );

    // 33 unknown null keys -> fail-closed Unauthorized.
    let mut flood = serde_json::Map::new();
    flood.insert("op".into(), json!("rotate_context_epoch"));
    flood.insert(
        "command_id".into(),
        json!("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e01"),
    );
    flood.insert(
        "session_id".into(),
        json!("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02"),
    );
    flood.insert("scope".into(), json!({ "kind": "whole_room" }));
    flood.insert("inherit_mode".into(), json!("handoff_capsule"));
    flood.insert("trigger_source".into(), json!("manual_ui"));
    for i in 0..33 {
        flood.insert(format!("evil_{i}"), Value::Null);
    }
    assert!(matches!(
        approval::native_frame(&frame_body(Value::Object(flood))),
        Err(ProtocolError {
            code: ErrorCode::Unauthorized,
            ..
        })
    ));
}

// ---------------------------------------------------------------------------
// 2. P0-2 (INV-D83-03): Lock-Free Trusted Origin Cache & Modal Trampoline
// ---------------------------------------------------------------------------

#[tokio::test]
async fn d83_p0_2_trusted_origin_cache_transitions_and_external_link_preservation() -> Test {
    let m = mock()?;
    let d = desktop_for(&m);

    // Starts fail-closed (`false`).
    assert!(!d.trusted_origin.load(Ordering::Acquire));
    assert!(!trust::trusted_cached(&d));

    // Untrusted PageLoadEvent::Finished stays false.
    assert!(!d.record_page_load(PageLoadEvent::Finished, false));
    assert!(!trust::trusted_cached(&d));

    // Trusted PageLoadEvent::Finished flips both trusted_origin and loaded to true.
    assert!(d.record_page_load(PageLoadEvent::Finished, true));
    assert!(d.trusted_origin.load(Ordering::Acquire));
    assert!(d.loaded.load(Ordering::Acquire));
    assert!(trust::trusted_cached(&d));

    // Rejecting an untrusted external link via trust::allowed returns false and MUST NOT
    // clear Desktop.trusted_origin (the WebView remains on the trusted origin).
    let external = Url::parse("https://example.invalid/phish")?;
    assert!(!trust::allowed("main", "main", &external, true));
    assert!(!trust::allowed("main", "main", &external, false));
    assert!(trust::trusted_cached(&d));

    // PageLoadEvent::Started immediately clears trusted_origin + loaded (even if flag is true).
    assert!(!d.record_page_load(PageLoadEvent::Started, true));
    assert!(!d.trusted_origin.load(Ordering::Acquire));
    assert!(!d.loaded.load(Ordering::Acquire));
    assert!(!trust::trusted_cached(&d));

    // Subsequent trusted Finished re-arms cache.
    assert!(d.record_page_load(PageLoadEvent::Finished, true));
    assert!(trust::trusted_cached(&d));

    // Window destroy / exit reset clears both flags fail-closed.
    d.reset_trusted_origin();
    assert!(!d.trusted_origin.load(Ordering::Acquire));
    assert!(!d.loaded.load(Ordering::Acquire));
    assert!(!trust::trusted_cached(&d));
    Ok(())
}

#[test]
fn inv_v410_sec7_01_to_05_static_modal_guards() -> Test {
    use crate::native::text::Language::*;
    for lang in [Hans, Hant, En, Ja, Es, Pt, Fr] {
        assert!(!lang.cancel().is_empty() && !lang.confirm().is_empty());
        assert_ne!(lang.cancel(), lang.confirm());
    }
    let src = include_str!("../native.m");
    let prompt = src
        .split_once("static int promptOnMain")
        .ok_or("prompt")?
        .1
        .split_once("+ (int)prompt:")
        .ok_or("entry")?
        .0;
    for guard in [
        r#"cancelBtn.keyEquivalent = @"\x1b""#,
        r#"confirmBtn.keyEquivalent = @"""#,
        "confirmBtn.refusesFirstResponder = YES",
        "confirmBtn.enabled = NO",
        "window.defaultButtonCell = nil",
        "window.initialFirstResponder = field ?",
        "NSMinX(left) < NSMinX(right)",
        "mainWindow.screen",
        "NSEventTypeKeyDown",
        "NSEventTypeKeyUp",
        "NSModalResponseOK",
        "NSModalPanelRunLoopMode",
        "300000000",
        "250000000",
        "CLOCK_UPTIME_RAW",
        "reviewWindow == window",
        "NSApp.active",
        "window.keyWindow",
        "[timer invalidate]",
        "hexagon.confirm.cancel",
        "hexagon.confirm.approve",
        "hexagon.native_confirm.panel",
    ] {
        assert!(prompt.contains(guard), "{guard}");
    }
    let (_, after) = prompt
        .split_once("postFocus = [HexagonNative focus]")
        .ok_or("sample")?;
    assert!(after.contains("focusIfReady();") && after.contains("epoch != postFocus"));
    assert_eq!(prompt.matches("focusIfReady();").count(), 1);
    for name in [
        "NSApplicationDidResignActive",
        "NSApplicationDidHide",
        "NSWindowWillClose",
        "NSWindowDidBecomeKey",
    ] {
        let (_, handler) = src
            .rsplit_once(&format!("{name}Notification"))
            .ok_or("observer")?;
        assert!(
            handler
                .split("}];")
                .next()
                .ok_or("handler")?
                .contains("abortReviewModal()")
        );
    }
    assert!(src.contains("stopModalWithCode:NSModalResponseAbort"));
    Ok(())
}

#[test]
fn d83_p0_2_static_gcd_trampoline_and_lock_free_events_invariants() -> Test {
    let native_m = include_str!("../native.m");
    let drag_m = include_str!("../drag.m");
    let events_rs = include_str!("../events.rs");
    let fields_rs = include_str!("../approval/fields.rs");

    for (name, src) in [("native.m", native_m), ("drag.m", drag_m)] {
        assert!(
            src.contains("if (NSThread.isMainThread)"),
            "{name} must keep direct main-thread fast path to avoid deadlock"
        );
        assert!(
            src.contains("dispatch_async(dispatch_get_main_queue()"),
            "{name} must trampoline off-main modal calls onto GCD main queue"
        );
        assert!(
            src.contains("dispatch_semaphore_wait(done, DISPATCH_TIME_FOREVER)"),
            "{name} must synchronize trampoline via dispatch_semaphore_t"
        );
        assert!(
            !src.contains("dispatch_release"),
            "{name} is compiled with -fobjc-arc and must never call dispatch_release"
        );
    }
    assert!(
        native_m.contains("if (!epoch || epoch != [HexagonNative focus]) return -2;"),
        "native.m must keep atomic focus-epoch check inside main-queue prompt execution"
    );

    // Listeners::script must use lock-free trusted_cached (never cross-thread view.url()).
    let script_start = events_rs
        .find("fn script(")
        .ok_or("Listeners::script missing")?;
    let script_end = events_rs[script_start..]
        .find("pub(crate) fn delivery_script(")
        .ok_or("delivery_script boundary missing")?
        + script_start;
    let script_fn = &events_rs[script_start..script_end];
    assert!(script_fn.contains("trust::trusted_cached"));
    assert!(!script_fn.contains("trust::trusted("));

    // approval/fields.rs must have zero manual nullable() allowlist table.
    assert!(!fields_rs.contains("fn nullable("));
    assert!(fields_rs.contains("MAX_OMITTED_PROBES"));
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. P1-1 (INV-D83-04) Desktop Parity: blank-text AssistantMessage with receipts
// ---------------------------------------------------------------------------

#[test]
fn d83_p1_1_rpc_timeline_accepts_blank_assistant_message_with_tool_receipts() {
    let entry = TimelineEntry {
        seq: SafeU64::from_u32(7),
        session_id: SessionId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02"),
        timestamp_ms: SafeU64::from_u32(1_700_000_000),
        kind: TimelineEntryKind::AssistantMessage {
            interrupted: false,
            full_text_bytes: None,
            full_text_sha256: None,
            bot_id: BotId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e05"),
            turn_id: TurnId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e06"),
            attempt_epoch: SafeU64::from_u32(1),
            backend_id: BackendId::new("01960c1a-7b2e-7a11-8f30-aa2b3c4d5e07"),
            model_id: "default".into(),
            text: String::new(),
            reasoning_summary: None,
            tool_receipts: vec![ToolReceiptSummary {
                call_id: "tc-d83-1".into(),
                tool_name: "native_command".into(),
                tier: ToolExecutionTier::WriteOrCommandCard,
                status: ToolExecutionStatus::Committed,
                summary: "native_command approved (session)".into(),
                digest: None,
                affected_target: Some("ls -la".into()),
                payload: Some(ToolReceiptPayload::Bash {
                    command: "ls -la".into(),
                    cwd: Some("/workspace".into()),
                    exit_code: Some(0),
                    duration_ms: Some(SafeU64::from_u32(15)),
                    stdout_tail: Some("ok".into()),
                    stderr_tail: None,
                }),
            }],
            routing_rationale: None,
        },
    };
    assert!(
        crate::rpc::timeline(&entry),
        "desktop rpc::timeline() must accept blank-text AssistantMessage carrying tool_receipts"
    );
    let mut entry = entry;
    if let TimelineEntryKind::AssistantMessage {
        text,
        full_text_bytes,
        ..
    } = &mut entry.kind
    {
        *text = "code();".into();
        *full_text_bytes = Some(40_000.into());
    }
    assert!(!crate::rpc::timeline(&entry));
    if let TimelineEntryKind::AssistantMessage {
        full_text_sha256, ..
    } = &mut entry.kind
    {
        *full_text_sha256 = Some("a".repeat(64).into());
    }
    assert!(crate::rpc::timeline(&entry));
}

#[test]
fn inv_v411_sec3_modal_key_scope_and_observable_denial() -> Test {
    use crate::native::{map_confirm_answer, text::Language::*};
    let src = include_str!("../native.m");
    let modal = src
        .split_once("static int promptOnMain")
        .ok_or("prompt")?
        .1
        .split_once("+ (int)prompt:")
        .ok_or("end")?
        .0;
    let (before, after) = modal
        .split_once("[NSApp runModalForWindow:window]")
        .ok_or("modal")?;
    for required in [
        "NSEventMaskKeyDown | NSEventMaskKeyUp",
        "inFlightKey = e;",
        "CFRunLoopPerformBlock(CFRunLoopGetMain(), kCFRunLoopCommonModes",
        "if (inFlightKey == e) inFlightKey = nil;",
        "CFRunLoopWakeUp(CFRunLoopGetMain())",
        "NSSecureTextField",
        "NSWindowDidBecomeKeyNotification",
        "since = 0;",
    ] {
        assert!(before.contains(required), "{required}");
    }
    assert!(!modal.contains("currentEvent.type") && !modal.contains("dispatch_async("));
    let (sample, cleanup) = after
        .split_once("[NSEvent removeMonitor:keyMonitor]")
        .ok_or("remove")?;
    assert!(sample.contains("inFlightKey != nil && inFlightKey == NSApp.currentEvent"));
    assert!(
        cleanup
            .trim_start_matches(';')
            .trim_start()
            .starts_with("inFlightKey = nil;")
    );
    assert!(cleanup.contains("!keyTriggered") && cleanup.contains("NSModalResponseCancel"));
    for lang in [Hans, Hant, En, Ja, Es, Pt, Fr] {
        assert_eq!(
            map_confirm_answer(-1, lang)
                .err()
                .ok_or("unexpected approval")?
                .code,
            ErrorCode::Unauthorized
        );
        for n in [0, -2] {
            assert_eq!(
                map_confirm_answer(n, lang)
                    .err()
                    .ok_or("unexpected approval")?
                    .code,
                ErrorCode::UserCancelled
            );
        }
        assert_eq!(map_confirm_answer(1, lang).ok(), Some(1));
    }
    Ok(())
}

#[test]
fn inv_v411_sec8_desktop_chunk_pairing() {
    use hex_protocol::{QueryRequest as Q, QueryResponse as R, SafeU64, SessionId};
    let ask = |max_bytes: u32| Q::ReadTimelineEntryTextChunk {
        session_id: SessionId::new("s"),
        seq: 1.into(),
        offset: 0.into(),
        max_bytes: max_bytes.into(),
    };
    let reply = |text: &str, next: Option<u32>, done| R::TimelineEntryTextChunk {
        session_id: SessionId::new("s"),
        seq: 1.into(),
        offset: 0.into(),
        content_sha256: "a".repeat(64).into(),
        total_bytes: 5.into(),
        text_chunk: text.into(),
        next_offset: next.map(SafeU64::from_u32),
        done,
    };
    for max in [0, 1, 2, 3, 24577] {
        assert!(!crate::rpc::valid_query(&ask(max)));
    }
    assert!(crate::rpc::query(&ask(4), &reply("🙂", Some(4), false)));
    assert!(crate::rpc::query(&ask(24576), &reply("x+=1;", None, true)));
    assert!(!crate::rpc::query(&ask(4), &reply("", Some(0), false)));
    assert!(!crate::rpc::query(&ask(4), &reply("🙂", None, true)));
    assert!(!crate::rpc::query(&ask(4), &reply("🙂", Some(3), false)));
    assert!(!crate::rpc::query(&ask(5), &reply("AKIAx", None, true)));
    assert!(!crate::rpc::query(&ask(4), &reply("🙂!", None, true)));
    let mut wrong = reply("🙂", Some(4), false);
    if let R::TimelineEntryTextChunk { content_sha256, .. } = &mut wrong {
        *content_sha256 = "A".repeat(64).into();
    }
    assert!(!crate::rpc::query(&ask(4), &wrong));
    for field in ["seq", "session_id", "offset"] {
        let mut bad = reply("🙂", Some(4), false);
        if let R::TimelineEntryTextChunk {
            seq,
            session_id,
            offset,
            ..
        } = &mut bad
        {
            match field {
                "seq" => *seq = 2.into(),
                "session_id" => *session_id = SessionId::new("another"),
                _ => *offset = 1.into(),
            }
        }
        assert!(!crate::rpc::query(&ask(4), &bad));
    }
}

#[test]
fn inv_v411_sec10_fixed_modal_layout_and_teardown() -> Test {
    let src = include_str!("../native.m");
    for guard in [
        "HexagonConfirmPanel : NSPanel",
        "cancelOperation:",
        "stopModalWithCode:NSModalResponseCancel",
        "stopModalWithCode:NSModalResponseOK",
    ] {
        assert!(src.contains(guard), "{guard}");
    }
    let prompt = src
        .split_once("static int promptOnMain")
        .ok_or("prompt")?
        .1
        .split_once("+ (int)prompt:")
        .ok_or("end")?
        .0;
    assert!(!prompt.contains("NSAlert"));
    for guard in [
        "NSAccessibilityDialogSubrole",
        "accessibilityRoleDescription = @\"alert\"",
        "NSUserInterfaceLayoutDirectionLeftToRight",
        "480",
        "NSScrollView",
        "NSNoBorder",
        "screen.visibleFrame.size.height * 0.55",
        "hasVerticalScroller = YES",
        "cancelBtn.frame = NSMakeRect(20,",
        "confirmBtn.frame = NSMakeRect(246,",
        "elapsed = since ?",
        "NSModalResponseCancel ? 0 : -1",
        "result = -2",
    ] {
        assert!(prompt.contains(guard), "{guard}");
    }
    let mut rest = prompt;
    for step in [
        "[NSApp runModalForWindow:window]",
        "[window orderOut:nil]",
        "postFocus = [HexagonNative focus]",
        "reviewWindow = nil",
        "focusIfReady();",
    ] {
        rest = rest.split_once(step).ok_or("modal teardown order")?.1;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn inv_v411_sec10_review_payload_matrix() -> Test {
    use crate::native::{buffer, text::Language::*};
    for lang in [Hans, Hant, En, Ja, Es, Pt, Fr] {
        for label in [lang.cancel(), lang.confirm(), lang.secret()] {
            assert!(buffer(label).is_some());
        }
        for lines in [1, 9, 15, 16, 60] {
            for hashes in 0..=4 {
                let mut body = format!(
                    "{}{}{}",
                    "موافقة\n".repeat(lines - 1),
                    lang.confirm(),
                    "a".repeat(64 * hashes)
                );
                body.push_str(&"x".repeat(4095 - body.len()));
                let buf = buffer(&body).ok_or("review truncated")?;
                assert_eq!(&buf[..4095], body.as_bytes());
                assert_eq!(buf[4095], 0);
                body.push('x');
                assert!(buffer(&body).is_none());
            }
        }
    }
    assert!(buffer("x").is_some());
    Ok(())
}

async fn round_trip(
    m: &Mock,
    q: Q,
    result: S,
    bad_id: bool,
    isolate: bool,
) -> Test<crate::Result<S>> {
    // Isolate intentionally bad frames so we can probe the same generation afterwards.
    let client = async {
        if !isolate {
            return crate::bridge::query(&m.peer, q).await;
        }
        let frame = ClientFrame::Query {
            request_id: "history".into(),
            query: q,
        };
        let deadline = Some(Instant::now() + wire::LIMIT);
        match crate::bridge::Lane::Query
            .authorized(&m.peer, &frame, deadline, &|| true)
            .await?
        {
            ServerFrame::QueryResult { result, .. } => Ok(result),
            _ => Err(crate::invalid()),
        }
    };
    let (client, server) = tokio::join!(client, async {
        let previous = m.held.lock().await.pop();
        let mut io = match previous {
            Some(io) => io,
            None => m.accept(true).await?,
        };
        let ClientFrame::Query { mut request_id, .. } = read(&mut io).await? else {
            return Err("missing request".into());
        };
        if bad_id {
            request_id = "wrong".into();
        }
        send(&mut io, &ServerFrame::QueryResult { request_id, result }).await?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(io)
    });
    let io = server?;
    if client.is_ok() {
        m.held.lock().await.push(io);
    }
    Ok(client)
}
async fn history_reply(m: &Mock, q: Q, result: S, bad_id: bool) -> Test<crate::Result<S>> {
    round_trip(m, q, result, bad_id, true).await
}

async fn exchange(m: &Mock, q: Q, result: S) -> Test<S> {
    round_trip(m, q, result, false, false)
        .await?
        .map_err(|e| format!("{e:?}").into())
}

fn digest(text: &str) -> hex_protocol::Sha256Hex {
    use sha2::Digest;
    crate::approval::hex(&Sha256::digest(text.as_bytes())).into()
}

fn history_chunk(sid: &SessionId, body: &str, start: usize, end: usize) -> (Q, S) {
    let offset = (start as u32).into();
    let done = end == body.len();
    (
        Q::ReadTimelineEntryTextChunk {
            session_id: sid.clone(),
            seq: 1.into(),
            offset,
            max_bytes: 24576.into(),
        },
        S::TimelineEntryTextChunk {
            session_id: sid.clone(),
            seq: 1.into(),
            offset,
            total_bytes: (body.len() as u32).into(),
            content_sha256: digest(body),
            text_chunk: body[start..end].into(),
            done,
            next_offset: (!done).then(|| (end as u32).into()),
        },
    )
}

fn load_history(sid: &SessionId, body: &str, end: usize) -> (Q, S) {
    use hex_protocol::*;
    let mut s = summary(WorkspaceScope::Unbound);
    s.session_id = sid.clone();
    let entry = TimelineEntry {
        seq: 1.into(),
        session_id: sid.clone(),
        timestamp_ms: 1.into(),
        kind: TimelineEntryKind::AssistantMessage {
            interrupted: false,
            bot_id: "b".into(),
            turn_id: "t".into(),
            attempt_epoch: 1.into(),
            backend_id: "a".into(),
            model_id: "m".into(),
            text: body[..end].into(),
            reasoning_summary: None,
            tool_receipts: vec![],
            routing_rationale: None,
            full_text_bytes: (end < body.len()).then(|| (body.len() as u32).into()),
            full_text_sha256: (end < body.len()).then(|| digest(body)),
        },
    };
    let snapshot = Box::new(CanonicalSessionSnapshot {
        summary: s,
        from_seq: 0.into(),
        head_seq: 1.into(),
        truncated: false,
        entries: vec![entry],
        active_turns: vec![],
        active_cua: None,
        context_usage: None,
        proposed_plans: vec![],
    });
    (
        QueryRequest::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
        QueryResponse::SessionLoaded { snapshot },
    )
}
#[tokio::test]
async fn sec8_bridge_accepts_public_certificate_and_split_words() -> Test {
    use hex_protocol::*;
    let m = mock()?;
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    let title = "-----BEGIN CERTIFICATE-----\nlet api_key: String;";
    let (q, r) = load_history(&sid, title, title.len());
    assert_eq!(exchange(&m, q, r.clone()).await?, r);
    // Captured from the daemon's full-answer test. Expand only the repetitive padding.
    let pairs: Vec<Vec<(QueryRequest, QueryResponse)>> = serde_json::from_str(
        &include_str!("timeline_chunks.json")
            .replace("<prefix>", &"a ".repeat(12287))
            .replace("<word>", &"x".repeat(24574))
            .replace("<suffix>", &"b ".repeat(8000)),
    )?;
    assert_eq!(pairs.len(), 2);
    for (messages, prefix) in pairs
        .into_iter()
        .zip(["a ".repeat(12287), "x".repeat(24574)])
    {
        use sha2::{Digest, Sha256};
        let expected = format!("{prefix}task-manager {}", "b ".repeat(8000));
        let hash = crate::approval::hex(&Sha256::digest(expected.as_bytes()));
        let mut joined = String::new();
        for (q, r) in messages {
            let QueryResponse::TimelineEntryTextChunk {
                offset,
                text_chunk,
                content_sha256,
                ..
            } = exchange(&m, q, r).await?
            else {
                return Err("missing chunk".into());
            };
            assert_eq!(offset.get(), joined.len() as u64);
            joined.push_str(&text_chunk);
            assert_eq!(content_sha256.as_str(), hash);
        }
        assert_eq!(joined, expected);
    }
    for start in [0u32, 24576] {
        let offset = SafeU64::from_u32(start);
        let text = "sk-manager";
        let request = QueryRequest::ReadTimelineEntryTextChunk {
            session_id: sid.clone(),
            seq: 1.into(),
            offset,
            max_bytes: 24576.into(),
        };
        let response = QueryResponse::TimelineEntryTextChunk {
            session_id: sid.clone(),
            seq: 1.into(),
            offset,
            total_bytes: (start + text.len() as u32).into(),
            content_sha256: "a".repeat(64).into(),
            text_chunk: text.into(),
            done: true,
            next_offset: None,
        };
        assert!(
            history_reply(mock()?.as_ref(), request, response, false)
                .await?
                .is_err()
        );
    }
    assert!(!crate::workspace::source_safe_text("sk-manager", 24576));
    assert!(!crate::workspace::checked_text(
        "sk-manager",
        32768,
        crate::workspace::TextKind::Assistant
    ));
    let body = format!(
        "{title}{}task-list🙂{}",
        "a".repeat(20000),
        "b".repeat(18000)
    );
    let seam = body.find("sk-list").ok_or("seam")?;
    let mut assembled = String::new();
    for (from, end) in [(0, seam), (seam, body.len())] {
        let (request, response) = history_chunk(&sid, &body, from, end);
        let QueryResponse::TimelineEntryTextChunk { text_chunk, .. } =
            exchange(&m, request, response).await?
        else {
            return Err("chunk".into());
        };
        assembled.push_str(&text_chunk);
    }
    assert_eq!(assembled, body);
    for blocked in [
        "-----BEGIN PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "sk-live-1234567890",
        "AKIAx",
        "ghp_test1234",
        "sk-1234",
        "sk-aaaaaaaabbbbbbbbccccccccdddddddd",
        "sk-proj-abcdef",
        "Authorization: Bearer sk-proj-abcdefghijklmnop",
        "sk-list sk-list",
    ] {
        let max = 24576.into();
        let request = QueryRequest::ReadTimelineEntryTextChunk {
            session_id: sid.clone(),
            seq: 1.into(),
            offset: 5.into(),
            max_bytes: max,
        };
        let response = QueryResponse::TimelineEntryTextChunk {
            session_id: sid.clone(),
            seq: 1.into(),
            offset: 5.into(),
            total_bytes: (5 + blocked.len() as u32).into(),
            content_sha256: "a".repeat(64).into(),
            text_chunk: blocked.into(),
            done: true,
            next_offset: None,
        };
        assert!(!crate::pair::query(&request, &response));
    }
    Ok(())
}

#[tokio::test]
async fn sec8_contiguous_real_history() -> Test {
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    for word in [
        "task-manager",
        "task-manager-v2",
        "task-manager-v2-release-alpha",
    ] {
        for direct in [false, true] {
            let m = mock()?;
            let body = format!("{}{word}{}", "x".repeat(24574), "b".repeat(16001));
            let mut actual = String::new();
            if direct {
                let (q, r) = load_history(&sid, &body, 24576);
                let S::SessionLoaded { snapshot } = exchange(&m, q, r).await? else {
                    return Err("history".into());
                };
                let hex_protocol::TimelineEntryKind::AssistantMessage {
                    text,
                    full_text_sha256: Some(hash),
                    ..
                } = &snapshot.entries[0].kind
                else {
                    return Err("prefix".into());
                };
                assert_eq!(*hash, digest(&body));
                actual.push_str(text);
            }
            loop {
                let start = actual.len();
                let (q, r) = history_chunk(&sid, &body, start, (start + 24576).min(body.len()));
                let S::TimelineEntryTextChunk {
                    text_chunk,
                    next_offset,
                    content_sha256,
                    ..
                } = exchange(&m, q, r).await?
                else {
                    return Err("chunk".into());
                };
                actual.push_str(&text_chunk);
                assert_eq!(content_sha256, digest(&body));
                if let Some(next) = next_offset {
                    assert_eq!(actual.len() as u64, next.get());
                } else {
                    break;
                }
            }
            assert_eq!(digest(&actual), digest(&body));
            assert_eq!(actual, body);
        }
    }
    Ok(())
}

#[tokio::test]
async fn sec8_no_prefix_exemption() -> Test {
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    for start in [0, 2] {
        for word in [
            "sk-abcdefghijkl",
            "sk-manager",
            "-----BEGIN PRIVATE KEY-----",
        ] {
            let body = format!("{}{word}", "x".repeat(start));
            let (q, r) = history_chunk(&sid, &body, start, body.len());
            assert!(!crate::pair::query(&q, &r));
            assert!(history_reply(mock()?.as_ref(), q, r, false).await?.is_err());
        }
    }
    Ok(())
}

#[tokio::test]
async fn sec8_cross_seam_secrets() -> Test {
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    for (prefix, rest) in [
        ("α s", "k-abcdefghijkl"),
        ("x gh", "p_abcdef"),
        ("-----BEG", "IN PRIVATE KEY-----"),
        ("😀 AK", "IA1234"),
    ] {
        let body = format!("{prefix}{rest}");
        let m = mock()?;
        let (q, r) = load_history(&sid, &body, prefix.len());
        exchange(&m, q, r).await?;
        let (q, r) = history_chunk(&sid, &body, prefix.len(), body.len());
        assert!(history_reply(&m, q, r, false).await?.is_err());
    }
    Ok(())
}

#[tokio::test]
async fn sec8_history_scope_and_replay() -> Test {
    let m = mock()?;
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    let body = "🙂task-manager-v2";
    let (first, seed) = load_history(&sid, body, 6);
    let (q, r) = history_chunk(&sid, body, 6, body.len());
    let mut broken = seed.clone();
    if let S::SessionLoaded { snapshot } = &mut broken {
        let mut last = snapshot.entries[0].clone();
        last.session_id = "wrong".into();
        snapshot.entries.push(last);
    }
    assert!(
        history_reply(&m, first.clone(), broken, false)
            .await?
            .is_err()
    );
    assert!(
        history_reply(&m, q.clone(), r.clone(), false)
            .await?
            .is_err()
    );
    assert!(
        history_reply(&m, first.clone(), seed.clone(), true)
            .await?
            .is_err()
    );
    assert!(
        history_reply(&m, q.clone(), r.clone(), false)
            .await?
            .is_err()
    );
    exchange(&m, first, seed).await?;
    assert!(
        history_reply(mock()?.as_ref(), q.clone(), r.clone(), false)
            .await?
            .is_err()
    );
    for field in 0..5 {
        let (mut request, mut response) = (q.clone(), r.clone());
        if let (
            Q::ReadTimelineEntryTextChunk {
                session_id,
                seq,
                offset,
                ..
            },
            S::TimelineEntryTextChunk {
                session_id: s,
                seq: n,
                offset: o,
                content_sha256,
                total_bytes,
                ..
            },
        ) = (&mut request, &mut response)
        {
            match field {
                0 => {
                    *s = uuid::Uuid::now_v7().to_string().into();
                    *session_id = s.clone();
                }
                1 => {
                    *n = 2.into();
                    *seq = *n;
                }
                2 => {
                    *o = 7.into();
                    *offset = *o;
                    *total_bytes = ((body.len() + 1) as u32).into();
                }
                3 => *content_sha256 = digest("different"),
                _ => *n = 8.into(),
            }
        }
        assert!(history_reply(&m, request, response, false).await?.is_err());
    }
    assert!(
        history_reply(&m, q.clone(), r.clone(), true)
            .await?
            .is_err()
    );
    exchange(&m, q.clone(), r.clone()).await?;
    assert!(history_reply(&m, q, r, false).await?.is_err());
    Ok(())
}

#[tokio::test]
async fn sec8_retired_history_cycle() -> Test {
    let m = mock()?;
    let cycle = wire::Cycle::new();
    let (query, result) = load_history(&"session".into(), "task-manager", 2);
    let frame = ClientFrame::Query {
        request_id: "late".into(),
        query,
    };
    let (client, server) = tokio::join!(
        crate::bridge::Lane::Query.call_at(&m.peer, &frame, Instant::now(), Some(&cycle)),
        async {
            let mut io = m.accept(true).await?;
            let _ = read(&mut io).await?;
            cycle.retire();
            send(
                &mut io,
                &ServerFrame::QueryResult {
                    request_id: "late".into(),
                    result,
                },
            )
            .await
        }
    );
    server?;
    assert!(client.is_err());

    let live = mock()?;
    let (q, r) = history_chunk(&"session".into(), "task-manager", 2, 12);
    let (_, seed) = load_history(&"session".into(), "task-manager", 2);
    assert!(live.peer.accept_history(Some(&cycle), &seed).is_err());
    assert!(history_reply(&live, q, r, false).await?.is_err());
    Ok(())
}

#[tokio::test]
async fn sec8_tail_lru_and_completion() -> Test {
    assert!(size_of::<std::sync::Mutex<crate::rpc::History>>() <= 2048);
    let m = mock()?;
    let body = "task-manager";
    let ids: Vec<SessionId> = (0..9)
        .map(|_| uuid::Uuid::now_v7().to_string().into())
        .collect();
    for i in [0, 1, 2, 3, 4, 5, 6, 7, 0, 8] {
        let (q, r) = load_history(&ids[i], body, 2);
        exchange(&m, q, r).await?;
    }
    for (i, expected) in [(1, false), (0, true), (0, false)] {
        let (q, r) = history_chunk(&ids[i], body, 2, body.len());
        assert_eq!(history_reply(&m, q, r, false).await?.is_ok(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn sec8_utf8_window_seed_0x4d57() -> Test {
    let m = mock()?;
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    let mut seed = 0x4d57u32;
    // The first retained byte is the s of task, which is not a fresh word.
    let clipped = format!("task-{}ta", "x".repeat(123));
    assert_eq!(clipped.len(), 130);
    for prefix in [clipped, format!("界🙂{}ta", "z".repeat(124))] {
        let body = format!("{prefix}sk-manager-v2");
        let (q, r) = load_history(&sid, &body, prefix.len());
        exchange(&m, q, r).await?;
        let (q, r) = history_chunk(&sid, &body, prefix.len(), body.len());
        exchange(&m, q, r).await?;
    }
    for body in [
        "界🙂task-manager-v2-release-alpha",
        "-----BEGIN CERTIFICATE-----\n",
        "---🙂 github_pat_abc",
        "-----BEGIN PRIVATE KEY-----",
        "t sk-test",
        "a ghp_test",
    ] {
        let expected =
            crate::workspace::checked_text(body, 32768, crate::workspace::TextKind::Assistant);
        for _ in 0..6 {
            let mut start = 0;
            while start < body.len() {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let budget = 1 + ((seed >> 16) as usize % 4);
                let end = body
                    .ceil_char_boundary(start + budget)
                    .min(body.floor_char_boundary(start + 4));
                let (mut q, r) = history_chunk(&sid, body, start, end);
                if let Q::ReadTimelineEntryTextChunk { max_bytes, .. } = &mut q {
                    *max_bytes = 4.into();
                }
                if history_reply(&m, q, r, false).await?.is_err() {
                    break;
                }
                start = end;
            }
            assert_eq!(start == body.len(), expected);
        }
    }
    Ok(())
}

#[tokio::test]
async fn sec8_short_replay_cannot_shorten_verified_prefix() -> Test {
    let sid: SessionId = uuid::Uuid::now_v7().to_string().into();
    let body = "github_pat_example";
    let m = mock()?;
    let (q, r) = load_history(&sid, body, 7);
    exchange(&m, q, r).await?;
    // A shorter, reordered fragment can end at the same cursor.
    let (q, r) = history_chunk(&sid, body, 4, 7);
    exchange(&m, q, r).await?;
    let (q, r) = history_chunk(&sid, body, 7, body.len());
    assert!(history_reply(&m, q, r, false).await?.is_err());
    Ok(())
}

#[tokio::test]
async fn inv_v412_sec4_09_eight_slot_history_hydrates_six_plus_cross_chunk_messages() -> Test {
    assert!(size_of::<std::sync::Mutex<crate::rpc::History>>() <= 2048);
    let m_a = mock()?;
    let m_b = mock()?;
    let sid_a: SessionId = uuid::Uuid::now_v7().to_string().into();
    let sid_b: SessionId = uuid::Uuid::now_v7().to_string().into();
    // 7 distinct long-body messages each strictly > 32 KiB (> 32_768 B) for peer A,
    // each split across a cross-chunk seam (`ta` + `sk-manager-v2`) that ONLY passes
    // when the prior chunk's tail stays cached in the 8-slot History ring.
    let preview_len = 256usize;
    let chunk_size = 16_384usize;
    let make_long_body = |tag: &str| -> String {
        let mut prefix = format!("{tag}: ");
        while prefix.len() + 2 < preview_len {
            prefix.push('a');
        }
        prefix.truncate(preview_len - 2);
        prefix.push_str("ta");
        assert_eq!(prefix.len(), preview_len);
        let tail_line = format!("sk-manager-v2 {tag} report-payload-line-alpha-beta-gamma.\n");
        let filler =
            format!("{tag} body-line-0123456789-abcdefghijklmnopqrstuvwxyz.\n").repeat(700);
        let body = format!("{prefix}{tail_line}{filler}");
        assert!(
            body.len() > 32_768,
            "{tag} must be strictly > 32 KiB, got {}",
            body.len()
        );
        body
    };
    let bodies_a: Vec<String> = (1..=7u64)
        .map(|seq| make_long_body(&format!("peerA-msg-{seq:02}")))
        .collect();
    let body_b = make_long_body("peerB-isolated-01");

    let build_entries = |sid: &SessionId, bodies: &[String]| -> Vec<TimelineEntry> {
        bodies
            .iter()
            .enumerate()
            .map(|(idx, body)| {
                let seq = (idx as u64) + 1;
                TimelineEntry {
                    seq: SafeU64::new(seq).unwrap_or(SafeU64::ZERO),
                    session_id: sid.clone(),
                    timestamp_ms: SafeU64::new(1_765_700_000_000 + seq).unwrap_or(SafeU64::ZERO),
                    kind: TimelineEntryKind::AssistantMessage {
                        interrupted: false,
                        bot_id: BotId::new("01960c1a-7b01-7a11-8f30-1a2b3c4d5e03"),
                        turn_id: TurnId::new("01960c1a-7b30-7a11-8f30-1a2b3c4d5e02"),
                        attempt_epoch: SafeU64::from_u32(1),
                        backend_id: BackendId::new("01960c1a-7b02-7a11-8f30-1a2b3c4d5e04"),
                        model_id: "demo".into(),
                        text: body[..preview_len].to_owned(),
                        full_text_bytes: Some(SafeU64::from_u32(body.len() as u32)),
                        full_text_sha256: Some(Sha256Hex::new(sha256_hex_str(body))),
                        reasoning_summary: None,
                        tool_receipts: vec![],
                        routing_rationale: None,
                    },
                }
            })
            .collect()
    };

    let (load_q_a, mut load_r_a) = load_history(&sid_a, &bodies_a[0], preview_len);
    if let QueryResponse::SessionLoaded { snapshot } = &mut load_r_a {
        snapshot.entries = build_entries(&sid_a, &bodies_a);
        snapshot.head_seq = SafeU64::from_u32(bodies_a.len() as u32);
    }
    let QueryResponse::SessionLoaded {
        snapshot: snapshot_a,
    } = exchange(&m_a, load_q_a, load_r_a).await?
    else {
        return Err("expected SessionLoaded for peer A".into());
    };
    assert_eq!(snapshot_a.entries.len(), bodies_a.len());
    // Extract initial prefixes & hashes strictly from the actual LoadSession snapshot response.
    let mut assembled: Vec<String> = Vec::with_capacity(bodies_a.len());
    let mut snapshot_hashes: Vec<Sha256Hex> = Vec::with_capacity(bodies_a.len());
    let mut offsets: Vec<Option<usize>> = Vec::with_capacity(bodies_a.len());
    for (idx, entry) in snapshot_a.entries.iter().enumerate() {
        let expected_seq = (idx as u64) + 1;
        assert_eq!(entry.seq.get(), expected_seq);
        assert_eq!(entry.session_id, sid_a);
        let TimelineEntryKind::AssistantMessage {
            text,
            full_text_bytes: Some(total),
            full_text_sha256: Some(hash),
            ..
        } = &entry.kind
        else {
            return Err(format!("expected AssistantMessage prefix for seq {expected_seq}").into());
        };
        assert_eq!(total.get() as usize, bodies_a[idx].len());
        assert_eq!(hash.as_str(), sha256_hex_str(&bodies_a[idx]));
        offsets.push(Some(text.len()));
        assembled.push(text.clone());
        snapshot_hashes.push(hash.clone());
    }

    let (load_q_b, mut load_r_b) = load_history(&sid_b, &body_b, preview_len);
    if let QueryResponse::SessionLoaded { snapshot } = &mut load_r_b {
        snapshot.entries = build_entries(&sid_b, std::slice::from_ref(&body_b));
        snapshot.head_seq = SafeU64::from_u32(1);
    }
    let QueryResponse::SessionLoaded {
        snapshot: snapshot_b,
    } = exchange(&m_b, load_q_b, load_r_b).await?
    else {
        return Err("expected SessionLoaded for peer B".into());
    };
    assert_eq!(snapshot_b.entries.len(), 1);
    let TimelineEntryKind::AssistantMessage {
        text: prefix_b,
        full_text_bytes: Some(total_b),
        full_text_sha256: Some(hash_b),
        ..
    } = &snapshot_b.entries[0].kind
    else {
        return Err("expected AssistantMessage prefix for peer B".into());
    };
    assert_eq!(total_b.get() as usize, body_b.len());
    assert_eq!(hash_b.as_str(), sha256_hex_str(&body_b));

    // Per-peer isolation: peer B has NOT loaded peer A's `ta` prefix, so hydrating peer A's
    // `sk-manager-v2` continuation chunk on peer B MUST fail closed!
    let cross_end =
        bodies_a[0].floor_char_boundary((preview_len + chunk_size).min(bodies_a[0].len()));
    let cross_q = QueryRequest::ReadTimelineEntryTextChunk {
        session_id: sid_a.clone(),
        seq: SafeU64::from_u32(1),
        offset: SafeU64::from_u32(preview_len as u32),
        max_bytes: SafeU64::from_u32(chunk_size as u32),
    };
    let cross_r = QueryResponse::TimelineEntryTextChunk {
        session_id: sid_a.clone(),
        seq: SafeU64::from_u32(1),
        content_sha256: Sha256Hex::new(sha256_hex_str(&bodies_a[0])),
        total_bytes: SafeU64::from_u32(bodies_a[0].len() as u32),
        offset: SafeU64::from_u32(preview_len as u32),
        text_chunk: bodies_a[0][preview_len..cross_end].to_owned(),
        next_offset: Some(SafeU64::from_u32(cross_end as u32)),
        done: false,
    };
    assert!(
        history_reply(&m_b, cross_q, cross_r, false).await?.is_err(),
        "peer B must not reuse peer A's History cache state"
    );

    // Interleave multi-chunk deferred reads across all 7 (>32 KiB) messages simultaneously
    // on peer A, reassembling strictly from actual bridge return values and verifying SHA-256.
    while offsets.iter().any(Option::is_some) {
        for (idx, body) in bodies_a.iter().enumerate() {
            let Some(off) = offsets[idx] else {
                continue;
            };
            let seq = (idx as u64) + 1;
            let end = body.floor_char_boundary((off + chunk_size).min(body.len()));
            let done_expected = end == body.len();
            let q = QueryRequest::ReadTimelineEntryTextChunk {
                session_id: sid_a.clone(),
                seq: SafeU64::new(seq).unwrap_or(SafeU64::ZERO),
                offset: SafeU64::from_u32(off as u32),
                max_bytes: SafeU64::from_u32(chunk_size as u32),
            };
            let r = QueryResponse::TimelineEntryTextChunk {
                session_id: sid_a.clone(),
                seq: SafeU64::new(seq).unwrap_or(SafeU64::ZERO),
                content_sha256: Sha256Hex::new(sha256_hex_str(body)),
                total_bytes: SafeU64::from_u32(body.len() as u32),
                offset: SafeU64::from_u32(off as u32),
                text_chunk: body[off..end].to_owned(),
                next_offset: (!done_expected).then_some(SafeU64::from_u32(end as u32)),
                done: done_expected,
            };
            let reply = history_reply(&m_a, q, r, false).await?;
            let Ok(QueryResponse::TimelineEntryTextChunk {
                session_id: ret_sid,
                seq: ret_seq,
                offset: ret_offset,
                total_bytes: ret_total,
                content_sha256: ret_sha256,
                text_chunk: ret_chunk,
                next_offset: ret_next_offset,
                done: ret_done,
            }) = reply
            else {
                return Err(format!(
                    "peer A seq {seq} offset {off}..{end} must stay cached in 8-slot History: {reply:?}"
                )
                .into());
            };
            assert_eq!(ret_sid, sid_a);
            assert_eq!(ret_seq.get(), seq);
            assert_eq!(ret_offset.get() as usize, assembled[idx].len());
            assert_eq!(ret_total.get() as usize, body.len());
            assert_eq!(ret_sha256, snapshot_hashes[idx]);
            assembled[idx].push_str(&ret_chunk);
            if ret_done {
                assert_eq!(ret_next_offset, None);
                offsets[idx] = None;
            } else {
                let next = ret_next_offset
                    .ok_or_else(|| format!("missing next_offset for peer A seq {seq}"))?;
                assert_eq!(assembled[idx].len() as u64, next.get());
                offsets[idx] = Some(next.get() as usize);
            }
        }
    }
    for (idx, ((got, want), snap_hash)) in assembled
        .iter()
        .zip(&bodies_a)
        .zip(&snapshot_hashes)
        .enumerate()
    {
        assert_eq!(got, want, "reassembled message {} mismatch", idx + 1);
        let actual_hash = sha256_hex_str(got);
        assert_eq!(
            actual_hash,
            sha256_hex_str(want),
            "reassembled message {} SHA-256 mismatch against expected",
            idx + 1
        );
        assert_eq!(
            actual_hash,
            snap_hash.as_str(),
            "reassembled message {} SHA-256 mismatch against snapshot full_text_sha256",
            idx + 1
        );
    }

    // Peer B's own >32 KiB cross-chunk message still hydrates cleanly strictly from bridge returns.
    let mut off_b = Some(prefix_b.len());
    let mut got_b = prefix_b.clone();
    while let Some(off) = off_b {
        let end = body_b.floor_char_boundary((off + chunk_size).min(body_b.len()));
        let done_expected = end == body_b.len();
        let q = QueryRequest::ReadTimelineEntryTextChunk {
            session_id: sid_b.clone(),
            seq: SafeU64::from_u32(1),
            offset: SafeU64::from_u32(off as u32),
            max_bytes: SafeU64::from_u32(chunk_size as u32),
        };
        let r = QueryResponse::TimelineEntryTextChunk {
            session_id: sid_b.clone(),
            seq: SafeU64::from_u32(1),
            content_sha256: Sha256Hex::new(sha256_hex_str(&body_b)),
            total_bytes: SafeU64::from_u32(body_b.len() as u32),
            offset: SafeU64::from_u32(off as u32),
            text_chunk: body_b[off..end].to_owned(),
            next_offset: (!done_expected).then_some(SafeU64::from_u32(end as u32)),
            done: done_expected,
        };
        let reply = history_reply(&m_b, q, r, false).await?;
        let Ok(QueryResponse::TimelineEntryTextChunk {
            session_id: ret_sid,
            seq: ret_seq,
            offset: ret_offset,
            total_bytes: ret_total,
            content_sha256: ret_sha256,
            text_chunk: ret_chunk,
            next_offset: ret_next_offset,
            done: ret_done,
        }) = reply
        else {
            return Err(format!("peer B chunk {off}..{end} failed: {reply:?}").into());
        };
        assert_eq!(ret_sid, sid_b);
        assert_eq!(ret_seq.get(), 1);
        assert_eq!(ret_offset.get() as usize, got_b.len());
        assert_eq!(ret_total.get() as usize, body_b.len());
        assert_eq!(ret_sha256, *hash_b);
        got_b.push_str(&ret_chunk);
        if ret_done {
            assert_eq!(ret_next_offset, None);
            off_b = None;
        } else {
            let next = ret_next_offset.ok_or("missing next_offset for peer B")?;
            assert_eq!(got_b.len() as u64, next.get());
            off_b = Some(next.get() as usize);
        }
    }
    assert_eq!(got_b, body_b);
    assert_eq!(sha256_hex_str(&got_b), sha256_hex_str(&body_b));
    assert_eq!(sha256_hex_str(&got_b), hash_b.as_str());
    Ok(())
}

fn sha256_hex_str(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(text.as_bytes());
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[test]
fn inv_v412_sec4_10_load_and_chunk_have_10s_read_budget() {
    let sid = SessionId::new("01960c1a-7b2e-7a11-8f30-1a2b3c4d5e01");
    let load = ClientFrame::Query {
        request_id: "r1".into(),
        query: QueryRequest::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        },
    };
    let chunk = ClientFrame::Query {
        request_id: "r2".into(),
        query: QueryRequest::ReadTimelineEntryTextChunk {
            session_id: sid,
            seq: SafeU64::from_u32(1),
            offset: SafeU64::ZERO,
            max_bytes: SafeU64::from_u32(24_576),
        },
    };
    assert_eq!(crate::bridge::reply_budget(&load), Duration::from_secs(10));
    assert_eq!(crate::bridge::reply_budget(&chunk), Duration::from_secs(10));
    assert!(!crate::bridge::execution(&load));
    assert!(!crate::bridge::execution(&chunk));
}

#[test]
fn inv_v412_sec7_05_desktop_create_skill_aligns_name_and_description_rules() {
    let check = |name: &str, desc: &str| {
        let cmd = CommandRequest::CreateSkill {
            name: name.into(),
            trigger_description: desc.into(),
            scope: SkillScope::Global,
            body_markdown: "Follow instructions".into(),
            slash_command: None,
            lifecycle_hook: None,
            host_approval_receipt_id: None,
        };
        crate::rpc::valid(&cmd)
    };
    assert!(check("bright412", "光束问候练习"));
    assert!(check("my_skill-01", "Valid description"));
    assert!(!check("UpperBad", "desc"));
    assert!(!check("has space", "desc"));
    assert!(!check("中文名", "desc"));
    assert!(!check("bad:name", "desc"));
    assert!(!check(&"a".repeat(129), "desc"));
    assert!(!check("ok_name", &"x".repeat(513)));
}

#[test]
fn inv_v412_sec11_06_select_active_worktree_validation_and_pairing() {
    let scope = WorkspaceScopeId::new("git-0123456789abcdef0123456789abcdef");
    let wt_id = WorktreeId::new("wt-main-01");
    let cmd = CommandRequest::SelectActiveWorktree {
        workspace_scope_id: scope.clone(),
        worktree_id: wt_id.clone(),
    };
    assert!(crate::bridge::renderer_command(&cmd).is_ok());
    assert!(
        crate::bridge::renderer_command(&CommandRequest::SelectActiveWorktree {
            workspace_scope_id: WorkspaceScopeId::new(""),
            worktree_id: wt_id.clone(),
        })
        .is_err()
    );
    let summary = WorktreeSummary {
        is_main: Some(true),
        is_current: Some(true),
        is_bound: Some(true),
        worktree_id: wt_id.clone(),
        workspace_scope_id: scope.clone(),
        kind: CheckoutKind::SharedCheckout,
        branch_name: "main".into(),
        head_oid: Some("0123456789abcdef0123456789abcdef01234567".into()),
        display_label: "main".into(),
        lifecycle: WorktreeLifecycle::Active,
        active_turn_count: 0,
        destructive_git_blocked: false,
        active_leases: vec![],
        account_scope: None,
    };
    assert!(crate::pair::command(
        &cmd,
        &CommandResponse::ActiveWorktreeSelected {
            workspace_scope_id: scope.clone(),
            worktree: summary.clone(),
        }
    ));
    let not_current = WorktreeSummary {
        is_current: Some(false),
        ..summary.clone()
    };
    assert!(!crate::pair::command(
        &cmd,
        &CommandResponse::ActiveWorktreeSelected {
            workspace_scope_id: scope.clone(),
            worktree: not_current,
        }
    ));
    let leaked_path = WorktreeSummary {
        display_label: "/Users/secret/repo".into(),
        ..summary
    };
    assert!(!crate::pair::command(
        &cmd,
        &CommandResponse::ActiveWorktreeSelected {
            workspace_scope_id: scope,
            worktree: leaked_path,
        }
    ));
}
