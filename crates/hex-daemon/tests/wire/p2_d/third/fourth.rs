use super::*;

fn single(id: &SessionId, bot: &BotId, goal: &str) -> C {
    let mut cmd = targeted(
        id,
        ReplyTarget::SingleBot {
            bot_id: bot.clone(),
        },
    );
    if let C::SendMessage { text, .. } = &mut cmd {
        *text = goal.into();
    }
    cmd
}

fn relay_question(
    d: &Daemon,
    c: &mut Peer,
    server: &TcpListener,
    id: &SessionId,
    bots: &[BotId],
    goal: &str,
) -> Test<u64> {
    let mut stream = d.client()?;
    stream.sub("relay", timeline(id), None)?;
    c.cmd(single(id, &bots[0], goal))?;
    let relay = format!("@{} continue", bots[1]);
    answer(server, &relay)?;
    let a = stream.turn("relay", 1)?;
    assert!(
        matches!(a.last(), Some(StreamDeltaEvent::TurnCompleted {bot_id,..}) if bot_id == &bots[0])
    );
    let body = offer_palette(server)?;
    assert!(body.contains("continue") && !body.contains("private brief"));
    let b = stream.turn("relay", 1 + a.len() as u64)?;
    assert!(
        matches!(b.last(), Some(StreamDeltaEvent::TurnCompleted {bot_id,output_tokens,..}) if bot_id == &bots[1] && output_tokens.get()==0)
    );
    let item = pending_palette(c)?;
    assert!(c.call(handoff(id))?.is_err());
    c.cmd(choose(item))?;
    let entries = c.load(id)?.entries;
    assert_eq!(entries.len(), 3);
    assert!(matches!(&entries[0].kind, TimelineEntryKind::UserMessage{text,..} if text == goal));
    assert!(
        matches!(&entries[1].kind, TimelineEntryKind::AssistantMessage{text,bot_id,..} if text == &relay && bot_id == &bots[0])
    );
    assert!(
        matches!(&entries[2].kind, TimelineEntryKind::SystemNotice{message,..} if message.contains("Indigo"))
    );
    Ok(1 + (a.len() + b.len()) as u64)
}

#[test]
fn relay_question_survives_restart_only_for_the_recipient() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, std::slice::from_ref(&route))?;
    let (id, bots) = group(&mut c)?;
    relay_question(&d, &mut c, &server, &id, &bots, "private brief")?;
    let before = c.load(&id)?.entries;
    d.stop()?;

    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let A::SessionHandedOff { summary, .. } = c.cmd(handoff(&id))? else {
        return Err("child".into());
    };
    assert_eq!(summary.parent_session_id.as_ref(), Some(&id));
    assert_eq!(c.load(&id)?.entries, before);
    assert!(c.load(&summary.session_id)?.entries.is_empty());
    let mut stream = d.client()?;
    stream.sub("child", timeline(&summary.session_id), None)?;
    let mut seq = 1;
    for (i, bot) in bots.iter().take(2).enumerate() {
        c.cmd(single(&summary.session_id, bot, "resume"))?;
        let body = answer(&server, "done")?;
        assert_eq!(body.contains("private brief"), i == 0);
        assert!(body.contains("continue") && !body.contains(bots[1].as_str()));
        assert_eq!(body.contains("Which palette?"), i == 1);
        assert_eq!(body.contains("Indigo"), i == 1);
        assert!(!body.contains("Amber"));
        seq += stream.turn("child", seq)?.len() as u64;
    }
    d.stop()
}

#[test]
fn latest_completed_question_wins_over_an_earlier_reply_after_restart() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, std::slice::from_ref(&route))?;
    let mut stream = d.client()?;
    stream.sub("mixed", timeline(&id), None)?;
    c.chat(&id, "Draft outline")?;
    answer(&server, "Outline complete")?;
    let first = stream.turn("mixed", 1)?;
    assert!(matches!(
        first.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    c.chat(&id, "Choose poster colors")?;
    offer_palette(&server)?;
    let second = stream.turn("mixed", 1 + first.len() as u64)?;
    assert!(
        matches!(second.last(),Some(StreamDeltaEvent::TurnCompleted{output_tokens,..}) if output_tokens.get()==0)
    );
    let item = pending_palette(&mut c)?;
    c.cmd(choose(item))?;
    let before = c.load(&id)?.entries;
    assert_eq!(before.len(), 4);
    d.stop()?;

    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let A::SessionHandedOff { summary, capsule } = c.cmd(handoff(&id))? else {
        return Err("child".into());
    };
    assert!(capsule.goal_summary.contains("Choose poster colors"));
    assert_eq!(c.load(&id)?.entries, before);
    let mut stream = d.client()?;
    stream.sub("child", timeline(&summary.session_id), None)?;
    c.chat(&summary.session_id, "resume")?;
    let body = answer(&server, "done")?;
    assert!(
        body.contains("Choose poster colors")
            && body.contains("Which palette?")
            && body.contains("Indigo")
    );
    assert!(body.contains("Outline complete") && !body.contains("Amber"));
    stream.turn("child", 1)?;
    d.stop()
}

fn compact_relay(automatic: bool) -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    let (id, bots) = group(&mut c)?;
    if automatic {
        c.cmd(C::SetContextPolicy {
            session_id: id.clone(),
            auto_compact_threshold_pct: Some(60),
            working_budget_tokens: Some(4096.into()),
        })?;
    }
    let goal = format!(
        "private brief. {}Keep the footer.",
        "long filler. ".repeat(120)
    );
    let next = relay_question(&d, &mut c, &server, &id, &bots, &goal)?;
    let before = c.load(&id)?;
    if automatic {
        assert!(
            before
                .context_usage
                .ok_or("usage")?
                .breakdown
                .ok_or("parts")?
                .conversation
                .get()
                < 100
        );
    } else {
        let A::SessionContextCompacted { before, after, .. } = c.cmd(C::CompactSessionContext {
            session_id: id.clone(),
            focus_hint: None,
        })?
        else {
            return Err("summary".into());
        };
        assert!(after.used_tokens < before.used_tokens);
    }
    assert_eq!(c.load(&id)?.entries, before.entries);
    let mut stream = d.client()?;
    stream.sub(
        "after",
        timeline(&id),
        Some(SafeU64::new(next - 1).map_err(|_| "cursor")?),
    )?;
    c.cmd(single(&id, &bots[0], "resume"))?;
    let body = answer(&server, "done")?;
    assert!(body.contains("private brief") && body.contains("continue"));
    assert!(
        !body.contains("long filler")
            && !body.contains(bots[1].as_str())
            && !body.contains("Indigo")
    );
    stream.turn("after", next)?;
    d.stop()
}

#[test]
fn automatic_compaction_projects_the_known_relay_address() -> Test {
    compact_relay(true)
}

#[test]
fn manual_offline_compaction_projects_the_known_relay_address() -> Test {
    compact_relay(false)
}

#[test]
fn an_answer_before_failure_or_cancellation_does_not_prove_completion() -> Test {
    for cancel in [false, true] {
        let h = home()?;
        let server = TcpListener::bind("127.0.0.1:0")?;
        let mut route = live::direct(&server)?;
        route["api"] = json!("responses");
        let d = live::boot(h.path(), json!([route]))?;
        let mut c = d.client()?;
        let id = live::configure(&mut c, &[route])?;
        let mut stream = d.client()?;
        stream.sub("interrupt", timeline(&id), None)?;
        let turn = c.chat(&id, "Choose colors")?.remove(0);
        let mut io = live::accept(&server)?;
        live::headers(&mut io)?;
        // The text delta fences publication of ask_user before either terminal.
        for event in [
            json!({"type":"response.output_item.added","item":{
                "id":"fc1","call_id":"color","type":"function_call","name":"ask_user"}}),
            json!({"type":"response.function_call_arguments.done","item_id":"fc1","arguments":palette().to_string()}),
            json!({"type":"response.output_text.delta","item_id":"reply","delta":"pending"}),
        ] {
            write!(io, "data: {event}\n\n")?;
        }
        assert!(matches!(
            stream.event("interrupt", 1)?,
            StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::TurnStarted { .. }
            }
        ));
        assert!(matches!(
            stream.event("interrupt", 2)?,
            StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::TextDelta { .. }
            }
        ));
        let item = pending_palette(&mut c)?;
        c.cmd(choose(item))?;
        if cancel {
            c.cmd(C::CancelTurn {
                session_id: id.clone(),
                turn_id: turn.clone(),
            })?;
        } else {
            let fail = json!({"type":"response.failed","response":{"error":{"code":"insufficient_quota"}}});
            write!(io, "data: {fail}\n\n")?;
        }
        let events = stream.turn("interrupt", 3)?;
        assert!(matches!((cancel, events.last()),
            (true,Some(StreamDeltaEvent::TurnCancelled {turn_id,..}))
            | (false,Some(StreamDeltaEvent::TurnFailed {turn_id,..})) if turn_id==&turn));
        let before = c.load(&id)?;
        assert!(!before.summary.has_needs_you);
        assert_eq!(c.call(handoff(&id))?, Err(ErrorCode::ValidationFailed));
        assert_eq!(c.load(&id)?.entries, before.entries);
        d.stop()?;
    }
    Ok(())
}

#[test]
fn offline_projection_never_rewrites_user_addresses_unknown_members_or_sensitive_suffixes() -> Test
{
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    let (first, bots) = group(&mut c)?;
    let target = c.load(&first)?.summary.target;
    for (start, reply) in [
        (format!("@{} brief", bots[1]), "normal".into()),
        ("brief".into(), format!("@{} continue", next_id())),
        ("brief".into(), format!("@{} authorization", bots[0])),
        (
            "brief".into(),
            format!("@{} @{} continue", bots[0], bots[1]),
        ),
    ] {
        let id = c.create(target.clone())?;
        let mut stream = d.client()?;
        stream.sub("guard", timeline(&id), None)?;
        let goal = format!("{start}. {}End.", "details. ".repeat(80));
        c.cmd(single(&id, &bots[0], &goal))?;
        answer(&server, &reply)?;
        assert!(matches!(
            stream.turn("guard", 1)?.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        let before = c.load(&id)?;
        assert!(
            matches!(&before.entries[0].kind, TimelineEntryKind::UserMessage{text,..} if text==&goal)
        );
        assert_eq!(
            c.call(C::CompactSessionContext {
                session_id: id.clone(),
                focus_hint: None
            })?,
            Err(ErrorCode::Conflict)
        );
        assert_eq!(c.load(&id)?.entries, before.entries);
    }
    d.stop()
}

#[path = "fourth/fifth.rs"]
mod fifth;
