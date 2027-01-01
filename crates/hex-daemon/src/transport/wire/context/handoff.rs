//! Atomically seal the parent, seed each recipient's private prompt and retain the exact ack.
use super::*;
use hex_core as core;

pub(super) fn create(
    db: &Connection,
    command: CommandId,
    id: SessionId,
    hint: Option<String>,
) -> Result<A> {
    let key = parse::<core::UuidV7>(command.as_str())?.to_string();
    let digest = hex_core::sha256(json(&(&id, &hint))?.as_bytes()).to_hex();
    if let Some((prior, body)) = db
        .query_row(
            "SELECT digest,response FROM session_handoffs WHERE command=?",
            [&key],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    {
        require(prior == digest)?;
        return decode(body);
    }
    let hint = compact::focus(hint.as_deref())?;
    let mut parent = w3_work::idle(db, &id)?;
    let pending_edit: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM w3_edits WHERE session=? AND state IN ('reserved','reverting'))",
        [id.as_str()],
        |r| r.get(0),
    )?;
    require(!parent.has_needs_you && !pending_edit)?;
    let mut child = sessions::create(
        db,
        parent.target.clone(),
        parent.workspace.clone(),
        Some(parent.title.clone()),
    )?;
    child.parent_session_id = Some(id.clone());
    if parent.permission_mode == SessionPermissionMode::ReadOnlyPlan {
        child.permission_mode = SessionPermissionMode::ReadOnlyPlan;
    }
    let mut capsule = None;
    let recipients = members(db, &parent)?;
    let floor = safe(db.query_row(
        "SELECT coalesce(max(seq),0) FROM wire_timeline WHERE session=?
         AND json_extract(body,'$.kind.kind')='workspace_changed'",
        [id.as_str()],
        |r| r.get::<_, i64>(0),
    )? as u64)?;
    for bot in &recipients {
        let b = Bot::get(db, bot)?;
        let Some((source, d)) = source(db, &parent, &b, &recipients, floor, hint)? else {
            continue;
        };
        if d.goal.is_empty() && d.outcome.is_empty() {
            continue;
        }
        let target = selected(db, &child, &b)?;
        let projected = project(db, &parent, &b, source, target, &d, hint)?;
        compact::save(db, &child, bot, 0, &d)?;
        capsule.get_or_insert(projected);
    }
    let capsule = capsule.ok_or(Error::Invalid)?;
    turns::clear_permissions(db, Some(&id))?;
    parent.archived = true;
    parent.updated_at_ms = now()?;
    parent.save(db)?;
    child.save(db)?;
    let ack = A::SessionHandedOff {
        summary: child,
        capsule: Box::new(capsule),
    };
    let response = json(&ack)?;
    valid(response.len() < MAX_FRAME - 1024)?;
    db.execute(
        "INSERT INTO session_handoffs VALUES(?,?,?,?)",
        params![key, id.as_str(), digest, response],
    )?;
    w3_bots::seal_questions(db, &id)?;
    Ok(ack)
}

struct Source {
    turn_id: TurnId,
    attempt_epoch: SafeU64,
    backend_id: BackendId,
    model_id: String,
    tool_receipts: Vec<ToolReceiptSummary>,
}

// A card can precede a cancellation or settle after a later reply. Only the
// terminal event establishes completion order, including turns without a bubble.
fn source(
    db: &Connection,
    parent: &SessionSummary,
    bot: &Bot,
    members: &[BotId],
    floor: SafeU64,
    hint: Option<&str>,
) -> Result<Option<(Source, compact::Digest)>> {
    let topic = json(&StreamTopic::SessionTimeline {
        session_id: parent.session_id.clone(),
    })?;
    let mut q = db.prepare(
        "SELECT body FROM wire_log WHERE topic=? AND json_extract(body,'$.delta.kind')='turn_completed'
         AND json_extract(body,'$.delta.bot_id')=? ORDER BY seq DESC",
    )?;
    let mut answers = None;
    for row in q.query_map(params![topic, bot.bot_id.as_str()], |r| r.get(0))? {
        let StreamPayload::SessionDelta {
            delta:
                StreamDeltaEvent::TurnCompleted {
                    session_id,
                    bot_id,
                    turn_id,
                    attempt_epoch,
                    committed_seq,
                    output_tokens,
                    ..
                },
        } = decode(row?)?
        else {
            return Err(Error::Invalid);
        };
        require(
            session_id == parent.session_id
                && bot_id == bot.bot_id
                && committed_seq <= parent.last_seq,
        )?;
        if committed_seq <= floor {
            break;
        }
        let digest = || compact::digest(db, parent, &bot_id, members, committed_seq, hint);
        let entry: TimelineEntry = decode(db.query_row(
            "SELECT body FROM wire_timeline WHERE session=? AND seq=?",
            params![session_id.as_str(), committed_seq.get() as i64],
            |r| r.get(0),
        )?)?;
        require(entry.session_id == session_id && entry.seq == committed_seq)?;
        if let TimelineEntryKind::AssistantMessage {
            turn_id: owner,
            bot_id: sender,
            attempt_epoch: epoch,
            backend_id,
            model_id,
            tool_receipts,
            ..
        } = entry.kind
            && owner == turn_id
        {
            require(sender == bot_id && epoch == attempt_epoch)?;
            let mut source = Source {
                turn_id,
                attempt_epoch,
                backend_id,
                model_id,
                tool_receipts,
            };
            let mut d = digest()?;
            if committed_seq < parent.last_seq {
                source.include_decisions(db, parent, &bot_id, committed_seq, &mut d, hint)?;
            }
            return Ok(Some((source, d)));
        }
        if output_tokens != SafeU64::ZERO {
            continue;
        }
        if answers.is_none() {
            answers = Some(w3_bots::answered_questions(db, &session_id, bot)?);
        }
        let Some(selected) = answers.as_ref().and_then(|a| a.get(&turn_id)) else {
            continue;
        };
        let Some(goal) = question_goal(db, parent, &bot_id, committed_seq)? else {
            continue;
        };
        let source = question_source(db, parent, &bot_id, turn_id, attempt_epoch)?;
        let mut d = digest()?;
        d.goal = format!("{}\n{}", compact::extract(&goal, hint), selected.join("\n"));
        return Ok(Some((source, d)));
    }
    Ok(None)
}

impl Source {
    // A late decision belongs to the original attempt. Do not extend the
    // transcript watermark across unrelated (possibly cancelled) user turns.
    fn include_decisions(
        &mut self,
        db: &Connection,
        parent: &SessionSummary,
        bot: &BotId,
        through: SafeU64,
        digest: &mut compact::Digest,
        hint: Option<&str>,
    ) -> Result<()> {
        let mut q = db.prepare(
            "SELECT body FROM wire_timeline WHERE session=? AND seq>?
             AND json_extract(body,'$.kind.turn_id')=? ORDER BY seq",
        )?;
        let rows = q.query_map(
            params![
                parent.session_id.as_str(),
                through.get() as i64,
                self.turn_id.as_str()
            ],
            |r| r.get(0),
        )?;
        for row in rows {
            let entry = sessions::history_entry(db, &parent.session_id, row?)?;
            let TimelineEntryKind::AssistantMessage {
                bot_id,
                turn_id,
                attempt_epoch,
                backend_id,
                model_id,
                text,
                tool_receipts,
                ..
            } = entry.kind
            else {
                return Err(Error::Invalid);
            };
            require(
                entry.session_id == parent.session_id
                    && bot_id == *bot
                    && turn_id == self.turn_id
                    && attempt_epoch == self.attempt_epoch
                    && backend_id == self.backend_id
                    && model_id == self.model_id,
            )?;
            for receipt in tool_receipts {
                if receipt.status == ToolExecutionStatus::Committed
                    && matches!(
                        &receipt.payload,
                        Some(ToolReceiptPayload::Approval {
                            resolution: Some(_),
                            ..
                        })
                    )
                {
                    if let Some(plan) = w3_work::plan_body(&text) {
                        digest.outcome = compact::extract(plan, hint);
                    }
                    self.tool_receipts.push(receipt);
                }
            }
        }
        Ok(())
    }
}

fn question_source(
    db: &Connection,
    parent: &SessionSummary,
    bot: &BotId,
    turn_id: TurnId,
    attempt_epoch: SafeU64,
) -> Result<Source> {
    let (raw, attempt): (String, String) = db
        .query_row(
            "SELECT origin,attempt FROM live_grants WHERE turn=? AND draft=0 AND phase='completed'",
            [turn_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::Stale)?;
    let origin: usage::Sample = decode(raw)?;
    let group = match &parent.target {
        SessionTarget::GroupChat { group_id } => Some(group_id),
        SessionTarget::DirectBot { .. } => None,
    };
    require(
        origin.session == parent.session_id
            && origin.bot == *bot
            && origin.group.as_ref() == group
            && origin.workspace.as_ref() == parent.workspace.scope_id(),
    )?;
    require(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM attempts WHERE id=? AND turn_id=? AND attempt_epoch=? AND backend_id=?)",
        params![parse::<uuid::Uuid>(&attempt)?, parse::<uuid::Uuid>(turn_id.as_str())?,
            attempt_epoch.get() as i64, parse::<uuid::Uuid>(origin.backend.as_str())?],
        |r| r.get(0),
    )?)?;
    Ok(Source {
        turn_id,
        attempt_epoch,
        backend_id: origin.backend,
        model_id: origin.model,
        tool_receipts: vec![],
    })
}

// Siblings may finish while the question is open. Trace the goal back only
// through this recipient's recorded deliveries, never a sibling's reply.
fn question_goal(
    db: &Connection,
    s: &SessionSummary,
    bot: &BotId,
    through: SafeU64,
) -> Result<Option<String>> {
    let mut q =
        db.prepare("SELECT body FROM wire_timeline WHERE session=? AND seq<=? ORDER BY seq DESC")?;
    for row in q.query_map(params![s.session_id.as_str(), through.get() as i64], |r| {
        r.get(0)
    })? {
        let entry = sessions::history_entry(db, &s.session_id, row?)?;
        let delivered = || -> Result<bool> {
            let key = format!("{}/{}", s.session_id, entry.seq.get());
            Ok(routing::GroupDelivery::find(db, &key)?.is_some_and(|d| d.bots.contains(bot)))
        };
        match entry.kind {
            TimelineEntryKind::WorkspaceChanged { .. } => break,
            TimelineEntryKind::UserMessage {
                text,
                steered_turn_id: None,
                ..
            } => {
                let direct =
                    matches!(&s.target, SessionTarget::DirectBot { bot_id } if bot_id == bot);
                return Ok((direct || delivered()?).then_some(text));
            }
            TimelineEntryKind::AssistantMessage { text, .. } if delivered()? => {
                return Ok(Some(
                    compact::relay_text(&text, std::slice::from_ref(bot)).into_owned(),
                ));
            }
            _ => {}
        }
    }
    Ok(None)
}

fn project(
    db: &Connection,
    parent: &SessionSummary,
    b: &Bot,
    source: Source,
    target: FallbackSlot,
    d: &compact::Digest,
    hint: Option<&str>,
) -> Result<HandoffCapsule> {
    let Source {
        turn_id,
        attempt_epoch,
        backend_id,
        model_id,
        tool_receipts,
    } = source;
    let identity_header = turns::handoff::context(db, parent, b)?;
    let mut paths = db.prepare(
        "SELECT path FROM w3_edits WHERE session=? AND turn=? AND state='applied' ORDER BY path",
    )?;
    let dirty_files = paths
        .query_map(params![parent.session_id.as_str(), turn_id.as_str()], |r| {
            r.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let sealed = seal(core::StructuredHandoffRequest {
        capsule_id: parse(&fresh())?,
        session_id: parse(parent.session_id.as_str())?,
        group_id: match &parent.target {
            SessionTarget::GroupChat { group_id } => Some(parse(group_id.as_str())?),
            SessionTarget::DirectBot { .. } => None,
        },
        bot_id: identity_header.bot_id,
        turn_id: parse(turn_id.as_str())?,
        source_epoch: core::ExecutionEpoch::new(attempt_epoch.get()),
        high_watermark: core::Seq::new(parent.last_seq.get()),
        policy_revision: core::Revision::initial(),
        reply_slot: "assistant".into(),
        workspace_snapshot: core::WorkspaceSnapshot {
            scope: turns::handoff::workspace(&parent.workspace)?,
            git_branch: None,
            git_head: None,
            dirty_files,
        },
        summary: core::StructuredHandoffSummary {
            goal: d.goal.clone(),
            change_summary: vec![],
            open_questions: vec![],
            constraints: hint.into_iter().map(str::to_owned).collect(),
        },
        completed_tool_receipts: tool_receipts
            .into_iter()
            .filter(|r| r.status == ToolExecutionStatus::Committed)
            .map(|r| core::CapsuleToolReceipt {
                action_slot: r.call_id,
                tool_name: r.tool_name,
                result_digest: core::sha256(r.summary.as_bytes()),
                summary: r.summary,
            })
            .collect(),
        pending_effects: vec![],
        timeline_digest: json(d)?,
        identity_header,
        payload_bytes: vec![],
        contains_unverified_reasoning: false,
        max_budget_tokens: Some(input_budget(db, &target.backend_id, &target.model_id)?),
    })?;
    Ok(HandoffCapsule {
        from_backend_id: backend_id,
        from_model_id: model_id,
        to_backend_id: target.backend_id,
        to_model_id: target.model_id,
        to_effort: target.effort,
        goal_summary: sealed.goal,
        modified_files: sealed.workspace_snapshot.dirty_files,
        verified_checks: sealed
            .completed_tool_receipts
            .into_iter()
            .map(|r| r.summary)
            .collect(),
        open_constraints: sealed.constraints,
        synced_through_seq: parent.last_seq,
        created_at_ms: now()?,
    })
}

pub(in crate::transport::wire) fn seal(
    request: core::StructuredHandoffRequest,
) -> Result<core::HandoffCapsule> {
    let guard = core::SecretRedactor::new();
    let capsule =
        core::HandoffCapsule::build_sanitized_cross_engine(request, &guard).map_err(|error| {
            Error::Rpc(match error {
                core::HandoffSanitizeError::BudgetExceeded { .. } => ErrorCode::ContextOverflow,
                core::HandoffSanitizeError::EmptyGoal => ErrorCode::ValidationFailed,
                _ => ErrorCode::SecretRedactionBlocked,
            })
        })?;
    core::verify_capsule(Some(&capsule), &guard)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    Ok(capsule)
}

#[test]
fn inv_v414_sec6_steer_preserves_goal_in_history() -> Result<()> {
    let home = tempfile::tempdir()?;
    let store = Store::open(home.path())?;
    store.db.write(|db| {
        let bot = Bot::all(db)?
            .into_iter()
            .next()
            .ok_or(Error::Invalid)?
            .bot_id;
        let mut s = sessions::create(
            db,
            SessionTarget::DirectBot {
                bot_id: bot.clone(),
            },
            WorkspaceScope::Unbound,
            None,
        )?;
        let turn = TurnId::new(fresh());
        for (text, steered_turn_id) in [
            ("root goal", None),
            ("steered instruction", Some(turn.clone())),
        ] {
            sessions::append(
                db,
                &mut s,
                TimelineEntryKind::UserMessage {
                    text: text.into(),
                    steered_turn_id,
                    attachments: vec![],
                    mentions: vec![],
                    reply_to: None,
                },
            )?;
        }
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::AssistantMessage {
                bot_id: bot.clone(),
                turn_id: turn,
                attempt_epoch: SafeU64::ZERO,
                backend_id: BackendId::new(fresh()),
                model_id: "fixture".into(),
                text: "visible reply".into(),
                interrupted: true,
                reasoning_summary: None,
                full_text_bytes: None,
                full_text_sha256: None,
                tool_receipts: vec![],
                routing_rationale: None,
            },
        )?;
        assert_eq!(
            question_goal(db, &s, &bot, s.last_seq)?.as_deref(),
            Some("root goal")
        );
        let rows = cache::read_visible_l2(db, &s, &bot, 0, s.last_seq.get())?;
        assert_eq!(rows.len(), 3);
        let l2 = rows
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        for history in [l2, compact::history(db, &s, &bot)?] {
            for expected in [
                "root goal",
                "steered instruction",
                "visible reply",
                "[Response stopped by user before completion]",
            ] {
                assert!(history.contains(expected), "{history}");
            }
        }
        Ok(())
    })
}
