use super::*;
use ToolApprovalResolution::*;
use p2_b::{attest, digest};

const PLAN: &str = "Review\nCheck formatting";
fn configure(c: &mut Peer, list: &[Value]) -> Test<(SessionId, BotId)> {
    live::configure(c, list)?;
    let chain = c.chains()?.remove(0);
    let A::BotSaved { bot } = c.cmd(C::UpsertBot {
        bot_id: None,
        display_name: "Worker".into(),
        color_token: "accent".into(),
        soul_markdown: "Review changes".into(),
        fallback_chain_id: chain.chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: None,
        capability_overrides: None,
        look_around: Some(LookAroundConfig {
            enabled: true,
            max_suggestions_per_run: 2,
            ..Default::default()
        }),
    })?
    else {
        return Err("bot".into());
    };
    let id = c.create(SessionTarget::DirectBot {
        bot_id: bot.bot_id.clone(),
    })?;
    Ok((id, bot.bot_id))
}

fn propose(
    d: &Daemon,
    l: &TcpListener,
    id: &SessionId,
    target: &str,
) -> Test<Option<NeedsYouEntry>> {
    submit_proposal(d, l, id, target, true)
}

fn submit_proposal(
    d: &Daemon,
    l: &TcpListener,
    id: &SessionId,
    target: &str,
    allowed: bool,
) -> Test<Option<NeedsYouEntry>> {
    let mut c = d.client()?;
    let mut stream = d.client()?;
    stream.sub("tool", timeline(id), None)?;
    let turn = c.chat(id, "request approval")?.remove(0);
    let (mut io, body) = live::accept_body(l)?;
    assert!(body.contains("request_approval"));
    live::headers(&mut io)?;
    let operation = if target == "current_bot" {
        "run_look_around"
    } else {
        "propose_plan"
    };
    let args = json!({"operation":operation,"target":target});
    live::delta(
        &mut io,
        json!({"tool_calls":[{"index":0,"id":"request","type":"function","function":{"name":"request_approval","arguments":args.to_string()}}]}),
    )?;
    finish_tools(&mut io)?;
    let mut published = None;
    for seq in 1..=100 {
        let StreamPayload::SessionDelta { delta } = stream.event("tool", seq)? else {
            return Err("topic".into());
        };
        match delta {
            StreamDeltaEvent::ToolEvent {
                turn_id, receipt, ..
            } if turn_id == turn => {
                // Automatic policy decisions must not claim a one-off human approval.
                assert!(!matches!(
                    &receipt.payload,
                    Some(ToolReceiptPayload::Approval {
                        resolution: Some(ApprovedOnce),
                        ..
                    })
                ));
                if let Some(ToolReceiptPayload::Approval {
                    approval_id,
                    resolution: None,
                    ..
                }) = receipt.payload
                {
                    published = Some(approval_id);
                }
            }
            StreamDeltaEvent::TurnFailed { turn_id, .. } if turn_id == turn => {
                assert!(!allowed, "valid tool-only completion was rejected");
                assert!(published.is_none());
                assert!(needs(&mut c)?.is_empty());
                return Ok(None);
            }
            StreamDeltaEvent::TurnCompleted {
                turn_id,
                committed_seq,
                output_tokens,
                live_tok_per_sec,
                ..
            } if turn_id == turn => {
                assert!(allowed);
                assert_eq!(output_tokens, SafeU64::ZERO);
                assert!(live_tok_per_sec.is_finite());
                let snapshot = c.load(id)?;
                assert!(!snapshot.summary.is_running);
                let cards: Vec<_> = snapshot.entries.iter().filter(|e| matches!(
                    &e.kind, TimelineEntryKind::AssistantMessage { turn_id, .. } if *turn_id == turn
                )).collect();
                assert_eq!(cards.len(), 1);
                assert_eq!(cards[0].seq, committed_seq);
                assert!(
                    matches!(&cards[0].kind, TimelineEntryKind::AssistantMessage {
                    tool_receipts, .. } if tool_receipts.len() == 1)
                );
                let entry = needs(&mut c)?.into_iter().find(|e| {
                    matches!(
                    &e.detail,NeedsYouDetail::ToolApproval {turn_id:Some(t),..} if t==&turn)
                });
                let pending = entry.as_ref().and_then(|e| {
                    if let NeedsYouDetail::ToolApproval { approval_id, .. } = &e.detail {
                        Some(approval_id.clone())
                    } else {
                        None
                    }
                });
                assert_eq!(published, pending);
                return Ok(entry);
            }
            _ => {}
        }
    }
    Err("no terminal".into())
}

fn decision(c: &mut Peer, e: &NeedsYouEntry, resolution: ToolApprovalResolution) -> Test<C> {
    let NeedsYouDetail::ToolApproval {
        approval_id,
        session_id,
        ..
    } = &e.detail
    else {
        return Err("approval".into());
    };
    let kind = "ResolveToolApproval";
    let signed = resolution == ApprovedSession
        || (resolution == ApprovedOnce && e.requires_host_approval_receipt);
    let grant = signed
        .then(|| {
            attest(
                c,
                kind,
                approval_id.as_str(),
                e.rev.get().to_string(),
                digest(e)?,
                digest(&(
                    kind,
                    session_id,
                    approval_id,
                    resolution,
                    Option::<String>::None,
                ))?,
            )
        })
        .transpose()?;
    Ok(C::ResolveToolApproval {
        session_id: session_id.clone(),
        approval_id: approval_id.clone(),
        resolution,
        note: None,
        host_approval_receipt_id: grant,
    })
}
fn settle(c: &mut Peer, e: &NeedsYouEntry, resolution: ToolApprovalResolution) -> Test {
    let cmd = decision(c, e, resolution)?;
    c.cmd(cmd)?;
    Ok(())
}
fn plans(c: &mut Peer, id: &SessionId) -> Test<usize> {
    let plans = c.load(id)?.proposed_plans;
    assert!(
        plans
            .iter()
            .all(|p| p.status == ProposedPlanStatus::Pending)
    );
    Ok(plans.len())
}

#[test]
fn permission_requires_exact_single_use_host_decision() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let (id, _) = configure(&mut c, &list)?;
    let entry = propose(&d, &l, &id, PLAN)?.ok_or("pending approval")?;
    assert_eq!(plans(&mut c, &id)?, 0);
    assert!(
        c.call(C::ResolveNeedsYou {
            item_id: entry.item_id.clone(),
            decision: NeedsYouDecision::Approve,
            note: None,
            host_approval_receipt_id: None
        })?
        .is_err()
    );
    let cmd = decision(&mut c, &entry, ApprovedSession)?;
    let mut unsigned = cmd.clone();
    if let C::ResolveToolApproval {
        host_approval_receipt_id,
        ..
    } = &mut unsigned
    {
        *host_approval_receipt_id = None;
    }
    assert!(c.call(unsigned)?.is_err());
    let mut race = [d.client()?, d.client()?];
    for peer in &mut race {
        peer.send(&ClientFrame::Command {
            request_id: uuid::Uuid::now_v7().to_string().into(),
            command: cmd.clone(),
        })?;
    }
    let mut approved = 0;
    let mut conflicts = 0;
    for peer in &mut race {
        match peer.read::<ServerFrame>()? {
            ServerFrame::CommandAck {
                result: A::ToolApprovalResolved { .. },
                ..
            } => approved += 1,
            ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict => conflicts += 1,
            _ => return Err("unexpected concurrent settlement".into()),
        }
    }
    assert_eq!((approved, conflicts), (1, 1));
    assert_eq!(c.call(cmd)?, Err(ErrorCode::Conflict));
    assert_eq!(plans(&mut c, &id)?, 1);
    assert!(propose(&d, &l, &id, PLAN)?.is_none());
    assert_eq!(plans(&mut c, &id)?, 2);
    let changed = propose(&d, &l, &id, "Other\nStep")?.ok_or("changed args")?;
    settle(&mut c, &changed, Rejected)?;
    assert_eq!(plans(&mut c, &id)?, 2);
    let other = propose(&d, &l, &id, "Other\nStep")?.ok_or("pending")?;
    settle(&mut c, &other, ApprovedOnce)?;
    assert_eq!(plans(&mut c, &id)?, 3);
    let stale = propose(&d, &l, &id, "Other\nStep")?.ok_or("one-shot")?;
    let stale = decision(&mut c, &stale, ApprovedOnce)?;
    d.stop()?;
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    assert!(needs(&mut c)?.is_empty());
    assert_eq!(c.call(stale)?, Err(ErrorCode::Conflict));
    assert_eq!(plans(&mut c, &id)?, 3);
    assert!(propose(&d, &l, &id, PLAN)?.is_some());
    d.stop()
}

fn set_mode(c: &mut Peer, id: &SessionId, mode: SessionPermissionMode, sign: bool) -> Test {
    let s = c.load(id)?.summary;
    let kind = "SetSessionPermissionMode";
    let grant = sign
        .then(|| {
            attest(
                c,
                kind,
                id.as_str(),
                s.updated_at_ms.get().to_string(),
                digest(&(id, &s.target, &s.workspace, s.permission_mode))?,
                digest(&(kind, id, mode))?,
            )
        })
        .transpose()?;
    c.cmd(C::SetSessionPermissionMode {
        session_id: id.clone(),
        mode,
        host_approval_receipt_id: grant,
    })?;
    Ok(())
}
fn raise_ceiling(c: &mut Peer) -> Test {
    let R::AppSettings { settings } = c.query(Q::GetAppSettings)? else {
        return Err("settings".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(AutonomyTier::L3),
        ..Default::default()
    };
    let resource = digest(&settings)?;
    let kind = "UpdateAppSettings";
    let ticket = attest(
        c,
        kind,
        "global_app_settings",
        resource.to_hex(),
        resource,
        digest(&(kind, &patch))?,
    )?;
    c.cmd(C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: Some(ticket),
    })?;
    Ok(())
}
#[test]
fn four_modes_obey_the_global_ceiling_and_dispatch_only_reviewable_actions() -> Test {
    use SessionPermissionMode::*;
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let (id, bot) = configure(&mut c, &list)?;
    set_mode(&mut c, &id, ReadOnlyPlan, false)?;
    assert!(submit_proposal(&d, &l, &id, PLAN, false)?.is_none());
    assert_eq!(plans(&mut c, &id)?, 0);
    set_mode(&mut c, &id, ControlledApproval, false)?;
    let e = propose(&d, &l, &id, PLAN)?.ok_or("proposal")?;
    settle(&mut c, &e, Rejected)?;
    set_mode(&mut c, &id, WorkspaceAuto, true)?;
    let limited = propose(&d, &l, &id, PLAN)?.ok_or("global L1")?;
    settle(&mut c, &limited, Rejected)?;
    assert_eq!(plans(&mut c, &id)?, 0);
    raise_ceiling(&mut c)?;
    assert!(propose(&d, &l, &id, PLAN)?.is_none());
    assert_eq!(plans(&mut c, &id)?, 1);
    let patrol = propose(&d, &l, &id, "current_bot")?.ok_or("patrol approval")?;
    assert!(patrol.requires_host_approval_receipt);
    let mut cmd = decision(&mut c, &patrol, ApprovedOnce)?;
    if let C::ResolveToolApproval {
        host_approval_receipt_id,
        ..
    } = &mut cmd
    {
        *host_approval_receipt_id = None;
    }
    assert!(c.call(cmd)?.is_err());
    settle(&mut c, &patrol, Rejected)?;
    let last = |c: &mut Peer| -> Test<Option<SafeU64>> {
        Ok(c.bots()?
            .into_iter()
            .find(|b| b.bot_id == bot)
            .ok_or("bot")?
            .look_around
            .last_run_at_ms)
    };
    assert!(last(&mut c)?.is_none());
    set_mode(&mut c, &id, FullAutonomy, true)?;
    assert!(propose(&d, &l, &id, "current_bot")?.is_none());
    assert!(last(&mut c)?.is_some());
    d.stop()
}
#[test]
fn workspace_and_downgrade_revoke_pending_and_reusable_decisions() -> Test {
    use SessionPermissionMode::*;
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let (id, bot_id) = configure(&mut c, &list)?;
    let e = propose(&d, &l, &id, PLAN)?.ok_or("initial")?;
    settle(&mut c, &e, ApprovedSession)?;
    let other = c.create(SessionTarget::DirectBot { bot_id })?;
    assert!(propose(&d, &l, &other, PLAN)?.is_some());
    assert_eq!(plans(&mut c, &other)?, 0);
    let workspace = c.bind(&project(&h)?)?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    let e = propose(&d, &l, &id, PLAN)?.ok_or("new scope")?;
    settle(&mut c, &e, ApprovedSession)?;
    let old = propose(&d, &l, &id, "Review\nDifferent")?.ok_or("pending")?;
    let stale = decision(&mut c, &old, ApprovedOnce)?;
    set_mode(&mut c, &id, ReadOnlyPlan, false)?;
    assert_eq!(c.call(stale)?, Err(ErrorCode::Conflict));
    set_mode(&mut c, &id, ControlledApproval, false)?;
    assert!(propose(&d, &l, &id, PLAN)?.is_some());
    assert_eq!(plans(&mut c, &id)?, 1);
    d.stop()
}

#[test]
fn host_approved_patrol_runs_once_and_rejects_stale_bot_config() -> Test {
    let h = home()?;
    let l = TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&l)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let (id, bot_id) = configure(&mut c, &list)?;
    let config = |c: &mut Peer| -> Test<LookAroundConfig> {
        Ok(c.bots()?
            .into_iter()
            .find(|b| b.bot_id == bot_id)
            .ok_or("bot")?
            .look_around)
    };
    let entry = propose(&d, &l, &id, "current_bot")?.ok_or("patrol")?;
    assert!(entry.requires_host_approval_receipt);
    let cmd = decision(&mut c, &entry, ApprovedOnce)?;
    assert_eq!(config(&mut c)?.last_run_at_ms, None);
    c.cmd(cmd.clone())?;
    let last = config(&mut c)?.last_run_at_ms.ok_or("not executed")?;
    assert_eq!(c.call(cmd)?, Err(ErrorCode::Conflict));
    let next = propose(&d, &l, &id, "current_bot")?.ok_or("must request again")?;
    let stale = decision(&mut c, &next, ApprovedOnce)?;
    let mut changed = config(&mut c)?;
    changed.enabled = false;
    c.cmd(C::UpdateLookAroundConfig {
        bot_id: bot_id.clone(),
        config: changed,
    })?;
    assert_eq!(c.call(stale)?, Err(ErrorCode::Conflict));
    assert!(!needs(&mut c)?.iter().any(|e| e.item_id == next.item_id));
    assert_eq!(config(&mut c)?.last_run_at_ms, Some(last));
    d.stop()
}

#[path = "completion.rs"]
mod completion;
use completion::finish_tools;
