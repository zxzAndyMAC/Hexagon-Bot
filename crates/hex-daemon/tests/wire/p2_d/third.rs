use super::*;
use review::{answer, set_budget};

// Measure the compact field and its separator against the actual loopback POST.
pub(super) fn tool_tokens(body: &Value) -> Test<u32> {
    let mut bare = body.clone();
    let tools = bare
        .as_object_mut()
        .ok_or("request")?
        .remove("tools")
        .ok_or("tools")?;
    let names: Vec<_> = tools
        .as_array()
        .ok_or("array")?
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        names,
        [
            "ask_question",
            "ask_user",
            "count",
            "hex_session_policy_set",
            "hex_session_rotate",
            "request_approval",
        ]
    );
    Ok((body.to_string().len() - bare.to_string().len()).div_ceil(4) as u32)
}

pub(super) fn measured(c: &mut Peer, d: &Daemon, server: &TcpListener) -> Test<Value> {
    let id = c.direct()?;
    let mut p = d.client()?;
    p.sub("budget", timeline(&id), None)?;
    c.chat(&id, "hi")?;
    let body = serde_json::from_str(&answer(server, "done")?)?;
    assert!(matches!(
        p.turn("budget", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    Ok(body)
}

#[test]
fn tools_alone_exceed_the_remaining_82_tokens_of_2130() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let body = measured(&mut c, &d, &server)?;
    assert_eq!(body["max_tokens"], 2048);
    let tools = tool_tokens(&body)?;
    assert!(tools > 82);
    set_budget(&mut c, &id, 2130)?;
    assert_eq!(
        c.call(send_text(&id, "hi"))?,
        Err(ErrorCode::ContextOverflow),
        "tools alone require {tools} tokens"
    );
    assert!(c.load(&id)?.entries.is_empty());
    assert!(matches!(server.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock));
    d.stop()
}

#[test]
fn system_segment_includes_the_actual_chat_declarations_once() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let bot = c.bots()?.remove(0);
    c.cmd(C::UpdateBotSoul {
        bot_id: bot.bot_id,
        expected_soul_rev: bot.soul.soul_rev,
        markdown: "Verify every change carefully.".into(),
    })?;
    let usage = c.load(&id)?.context_usage.ok_or("usage")?;
    let body = measured(&mut c, &d, &server)?;
    let system_text = body["messages"][0]["content"].as_str().ok_or("prompt")?;
    assert_eq!(
        system_text,
        format!(
            "Verify every change carefully.\n\nHexagon: Left Sidebar -> Hire (招聘员工) / Bots (⌘2) -> New Bot\n\n{}",
            hex_core::prompt_engine::INLINE_ARTIFACT_GUIDANCE
        )
    );
    let rules = system_text.len().div_ceil(4);
    let system = rules as u64 + u64::from(tool_tokens(&body)?);
    let parts = usage.breakdown.ok_or("segments")?;
    assert_eq!(parts.system_rules.get(), system);
    assert_eq!(parts.mcp_schemas.get(), 0);
    assert_eq!(usage.used_tokens.get(), system + 2048);
    d.stop()
}

fn question(
    d: &Daemon,
    c: &mut Peer,
    server: &TcpListener,
    id: &SessionId,
    cmd: C,
) -> Test<NeedsYouEntryId> {
    let mut stream = d.client()?;
    stream.sub("question", timeline(id), None)?;
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = c.cmd(cmd)?
    else {
        return Err("send".into());
    };
    offer_palette(server)?;
    assert!(
        matches!(stream.turn("question", 1)?.last(), Some(StreamDeltaEvent::TurnCompleted { turn_id, output_tokens, .. })
        if turn_id == &dispatched_turn_ids[0] && output_tokens.get() == 0)
    );
    pending_palette(c)
}

fn palette() -> Value {
    json!({"question":"Which palette?","allow_multiple":false,"options":[
        {"option_id":"a","label":"Amber","description":"","recommended":false},
        {"option_id":"b","label":"Indigo","description":"","recommended":true}
    ]})
}

fn offer_palette(server: &TcpListener) -> Test<String> {
    let (mut io, body) = live::accept_body(server)?;
    live::headers(&mut io)?;
    let args = palette();
    live::delta(
        &mut io,
        json!({"tool_calls":[{"index":0,"id":"color","type":"function",
        "function":{"name":"ask_user","arguments":args.to_string()}}]}),
    )?;
    io.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n")?;
    drop(io);
    Ok(body)
}

fn pending_palette(c: &mut Peer) -> Test<NeedsYouEntryId> {
    let R::NeedsYouList { mut entries } = c.query(Q::ListNeedsYou {
        workspace_scope_id: None,
        include_resolved: false,
    })?
    else {
        return Err("inbox".into());
    };
    assert_eq!(entries.len(), 1);
    Ok(entries.remove(0).item_id)
}

fn choose(item_id: NeedsYouEntryId) -> C {
    C::ResolveNeedsYou {
        item_id,
        decision: NeedsYouDecision::SelectOptions {
            option_ids: vec!["b".into()],
        },
        note: None,
        host_approval_receipt_id: None,
    }
}

fn handoff(id: &SessionId) -> C {
    C::HandoffSession {
        command_id: next_id().into(),
        session_id: id.clone(),
        focus_hint: None,
    }
}

#[test]
fn first_answered_question_seeds_a_clean_child_after_restart() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, std::slice::from_ref(&route))?;
    let item = question(&d, &mut c, &server, &id, send_text(&id, "Design a poster"))?;
    assert_eq!(c.load(&id)?.entries.len(), 1);
    assert!(c.call(handoff(&id))?.is_err());
    c.cmd(choose(item))?;
    let before = c.load(&id)?;
    assert!(!before.summary.has_needs_you);
    assert_eq!(before.entries.len(), 2);
    assert!(
        matches!(&before.entries[1].kind, TimelineEntryKind::SystemNotice {message,..} if message.contains("Indigo"))
    );
    d.stop()?;

    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let cmd = handoff(&id);
    let ack = c.cmd(cmd.clone())?;
    assert_eq!(c.cmd(cmd)?, ack);
    let A::SessionHandedOff { summary, capsule } = ack else {
        return Err("child".into());
    };
    assert_eq!(summary.parent_session_id.as_ref(), Some(&id));
    assert_eq!(
        capsule.from_backend_id.as_str(),
        route["id"].as_str().ok_or("route")?
    );
    assert_eq!(capsule.synced_through_seq, before.head_seq);
    assert!(capsule.goal_summary.contains("Design a poster"));
    let parent = c.load(&id)?;
    assert!(parent.summary.archived);
    assert_eq!(parent.entries, before.entries);
    assert!(c.load(&summary.session_id)?.entries.is_empty());
    let mut stream = d.client()?;
    stream.sub("child", timeline(&summary.session_id), None)?;
    c.chat(&summary.session_id, "continue")?;
    let body = answer(&server, "done")?;
    assert!(
        body.contains("Design a poster")
            && body.contains("Which palette?")
            && body.contains("Indigo")
    );
    assert!(!body.contains("Amber"));
    stream.turn("child", 1)?;
    d.stop()
}

pub(super) fn chat_limit(body: &Value) -> Test<u32> {
    assert_eq!(body["max_tokens"], 2048);
    let messages = body["messages"].as_array().ok_or("messages")?;
    let mut prompt_tokens = 0u32;
    for (idx, msg) in messages.iter().enumerate() {
        let content = msg["content"].as_str().ok_or("prompt")?;
        if idx == 0 && messages.len() > 1 {
            if let Some((a, b)) = content.split_once("\n\n") {
                prompt_tokens += (a.len().div_ceil(4) + b.len().div_ceil(4)) as u32;
            } else {
                prompt_tokens += content.len().div_ceil(4) as u32;
            }
        } else {
            prompt_tokens += (content.len() + 6).div_ceil(4) as u32;
        }
    }
    Ok(2048 + prompt_tokens + tool_tokens(body)?)
}

#[test]
fn native_route_does_not_pay_for_chat_declarations() -> Test {
    let h = tempfile::tempdir()?;
    let (d, route) = live::native(h.path(), hex_daemon::platform::Agent::Codex)?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    set_budget(&mut c, &id, 2130)?;
    let usage = c.load(&id)?.context_usage.ok_or("usage")?;
    let parts = usage.breakdown.ok_or("parts")?;
    assert_eq!(
        parts.system_rules.get(),
        format!(
            "Hexagon: Left Sidebar -> Hire (招聘员工) / Bots (⌘2) -> New Bot\n\n{}",
            hex_core::prompt_engine::INLINE_ARTIFACT_GUIDANCE
        )
        .len()
        .div_ceil(4) as u64
    );
    assert_eq!(parts.mcp_schemas.get(), 0);
    let mut p = d.client()?;
    p.sub("native", timeline(&id), None)?;
    c.chat(&id, "hi")?;
    assert!(matches!(
        p.turn("native", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()
}

#[test]
fn dismissed_and_identity_stale_questions_cannot_seed_children() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let item_id = question(&d, &mut c, &server, &id, send_text(&id, "dismiss"))?;
    c.cmd(C::ResolveNeedsYou {
        item_id,
        decision: NeedsYouDecision::Dismiss,
        note: None,
        host_approval_receipt_id: None,
    })?;
    assert!(c.call(handoff(&id))?.is_err());
    assert!(!c.load(&id)?.summary.archived);
    let other = c.direct()?;
    let item = question(&d, &mut c, &server, &other, send_text(&other, "original"))?;
    c.cmd(choose(item))?;
    let bot = c.bots()?.remove(0);
    c.cmd(C::UpdateBotSoul {
        bot_id: bot.bot_id,
        expected_soul_rev: bot.soul.soul_rev,
        markdown: "Different role".into(),
    })?;
    assert!(c.call(handoff(&other))?.is_err());
    assert!(!c.load(&other)?.summary.archived);
    d.stop()
}

#[test]
fn question_handoff_delivers_the_selection_only_to_the_asking_member() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    let (id, bots) = group(&mut c)?;
    let single = |id: &SessionId, bot_id| targeted(id, ReplyTarget::SingleBot { bot_id });
    let item = question(&d, &mut c, &server, &id, single(&id, bots[1].clone()))?;
    c.cmd(choose(item))?;
    let A::SessionHandedOff { summary, .. } = c.cmd(handoff(&id))? else {
        return Err("child".into());
    };
    let mut stream = d.client()?;
    stream.sub("private", timeline(&summary.session_id), None)?;
    let mut seq = 1;
    for (i, bot) in bots.iter().take(2).enumerate() {
        c.cmd(single(&summary.session_id, bot.clone()))?;
        let body = answer(&server, "done")?;
        assert_eq!(body.contains("Indigo"), i == 1);
        assert_eq!(body.contains("Which palette?"), i == 1);
        seq += stream.turn("private", seq)?.len() as u64;
    }
    d.stop()
}

pub(super) fn check_alert_excluded(
    d: &Daemon,
    c: &mut Peer,
    id: &SessionId,
    bot: &BotId,
    entries: &[NeedsYouEntry],
    server: &TcpListener,
) -> Test {
    let alert = entries
        .iter()
        .find(|e| e.summary.contains("loop"))
        .ok_or("loop")?;
    c.cmd(C::ResolveNeedsYou {
        item_id: alert.item_id.clone(),
        decision: NeedsYouDecision::SelectOptions {
            option_ids: vec!["stop".into()],
        },
        note: None,
        host_approval_receipt_id: None,
    })?;
    let before = c.load(id)?.entries;
    let A::SessionHandedOff { summary, capsule } = c.cmd(handoff(id))? else {
        return Err("child".into());
    };
    assert_eq!(c.load(id)?.entries, before);
    assert!(!capsule.goal_summary.contains(&alert.summary));
    let mut stream = d.client()?;
    stream.sub("after-loop", timeline(&summary.session_id), None)?;
    c.cmd(targeted(
        &summary.session_id,
        ReplyTarget::SingleBot {
            bot_id: bot.clone(),
        },
    ))?;
    let body = answer(server, "done")?;
    assert!(body.contains("continue") && !body.contains(bot.as_str()));
    assert!(!body.contains("Keep stopped") && !body.contains(&alert.summary));
    stream.turn("after-loop", 1)?;
    Ok(())
}

#[test]
fn relay_addresses_never_exempt_unknown_targets_or_sensitive_text_from_handoff_checks() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    live::configure(&mut c, &[route])?;
    for known in [false, true] {
        let (id, bots) = group(&mut c)?;
        let mut stream = d.client()?;
        stream.sub("guard", timeline(&id), None)?;
        c.cmd(targeted(
            &id,
            ReplyTarget::SingleBot {
                bot_id: bots[0].clone(),
            },
        ))?;
        let text = if known {
            format!("@{} authorization", bots[0])
        } else {
            format!("@{} continue", next_id())
        };
        answer(&server, &text)?;
        stream.turn("guard", 1)?;
        if known {
            let R::NeedsYouList { entries } = c.query(Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            })?
            else {
                return Err("inbox".into());
            };
            let alert = entries
                .iter()
                .find(|e| e.summary.contains("loop"))
                .ok_or("loop")?;
            c.cmd(C::ResolveNeedsYou {
                item_id: alert.item_id.clone(),
                decision: NeedsYouDecision::Dismiss,
                note: None,
                host_approval_receipt_id: None,
            })?;
        }
        assert_eq!(
            c.call(handoff(&id))?,
            Err(ErrorCode::SecretRedactionBlocked)
        );
        assert!(!c.load(&id)?.summary.archived);
    }
    d.stop()
}

#[path = "third/fourth.rs"]
mod fourth;
