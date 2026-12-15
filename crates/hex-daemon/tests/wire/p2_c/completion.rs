use super::*;
use std::net::TcpStream;
#[path = "projection.rs"]
mod projection;

pub(super) fn finish_tools(io: &mut TcpStream) -> Test {
    let finish = json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]});
    let usage = json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":4}});
    write!(io, "data: {finish}\n\ndata: {usage}\n\ndata: [DONE]\n\n")?;
    Ok(())
}

fn assert_charged(c: &mut Peer) -> Test {
    let R::UsageReport { report } = c.query(Q::GetUsageReport {
        window: UsageWindow::OneHour,
        dimension: UsageAttributionDimension::BackendModel,
    })?
    else {
        return Err("usage".into());
    };
    assert_eq!(report.kpi.total_output_tokens.get(), 4);
    assert_eq!(report.kpi.estimated_cost_usd, 0.000004);
    assert_eq!(report.attribution.len(), 1);
    assert!(matches!(report.attribution[0].billing,
        BillingMode::ApiMeteredUsd { usd } if usd == 0.000004));
    Ok(())
}

fn metered(l: &TcpListener) -> Test<Value> {
    let mut route = live::direct(l)?;
    route["output_micro_usd_per_1m"] = json!(1_000_000);
    Ok(route)
}

#[test]
fn pending_approval_commits_one_card_and_settles_before_human_decision() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![metered(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &list)?;
    let item = propose(&d, &l, &id, PLAN)?.ok_or("no approval")?;
    assert_eq!(plans(&mut c, &id)?, 0);
    assert_charged(&mut c)?;
    settle(&mut c, &item, Rejected)?;
    assert_charged(&mut c)?;
    d.stop()
}

#[test]
fn question_only_settles_without_inventing_an_assistant_bubble() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![metered(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    let mut stream = d.client()?;
    stream.sub("ask", timeline(&id), None)?;
    let turn = c.chat(&id, "ask now")?.remove(0);
    let mut io = live::accept(&l)?;
    live::headers(&mut io)?;
    let args = json!({"question":"Now?","allow_multiple":false,"options":[
        {"option_id":"a","label":"Yes","description":"","recommended":false},
        {"option_id":"b","label":"No","description":"","recommended":false}]});
    live::delta(
        &mut io,
        json!({"tool_calls":[{"index":0,"id":"ask","type":"function",
        "function":{"name":"ask_user","arguments":args.to_string()}}]}),
    )?;
    finish_tools(&mut io)?;
    let events = stream.turn("ask", 1)?;
    let snap = c.load(&id)?;
    assert!(
        matches!(events.last(), Some(StreamDeltaEvent::TurnCompleted {
        turn_id, committed_seq, output_tokens, live_tok_per_sec, ..
    }) if *turn_id == turn && *committed_seq == snap.summary.last_seq
        && *output_tokens == SafeU64::ZERO && live_tok_per_sec.is_finite())
    );
    assert_eq!(snap.entries.len(), 1);
    assert!(matches!(
        snap.entries[0].kind,
        TimelineEntryKind::UserMessage { .. }
    ));
    assert!(snap.summary.has_needs_you && !snap.summary.is_running);
    assert_eq!(needs(&mut c)?.len(), 1);
    assert_charged(&mut c)?;
    d.stop()
}

// Responses can publish a complete call before the provider's terminal frame.
fn pending_call(
    c: &mut Peer,
    stream: &mut Peer,
    l: &TcpListener,
    id: &SessionId,
) -> Test<(TurnId, TcpStream, NeedsYouEntry)> {
    stream.sub("pending", timeline(id), None)?;
    let turn = c.chat(id, "inspect local status")?.remove(0);
    let mut io = live::accept(l)?;
    live::headers(&mut io)?;
    let args = json!({"operation":"run_look_around","target":"current_bot"});
    let start = json!({"type":"response.output_item.added","item":{
        "id":"fc1","call_id":"local","type":"function_call","name":"request_approval"}});
    let done = json!({"type":"response.function_call_arguments.done",
        "item_id":"fc1","arguments":args.to_string()});
    write!(io, "data: {start}\n\ndata: {done}\n\n")?;
    assert!(matches!(
        stream.event("pending", 1)?,
        StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnStarted { .. }
        }
    ));
    assert!(
        matches!(stream.event("pending", 2)?, StreamPayload::SessionDelta {
        delta: StreamDeltaEvent::ToolEvent { receipt, .. }
    } if matches!(receipt.payload, Some(ToolReceiptPayload::Approval { resolution: None, .. })))
    );
    let item = needs(c)?
        .into_iter()
        .find(|e| {
            matches!(
                &e.detail, NeedsYouDetail::ToolApproval { turn_id: Some(t), .. } if t == &turn
            )
        })
        .ok_or("approval before terminal")?;
    Ok((turn, io, item))
}

#[test]
fn cancel_revokes_a_published_approval_before_a_late_signed_decision() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&l)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let (id, bot) = configure(&mut c, &[route])?;
    let mut stream = d.client()?;
    let (turn, _held, item) = pending_call(&mut c, &mut stream, &l, &id)?;
    let signed = decision(&mut c, &item, ApprovedOnce)?;
    c.cmd(C::CancelTurn {
        session_id: id.clone(),
        turn_id: turn.clone(),
    })?;
    assert!(matches!(stream.turn("pending", 3)?.last(),
        Some(StreamDeltaEvent::TurnCancelled { turn_id, .. }) if turn_id == &turn));
    assert_eq!(d.client()?.call(signed)?, Err(ErrorCode::Conflict));
    assert!(needs(&mut c)?.is_empty());
    let s = c.load(&id)?.summary;
    assert!(!s.is_running && !s.has_needs_you);
    let patrol = c
        .bots()?
        .into_iter()
        .find(|b| b.bot_id == bot)
        .ok_or("bot")?;
    assert!(patrol.look_around.last_run_at_ms.is_none());
    d.stop()
}

#[test]
fn published_tool_blocks_manual_switch_and_automatic_fallback() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&l)?;
    route["api"] = json!("responses");
    let other = live::direct(&l)?;
    let list = vec![route, other.clone()];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let (id, bot_id) = configure(&mut c, &list)?;
    let mut stream = d.client()?;
    let (turn, mut io, _) = pending_call(&mut c, &mut stream, &l, &id)?;
    assert!(
        c.call(C::SwitchTurnBackend {
            session_id: id,
            bot_id,
            turn_id: Some(turn),
            policy: MidTurnSwitchPolicy::AbortAndHandoff,
            target_backend_id: BackendId::new(other["id"].as_str().ok_or("id")?),
            target_model_id: "demo-chat".into(),
        })?
        .is_err()
    );
    let fail = json!({"type":"response.failed","response":{"error":{"code":"insufficient_quota"}}});
    write!(io, "data: {fail}\n\n")?;
    let events = stream.turn("pending", 3)?;
    assert!(matches!(
        events.as_slice(),
        [StreamDeltaEvent::TurnFailed { .. }]
    ));
    assert!(matches!(l.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    d.stop()
}

#[test]
fn whitespace_without_a_tool_still_fails() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    let mut stream = d.client()?;
    stream.sub("blank", timeline(&id), None)?;
    c.chat(&id, "reply")?;
    let mut io = live::accept(&l)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"   "}))?;
    live::done(&mut io)?;
    assert!(matches!(
        stream.turn("blank", 1)?.last(),
        Some(StreamDeltaEvent::TurnFailed { .. })
    ));
    assert!(
        !c.load(&id)?
            .entries
            .iter()
            .any(|e| matches!(e.kind, TimelineEntryKind::AssistantMessage { .. }))
    );
    d.stop()
}
