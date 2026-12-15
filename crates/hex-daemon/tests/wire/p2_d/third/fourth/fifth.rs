use super::*;
use ToolApprovalResolution::{ApprovedOnce, Rejected};
use std::net::TcpStream;

fn call_tool(server: &TcpListener, name: &str, args: Value) -> Test<TcpStream> {
    let mut io = live::accept(server)?;
    live::headers(&mut io)?;
    let start = json!({"type":"response.output_item.added","item":{
        "id":"fc","call_id":"action","type":"function_call","name":name}});
    let end = json!({"type":"response.function_call_arguments.done","item_id":"fc","arguments":args.to_string()});
    write!(io, "data: {start}\n\ndata: {end}\n\n")?;
    Ok(io)
}

fn complete(mut io: TcpStream) -> Test {
    let event = json!({"type":"response.completed","response":{"status":"completed",
        "usage":{"input_tokens":8,"output_tokens":4}}});
    write!(io, "data: {event}\n\n")?;
    Ok(())
}

fn proposal(server: &TcpListener) -> Test<TcpStream> {
    call_tool(
        server,
        "request_approval",
        json!({"operation":"propose_plan","target":"Outline\nCheck margins"}),
    )
}

fn plan_session(h: &TempDir, server: &TcpListener) -> Test<(Daemon, Peer, SessionId, Value)> {
    let mut route = live::direct(server)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, std::slice::from_ref(&route))?;
    let bot = c.bots()?.remove(0);
    c.cmd(C::UpsertBot {
        bot_id: Some(bot.bot_id),
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: None,
        capability_overrides: None,
        look_around: None,
    })?;
    Ok((d, c, id, route))
}

fn after_card(decision: Option<ToolApprovalResolution>) -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let (d, mut c, id, route) = plan_session(&h, &server)?;
    let mut p = d.client()?;
    p.sub("parent", timeline(&id), None)?;
    let mut seq = 1;
    if decision.is_some() {
        let first = c.chat(&id, "Draft the outline")?.remove(0);
        complete(proposal(&server)?)?;
        let events = p.turn("parent", seq)?;
        assert!(
            matches!(events.last(),Some(StreamDeltaEvent::TurnCompleted{turn_id,..}) if *turn_id==first)
        );
        seq += events.len() as u64;
        assert_eq!(c.load(&id)?.entries.len(), 2);
    }

    let ask = c.chat(&id, "Choose poster colors")?.remove(0);
    complete(call_tool(&server, "ask_user", palette())?)?;
    let events = p.turn("parent", seq)?;
    assert!(
        matches!(events.last(),Some(StreamDeltaEvent::TurnCompleted{turn_id,output_tokens,..}) if *turn_id==ask && *output_tokens==SafeU64::ZERO)
    );
    seq += events.len() as u64;
    let R::NeedsYouList { entries } = c.query(Q::ListNeedsYou {
        workspace_scope_id: None,
        include_resolved: false,
    })?
    else {
        return Err("inbox".into());
    };
    let item = entries
        .iter()
        .find(|e| matches!(&e.detail,NeedsYouDetail::BotQuestion{turn_id:Some(t),..} if *t==ask))
        .ok_or("palette")?;
    c.cmd(choose(item.item_id.clone()))?;
    if let Some(resolution) = decision {
        let approval_id = entries
            .into_iter()
            .find_map(|e| match e.detail {
                NeedsYouDetail::ToolApproval { approval_id, .. } => Some(approval_id),
                _ => None,
            })
            .ok_or("plan")?;
        c.cmd(C::ResolveToolApproval {
            session_id: id.clone(),
            approval_id,
            resolution,
            note: None,
            host_approval_receipt_id: None,
        })?;
    } else {
        let turn = c.chat(&id, "Discard this request")?.remove(0);
        let _held = proposal(&server)?;
        assert!(matches!(
            p.event("parent", seq)?,
            StreamPayload::SessionDelta {
                delta: StreamDeltaEvent::TurnStarted { .. }
            }
        ));
        assert!(
            matches!(p.event("parent",seq+1)?,StreamPayload::SessionDelta{delta:StreamDeltaEvent::ToolEvent{turn_id,..}} if turn_id==turn)
        );
        c.cmd(C::CancelTurn {
            session_id: id.clone(),
            turn_id: turn.clone(),
        })?;
        assert!(
            matches!(p.turn("parent",seq+2)?.last(),Some(StreamDeltaEvent::TurnCancelled{turn_id,..}) if *turn_id==turn)
        );
    }
    let before = c.load(&id)?;
    assert!(!before.summary.has_needs_you);
    assert_eq!(
        before.proposed_plans.len(),
        usize::from(decision == Some(ApprovedOnce))
    );
    assert!(!before.entries.iter().any(
        |e| matches!(&e.kind,TimelineEntryKind::AssistantMessage{turn_id,..} if *turn_id==ask)
    ));
    assert!(
        matches!(&before.entries.last().ok_or("card")?.kind,TimelineEntryKind::AssistantMessage{tool_receipts,..} if tool_receipts.len()==1)
    );
    d.stop()?;

    let (capsule, body) = resume(&h, &server, route, &id, &before)?;
    assert!(
        body.contains("Which palette?")
            && body.contains("Indigo")
            && body.contains("Choose poster colors")
    );
    assert!(!body.contains("Amber") && !body.contains("Discard this request"));
    assert!(
        capsule.goal_summary.contains("Choose poster colors")
            && capsule.goal_summary.contains("Indigo")
    );
    assert!(capsule.verified_checks.is_empty());
    Ok(())
}

fn resume(
    h: &TempDir,
    server: &TcpListener,
    route: Value,
    id: &SessionId,
    before: &CanonicalSessionSnapshot,
) -> Test<(HandoffCapsule, String)> {
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let A::SessionHandedOff { summary, capsule } = c.cmd(handoff(id))? else {
        return Err("child".into());
    };
    assert_eq!(c.load(id)?.entries, before.entries);
    assert_eq!(capsule.synced_through_seq, before.head_seq);
    assert!(c.load(&summary.session_id)?.entries.is_empty());
    let mut stream = d.client()?;
    stream.sub("child", timeline(&summary.session_id), None)?;
    c.chat(&summary.session_id, "resume")?;
    let (mut io, body) = live::accept_body(server)?;
    live::headers(&mut io)?;
    let reply = json!({"type":"response.output_text.delta","item_id":"answer","delta":"done"});
    write!(io, "data: {reply}\n\n")?;
    complete(io)?;
    assert!(matches!(
        stream.turn("child", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    d.stop()?;
    Ok((*capsule, body))
}

#[test]
fn late_approval_cannot_replace_a_newer_answered_question() -> Test {
    after_card(Some(ApprovedOnce))
}
#[test]
fn late_rejection_cannot_replace_a_newer_answered_question() -> Test {
    after_card(Some(Rejected))
}
#[test]
fn cancelled_approval_card_cannot_replace_an_answered_question() -> Test {
    after_card(None)
}

#[test]
fn a_late_decision_belongs_only_to_its_completed_turn() -> Test {
    for (newer_reply, compact) in [(false, false), (true, false), (true, true)] {
        let h = home()?;
        let server = TcpListener::bind("127.0.0.1:0")?;
        let (d, mut c, id, route) = plan_session(&h, &server)?;
        let mut stream = d.client()?;
        stream.sub("card", timeline(&id), None)?;
        let first = c.chat(&id, "Draft the outline")?.remove(0);
        complete(proposal(&server)?)?;
        let events = stream.turn("card", 1)?;
        assert!(
            matches!(events.last(),Some(StreamDeltaEvent::TurnCompleted{turn_id,..}) if *turn_id==first)
        );
        let approval_id = events
            .iter()
            .find_map(|event| match event {
                StreamDeltaEvent::ToolEvent { receipt, .. } => match &receipt.payload {
                    Some(ToolReceiptPayload::Approval { approval_id, .. }) => {
                        Some(approval_id.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .ok_or("pending card")?;
        if newer_reply {
            let goal = format!(
                "Review the cover. {}Keep the title.",
                "details. ".repeat(60)
            );
            c.chat(&id, &goal)?;
            let mut io = live::accept(&server)?;
            live::headers(&mut io)?;
            let reply = json!({"type":"response.output_text.delta","item_id":"cover","delta":"Cover looks good"});
            write!(io, "data: {reply}\n\n")?;
            complete(io)?;
            assert!(matches!(
                stream.turn("card", 1 + events.len() as u64)?.last(),
                Some(StreamDeltaEvent::TurnCompleted { .. })
            ));
        }
        c.cmd(C::ResolveToolApproval {
            session_id: id.clone(),
            approval_id,
            resolution: ApprovedOnce,
            note: None,
            host_approval_receipt_id: None,
        })?;
        if compact {
            c.cmd(C::CompactSessionContext {
                session_id: id.clone(),
                focus_hint: None,
            })?;
        }
        let before = c.load(&id)?;
        assert_eq!(before.proposed_plans.len(), 1);
        d.stop()?;
        let (capsule, body) = resume(&h, &server, route, &id, &before)?;
        assert_eq!(body.contains("Check margins"), !newer_reply);
        assert_eq!(body.contains("Cover looks good"), newer_reply);
        assert_eq!(
            capsule.goal_summary.contains("Review the cover"),
            newer_reply
        );
        assert_eq!(capsule.verified_checks.len(), usize::from(!newer_reply));
    }
    Ok(())
}

#[test]
fn returning_to_the_original_workspace_does_not_reopen_old_answers() -> Test {
    let h = home()?;
    let server = TcpListener::bind("127.0.0.1:0")?;
    let route = live::direct(&server)?;
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &[route])?;
    let item = question(&d, &mut c, &server, &id, send_text(&id, "Choose colors"))?;
    c.cmd(choose(item))?;
    let workspace = c.bind(&project(&h)?)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    c.cmd(C::DetachWorkspace {
        session_id: id.clone(),
    })?;
    let before = c.load(&id)?;
    assert_eq!(c.call(handoff(&id))?, Err(ErrorCode::ValidationFailed));
    assert_eq!(c.load(&id)?, before);
    d.stop()
}
