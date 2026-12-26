use super::*;

const OTHER: &str = "Release\nCheck artifacts";

fn ticket(c: &mut Peer, turn: &TurnId, target: &str) -> Test<NeedsYouEntry> {
    needs(c)?
        .into_iter()
        .find(|item| {
            matches!(
                &item.detail, NeedsYouDetail::ToolApproval {turn_id:Some(t), target:value,..}
                if t==turn && value==target
            )
        })
        .ok_or_else(|| "missing proposal".into())
}

fn receipts(snapshot: &CanonicalSessionSnapshot, turn: &TurnId) -> Vec<ToolReceiptSummary> {
    snapshot
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                turn_id,
                tool_receipts,
                ..
            } if turn_id == turn => Some(tool_receipts),
            _ => None,
        })
        .flatten()
        .cloned()
        .collect()
}

#[test]
fn first_authorized_plan_wins_in_either_order_and_all_tickets_close() -> Test {
    for (winner, loser) in [(PLAN, OTHER), (OTHER, PLAN)] {
        let h = home()?;
        let l = TcpListener::bind("127.0.0.1:0")?;
        let mut route = metered(&l)?;
        route["api"] = json!("responses");
        let d = live::boot(h.path(), json!([route]))?;
        let mut c = d.client()?;
        let (id, _) = configure(&mut c, std::slice::from_ref(&route))?;
        let mut p = d.client()?;
        p.sub("plans", timeline(&id), None)?;
        let turn = c.chat(&id, "choose a plan")?.remove(0);
        let mut io = live::accept(&l)?;
        live::headers(&mut io)?;
        plan(&mut io, "first")?;
        approval_call(&mut io, "second", "propose_plan", OTHER)?;
        summary(&mut io, "Two options")?;
        complete(&mut io)?;
        drop(io);
        assert!(
            matches!(p.turn("plans",1)?.last(), Some(StreamDeltaEvent::TurnCompleted {
            turn_id, committed_seq, output_tokens, ..
        }) if turn_id==&turn && committed_seq.get()==3 && *output_tokens==SafeU64::ZERO)
        );
        let before = c.load(&id)?;
        assert!(before.proposed_plans.is_empty() && before.summary.has_needs_you);
        assert!(
            matches!(&before.entries[2].kind,TimelineEntryKind::AssistantMessage{
            reasoning_summary:Some(fold),..
        } if fold.summary_text=="Two options")
        );
        assert_eq!(needs(&mut c)?.len(), 2);
        let win = ticket(&mut c, &turn, winner)?;
        let lose = ticket(&mut c, &turn, loser)?;
        let yes = decision(&mut c, &win, ApprovedOnce)?;
        let too_late = decision(&mut c, &lose, ApprovedOnce)?;
        assert_charged(&mut c)?;
        c.cmd(yes.clone())?;
        assert_eq!(c.call(too_late.clone())?, Err(ErrorCode::Conflict));
        assert_eq!(c.call(yes)?, Err(ErrorCode::Conflict));
        assert!(needs(&mut c)?.is_empty());
        let settled = c.load(&id)?;
        assert!(!settled.summary.has_needs_you);
        assert!(settled.entries.starts_with(&before.entries));
        assert_eq!(settled.proposed_plans.len(), 1);
        let card = &settled.proposed_plans[0];
        assert_eq!(card.turn_id.as_ref(), Some(&turn));
        assert_eq!(card.status, ProposedPlanStatus::Pending);
        let (title, step) = winner.split_once('\n').ok_or("plan")?;
        assert_eq!(card.title, title);
        assert_eq!(card.steps[0].summary, step);
        let history = receipts(&settled, &turn);
        assert_eq!(history.len(), 4);
        for (item, status, result) in [
            (&win, ToolExecutionStatus::Committed, Some(ApprovedOnce)),
            (&lose, ToolExecutionStatus::Failed, None),
        ] {
            let NeedsYouDetail::ToolApproval {
                approval_id: id,
                target: value,
                ..
            } = &item.detail
            else {
                return Err("ticket".into());
            };
            let receipt = history[2..].iter().find(|r| matches!(
                &r.payload,Some(ToolReceiptPayload::Approval {approval_id,target,resolution,..})
                if approval_id==id && target==value && *resolution==result
            )).ok_or("missing terminal receipt")?;
            assert_eq!(receipt.status, status);
            assert_eq!(
                receipt.call_id,
                if value == PLAN { "first" } else { "second" }
            );
            if result.is_none() {
                assert!(receipt.summary.contains("already has a plan"));
            }
        }
        assert_charged(&mut c)?;
        let A::SessionHandedOff { summary: child, .. } = c.cmd(C::HandoffSession {
            command_id: next_id().into(),
            session_id: id.clone(),
            focus_hint: None,
        })?
        else {
            return Err("handoff".into());
        };
        assert_eq!(child.parent_session_id.as_ref(), Some(&id));
        d.stop()?;
        let reopened = live::boot(h.path(), json!([route]))?;
        let mut c = reopened.client()?;
        assert_eq!(c.call(too_late)?, Err(ErrorCode::Conflict));
        let loaded = c.load(&id)?;
        assert!(loaded.summary.archived && !loaded.summary.has_needs_you);
        assert_eq!(loaded.entries, settled.entries);
        assert_eq!(loaded.proposed_plans, settled.proposed_plans);
        assert!(needs(&mut c)?.is_empty());
        assert_charged(&mut c)?;
        reopened.stop()?;
    }
    Ok(())
}

#[test]
fn empty_markdown_heading_cannot_mint_a_plan_ticket() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &list)?;
    assert!(submit_proposal(&d, &l, &id, "###  \nCheck formatting", false)?.is_none());
    let s = c.load(&id)?;
    assert!(s.proposed_plans.is_empty() && !s.summary.has_needs_you);
    assert!(!s.entries.iter().any(|e| matches!(&e.kind, TimelineEntryKind::AssistantMessage{tool_receipts,..} if !tool_receipts.is_empty())));
    d.stop()
}

fn issue(
    d: &Daemon,
    l: &TcpListener,
    id: &SessionId,
    targets: &[&str],
    with_text: bool,
) -> Test<TurnId> {
    let mut stream = d.client()?;
    stream.sub("options", timeline(id), None)?;
    let turn = d.client()?.chat(id, "choose one")?.remove(0);
    let mut io = live::accept(l)?;
    live::headers(&mut io)?;
    for (i, target) in targets.iter().enumerate() {
        let op = if *target == "current_bot" {
            "run_look_around"
        } else {
            "propose_plan"
        };
        approval_call(&mut io, &format!("option-{i}"), op, target)?;
    }
    if with_text {
        answer(
            &mut io,
            "<proposed_plan>Bypass\nUnapproved step</proposed_plan>",
        )?;
    }
    complete(&mut io)?;
    io.flush()?;
    // Keep the read half alive until the daemon consumes the terminal frame.
    let _ = io.shutdown(std::net::Shutdown::Write);
    for seq in 1..=100 {
        let StreamPayload::SessionDelta { delta } = stream.event("options", seq)? else {
            return Err("topic".into());
        };
        match delta {
            StreamDeltaEvent::TurnCompleted { turn_id, .. } if turn_id == turn => return Ok(turn),
            StreamDeltaEvent::TurnFailed { turn_id, .. } if turn_id == turn => {
                return Err("valid plan turn failed".into());
            }
            _ => {}
        }
    }
    Err("no completion".into())
}

#[test]
fn unauthorized_and_rejected_options_leave_the_other_plan_and_patrol_available() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = metered(&l)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &[route])?;
    let turn = issue(&d, &l, &id, &[PLAN, OTHER, "current_bot"], false)?;
    let first = ticket(&mut c, &turn, PLAN)?;
    let second = ticket(&mut c, &turn, OTHER)?;
    let patrol = ticket(&mut c, &turn, "current_bot")?;
    let mut unauthorized = decision(&mut c, &first, ApprovedSession)?;
    if let C::ResolveToolApproval {
        host_approval_receipt_id,
        ..
    } = &mut unauthorized
    {
        *host_approval_receipt_id = None;
    }
    assert_eq!(c.call(unauthorized)?, Err(ErrorCode::Unauthorized));
    assert_eq!(needs(&mut c)?.len(), 3);
    let reject = decision(&mut c, &first, Rejected)?;
    c.cmd(reject.clone())?;
    assert_eq!(c.call(reject)?, Err(ErrorCode::Conflict));
    assert_eq!(plans(&mut c, &id)?, 0);
    assert_eq!(needs(&mut c)?.len(), 2);
    settle(&mut c, &second, ApprovedOnce)?;
    let s = c.load(&id)?;
    assert!(s.summary.has_needs_you);
    assert_eq!(s.proposed_plans.len(), 1);
    assert_eq!(s.proposed_plans[0].title, "Release");
    assert!(receipts(&s, &turn).iter().any(|r| r.call_id == "option-0"
        && r.status == ToolExecutionStatus::Failed
        && matches!(
            r.payload,
            Some(ToolReceiptPayload::Approval {
                resolution: Some(Rejected),
                ..
            })
        )));
    assert_eq!(needs(&mut c)?, std::slice::from_ref(&patrol));
    settle(&mut c, &patrol, Rejected)?;
    assert!(!c.load(&id)?.summary.has_needs_you);
    assert_charged(&mut c)?;
    d.stop()
}

#[test]
fn automatic_plans_reject_later_calls_including_hash_only_titles() -> Test {
    for extra in [OTHER, "###\nNot a plan"] {
        let h = home()?;
        let l = TcpListener::bind("127.0.0.1:0")?;
        let mut route = metered(&l)?;
        route["api"] = json!("responses");
        let d = live::boot(h.path(), json!([route]))?;
        let mut c = d.client()?;
        let (id, _) = configure(&mut c, &[route])?;
        raise_ceiling(&mut c)?;
        set_mode(&mut c, &id, SessionPermissionMode::WorkspaceAuto, true)?;
        let turn = issue(&d, &l, &id, &[PLAN, extra], false)?;
        let s = c.load(&id)?;
        assert_eq!(s.proposed_plans.len(), 1);
        assert_eq!(s.proposed_plans[0].title, "Review");
        let events = receipts(&s, &turn);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].status, ToolExecutionStatus::Committed);
        assert_eq!(events[1].status, ToolExecutionStatus::Failed);
        assert_eq!(events[1].affected_target.as_deref(), Some(extra));
        assert!(events[1].payload.is_none());
        assert!(needs(&mut c)?.is_empty());
        assert_charged(&mut c)?;
        d.stop()?;
    }
    Ok(())
}

#[test]
fn reused_grant_closes_only_its_turns_plan_and_never_claims_another_success() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let mut route = live::direct(&l)?;
    route["api"] = json!("responses");
    let d = live::boot(h.path(), json!([route]))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &[route])?;
    let seed = issue(&d, &l, &id, &[PLAN], false)?;
    let grant = ticket(&mut c, &seed, PLAN)?;
    settle(&mut c, &grant, ApprovedSession)?;
    let earlier = issue(&d, &l, &id, &[OTHER], true)?;
    let keep = ticket(&mut c, &earlier, OTHER)?;
    assert_eq!(plans(&mut c, &id)?, 1);
    let turn = issue(&d, &l, &id, &[OTHER, PLAN, PLAN, OTHER], true)?;
    let s = c.load(&id)?;
    assert!(s.summary.has_needs_you);
    assert_eq!(needs(&mut c)?, std::slice::from_ref(&keep));
    assert_eq!(s.proposed_plans.len(), 2);
    assert!(s.proposed_plans.iter().all(|p| p.title == "Review"));
    let events = receipts(&s, &turn);
    assert_eq!(events.len(), 5);
    assert_eq!(
        events
            .iter()
            .filter(|r| r.status == ToolExecutionStatus::Committed)
            .count(),
        1
    );
    assert!(events.iter().any(|r| r.call_id == "option-1"
        && r.status == ToolExecutionStatus::Committed
        && matches!(
            r.payload,
            Some(ToolReceiptPayload::Approval {
                resolution: Some(ApprovedSession),
                ..
            })
        )));
    for call in ["option-0", "option-2", "option-3"] {
        assert!(
            events
                .iter()
                .any(|r| r.call_id == call && r.status == ToolExecutionStatus::Failed)
        );
    }
    settle(&mut c, &keep, ApprovedOnce)?;
    assert_eq!(plans(&mut c, &id)?, 3);
    assert!(needs(&mut c)?.is_empty());
    d.stop()
}
