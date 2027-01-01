//! W32B2-DAEMON end-to-end offline deterministic wire regression suites:
//! - Suite 1: Four-layer assembly, L1 AGENTS.md, Stage-1 70% masking, cache telemetry & key whitelist
//! - Suite 3: OpenAiChat reasoning_content persistence vs Anthropic private thinking
//! - Suite 4: Zero-blocking CancelTurn <= 50ms under blocked SQLite + terminal preservation
//! - Suite 5: 50ms/4 KiB TextDelta coalescing (0ms TTFT) + 8 MiB slow-subscriber circuit breaker

use super::*;
use serde_json::{Value, json};
use std::{net::TcpListener, sync::mpsc};

fn pause_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

fn send_responses_turn(
    listener: &TcpListener,
    text: &str,
    input_tokens: u64,
    cached_tokens: u64,
) -> Test<Value> {
    let (mut io, body) = live::accept_body(listener)?;
    live::headers(&mut io)?;
    for frame in [
        json!({"type":"response.output_text.delta","item_id":"ans","delta":text}),
        json!({
            "type":"response.completed",
            "response":{
                "status":"completed",
                "usage":{
                    "input_tokens": input_tokens,
                    "output_tokens": 24,
                    "input_tokens_details":{"cached_tokens": cached_tokens}
                }
            }
        }),
    ] {
        write!(io, "data: {frame}\n\n")?;
    }
    Ok(serde_json::from_str(&body)?)
}

fn bind_workspace_with_agents(c: &mut Peer, id: &SessionId, dir: &Path, agents_md: &str) -> Test {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("AGENTS.md"), agents_md)?;
    let A::WorkspaceBound { scope } = c.cmd(C::BindWorkspacePath {
        raw_path: dir.to_string_lossy().into_owned(),
    })?
    else {
        return Err("expected WorkspaceBound".into());
    };
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: scope,
    })?;
    let _ = c.load(id)?;
    Ok(())
}

#[test]
fn suite1_four_layer_assembly_l1_agents_cache_telemetry_and_whitelist() -> Test {
    let h = home()?;
    let primary = TcpListener::bind("127.0.0.1:0")?;
    let secondary = TcpListener::bind("127.0.0.1:0")?;
    let chat_srv = TcpListener::bind("127.0.0.1:0")?;
    let anth_srv = TcpListener::bind("127.0.0.1:0")?;

    let mut r_primary = live::direct(&primary)?;
    r_primary["api"] = json!("responses");
    let mut r_secondary = live::direct(&secondary)?;
    r_secondary["api"] = json!("responses");
    let r_chat = live::direct(&chat_srv)?;
    let mut r_anth = live::direct(&anth_srv)?;
    r_anth["api"] = json!("anthropic");

    let d = live::boot(
        h.path(),
        json!([
            r_primary.clone(),
            r_secondary.clone(),
            r_chat.clone(),
            r_anth.clone()
        ]),
    )?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[r_primary, r_secondary])?;

    // Large AGENTS.md (~5,200 bytes -> >= 1,024 prefix tokens) placed in L1.
    let work = h.path().join("ws_l1");
    let agents_body = format!(
        "# Rules\nAlways return deterministic summaries.\n{}",
        "Rule line for stable L1 cache prefix verification.\n".repeat(105)
    );
    bind_workspace_with_agents(&mut c, &id, &work, &agents_body)?;

    let mut stream = d.client()?;
    stream.sub("s1", timeline(&id), None)?;

    // Turn 1: Primary Responses route -> high cache hit (1600 / 2000 = 8000 bps).
    c.chat(&id, "first question")?;
    let body1 = send_responses_turn(&primary, "first answer", 2000, 1600)?;
    let mut seq = 1 + stream.turn("s1", 1)?.len() as u64;

    let instr1 = body1["instructions"].as_str().ok_or("instructions1")?;
    assert!(instr1.contains("<workspace_instructions"));
    assert!(instr1.contains("AGENTS.md"));
    assert!(instr1.contains("Always return deterministic summaries."));
    let key1 = body1["prompt_cache_key"].as_str().ok_or("responses key1")?;
    assert_eq!(key1.len(), 64);
    assert!(key1.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert!(!key1.contains("first") && !key1.contains(id.as_str()));

    let u1 = c.load(&id)?.context_usage.ok_or("usage1")?;
    assert_eq!(u1.cache_hit_rate_bps, Some(8000));
    assert_eq!(u1.cache_read_tokens, Some(SafeU64::from_u32(1600)));
    assert!(!u1.cache_regression_warning);

    // Turn 2: Same primary, unchanged L0/L1, cached_tokens drops to 0 -> regression warning!
    c.chat(&id, "second question")?;
    let body2 = send_responses_turn(&primary, "second answer", 2100, 0)?;
    seq += stream.turn("s1", seq)?.len() as u64;

    let instr2 = body2["instructions"].as_str().ok_or("instructions2")?;
    assert_eq!(
        instr1, instr2,
        "L0+L1 prefix must remain identical across turns"
    );
    assert_eq!(
        body2["prompt_cache_key"].as_str(),
        Some(key1),
        "prompt_cache_key must remain deterministic across turns"
    );
    let input2 = body2["input"].as_array().ok_or("input2")?;
    assert!(
        input2.len() >= 3,
        "L2 append-only history + L3 input expected, got {}",
        input2.len()
    );

    let u2 = c.load(&id)?.context_usage.ok_or("usage2")?;
    assert_eq!(u2.cache_hit_rate_bps, Some(0));
    assert_eq!(u2.cache_read_tokens, Some(SafeU64::ZERO));
    assert!(
        u2.cache_regression_warning,
        "identical L0/L1 prefix with 0 cache_read on same slot must flag cache_regression_warning"
    );

    // Turn 3: Primary returns 429 -> fallback switchover to secondary resets cache baseline.
    c.chat(&id, "third question")?;
    let (mut p_io, _) = live::accept_body(&primary)?;
    p_io.write_all(
        b"HTTP/1.1 429 Error\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"code\":\"insufficient_quota\"}}",
    )?;
    p_io.shutdown(std::net::Shutdown::Write)?;
    let _body3 = send_responses_turn(&secondary, "fallback answer", 2200, 0)?;
    let ev3 = stream.turn("s1", seq)?;
    assert!(
        ev3.iter()
            .any(|e| matches!(e, StreamDeltaEvent::Switchover { .. }))
    );

    let u3 = c.load(&id)?.context_usage.ok_or("usage3")?;
    assert!(
        !u3.cache_regression_warning,
        "fallback slot switchover must reset cache baseline and avoid false warning"
    );

    // Verify prompt_cache_key whitelist: OpenAiChat on loopback 127.0.0.1 -> None.
    let chat_sid = live::configure(&mut c, &[r_chat])?;
    let mut s_chat = d.client()?;
    s_chat.sub("chat_wl", timeline(&chat_sid), None)?;
    c.chat(&chat_sid, "ping")?;
    let (mut c_io, c_body) = live::accept_body(&chat_srv)?;
    live::headers(&mut c_io)?;
    live::delta(&mut c_io, json!({"content":"pong"}))?;
    live::done(&mut c_io)?;
    drop(c_io);
    s_chat.turn("chat_wl", 1)?;
    let c_json: Value = serde_json::from_str(&c_body)?;
    assert!(
        c_json.get("prompt_cache_key").is_none(),
        "OpenAiChat on loopback 127.0.0.1 must omit prompt_cache_key"
    );

    // Verify prompt_cache_key whitelist: AnthropicMessages -> None + ephemeral cache_control.
    let anth_sid = live::configure(&mut c, &[r_anth])?;
    let mut s_anth = d.client()?;
    s_anth.sub("anth_wl", timeline(&anth_sid), None)?;
    c.chat(&anth_sid, "ping")?;
    let (mut a_io, a_body) = live::accept_body(&anth_srv)?;
    live::headers(&mut a_io)?;
    for frame in [
        json!({"type":"message_start","message":{"usage":{"input_tokens":50,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}),
        json!({"type":"message_stop"}),
    ] {
        write!(a_io, "data: {frame}\n\n")?;
    }
    drop(a_io);
    s_anth.turn("anth_wl", 1)?;
    let a_json: Value = serde_json::from_str(&a_body)?;
    assert!(
        a_json.get("prompt_cache_key").is_none(),
        "AnthropicMessages must omit prompt_cache_key"
    );
    assert!(
        a_body.contains("\"cache_control\":{\"type\":\"ephemeral\"}"),
        "AnthropicMessages must emit ephemeral cache_control breakpoints"
    );

    d.stop()
}

#[test]
fn suite1b_stage1_masking_at_70pct_defers_stage2_and_preserves_l0_l1() -> Test {
    let h = home()?;
    let srv = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&srv)?;
    let d = live::boot(h.path(), json!([route.clone()]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, std::slice::from_ref(&route))?;
    let work = h.path().join("ws_mask");
    bind_workspace_with_agents(
        &mut c,
        &id,
        &work,
        "Keep L1 immutable during Stage-1 masking.",
    )?;
    let bot_id = match &c.load(&id)?.summary.target {
        SessionTarget::DirectBot { bot_id } => bot_id.clone(),
        _ => return Err("expected direct bot".into()),
    };
    d.stop()?;

    // Seed 8 completed turns with 2,400-byte tool receipts so Stage-1 has > 6 maskable candidates.
    {
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        let mut seq: u64 = db.query_row(
            "SELECT coalesce(max(seq),0) FROM wire_timeline WHERE session=?",
            [id.as_str()],
            |r| r.get::<_, i64>(0),
        )? as u64;
        for turn_idx in 1..=8u64 {
            seq += 1;
            let user_entry = TimelineEntry {
                session_id: id.clone(),
                seq: SafeU64::from_u32(seq as u32),
                timestamp_ms: SafeU64::from_u32(1_000 + seq as u32),
                kind: TimelineEntryKind::UserMessage {
                    steered_turn_id: None,
                    text: format!("step {turn_idx}"),
                    mentions: vec![],
                    attachments: vec![],
                    reply_to: None,
                },
            };
            db.execute(
                "INSERT INTO wire_timeline(session,seq,body) VALUES(?1,?2,?3)",
                rusqlite::params![id.as_str(), seq as i64, serde_json::to_string(&user_entry)?],
            )?;
            seq += 1;
            let receipt = ToolReceiptSummary {
                call_id: format!("call-{turn_idx}"),
                tool_name: "inspect_blob".into(),
                tier: ToolExecutionTier::ReadChip,
                status: ToolExecutionStatus::Committed,
                summary: format!("MARKER_TOOL_{turn_idx}:{}", "payload ".repeat(300)),
                digest: None,
                affected_target: None,
                payload: None,
            };
            let asst_entry = TimelineEntry {
                session_id: id.clone(),
                seq: SafeU64::from_u32(seq as u32),
                timestamp_ms: SafeU64::from_u32(1_000 + seq as u32),
                kind: TimelineEntryKind::AssistantMessage {
                    interrupted: false,
                    full_text_bytes: None,
                    full_text_sha256: None,
                    turn_id: TurnId::new(format!("turn-{turn_idx}")),
                    bot_id: bot_id.clone(),
                    attempt_epoch: SafeU64::from_u32(1),
                    backend_id: BackendId::new(route["id"].as_str().ok_or("route id")?),
                    model_id: "demo-chat".into(),
                    text: format!("noted step {turn_idx}"),
                    reasoning_summary: None,
                    tool_receipts: vec![receipt],
                    routing_rationale: None,
                },
            };
            db.execute(
                "INSERT INTO wire_timeline(session,seq,body) VALUES(?1,?2,?3)",
                rusqlite::params![id.as_str(), seq as i64, serde_json::to_string(&asst_entry)?],
            )?;
        }
        let raw_sess: String = db.query_row(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?",
            [id.as_str()],
            |r| r.get(0),
        )?;
        let mut s_val: Value = serde_json::from_str(&raw_sess)?;
        s_val["last_seq"] = json!(seq);
        db.execute(
            "UPDATE wire_records SET body=?1 WHERE kind='SessionSummary' AND id=?2",
            rusqlite::params![serde_json::to_string(&s_val)?, id.as_str()],
        )?;
    }

    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let _ = c.cmd(C::BindWorkspacePath {
        raw_path: work.to_string_lossy().into_owned(),
    })?;
    let _ = c.load(&id)?;
    // 8 turns * 2.4 KiB tool outputs (~4,800 tok) + ~2,300 base = ~7,100 tok.
    // With working_budget = 9,600: ~74% pre-mask (>= 70% triggers Stage-1) and ~63% post-mask (< 85% defers Stage-2).
    c.cmd(C::SetContextPolicy {
        session_id: id.clone(),
        auto_compact_threshold_pct: Some(85),
        working_budget_tokens: Some(SafeU64::from_u32(9_600)),
    })?;

    let mut stream = d.client()?;
    stream.sub("mask", timeline(&id), None)?;
    c.chat(&id, "next step")?;
    let (mut io, body) = live::accept_body(&srv)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"done"}))?;
    live::done(&mut io)?;
    drop(io);
    let evs = stream.turn("mask", 1)?;
    assert!(matches!(
        evs.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));

    let req: Value = serde_json::from_str(&body)?;
    let sys_msg = req["messages"][0]["content"].as_str().ok_or("sys")?;
    assert!(sys_msg.contains("Keep L1 immutable during Stage-1 masking."));
    // Oldest 2 tool outputs (1 & 2) must be masked; latest 6 (3..=8) stay verbatim!
    assert!(
        !body.contains("MARKER_TOOL_1:") && !body.contains("MARKER_TOOL_2:"),
        "oldest tool outputs past latest-6 window must be masked by Stage-1"
    );
    assert!(
        body.contains("[masked: inspect_blob,"),
        "Stage-1 must emit observation mask placeholder"
    );
    for recent in 3..=8 {
        assert!(
            body.contains(&format!("MARKER_TOOL_{recent}:")),
            "latest 6 tool outputs must stay verbatim (missing MARKER_TOOL_{recent})"
        );
    }

    // Hysteresis watermark check: raise budget so usage << 70%, yet turns 1 & 2 stay masked and L0+L1 stay identical.
    c.cmd(C::SetContextPolicy {
        session_id: id.clone(),
        auto_compact_threshold_pct: Some(85),
        working_budget_tokens: Some(SafeU64::from_u32(20_000)),
    })?;
    c.chat(&id, "hysteresis check")?;
    let (mut io2, body2) = live::accept_body(&srv)?;
    live::headers(&mut io2)?;
    live::delta(&mut io2, json!({"content":"stable"}))?;
    live::done(&mut io2)?;
    drop(io2);
    let _ = stream.turn("mask", 1 + evs.len() as u64)?;
    let req2: Value = serde_json::from_str(&body2)?;
    assert_eq!(
        req2["messages"][0]["content"].as_str(),
        Some(sys_msg),
        "L0+L1 system prefix must stay identical across masking & follow-up turns"
    );
    assert!(
        !body2.contains("MARKER_TOOL_1:") && !body2.contains("MARKER_TOOL_2:"),
        "hysteresis watermark must keep already-masked tool outputs masked"
    );

    // Verify Stage-2 compaction was deferred (0 rows in context_summaries).
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let summary_rows: i64 = db.query_row(
        "SELECT count(*) FROM context_summaries WHERE session=?",
        [id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(
        summary_rows, 0,
        "Stage-1 masking must defer Stage-2 compaction"
    );
    d.stop()
}

#[test]
fn suite3_openai_chat_reasoning_persists_while_anthropic_stays_private() -> Test {
    let h = home()?;
    let chat_srv = TcpListener::bind("127.0.0.1:0")?;
    let anth_srv = TcpListener::bind("127.0.0.1:0")?;
    let r_chat = live::direct(&chat_srv)?;
    let mut r_anth = live::direct(&anth_srv)?;
    r_anth["api"] = json!("anthropic");

    let d = live::boot(h.path(), json!([r_chat.clone(), r_anth.clone()]))?;
    let mut c = d.client()?;
    let chat_id = live::configure(&mut c, &[r_chat])?;
    let mut s_chat = d.client()?;
    s_chat.sub("rc", timeline(&chat_id), None)?;

    // Turn 1: OpenAiChat streams public reasoning_content -> persisted as ReasoningFold.
    c.chat(&chat_id, "explain")?;
    let (mut io, _) = live::accept_body(&chat_srv)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"reasoning_content":"Step 1: check. "}))?;
    live::delta(&mut io, json!({"reasoning_content":"Step 2: verify."}))?;
    live::delta(&mut io, json!({"content":"Verified answer."}))?;
    live::done(&mut io)?;
    drop(io);
    let seq = 1 + s_chat.turn("rc", 1)?.len() as u64;

    let loaded = c.load(&chat_id)?;
    assert!(loaded.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage {
            text,
            reasoning_summary: Some(fold),
            ..
        } if text == "Verified answer." && fold.summary_text == "Step 1: check. Step 2: verify."
    )));

    // Turn 2: > 64 KiB reasoning_content is safely capped to <= 32 KiB in ReasoningFold.
    c.chat(&chat_id, "long reasoning")?;
    let (mut io, _) = live::accept_body(&chat_srv)?;
    live::headers(&mut io)?;
    let chunk = "r".repeat(4_096);
    for _ in 0..18 {
        live::delta(&mut io, json!({"reasoning_content": chunk}))?;
    }
    live::delta(&mut io, json!({"content":"Done."}))?;
    live::done(&mut io)?;
    drop(io);
    s_chat.turn("rc", seq)?;

    let loaded2 = c.load(&chat_id)?;
    let last_asst = loaded2.entries.last().ok_or("last")?;
    match &last_asst.kind {
        TimelineEntryKind::AssistantMessage {
            reasoning_summary: Some(fold),
            ..
        } => {
            assert!(fold.summary_text.len() <= 32_768);
            assert!(fold.summary_text.len() >= 30_000);
        }
        other => return Err(format!("expected capped ReasoningFold, got {other:?}").into()),
    }

    // Turn 3: Anthropic private thinking_delta is NEVER persisted.
    let anth_id = live::configure(&mut c, &[r_anth])?;
    let mut s_anth = d.client()?;
    s_anth.sub("ap", timeline(&anth_id), None)?;
    c.chat(&anth_id, "secret check")?;
    let (mut a_io, _) = live::accept_body(&anth_srv)?;
    live::headers(&mut a_io)?;
    for frame in [
        json!({"type":"message_start","message":{"usage":{"input_tokens":10,"output_tokens":1}}}),
        json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"private-scratchpad"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"visible"}}),
        json!({"type":"content_block_stop","index":1}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}),
        json!({"type":"message_stop"}),
    ] {
        write!(a_io, "data: {frame}\n\n")?;
    }
    drop(a_io);
    s_anth.turn("ap", 1)?;
    let anth_snap = c.load(&anth_id)?;
    assert!(anth_snap.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::AssistantMessage {
            text,
            reasoning_summary: None,
            ..
        } if text == "visible"
    )));
    assert!(!serde_json::to_string(&anth_snap)?.contains("private-scratchpad"));
    d.stop()
}

#[test]
fn suite4_cancel_turn_aborts_within_50ms_under_blocked_db_and_preserves_terminal() -> Test {
    let h = home()?;
    let srv = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&srv)?;
    let d = live::boot(h.path(), json!([route.clone()]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let mut stream = d.client()?;
    stream.sub("cancel50", timeline(&id), None)?;

    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = c.cmd(send_text(&id, "stream forever"))?
    else {
        return Err("expected MessageAccepted".into());
    };
    let turn_id = dispatched_turn_ids.first().ok_or("turn_id")?.clone();

    let (mut io, _) = live::accept_body(&srv)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"started"}))?;

    // Wait until the live stream delivers the first TextDelta.
    loop {
        match stream.read::<ServerFrame>()? {
            ServerFrame::StreamEvent {
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::TextDelta { .. },
                    },
                ..
            } => break,
            ServerFrame::StreamEvent { .. } => continue,
            other => return Err(format!("unexpected frame before cancel: {other:?}").into()),
        }
    }

    // Hold an exclusive SQLite write lock so daemon sqlite-writer is blocked for 250ms.
    let blocker = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    blocker.execute_batch("BEGIN IMMEDIATE;")?;

    // Send CancelTurn without waiting for its DB-bound CommandResult.
    let mut cancel_peer = d.client()?;
    let cancel_req_id = RequestId::from(uuid::Uuid::now_v7().to_string());
    let t_cancel = Instant::now();
    cancel_peer.send(&ClientFrame::Command {
        request_id: cancel_req_id.clone(),
        command: C::CancelTurn {
            session_id: id.clone(),
            turn_id: turn_id.clone(),
        },
    })?;

    // Prove the upstream HTTP socket closes in <= 50ms WHILE SQLite is still write-locked!
    io.set_read_timeout(Some(Duration::from_millis(200)))?;
    let mut probe = [0u8; 16];
    let closed = matches!(io.read(&mut probe), Ok(0) | Err(_));
    let abort_elapsed = t_cancel.elapsed();
    assert!(closed, "upstream HTTP socket should close on CancelTurn");
    assert!(
        abort_elapsed <= Duration::from_millis(50),
        "CancelTurn must abort active stream within 50ms even while SQLite is locked; took {abort_elapsed:?}"
    );

    // Keep DB locked a bit longer, then release so authoritative DB cancel commit finishes cleanly.
    pause_ms(120);
    blocker.execute_batch("ROLLBACK;")?;
    drop(blocker);

    match cancel_peer.read::<ServerFrame>()? {
        ServerFrame::CommandAck { request_id, result } if request_id == cancel_req_id => {
            assert!(matches!(result, A::TurnCancelAck { .. }));
        }
        other => return Err(format!("unexpected cancel reply: {other:?}").into()),
    }

    // Part B: Verify cancelling an already-completed turn never emits a double terminal event.
    c.chat(&id, "finish cleanly")?;
    let (mut io2, _) = live::accept_body(&srv)?;
    live::headers(&mut io2)?;
    live::delta(&mut io2, json!({"content":"complete"}))?;
    live::done(&mut io2)?;
    drop(io2);

    let tid = loop {
        match stream.read::<ServerFrame>()? {
            ServerFrame::StreamEvent {
                payload: StreamPayload::SessionDelta { delta },
                ..
            } => {
                if let StreamDeltaEvent::TurnCompleted { turn_id: tid, .. } = delta {
                    break tid;
                }
            }
            ServerFrame::StreamEvent { .. } => continue,
            other => return Err(format!("unexpected frame: {other:?}").into()),
        }
    };
    let res = c.call(C::CancelTurn {
        session_id: id.clone(),
        turn_id: tid,
    })?;
    assert!(
        res.is_err(),
        "cancelling completed turn must not overwrite terminal state"
    );
    d.stop()
}

#[test]
fn suite5_delta_coalescing_0ms_ttft_and_8mib_slow_subscriber_breaker() -> Test {
    let h = home()?;
    let srv = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&srv)?;
    let d = live::boot(h.path(), json!([route.clone()]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let mut stream = d.client()?;
    stream.sub("coal", timeline(&id), None)?;

    // Part A: 0ms TTFT on first TextDelta + coalescing of 40 rapid 2-byte deltas + timer flush.
    c.chat(&id, "burst")?;
    let (mut io, _) = live::accept_body(&srv)?;
    live::headers(&mut io)?;

    let t_first = Instant::now();
    live::delta(&mut io, json!({"content":"A"}))?;
    let first_seq = loop {
        match stream.read::<ServerFrame>()? {
            ServerFrame::StreamEvent {
                seq,
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::TextDelta { delta, .. },
                    },
                ..
            } => {
                assert_eq!(delta, "A");
                assert!(
                    t_first.elapsed() < Duration::from_millis(45),
                    "first TextDelta must flush immediately (0ms TTFT), took {:?}",
                    t_first.elapsed()
                );
                break seq.get();
            }
            ServerFrame::StreamEvent { .. } => continue,
            other => return Err(format!("unexpected frame: {other:?}").into()),
        }
    };

    let mut expected = String::from("A");
    for i in 0..40 {
        let piece = format!("{i:02}");
        expected.push_str(&piece);
        live::delta(&mut io, json!({"content": piece}))?;
    }
    // Pause 90ms so the 50ms coalescer timer flushes the buffered tail before stream end.
    pause_ms(90);
    live::delta(&mut io, json!({"content":"Z"}))?;
    expected.push('Z');
    live::done(&mut io)?;
    drop(io);

    let mut delta_frames = 1usize;
    let mut collected = String::from("A");
    let mut last_seq = first_seq;
    loop {
        match stream.read::<ServerFrame>()? {
            ServerFrame::StreamEvent {
                seq,
                payload: StreamPayload::SessionDelta { delta },
                ..
            } => {
                assert!(
                    seq.get() > last_seq,
                    "stream seq must remain strictly monotonic"
                );
                last_seq = seq.get();
                match delta {
                    StreamDeltaEvent::TextDelta { delta, .. } => {
                        delta_frames += 1;
                        collected.push_str(&delta);
                    }
                    StreamDeltaEvent::TurnCompleted { .. } => break,
                    _ => {}
                }
            }
            ServerFrame::StreamEvent { .. } => continue,
            other => return Err(format!("unexpected frame: {other:?}").into()),
        }
    }
    assert_eq!(collected, expected);
    assert!(
        delta_frames <= 12,
        "42 tiny deltas should coalesce dramatically, got {delta_frames} frames"
    );

    // Part B: 8 MiB Slow-Subscriber Circuit Breaker without blocking healthy sibling or writer.
    let big_id = c.direct()?;
    c.cmd(C::SetContextPolicy {
        session_id: big_id.clone(),
        auto_compact_threshold_pct: Some(50),
        working_budget_tokens: None,
    })?;
    let mut healthy = d.client()?;
    healthy.sub("healthy", timeline(&big_id), None)?;
    let mut stalled = d.client()?;
    stalled.sub("stalled", timeline(&big_id), None)?;

    // Emit ~9.0 MiB of SessionDelta events across 180 turns (~48 KiB text -> ~50 KiB logged per turn).
    // `stalled` never drains while `healthy` receives every single turn with zero blocking!
    let payload_48k = "B ".repeat(24 * 1024);
    let mut h_seq = 1u64;
    for turn_i in 0..180 {
        c.chat(&big_id, "fill")
            .map_err(|e| format!("turn {turn_i} chat failed: {e}"))?;
        let (mut io, _) = live::accept_body(&srv)?;
        live::headers(&mut io)?;
        for chunk in payload_48k.as_bytes().chunks(8 * 1024) {
            let s = std::str::from_utf8(chunk)?;
            live::delta(&mut io, json!({"content": s}))?;
        }
        live::done(&mut io)?;
        drop(io);
        h_seq += healthy.turn("healthy", h_seq)?.len() as u64;
    }

    // `stalled` was either tripped by ResyncRequired (8 MiB) or dropped on backpressure without
    // ever blocking `healthy` or `sqlite-writer`.
    let mut stalled_tripped = false;
    for _ in 0..2_000 {
        match stalled.read::<ServerFrame>() {
            Ok(ServerFrame::ResyncRequired {
                subscription_id,
                reason,
                current_head_seq,
            }) => {
                assert_eq!(subscription_id.as_str(), "stalled");
                assert!(
                    reason.contains("8 MiB"),
                    "expected 8 MiB reason, got: {reason}"
                );
                assert!(current_head_seq.get() > 0);
                stalled_tripped = true;
                break;
            }
            Ok(ServerFrame::StreamEvent { .. }) => continue,
            Err(_) => {
                stalled_tripped = true;
                break;
            }
            Ok(other) => return Err(format!("unexpected stalled frame: {other:?}").into()),
        }
    }
    assert!(stalled_tripped);

    // A lagging subscriber whose cursor falls > 8 MiB behind MUST deterministically receive
    // ServerFrame::ResyncRequired { reason: "subscriber lag exceeded 8 MiB budget" } and detach.
    let mut late = d.client()?;
    late.sub("late", timeline(&big_id), None)?;
    match late.read::<ServerFrame>()? {
        ServerFrame::ResyncRequired {
            subscription_id,
            reason,
            current_head_seq,
        } => {
            assert_eq!(subscription_id.as_str(), "late");
            assert_eq!(reason, "subscriber lag exceeded 8 MiB budget");
            assert!(current_head_seq.get() >= h_seq - 1);
        }
        other => return Err(format!("expected ResyncRequired for late sub, got {other:?}").into()),
    }
    // Verify `late` was cleanly detached (a subsequent Ping still works and gets Pong, not events).
    late.send(&ClientFrame::Ping { seq: 77 })?;
    assert!(matches!(
        late.read::<ServerFrame>()?,
        ServerFrame::Pong { seq: 77, .. }
    ));

    d.stop()
}
