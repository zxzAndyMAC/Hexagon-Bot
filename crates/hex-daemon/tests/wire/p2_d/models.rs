use super::*;
use serde_json::{Value, json};
use std::net::TcpListener;
use w3_services::{enroll, local_body, request};

fn background(c: &mut Peer, server: &TcpListener) -> Test {
    server.set_nonblocking(true)?;
    let service = enroll(c, server)?;
    c.cmd(C::SetBackgroundUtilityRoute {
        command_id: next_id().into(),
        service_id: Some(service.id),
        model_id: Some("lab-chat".into()),
    })?;
    Ok(())
}

// Keep the server on the test thread so a missing request cannot hang the client.
fn utility(d: &Daemon, server: &TcpListener, cmd: C, answer: Value) -> Test<(A, String)> {
    let mut c = d.client()?;
    let send = std::thread::spawn(move || c.cmd(cmd).map_err(|e| e.to_string()));
    let (mut io, body) = local_body(server)?;
    let request: Value = serde_json::from_str(&body)?;
    assert_eq!(request["model"], "lab-chat");
    assert!(request.get("tools").is_none());
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":answer.to_string()}))?;
    live::done(&mut io)?;
    drop(io);
    Ok((send.join().map_err(|_| "send")??, body))
}

#[test]
fn smart_uses_only_valid_candidates_and_publishes_the_validated_reason() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, bots) = group(&mut c)?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    background(&mut c, &server)?;
    let mut p = d.client()?;
    p.sub("ai", timeline(&id), None)?;
    let mut seq = 1;
    for (answer, winner, reason) in [
        (
            json!({"selected_bot_ids":[bots[2],bots[2],bots[1]],"rationale":"Green reviews"}),
            2,
            Some("Green reviews"),
        ),
        (
            json!({"selected_bot_ids":[next_id()],"rationale":"outside"}),
            0,
            None,
        ),
        (
            json!({"selected_bot_ids":[bots[1]],"rationale":"bad","extra":"ignore"}),
            0,
            None,
        ),
    ] {
        let (ack, body) = utility(&d, &server, targeted(&id, ReplyTarget::Smart), answer)?;
        assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
        assert!(
            matches!(ack,A::MessageAccepted{dispatched_turn_ids,..} if dispatched_turn_ids.len()==1)
        );
        assert!(body.contains("review this") && bots.iter().all(|b| body.contains(b.as_str())));
        let events = p.turn("ai", seq)?;
        seq += events.len() as u64;
        assert!(
            matches!(&events[0],StreamDeltaEvent::TurnStarted{bot_id,routing_rationale,..}
            if bot_id==&bots[winner] && routing_rationale.as_deref()==reason)
        );
        let snapshot = c.load(&id)?;
        assert!(
            matches!(snapshot.entries.last().map(|e|&e.kind),Some(TimelineEntryKind::AssistantMessage{bot_id,routing_rationale,..})
            if bot_id==&bots[winner] && routing_rationale.as_deref()==reason)
        );
    }
    // Invalid proposals still consumed one real classification each.
    let _ = live::totals(&mut c)?;
    let db = read_db(h.path(), "main.sqlite")?;
    let mut requests = db.prepare(
        "SELECT request FROM live_grants WHERE draft=1 AND phase='completed'
         AND json_extract(origin,'$.session')=?",
    )?;
    let ledger = read_db(h.path(), "telemetry.sqlite")?;
    let ids = requests
        .query_map([id.as_str()], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(ids.len(), 3);
    for request in ids {
        let counts: (i64, i64) = ledger.query_row(
            "SELECT sum(input_tokens),sum(output_tokens) FROM usage_records WHERE request_id=?",
            [uuid::Uuid::parse_str(&request)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(counts, (8, 4));
    }
    d.stop()
}

#[test]
fn smart_same_text_isolated_across_sessions_and_failed_attempts() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, bots) = group(&mut c)?;
    let target = c.load(&id)?.summary.target;
    let other = c.create(target)?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    background(&mut c, &server)?;
    let mut stream = d.client()?;
    let mut failed = d.client()?;
    failed.sub("failed", timeline(&id), None)?;
    stream.sub("success", timeline(&other), None)?;
    let mut sender = d.client()?;
    let cmd = targeted(&id, ReplyTarget::Smart);
    let pending = std::thread::spawn(move || sender.cmd(cmd).map_err(|e| e.to_string()));
    let (stalled, first) = local_body(&server)?;
    assert!(first.contains("review this"));
    let (ack, body) = utility(
        &d,
        &server,
        targeted(&other, ReplyTarget::Smart),
        json!({"selected_bot_ids":[bots[1]],"rationale":"Parallel"}),
    )?;
    assert!(matches!(ack, A::MessageAccepted { .. }) && body.contains("review this"));
    let events = stream.turn("success", 1)?;
    assert!(
        matches!(&events[0], StreamDeltaEvent::TurnStarted {bot_id, routing_rationale:Some(r), ..}
        if bot_id == &bots[1] && r == "Parallel")
    );
    // The first classifier must time out and fall back exactly once.
    assert!(matches!(
        pending.join().map_err(|_| "send")??,
        A::MessageAccepted { .. }
    ));
    drop(stalled);
    assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    let events = failed.turn("failed", 1)?;
    assert!(
        matches!(&events[0], StreamDeltaEvent::TurnStarted {bot_id, routing_rationale:None, ..}
        if bot_id == &bots[0])
    );
    check_retired(h.path(), &id)?;
    d.stop()
}

fn read_db(home: &Path, name: &str) -> rusqlite::Result<rusqlite::Connection> {
    rusqlite::Connection::open_with_flags(
        home.join(".hexagon/v2/db").join(name),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
}

fn check_retired(home: &Path, id: &SessionId) -> Test {
    let db = read_db(home, "main.sqlite")?;
    let (count, request): (i64, String) = db.query_row(
        "SELECT count(*),min(request) FROM live_grants WHERE draft=1 AND phase='fenced'
         AND json_extract(origin,'$.session')=?",
        [id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(count, 1);
    let ledger = read_db(home, "telemetry.sqlite")?;
    let retired: i64 = ledger.query_row(
        "SELECT count(*) FROM retired_requests WHERE request=?",
        [&request],
        |r| r.get(0),
    )?;
    assert_eq!(retired, 1);
    let charged: i64 = ledger.query_row(
        "SELECT count(*) FROM usage_records WHERE request_id=?",
        [uuid::Uuid::parse_str(&request)?],
        |r| r.get(0),
    )?;
    assert_eq!(charged, 0);
    Ok(())
}

#[test]
fn shutdown_retires_stalled_smart_request_without_a_bill_or_retry() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, _) = group(&mut c)?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    background(&mut c, &server)?;
    let cmd = targeted(&id, ReplyTarget::Smart);
    let pending = std::thread::spawn(move || {
        let _ = c.call(cmd);
    });
    let (_stalled, _) = local_body(&server)?;
    let start = Instant::now();
    d.stop()?;
    assert!(start.elapsed() < Duration::from_secs(3));
    pending.join().map_err(|_| "send")?;
    check_retired(h.path(), &id)?;
    let reopened = Daemon::launch(h.path(), false)?;
    assert_eq!(
        live::totals(&mut reopened.client()?)?
            .total_output_tokens
            .get(),
        0
    );
    check_retired(h.path(), &id)?;
    assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    reopened.stop()
}

// Keep one authenticated connection, including across a rejected SendMessage.
fn classify_on(
    c: &mut Peer,
    server: &TcpListener,
    command: C,
    answer: Value,
    cached: &[u64],
) -> Test<Result<A, ErrorCode>> {
    let request_id = RequestId::new(next_id());
    c.send(&ClientFrame::Command {
        request_id: request_id.clone(),
        command,
    })?;
    let (mut io, body) = local_body(server)?;
    let request: Value = serde_json::from_str(&body)?;
    assert!(body.contains("review this") && request.get("tools").is_none());
    assert_eq!(request["max_tokens"], 1024);
    live::headers(&mut io)?;
    for count in cached {
        let frame = json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":3,
            "prompt_tokens_details":{"cached_tokens":count}}});
        write!(io, "data: {frame}\n\n")?;
    }
    live::delta(&mut io, json!({"content":answer.to_string()}))?;
    live::done(&mut io)?;
    drop(io);
    let result = match c.read()? {
        ServerFrame::CommandAck {
            request_id: id,
            result,
        } if id == request_id => Ok(result),
        ServerFrame::Error {
            request_id: Some(id),
            error,
            ..
        } if id == request_id => Err(error.code),
        _ => return Err("missing command result".into()),
    };
    assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    Ok(result)
}

fn rejected_send_then_edit(valid_first: bool) -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, bots) = group(&mut c)?;
    let mut p = d.client()?;
    p.sub("original", timeline(&id), None)?;
    let A::MessageAccepted { user_entry_seq, .. } = c.cmd(targeted(
        &id,
        ReplyTarget::SingleBot {
            bot_id: bots[0].clone(),
        },
    ))?
    else {
        return Err("setup".into());
    };
    p.turn("original", 1)?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    background(&mut c, &server)?;
    let mut invalid = targeted(&id, ReplyTarget::Smart);
    if let C::SendMessage {
        diff_annotations, ..
    } = &mut invalid
    {
        diff_annotations.push(DiffAnnotationRef {
            rel_path: "file.rs".into(),
            hunk_id: None,
            side: DiffAnnotationSide::New,
            start_line: 0,
            end_line: 1,
            comment: "review".into(),
        });
    }
    let first = if valid_first {
        bots[1].clone()
    } else {
        BotId::new(next_id())
    };
    let stale = json!({"selected_bot_ids":[first],"rationale":"old"});
    assert_eq!(
        classify_on(&mut c, &server, invalid, stale, &[])?,
        Err(ErrorCode::ValidationFailed)
    );
    let edit = C::EditAndRegenerate {
        command_id: next_id().into(),
        session_id: id.clone(),
        target_user_seq: user_entry_seq,
        new_text: "review this".into(),
        reply_target: Some(ReplyTarget::Smart),
        mentions: vec![],
        attachment_tokens: vec![],
    };
    let fresh = json!({"selected_bot_ids":[bots[2]],"rationale":"edited"});
    let Ok(A::SessionEditedAndRegenerated { branch_session, .. }) =
        classify_on(&mut c, &server, edit, fresh, &[])?
    else {
        return Err("edit".into());
    };
    let mut branch = d.client()?;
    branch.sub("edited", timeline(&branch_session.session_id), None)?;
    let events = branch.turn("edited", 1)?;
    assert!(
        matches!(&events[0],StreamDeltaEvent::TurnStarted{bot_id,routing_rationale:Some(r),..}
        if bot_id==&bots[2] && r=="edited")
    );
    d.stop()
}

#[test]
fn r2_rejected_send_discards_success_before_edit() -> Test {
    rejected_send_then_edit(true)
}

#[test]
fn r2_rejected_send_discards_failure_before_edit() -> Test {
    rejected_send_then_edit(false)
}

#[test]
fn r2_identical_smart_messages_do_not_share_attempts() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, bots) = group(&mut c)?;
    let mut p = d.client()?;
    p.sub("same", timeline(&id), None)?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    background(&mut c, &server)?;
    let mut seq = 1;
    for (answer, winner, reason) in [
        (
            json!({"selected_bot_ids":[next_id()],"rationale":"invalid"}),
            0,
            None,
        ),
        (
            json!({"selected_bot_ids":[bots[1]],"rationale":"next"}),
            1,
            Some("next"),
        ),
    ] {
        assert!(matches!(
            classify_on(
                &mut c,
                &server,
                targeted(&id, ReplyTarget::Smart),
                answer,
                &[]
            )?,
            Ok(A::MessageAccepted { .. })
        ));
        let events = p.turn("same", seq)?;
        seq += events.len() as u64;
        assert!(
            matches!(&events[0],StreamDeltaEvent::TurnStarted{bot_id,routing_rationale,..}
            if bot_id==&bots[winner] && routing_rationale.as_deref()==reason)
        );
    }
    d.stop()
}

fn cumulative_smart(second: u64, valid: bool) -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, bots) = group(&mut c)?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    background(&mut c, &server)?;
    let mut p = d.client()?;
    p.sub("route", timeline(&id), None)?;
    let answer = json!({"selected_bot_ids":[bots[2]],"rationale":"cache"});
    assert!(matches!(
        classify_on(
            &mut c,
            &server,
            targeted(&id, ReplyTarget::Smart),
            answer,
            &[5, second]
        )?,
        Ok(A::MessageAccepted { .. })
    ));
    let events = p.turn("route", 1)?;
    assert!(
        matches!(&events[0],StreamDeltaEvent::TurnStarted{bot_id,routing_rationale,..}
        if bot_id==&bots[if valid {2} else {0}] && routing_rationale.as_deref()==valid.then_some("cache"))
    );
    let request: String = read_db(h.path(), "main.sqlite")?.query_row(
        "SELECT request FROM live_grants WHERE draft=1 AND json_extract(origin,'$.session')=?",
        [id.as_str()],
        |r| r.get(0),
    )?;
    let check = |c: &mut Peer| -> Test {
        let _ = live::totals(c)?;
        let ledger = read_db(h.path(), "telemetry.sqlite")?;
        let count: (i64,i64,i64,i64) = ledger.query_row(
            "SELECT count(*),json_extract(body,'$.input'),json_extract(body,'$.output'),
             json_extract(body,'$.point.cache_read') FROM wire_usage WHERE json_extract(body,'$.point.request_id')=?",
            [&request], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        let billed:(i64,i64,i64)=ledger.query_row(
            "SELECT count(*),sum(input_tokens),sum(output_tokens) FROM usage_records WHERE request_id=?",
            [uuid::Uuid::parse_str(&request)?], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let output = if valid { 4 } else { 3 };
        assert_eq!(count, (1, 8, output, 5));
        assert_eq!(billed, (if valid { 2 } else { 1 }, 8, output));
        Ok(())
    };
    check(&mut c)?;
    d.stop()?;
    let reopened = Daemon::launch(h.path(), false)?;
    check(&mut reopened.client()?)?;
    reopened.stop()
}

#[test]
fn r2_identical_cumulative_smart_usage_is_recorded_once() -> Test {
    cumulative_smart(5, true)
}

#[test]
fn r2_changed_cumulative_cache_bucket_is_rejected() -> Test {
    cumulative_smart(6, false)
}

fn compacted_session(d: &Daemon, server: &TcpListener) -> Test<CanonicalSessionSnapshot> {
    let mut c = d.client()?;
    background(&mut c, server)?;
    let R::BackendList { backends } = c.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("backend")?;
    let id = live::configure(&mut c, &[json!({"id":b.backend_id,"model":"lab-chat"})])?;
    let mut p = d.client()?;
    p.sub("parent", timeline(&id), None)?;
    let original = "uncompressed material ".repeat(120);
    c.chat(&id, &original)?;
    let (mut io, _) = local_body(server)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"some visible answer"}))?;
    live::done(&mut io)?;
    drop(io);
    p.turn("parent", 1)?;
    let old = c.load(&id)?;
    assert!(
        matches!(&old.entries[0].kind, TimelineEntryKind::UserMessage { text, .. } if text == &original)
    );
    assert!(
        matches!(&old.entries[1].kind, TimelineEntryKind::AssistantMessage { text, .. } if text == "some visible answer")
    );
    let (ack, body) = utility(
        d,
        server,
        C::CompactSessionContext {
            session_id: id.clone(),
            focus_hint: Some("green section".into()),
        },
        json!({"goal":"Retain the green section","outcome":"confirmed by reviewer","focus":"green section"}),
    )?;
    assert!(body.contains("green section") && body.contains("some visible answer"));
    let A::SessionContextCompacted { before, after, .. } = ack else {
        return Err("compact".into());
    };
    assert_eq!(Some(before), old.context_usage);
    assert!(after.used_tokens < before.used_tokens);
    let compacted = c.load(&id)?;
    assert_eq!(compacted.entries, old.entries);
    assert_eq!(compacted.context_usage, Some(after));
    Ok(compacted)
}

#[test]
fn saved_summary_reaches_next_post_after_restart_without_rewriting_history() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let d = Daemon::launch(h.path(), false)?;
    let saved = compacted_session(&d, &server)?;
    let id = &saved.summary.session_id;
    d.stop()?;

    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let restored = c.load(id)?;
    assert_eq!(restored.context_usage, saved.context_usage);
    assert_eq!(restored.entries, saved.entries);
    let mut p = d.client()?;
    p.sub("resume", timeline(id), None)?;
    let next = p.turn("resume", 1)?.len() as u64 + 1;
    c.chat(id, "continue after restart")?;
    let (mut io, body) = local_body(&server)?;
    let messages = serde_json::from_str::<Value>(&body)?["messages"].to_string();
    assert!(messages.contains("continue after restart"));
    assert!(
        messages.contains("Retain the green section") && messages.contains("confirmed by reviewer")
    );
    assert!(!body.contains("uncompressed material") && !body.contains("some visible answer"));
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"resumed"}))?;
    live::done(&mut io)?;
    drop(io);
    assert!(matches!(
        p.turn("resume", next)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let entries = c.load(id)?.entries;
    assert_eq!(entries.len(), saved.entries.len() + 2);
    assert!(entries.starts_with(&saved.entries));
    d.stop()
}

#[test]
fn focus_and_summary_are_used_without_replaying_the_parent_or_the_utility_output() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let id = compacted_session(&d, &server)?.summary.session_id;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let A::SessionHandedOff { summary, capsule } = c.cmd(C::HandoffSession {
        command_id: next_id().into(),
        session_id: id.clone(),
        focus_hint: None,
    })?
    else {
        return Err("handoff".into());
    };
    assert_eq!(capsule.goal_summary, "Retain the green section");
    assert_eq!(summary.last_seq, SafeU64::ZERO);
    p.sub("child", timeline(&summary.session_id), None)?;
    c.chat(&summary.session_id, "continue")?;
    let (mut io, body) = local_body(&server)?;
    assert!(body.contains("confirmed by reviewer") && !body.contains("uncompressed material"));
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"done"}))?;
    live::done(&mut io)?;
    drop(io);
    p.turn("child", 1)?;
    d.stop()
}

#[test]
fn context_tracks_real_catalog_windows_and_next_turn_reservations() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    server.set_nonblocking(true)?;
    let service = enroll(&mut c, &server)?;
    let http = std::thread::spawn(move || -> Result<(), String> {
        let (mut io, headers) = request(&server).map_err(|e| e.to_string())?;
        assert!(headers.starts_with("get /v1/models "));
        let body = r#"{"data":[{"id":"lab-chat","context_window":8192,"max_output_tokens":768},{"id":"beta","context_length":32768,"max_output_tokens":1536}]}"#;
        write!(io,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).map_err(|e|e.to_string())
    });
    c.query(Q::FetchServiceModels {
        service_or_draft_id: service.id.to_string(),
        cursor: None,
    })?;
    http.join().map_err(|_| "models")??;
    let R::BackendList { backends } = c.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("models".into());
    };
    let mut choices = vec![];
    for model in ["lab-chat", "beta"] {
        let b = backends
            .iter()
            .find(|b| b.model_descriptors.iter().any(|m| m.id == model))
            .ok_or("catalog")?;
        choices.push(json!({"id":b.backend_id,"model":model}));
    }
    let id = live::configure(&mut c, &choices)?;
    let usage = c.load(&id)?.context_usage.ok_or("usage")?;
    assert_eq!(usage.window_tokens.get(), 8192);
    assert_eq!(usage.breakdown.ok_or("parts")?.output_reserve.get(), 768);
    let bot_id = c.bots()?.remove(0).bot_id;
    let chain = c.chains()?.remove(0);
    c.cmd(C::SelectTurnModel {
        session_id: id.clone(),
        bot_id,
        backend_id: chain.slots[1].backend_id.clone(),
        model_id: "beta".into(),
        effort: None,
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
    })?;
    let usage = c.load(&id)?.context_usage.ok_or("usage")?;
    assert_eq!(usage.window_tokens.get(), 32768);
    assert_eq!(usage.breakdown.ok_or("parts")?.output_reserve.get(), 1536);
    d.stop()
}

#[test]
fn a_completed_bot_can_request_only_three_group_hops() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&listener)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    let (id, bots) = group(&mut c)?;
    let mut events = d.client()?;
    events.sub("relay", timeline(&id), None)?;
    c.cmd(targeted(
        &id,
        ReplyTarget::SingleBot {
            bot_id: bots[0].clone(),
        },
    ))?;
    let mut seq = 1;
    for i in 0..4 {
        let (mut io, body) = live::accept_body(&listener)?;
        if i != 0 {
            assert!(body.contains("review step"));
            if i < 3 {
                assert!(!body.contains("review this"));
            }
        }
        live::headers(&mut io)?;
        live::delta(
            &mut io,
            json!({"content":format!("@{} review step {i}",bots[(i+1)%3])}),
        )?;
        live::done(&mut io)?;
        drop(io);
        let turn = events.turn("relay", seq)?;
        seq += turn.len() as u64;
        assert!(matches!(&turn[0],StreamDeltaEvent::TurnStarted{bot_id,..} if bot_id==&bots[i%3]));
        assert!(matches!(
            turn.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
    }
    let snapshot = c.load(&id)?;
    assert!(!snapshot.summary.is_running);
    assert_eq!(
        snapshot
            .entries
            .iter()
            .filter(|e| matches!(e.kind, TimelineEntryKind::AssistantMessage { .. }))
            .count(),
        4
    );
    assert_eq!(
        snapshot
            .entries
            .iter()
            .filter(|e| matches!(e.kind, TimelineEntryKind::UserMessage { .. }))
            .count(),
        1
    );
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    let mut next = send_text(&id, "new question");
    if let C::SendMessage { reply_target, .. } = &mut next {
        *reply_target = Some(ReplyTarget::SingleBot {
            bot_id: bots[1].clone(),
        });
    }
    c.cmd(next)?;
    let (mut io, body) = live::accept_body(&listener)?;
    assert!(
        body.contains("review step 1") && !body.contains("review this"),
        "a relay must not grant access to the original user message"
    );
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"next answer"}))?;
    live::done(&mut io)?;
    drop(io);
    events.turn("relay", seq)?;
    d.stop()
}

#[test]
fn self_triggers_and_ping_pong_stop_before_sending_and_raise_needs_you() -> Test {
    for via in [0usize, 1] {
        let h = home()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let route = live::direct(&listener)?;
        let d = live::boot(h.path(), json!([route]))?;
        let mut c = d.client()?;
        live::configure(&mut c, &[route])?;
        let (id, bots) = group(&mut c)?;
        let mut events = d.client()?;
        events.sub("loop", timeline(&id), None)?;
        c.cmd(targeted(
            &id,
            ReplyTarget::SingleBot {
                bot_id: bots[0].clone(),
            },
        ))?;
        let mut seq = 1;
        for i in (0..=via).rev() {
            let (mut io, _) = live::accept_body(&listener)?;
            live::headers(&mut io)?;
            live::delta(&mut io, json!({"content":format!("@{} continue",bots[i])}))?;
            live::done(&mut io)?;
            drop(io);
            let turn = events.turn("loop", seq)?;
            assert!(matches!(
                turn.last(),
                Some(StreamDeltaEvent::TurnCompleted { .. })
            ));
            seq += turn.len() as u64;
        }
        let snapshot = c.load(&id)?;
        let R::NeedsYouList { entries } = c.query(Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        })?
        else {
            return Err("inbox".into());
        };
        assert!(entries.iter().any(|e|matches!(&e.detail,NeedsYouDetail::BotQuestion{session_id,question,..} if *session_id==id && question.contains("loop"))));
        assert!(snapshot.summary.has_needs_you && !snapshot.summary.is_running);
        assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
        third::check_alert_excluded(&d, &mut c, &id, &bots[0], &entries, &listener)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn unicode_history_compacts_before_exceeding_host_bytes_even_with_tokens_left() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&listener)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let mut events = d.client()?;
    // The default host window is now 96 KiB. Trigger compaction at 90% of
    // a session budget that still fits two uncompressed turns and the tools.
    review::set_budget(&mut c, &id, 13_600)?;
    events.sub("long", timeline(&id), None)?;
    let mut seq = 1;
    for n in 0..8 {
        let text = format!("第{n}项。{}。保留结论。", "评审记录".repeat(1250));
        c.chat(&id, &text)?;
        let (mut io, body) = live::accept_body(&listener)?;
        assert!(body.contains(&text));
        assert!(
            body.contains("第0项") && body.len() < 32 * 1024,
            "turn {n}, {} bytes",
            body.len()
        );
        live::headers(&mut io)?;
        live::delta(&mut io, json!({"content":"已核对"}))?;
        live::done(&mut io)?;
        drop(io);
        seq += events.turn("long", seq)?.len() as u64;
    }
    assert_eq!(c.load(&id)?.head_seq.get(), 16);
    d.stop()
}

#[test]
fn shutdown_interrupts_slow_compaction_before_the_provider_deadline() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let mut d = Daemon::launch(h.path(), false)?;
    let id = compacted_session(&d, &server)?.summary.session_id;
    let mut c = d.client()?;
    let mut stream = d.client()?;
    stream.sub("slow", timeline(&id), None)?;
    let seq = stream.turn("slow", 1)?.len() as u64 + 1;
    c.chat(&id, &"more material ".repeat(90))?;
    let (mut io, _) = local_body(&server)?;
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":"second answer"}))?;
    live::done(&mut io)?;
    drop(io);
    stream.turn("slow", seq)?;
    let old = c.load(&id)?;
    let mut worker = d.client()?;
    let cmd = C::CompactSessionContext {
        session_id: id.clone(),
        focus_hint: None,
    };
    let pending = std::thread::spawn(move || {
        let _ = worker.call(cmd);
    });
    let (_stalled, _) = local_body(&server)?;
    c.send(&"Shutdown")?;
    assert_eq!(c.read::<String>()?, "Ok");
    let deadline = Instant::now() + Duration::from_secs(3);
    while d.0.try_wait()?.is_none() {
        assert!(
            Instant::now() < deadline,
            "shutdown waited for model output"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(d.0.wait()?.success());
    pending.join().map_err(|_| "pending command")?;
    let d = Daemon::launch(h.path(), false)?;
    let loaded = d.client()?.load(&id)?;
    assert_eq!(loaded.entries, old.entries);
    assert_eq!(loaded.context_usage, old.context_usage);
    d.stop()
}

#[test]
fn rendered_relay_over_budget_does_not_send_or_erase_the_parent() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    let (id, bots) = group(&mut c)?;
    let post = third::measured(&mut c, &d, &server)?;
    // Keep 82 tokens for the prompt after paying for the actual declarations.
    review::set_budget(&mut c, &id, 2130 + third::tool_tokens(&post)?)?;
    let mut p = d.client()?;
    p.sub("small", timeline(&id), None)?;
    c.cmd(targeted(
        &id,
        ReplyTarget::SingleBot {
            bot_id: bots[0].clone(),
        },
    ))?;
    let reply = format!("@{} {}", bots[1], "review ".repeat(60));
    assert!(reply.len().div_ceil(4) > 82);
    review::answer(&server, &reply)?;
    assert!(matches!(
        p.turn("small", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let loaded = c.load(&id)?;
    assert!(!loaded.summary.is_running);
    assert!(loaded.entries.iter().any(|e| matches!(&e.kind,
        TimelineEntryKind::AssistantMessage { bot_id, text, .. }
        if bot_id == &bots[0] && text == &reply)));
    assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    d.stop()
}

#[path = "review.rs"]
mod review;
#[path = "third.rs"]
mod third;
