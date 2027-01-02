//! Idempotent `RetryLastTurn` planning and precision multi-bot wave reconciliation.
use super::*;
use hex_core as core;
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;

pub(in crate::transport::wire) struct RetryPlan {
    pub session: SessionSummary,
    pub user_entry_seq: SafeU64,
    pub text: String,
    pub attachments: Vec<MessageAttachment>,
    pub retry_bots: Vec<BotId>,
}

fn validate_command_id(command_id: &CommandId) -> Result<String> {
    Ok(turns::parse::<core::UuidV7>(command_id.as_str())?.to_string())
}

pub(in crate::transport::wire) fn lookup_retry_idempotency(
    db: &Connection,
    command_id: &CommandId,
    digest: &str,
) -> Result<Option<A>> {
    let key = validate_command_id(command_id)?;
    let existing: Option<(String, String)> = db
        .query_row(
            "SELECT digest, response_json FROM session_turn_retries WHERE command_id=?",
            [&key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((prior_digest, body)) = existing {
        require(prior_digest == digest)?;
        return Ok(Some(decode(body)?));
    }
    Ok(None)
}

pub(in crate::transport::wire) fn save_retry_idempotency(
    db: &Connection,
    command_id: &CommandId,
    session_id: &SessionId,
    digest: &str,
    ack: &A,
) -> Result<()> {
    let key = validate_command_id(command_id)?;
    let body = json(ack)?;
    valid(body.len() < MAX_FRAME - 1024)?;
    db.execute(
        "INSERT INTO session_turn_retries(command_id, session_id, digest, response_json)
         VALUES(?,?,?,?)",
        params![key, session_id.as_str(), digest, body],
    )?;
    Ok(())
}

/// Evaluates fail-closed preconditions and returns only the assigned bots that did NOT
/// succeed for the latest user wave.
pub(in crate::transport::wire) fn plan_retry(
    db: &Connection,
    session_id: &SessionId,
) -> Result<RetryPlan> {
    let session = SessionSummary::get(db, session_id)?;
    let active = turns::active(db, session_id)?;
    if active
        .iter()
        .any(|t| t.state == TurnState::PausedUnknownSideEffect)
    {
        return Err(Error::OutcomeUnknown);
    }
    require(!session.is_running && active.is_empty() && !session.archived)?;
    context::writable(db, session_id)?;
    workspace::check(db, &session)?;
    if let Some(scope) = session.workspace.scope_id() {
        turns::admission::check_bind(db, scope)?;
    }

    struct LatestUser {
        seq: SafeU64,
        ts: SafeU64,
        text: String,
        attachments: Vec<MessageAttachment>,
        mentions: Vec<BotId>,
    }

    let mut stmt =
        db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq DESC")?;
    let mut rows = stmt.query([session_id.as_str()])?;
    let mut latest_user: Option<LatestUser> = None;
    let mut committed_bots = HashSet::new();
    let mut resumed = None;
    while let Some(row) = rows.next()? {
        let entry: TimelineEntry = decode(row.get::<_, String>(0)?)?;
        require(entry.session_id == *session_id)?;
        match entry.kind {
            TimelineEntryKind::SystemNotice {
                code: None,
                severity: NoticeSeverity::Info,
                message,
            } if context::speculative::wizard_notice_id(&message).is_some() => {
                let id = context::speculative::wizard_notice_id(&message).ok_or(Error::Stale)?;
                let wizard = ask_wizard::Wizard::get(db, &UuidV7::new(id))?.ok_or(Error::Stale)?;
                require(
                    wizard.session_id == *session_id
                        && wizard.state == AskWizardState::Submitted
                        && wizard
                            .needs_you_item_id
                            .as_ref()
                            .is_some_and(|i| i.as_str() == id)
                        && wizard.updated_at_ms <= entry.timestamp_ms,
                )?;
                let reply = ask_wizard::Wizard::reply(db, &wizard)?.ok_or(Error::Stale)?;
                let owner = wizard.bot_id.ok_or(Error::Stale)?;
                resumed = Some(owner.clone());
                latest_user = Some(LatestUser {
                    seq: entry.seq,
                    ts: entry.timestamp_ms,
                    text: format!("{}\n{reply}", context::speculative::WIZARD_HEADER),
                    attachments: vec![],
                    mentions: vec![owner],
                });
                break;
            }
            TimelineEntryKind::WorkspaceChanged { .. } => {
                // Workspace changed after the last user prompt: fail closed.
                return Err(Error::Stale);
            }
            TimelineEntryKind::UserMessage {
                steered_turn_id: None,
                text,
                attachments,
                mentions,
                ..
            } => {
                require(!context::speculative::is_synthetic_wizard_continuation(
                    &text,
                    !attachments.is_empty(),
                ))?;
                latest_user = Some(LatestUser {
                    seq: entry.seq,
                    ts: entry.timestamp_ms,
                    text,
                    attachments,
                    mentions,
                });
                break;
            }
            TimelineEntryKind::AssistantMessage {
                interrupted,
                bot_id,
                text,
                tool_receipts,
                ..
            } => {
                let has_committed = (!interrupted && !text.trim().is_empty())
                    || tool_receipts.iter().any(|r| {
                        let safe_read = interrupted
                            && r.tier == ToolExecutionTier::ReadChip
                            && matches!(
                                r.tool_name.as_str(),
                                "read_file" | "list_dir" | "search" | "find_files" | "grep_files"
                            )
                            && matches!(r.payload, None | Some(ToolReceiptPayload::Explore { .. }));
                        r.status == ToolExecutionStatus::OutcomeUnknown
                            || r.status == ToolExecutionStatus::Committed && !safe_read
                    });
                if has_committed {
                    committed_bots.insert(bot_id);
                }
            }
            _ => {}
        }
    }
    let LatestUser {
        seq: user_entry_seq,
        ts: user_ts,
        text,
        attachments,
        mentions,
    } = latest_user.ok_or(Error::Stale)?;

    // Effects survive a cancellation even when the turn has no assistant text.
    let mut effects = db.prepare(
        "SELECT DISTINCT json_extract(body,'$.bot_id') FROM wire_records
         WHERE kind='ToolReceipt' AND json_extract(body,'$.session_id')=?
         AND json_extract(body,'$.seq')>=?
         AND json_extract(body,'$.receipt.status') IN ('committed','outcome_unknown')",
    )?;
    for bot in effects.query_map(
        params![session_id.as_str(), user_entry_seq.get() as i64],
        |r| r.get::<_, String>(0),
    )? {
        committed_bots.insert(BotId::new(bot?));
    }

    let topic = json(&StreamTopic::SessionTimeline {
        session_id: session_id.clone(),
    })?;
    let mut log_stmt = db.prepare(
        "SELECT body FROM wire_log WHERE topic=?
         AND json_extract(body,'$.delta.kind')='turn_completed'
         ORDER BY seq DESC",
    )?;
    let mut log_rows = log_stmt.query([&topic])?;
    let mut completed_bots = HashSet::new();
    while let Some(row) = log_rows.next()? {
        let payload: StreamPayload = decode(row.get::<_, String>(0)?)?;
        if let StreamPayload::SessionDelta {
            delta:
                StreamDeltaEvent::TurnCompleted {
                    bot_id,
                    committed_seq,
                    turn_id,
                    ..
                },
        } = payload
        {
            if committed_seq > user_entry_seq {
                completed_bots.insert(bot_id);
            } else if committed_seq == user_entry_seq {
                let started_ts: Option<i64> = db
                    .query_row(
                        "SELECT json_extract(body,'$.delta.timestamp_ms') FROM wire_log
                         WHERE topic=? AND json_extract(body,'$.delta.kind')='turn_started'
                         AND json_extract(body,'$.delta.turn_id')=? LIMIT 1",
                        params![&topic, turn_id.as_str()],
                        |r| r.get(0),
                    )
                    .optional()?;
                if started_ts.is_some_and(|t| t as u64 >= user_ts.get()) {
                    completed_bots.insert(bot_id);
                }
            }
        }
    }

    let assigned: Vec<BotId> = match &session.target {
        SessionTarget::DirectBot { bot_id } => {
            Bot::get(db, bot_id)?;
            vec![bot_id.clone()]
        }
        SessionTarget::GroupChat { group_id } => {
            let group = Group::get(db, group_id)?;
            let raw = match context::routing::delivered_bots(db, session_id, user_entry_seq)? {
                Some(bots) => bots,
                None => context::routing::members_for(db, &session.target, &mentions)?,
            };
            raw.into_iter()
                .filter(|b| group.member_bot_ids.contains(b))
                .collect()
        }
    };
    if let Some(owner) = resumed {
        require(assigned.as_slice() == std::slice::from_ref(&owner))?;
        if matches!(session.target, SessionTarget::GroupChat { .. }) {
            require(context::routing::delivered_bots(db, session_id, user_entry_seq)?.is_some())?;
        }
        // A submitted survey alone is not permission to replay a successful or cancelled turn.
        let terminal: Option<String> = db.query_row(
            "SELECT json_extract(f.body,'$.delta.kind') FROM wire_log f
             JOIN wire_log b ON b.topic=f.topic AND b.seq<f.seq
              AND json_extract(b.body,'$.delta.turn_id')=json_extract(f.body,'$.delta.turn_id')
             WHERE f.topic=?1 AND json_extract(f.body,'$.delta.bot_id')=?2
              AND json_extract(f.body,'$.delta.kind') IN ('turn_failed','turn_cancelled','turn_completed')
              AND json_extract(b.body,'$.delta.kind')='turn_started'
              AND json_extract(b.body,'$.delta.timestamp_ms')>=?3 ORDER BY f.seq DESC LIMIT 1",
            params![topic, owner.as_str(), user_ts.get() as i64], |r| r.get(0),
        ).optional()?;
        require(terminal.as_deref() == Some("turn_failed"))?;
    }
    let retry_bots: Vec<BotId> = assigned
        .into_iter()
        .filter(|bot_id| !completed_bots.contains(bot_id) && !committed_bots.contains(bot_id))
        .collect();
    // If every assigned bot already succeeded, refuse to duplicate spend.
    require(!retry_bots.is_empty())?;
    Ok(RetryPlan {
        session,
        user_entry_seq,
        text,
        attachments,
        retry_bots,
    })
}

pub(super) fn retry_last_turn(
    k: &Kernel,
    s: &Session,
    command_id: CommandId,
    session_id: SessionId,
) -> Result<A> {
    let _ = validate_command_id(&command_id)?;
    let digest = core::sha256(json(&("retry_last_turn", &session_id))?.as_bytes()).to_hex();
    let cid = command_id.clone();
    let d_check = digest.clone();
    if let Some(cached) = k
        .store
        .db
        .call(move |db| lookup_retry_idempotency(db, &cid, &d_check))?
    {
        return Ok(cached);
    }
    turns::ops::submit_retry_last_turn(k, s, command_id, session_id, digest)
}
