use super::crud::{pending, request_tool, reviewer};
use super::*;
use serde_json::json;
use std::net::TcpListener;

fn fill(d: &Daemon, listener: &TcpListener, p: &mut Peer) -> Test<Vec<NeedsYouEntry>> {
    let cap =
        64 * 1024 - 1024 - serde_json::to_vec(&R::NeedsYouList { entries: vec![] })?.len() + 2;
    let ask = |id: &SessionId, mut extra: usize| {
        let options: Vec<_> = (0..8)
            .map(|i| {
                let n = extra.min(240);
                extra -= n;
                json!({"option_id":format!("item{i}"),"label":format!("Report {i}"),
                       "description":&"review ".repeat(35)[..n],"recommended":false})
            })
            .collect();
        assert_eq!(extra, 0);
        request_tool(
            d,
            listener,
            id,
            None,
            "ask_user",
            json!({"question":"Which report?", "allow_multiple":false, "options":options}),
        )
    };
    ask(&p.direct()?, 0)?;
    let mut items = pending(p)?;
    assert_eq!(items.len(), 1);
    // A new entry costs one comma plus fixed-width IDs and the option text.
    let base = serde_json::to_vec(&items[0])?.len() + 1;
    assert!(base <= 8 * 240);
    loop {
        let left = cap - serde_json::to_vec(&items)?.len();
        if left == 0 {
            return Ok(items);
        }
        let extra = left - base;
        let padding = if extra <= 8 * 240 {
            extra
        } else {
            (extra - base).min(8 * 240)
        };
        ask(&p.direct()?, padding)?;
        let next = pending(p)?;
        assert_eq!(next.len(), items.len() + 1);
        items = next;
    }
}

fn dismiss(p: &mut Peer, item: &NeedsYouEntry) -> Test {
    p.cmd(C::ResolveNeedsYou {
        item_id: item.item_id.clone(),
        decision: NeedsYouDecision::Dismiss,
        note: None,
        host_approval_receipt_id: None,
    })?;
    Ok(())
}

fn run_loop(via: usize) -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&listener)?;
    route["output_micro_usd_per_1m"] = json!(1_000_000);
    let list = vec![route];
    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    live::configure(&mut p, &list)?;
    let before = fill(&d, &listener, &mut p)?;
    let bots = [p.bots()?.remove(0).bot_id, reviewer(&mut p, None)?.bot_id];
    let A::GroupSaved { group } = p.cmd(C::UpsertGroup {
        group_id: None,
        display_name: "Review".into(),
        color_token: "accent".into(),
        member_bot_ids: bots.to_vec(),
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
            max_bot_hops: 3,
        },
    })?
    else {
        return Err("group".into());
    };
    let id = p.create(SessionTarget::GroupChat {
        group_id: group.group_id,
    })?;
    let mut events = d.client()?;
    events.sub("loop", timeline(&id), None)?;
    let mut cmd = send_text(&id, "review this");
    if let C::SendMessage { reply_target, .. } = &mut cmd {
        *reply_target = Some(ReplyTarget::SingleBot {
            bot_id: bots[0].clone(),
        });
    }
    p.cmd(cmd)?;
    let mut seq = 1;
    let mut replies = Vec::new();
    for i in (0..=via).rev() {
        let mut io = live::accept(&listener)?;
        live::headers(&mut io)?;
        let text = format!("@{} continue", bots[i]);
        live::delta(&mut io, json!({"content":text}))?;
        live::done(&mut io)?;
        drop(io);
        replies.push(text);
        let turn = events.turn("loop", seq)?;
        assert!(
            matches!(turn.last(), Some(StreamDeltaEvent::TurnCompleted { .. })),
            "parent lost at inbox capacity: {:?}",
            turn.last()
        );
        seq += turn.len() as u64;
    }
    let snap = p.load(&id)?;
    assert!(!snap.summary.is_running && snap.summary.has_needs_you);
    let messages: Vec<_> = snap
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            TimelineEntryKind::AssistantMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(messages, replies);
    assert!(snap.entries.iter().any(|entry| matches!(
        &entry.kind,
        TimelineEntryKind::SystemNotice {
            severity: NoticeSeverity::Warning,
            message, ..
        } if message.contains("loop")
    )));
    assert_eq!(pending(&mut p)?, before);
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    d.stop()?;

    // Each filler turn cost two microdollars, each group reply exactly four.
    settled(&h, before.len(), replies.len())?;

    let d = live::boot(h.path(), json!(list))?;
    let mut p = d.client()?;
    assert_eq!(p.load(&id)?.entries, snap.entries);
    assert_eq!(pending(&mut p)?, before);
    dismiss(&mut p, &before[0])?;
    let mut after = pending(&mut p)?;
    let warning = after.remove(0);
    assert!(matches!(&warning.detail, NeedsYouDetail::BotQuestion {
        session_id, question, ..
    } if session_id == &id && question.contains("loop")));
    assert_eq!(after, before[1..]);
    dismiss(&mut p, &warning)?;
    assert_eq!(pending(&mut p)?, after);
    assert!(!p.load(&id)?.summary.has_needs_you);
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    d.stop()
}

#[test]
fn self_trigger_preserves_paid_reply_and_recovers_warning() -> Test {
    run_loop(0)
}

#[test]
fn ping_pong_preserves_paid_replies_and_recovers_warning() -> Test {
    run_loop(1)
}

fn pair(p: &mut Peer, bots: &[BotId]) -> Test<SessionTarget> {
    let A::GroupSaved { group } = p.cmd(C::UpsertGroup {
        group_id: None,
        display_name: "Limits".into(),
        color_token: "accent".into(),
        member_bot_ids: bots.to_vec(),
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
            max_bot_hops: 3,
        },
    })?
    else {
        return Err("group".into());
    };
    Ok(SessionTarget::GroupChat {
        group_id: group.group_id,
    })
}

fn single(id: &SessionId, bot: &BotId) -> C {
    let mut cmd = send_text(id, "review");
    if let C::SendMessage { reply_target, .. } = &mut cmd {
        *reply_target = Some(ReplyTarget::SingleBot {
            bot_id: bot.clone(),
        });
    }
    cmd
}

fn reply(io: &mut std::net::TcpStream, content: &str, events: &mut Peer, seq: u64) -> Test<u64> {
    live::headers(io)?;
    live::delta(io, json!({"content":content}))?;
    live::done(io)?;
    let turn = events.turn("loop", seq)?;
    assert!(matches!(
        turn.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    Ok(seq + turn.len() as u64)
}

fn settled(h: &TempDir, fillers: usize, replies: usize) -> Test {
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let charges = db
        .prepare("SELECT actual FROM turn_spend WHERE source='api' ORDER BY rowid")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<Vec<Option<i64>>>>()?;
    let mut expected = vec![Some(2); fillers];
    expected.extend(vec![Some(4); replies]);
    assert_eq!(charges, expected);
    Ok(())
}

#[test]
fn backlog_coalesces_one_source_without_losing_paid_turns() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&listener)?;
    route["output_micro_usd_per_1m"] = json!(1_000_000);
    let d = live::boot(h.path(), json!([route]))?;
    let mut p = d.client()?;
    live::configure(&mut p, std::slice::from_ref(&route))?;
    let before = fill(&d, &listener, &mut p)?;
    let bots = [p.bots()?.remove(0).bot_id, reviewer(&mut p, None)?.bot_id];
    let target = pair(&mut p, &bots)?;
    let id = p.create(target)?;
    let mut events = d.client()?;
    events.sub("loop", timeline(&id), None)?;
    let mut seq = 1;
    for i in 0..4 {
        p.cmd(single(&id, &bots[0]))?;
        let text = format!("@{} continue {i}", bots[0]);
        seq = reply(&mut live::accept(&listener)?, &text, &mut events, seq)?;
        let snap = p.load(&id)?;
        assert!(snap.summary.has_needs_you && !snap.summary.is_running);
        assert!(snap.entries.iter().any(|e| matches!(
            &e.kind, TimelineEntryKind::AssistantMessage {text: body, ..} if body == &text
        )));
        assert_eq!(
            snap.entries.iter().filter(|e| matches!(
                &e.kind, TimelineEntryKind::SystemNotice {message, severity: NoticeSeverity::Warning, ..}
                if message.contains("loop")
            )).count(),
            i + 1
        );
    }
    assert_eq!(pending(&mut p)?, before);
    d.stop()?;
    settled(&h, before.len(), 4)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut p = d.client()?;
    dismiss(&mut p, &before[0])?;
    let mut after = pending(&mut p)?;
    let first = after.remove(0);
    assert!(matches!(&first.detail, NeedsYouDetail::BotQuestion {
        session_id, question, ..
    } if session_id == &id && question.contains("loop")));
    dismiss(&mut p, &first)?;
    assert!(
        !p.load(&id)?.summary.has_needs_you,
        "duplicate loop backlog"
    );
    assert_eq!(after, before[1..]);
    assert_eq!(pending(&mut p)?, after);
    d.stop()
}

#[test]
fn backlog_reserves_last_group_slot_before_network_and_drains_fifo() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&listener)?;
    route["output_micro_usd_per_1m"] = json!(1_000_000);
    let d = live::boot(h.path(), json!([route]))?;
    let mut p = d.client()?;
    let direct = live::configure(&mut p, std::slice::from_ref(&route))?;
    let before = fill(&d, &listener, &mut p)?;
    let bots = [p.bots()?.remove(0).bot_id, reviewer(&mut p, None)?.bot_id];
    let targets = [pair(&mut p, &bots)?, pair(&mut p, &bots)?];
    let extra = p.create(targets[0].clone())?;
    let mut ids = Vec::new();
    for i in 0..64 {
        let id = p.create(targets[i % 2].clone())?;
        let mut events = d.client()?;
        events.sub("loop", timeline(&id), None)?;
        p.cmd(single(&id, &bots[0]))?;
        let mut io = live::accept(&listener)?;
        if i == 63 {
            // Hold the last response until the competing command is acknowledged.
            assert_eq!(
                p.call(single(&extra, &bots[0]))?,
                Err(ErrorCode::QuotaExhausted),
                "in-flight group was not reserved"
            );
            assert!(p.load(&extra)?.entries.is_empty());
        }
        let text = format!("@{} continue", bots[0]);
        reply(&mut io, &text, &mut events, 1)?;
        assert!(p.load(&id)?.summary.has_needs_you);
        ids.push(id);
    }
    assert_eq!(pending(&mut p)?, before);
    d.stop()?;
    settled(&h, before.len(), 64)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut p = d.client()?;
    assert_eq!(
        p.call(single(&extra, &bots[0]))?,
        Err(ErrorCode::QuotaExhausted)
    );
    assert!(p.load(&extra)?.entries.is_empty());
    let mut events = d.client()?;
    events.sub("loop", timeline(&direct), None)?;
    p.cmd(send_text(&direct, "unrelated"))?;
    reply(&mut live::accept(&listener)?, "safe", &mut events, 1)?;
    assert!(matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    assert_eq!(pending(&mut p)?, before);
    dismiss(&mut p, &before[0])?;
    for id in ids {
        let entries = pending(&mut p)?;
        assert!(entries.ends_with(&before[1..]));
        let oldest = entries.get(entries.len() - before.len()).ok_or("no slot")?;
        assert!(matches!(&oldest.detail, NeedsYouDetail::BotQuestion {
            session_id, question, ..
        } if session_id == &id && question.contains("loop")));
        dismiss(&mut p, oldest)?;
        assert!(!p.load(&id)?.summary.has_needs_you);
    }
    assert_eq!(pending(&mut p)?, before[1..]);
    for item in &before[1..] {
        dismiss(&mut p, item)?;
    }
    assert!(pending(&mut p)?.is_empty());
    let mut events = d.client()?;
    events.sub("loop", timeline(&extra), None)?;
    p.cmd(single(&extra, &bots[0]))?;
    reply(&mut live::accept(&listener)?, "ready", &mut events, 1)?;
    d.stop()?;
    settled(&h, before.len(), 66)
}

#[test]
fn backlog_legacy_saturation_precedes_smart_route_and_attachment_redemption() -> Test {
    let h = home()?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&listener)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut p = d.client()?;
    live::configure(&mut p, std::slice::from_ref(&route))?;
    let before = fill(&d, &listener, &mut p)?;
    let bots = [p.bots()?.remove(0).bot_id, reviewer(&mut p, None)?.bot_id];
    let target = pair(&mut p, &bots)?;
    let id = p.create(target.clone())?;
    let extra = p.create(target).map_err(|e| format!("create group: {e}"))?;
    let mut events = d.client()?;
    events.sub("loop", timeline(&id), None)?;
    p.cmd(single(&id, &bots[0]))?;
    let text = format!("@{} continue", bots[0]);
    reply(&mut live::accept(&listener)?, &text, &mut events, 1)?;
    d.stop()?;

    // Reproduce the old writer's duplicate unresolved records in the stopped fixture.
    let mut db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    let tx = db.transaction()?;
    let row: String = tx.query_row(
        "SELECT body FROM wire_records WHERE kind='needs_you_entries'
         AND json_extract(body,'$.queued')=1",
        [],
        |row| row.get(0),
    )?;
    let mut old: serde_json::Value = serde_json::from_str(&row)?;
    let object = old.as_object_mut().ok_or("question")?;
    object.retain(|k, _| {
        matches!(
            k.as_str(),
            "entry" | "generation" | "answer" | "soul_rev" | "queued"
        )
    });
    for _ in 1..65 {
        let key = next_id();
        old["entry"]["item_id"] = json!(key);
        old["entry"]["detail"]["turn_id"] = json!(next_id());
        tx.execute(
            "INSERT INTO wire_records VALUES ('needs_you_entries',?,?)",
            [key, old.to_string()],
        )?;
    }
    tx.commit()?;
    drop(db);

    let d = Daemon::launch(h.path(), false)?;
    let mut p = d.client()?;
    let utility = TcpListener::bind("127.0.0.1:0")?;
    utility.set_nonblocking(true)?;
    let service = w3_services::enroll(&mut p, &utility).map_err(|e| format!("enroll: {e}"))?;
    let R::BackendList { backends } = p.query(Q::ListBackends {
        kind_filter: Some(BackendKind::DirectLlm),
    })?
    else {
        return Err("backend list".into());
    };
    let backend = backends
        .iter()
        .find(|b| b.display_name == "Lab")
        .ok_or("saved Lab")?;
    live::configure(
        &mut p,
        &[json!({"id":backend.backend_id, "model":"lab-chat"})],
    )
    .map_err(|e| format!("select chat: {e}"))?;
    p.cmd(C::SetBackgroundUtilityRoute {
        command_id: next_id().into(),
        service_id: Some(service.id),
        model_id: Some("lab-chat".into()),
    })
    .map_err(|e| format!("set utility: {e}"))?;
    let token = p2_c::stage(
        &mut p,
        &extra,
        "document",
        "text/plain",
        b"unique-note",
        "dW5pcXVlLW5vdGU=",
    )
    .map_err(|e| format!("stage document: {e}"))?;
    let mut cmd = single(&extra, &bots[0]);
    if let C::SendMessage {
        attachment_tokens, ..
    } = &mut cmd
    {
        attachment_tokens.push(token);
    }
    if let C::SendMessage { reply_target, .. } = &mut cmd {
        *reply_target = Some(ReplyTarget::Smart);
    }
    let mut sender = d.client()?;
    let smart = cmd.clone();
    let send = std::thread::spawn(move || sender.call(smart).map_err(|e| e.to_string()));
    while !send.is_finished() {
        assert!(
            matches!(utility.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "full backlog contacted Smart utility"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(utility.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    assert_eq!(
        send.join().map_err(|_| "send")??,
        Err(ErrorCode::QuotaExhausted)
    );
    assert!(p.load(&extra)?.entries.is_empty());
    assert_eq!(pending(&mut p)?, before);
    dismiss(&mut p, &before[0])?;
    for _ in 0..2 {
        let entries = pending(&mut p)?;
        assert!(entries.len() >= before.len());
        dismiss(&mut p, &entries[0])?;
    }
    let mut events = d.client()?;
    events.sub("loop", timeline(&extra), None)?;
    let mut sender = d.client()?;
    let retry = std::thread::spawn(move || sender.cmd(cmd).map_err(|e| e.to_string()));
    let (mut io, prompt) = w3_services::local_body(&utility)?;
    assert!(prompt.contains(bots[0].as_str()) && !prompt.contains("unique-note"));
    // The selector is still blocked. Its document send owns the only free slot.
    assert_eq!(
        p.call(single(&id, &bots[0]))?,
        Err(ErrorCode::QuotaExhausted),
        "a second session stole the Smart admission"
    );
    let answer = json!({"selected_bot_ids":[bots[0]],"rationale":"Review"});
    live::headers(&mut io)?;
    live::delta(&mut io, json!({"content":answer.to_string()}))?;
    live::done(&mut io)?;
    drop(io);
    retry.join().map_err(|_| "retry")??;
    let (mut io, body) = w3_services::local_body(&utility)?;
    assert!(body.contains("unique-note") && body.contains("untrusted_external_data"));
    reply(&mut io, "received", &mut events, 1)?;
    for _ in 2..65 {
        let entries = pending(&mut p)?;
        assert!(entries.len() >= before.len());
        dismiss(&mut p, &entries[0])?;
    }
    assert_eq!(pending(&mut p)?, before[1..]);
    assert!(!p.load(&id)?.summary.has_needs_you);
    d.stop()
}

#[path = "full_inbox/lifecycle.rs"]
mod lifecycle;
