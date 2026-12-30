//! Write mutations and append-only stream fanout for collaborative group tasks.
use super::*;
use hex_core::{PrivacyShield, SecretRedactor, group_tasks as core_tasks};
use rusqlite::params;

const MAX_EVENT_BYTES: usize = 8 * 1024;

fn emit_event(db: &Connection, mut event: GroupTaskChangedEvent) -> Result<()> {
    if json(&event)?.len() >= MAX_EVENT_BYTES {
        event.task = None;
    }
    valid(json(&event)?.len() < MAX_EVENT_BYTES)?;
    for topic in [
        StreamTopic::GroupTasks {
            group_id: Some(event.group_id.clone()),
        },
        StreamTopic::GroupTasks { group_id: None },
    ] {
        let payload = StreamPayload::GroupTaskChanged {
            event: event.clone(),
        };
        streams::emit(db, &topic, |_| payload)?;
    }
    Ok(())
}

fn validate_optional_turn_id(raw: &str) -> Result<TurnId> {
    valid(
        !raw.is_empty()
            && raw.len() <= 128
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
    )?;
    Ok(TurnId::new(raw))
}

pub(in crate::transport::wire) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.application(s)?;
    let mut c = c;
    let grant = match &mut c {
        C::UpdateGroupTask {
            force_reason: Some(_),
            host_approval_receipt_id,
            ..
        } => {
            k.authorize(s, s.subject(), Op::Write)?;
            Some(k.take_grant(s, &host_approval_receipt_id.take().ok_or(Error::Denied)?)?)
        }
        C::UpdateGroupTask {
            host_approval_receipt_id: Some(_),
            ..
        } => return Err(Error::Denied),
        _ => None,
    };
    let shield = match &c {
        C::CreateGroupTask {
            session_id: Some(sid),
            linked_rel_paths,
            ..
        } if !linked_rel_paths.is_empty() => workspace_policy::shield_for_session(k, s, sid)?,
        C::UpdateGroupTask {
            task_id,
            linked_rel_paths: Some(paths),
            ..
        } if !paths.is_empty() => {
            let tid = task_id.clone();
            let sid = k
                .store
                .db
                .call(move |db| Ok(load_task(db, &tid)?.session_id))?;
            match sid {
                Some(sid) => workspace_policy::shield_for_session(k, s, &sid)?,
                None => PrivacyShield::absent(),
            }
        }
        _ => PrivacyShield::absent(),
    };
    let ack = k.store.db.write(move |db| {
        if let Some(proof) = grant {
            proof.consume(db, &c)?;
        }
        apply(db, c, &shield, None, None)
    })?;
    k.changes.notify();
    Ok(ack)
}

pub(super) fn apply(
    db: &Connection,
    c: C,
    shield: &PrivacyShield,
    author: Option<&Bot>,
    wake: Option<&TurnId>,
) -> Result<A> {
    let actor = if author.is_some() {
        core_tasks::CloseActor::Bot
    } else {
        core_tasks::CloseActor::Human
    };
    let redactor = SecretRedactor::new();
    match c {
        C::CreateGroupTask {
            group_id,
            session_id,
            title,
            done_means,
            status,
            priority,
            owner_bot_id,
            linked_turn_id,
            linked_rel_paths,
        } => {
            let group = Group::get(db, &group_id)?;
            if let Some(owner) = &owner_bot_id {
                valid(group.member_bot_ids.contains(owner))?;
            }
            if let Some(sid) = &session_id {
                let sess = SessionSummary::get(db, sid)?;
                valid(matches!(
                    &sess.target,
                    SessionTarget::GroupChat { group_id: g } if g == &group_id
                ))?;
            }
            if let Some(tid) = &linked_turn_id {
                validate_optional_turn_id(tid.as_str())?;
            }
            core_tasks::validate_task_title(&title, &redactor).map_err(map_err)?;
            core_tasks::validate_done_means(&done_means, &redactor).map_err(map_err)?;
            core_tasks::validate_linked_rel_paths(&linked_rel_paths, shield).map_err(map_err)?;
            let counts = group_counts(db, &group_id)?;
            core_tasks::check_create_quota(counts, to_core_status(status)?).map_err(map_err)?;
            let ts = now()?;
            let task = GroupTask {
                task_id: GroupTaskId::new(fresh()),
                group_id,
                session_id,
                title,
                done_means,
                status,
                priority,
                owner_bot_id,
                linked_turn_id,
                linked_needs_you_id: None,
                linked_rel_paths,
                rev: SafeU64::from_u32(1),
                comment_count: 0,
                created_at_ms: ts,
                updated_at_ms: ts,
                active_tool_summary: None,
                started_at_ms: None,
            };
            if status.is_closed() {
                guard(db, &task, status, actor, None, wake)?;
            }
            db.execute(
                "INSERT INTO group_tasks VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
                params![
                    task.task_id.as_str(),
                    task.group_id.as_str(),
                    task.session_id.as_ref().map(|v| v.as_str()),
                    &task.title,
                    &task.done_means,
                    status_str(task.status),
                    priority_str(task.priority),
                    task.owner_bot_id.as_ref().map(|v| v.as_str()),
                    task.linked_turn_id.as_ref().map(|v| v.as_str()),
                    task.linked_needs_you_id.as_ref().map(|v| v.as_str()),
                    json(&task.linked_rel_paths)?,
                    task.rev.get() as i64,
                    i64::from(task.comment_count),
                    task.created_at_ms.get() as i64,
                    task.updated_at_ms.get() as i64,
                ],
            )?;
            emit_event(
                db,
                GroupTaskChangedEvent {
                    kind: GroupTaskChangeKind::Created,
                    task_id: task.task_id.clone(),
                    group_id: task.group_id.clone(),
                    session_id: task.session_id.clone(),
                    task: Some(task.clone()),
                    comment: None,
                    updated_at_ms: ts,
                },
            )?;
            Ok(A::GroupTaskSaved { task })
        }
        C::UpdateGroupTask {
            task_id,
            expected_rev,
            title,
            done_means,
            status,
            priority,
            owner_bot_id,
            linked_turn_id,
            linked_rel_paths,
            force_reason,
            ..
        } => {
            let mut task = load_task(db, &task_id)?;
            let closing = status.is_some_and(GroupTaskStatus::is_closed);
            let reason = force_reason.as_deref().map(str::trim);
            if let Some(reason) = reason {
                if !closing
                    || task.status.is_closed()
                    || reason.is_empty()
                    || reason.len() > MAX_GROUP_TASK_FORCE_REASON_BYTES
                {
                    return Err(Error::Denied);
                }
                core_tasks::validate_comment_body(reason, &redactor).map_err(map_err)?;
            }
            let next_rev = core_tasks::check_optimistic_rev(task.rev.get(), expected_rev.get())
                .map_err(map_err)?;
            let group = Group::get(db, &task.group_id)?;
            if let Some(target) = status.filter(|v| v.is_closed()) {
                guard(db, &task, target, actor, reason, wake)?;
            }
            let previous = task.linked_turn_id.clone();
            let owner = task.owner_bot_id.clone();
            if let Some(next_status) = status {
                let counts = group_counts(db, &task.group_id)?;
                core_tasks::check_transition(
                    to_core_status(task.status)?,
                    to_core_status(next_status)?,
                    counts,
                )
                .map_err(map_err)?;
                task.status = next_status;
            }
            if let Some(next_title) = title {
                core_tasks::validate_task_title(&next_title, &redactor).map_err(map_err)?;
                task.title = next_title;
            }
            if let Some(next_done) = done_means {
                core_tasks::validate_done_means(&next_done, &redactor).map_err(map_err)?;
                task.done_means = next_done;
            }
            if let Some(next_priority) = priority {
                task.priority = next_priority;
            }
            if let Some(patch) = owner_bot_id {
                task.owner_bot_id = match patch {
                    OptionalStringPatch::Clear => None,
                    OptionalStringPatch::Set { value } => {
                        let bot_id = BotId::new(value);
                        valid(group.member_bot_ids.contains(&bot_id))?;
                        Some(bot_id)
                    }
                };
            }
            if let Some(patch) = linked_turn_id {
                task.linked_turn_id = match patch {
                    OptionalStringPatch::Clear => None,
                    OptionalStringPatch::Set { value } => Some(validate_optional_turn_id(&value)?),
                };
            }
            if let Some(paths) = linked_rel_paths {
                core_tasks::validate_linked_rel_paths(&paths, shield).map_err(map_err)?;
                task.linked_rel_paths = paths;
            }
            if task.status.is_closed() && previous != task.linked_turn_id {
                guard(db, &task, task.status, actor, reason, wake)?;
            }
            if closing || previous != task.linked_turn_id || owner != task.owner_bot_id {
                withdraw_task(db, &task.task_id)?;
            }
            let audit = reason.map(|r| format!("Forced close — {r}"));
            let comment = if let Some(body) = audit {
                Some(append_comment(db, &mut task, body, None, author)?)
            } else {
                None
            };
            task.rev = safe(next_rev)?;
            task.updated_at_ms =
                now()?.max(task.updated_at_ms.checked_add(1).ok_or(Error::Invalid)?);
            let updated = db.execute(
                "UPDATE group_tasks SET title=?, done_means=?, status=?, priority=?,
                 owner_bot_id=?, linked_turn_id=?, linked_rel_paths_json=?, comment_count=?, rev=?, updated_at_ms=?
                 WHERE task_id=? AND rev=?",
                params![
                    &task.title,
                    &task.done_means,
                    status_str(task.status),
                    priority_str(task.priority),
                    task.owner_bot_id.as_ref().map(|v| v.as_str()),
                    task.linked_turn_id.as_ref().map(|v| v.as_str()),
                    json(&task.linked_rel_paths)?,
                    task.comment_count,
                    task.rev.get() as i64,
                    task.updated_at_ms.get() as i64,
                    task.task_id.as_str(),
                    expected_rev.get() as i64,
                ],
            )?;
            require(updated == 1)?;
            emit_event(
                db,
                GroupTaskChangedEvent {
                    kind: GroupTaskChangeKind::Updated,
                    task_id: task.task_id.clone(),
                    group_id: task.group_id.clone(),
                    session_id: task.session_id.clone(),
                    task: Some(task.clone()),
                    comment,
                    updated_at_ms: task.updated_at_ms,
                },
            )?;
            Ok(A::GroupTaskSaved { task })
        }
        C::AddGroupTaskComment {
            task_id,
            body,
            reply_to_comment_id,
        } => {
            let mut task = load_task(db, &task_id)?;
            let comment = append_comment(db, &mut task, body, reply_to_comment_id, author)?;
            let ts = comment.created_at_ms;
            task.rev = task.rev.checked_add(1).ok_or(Error::Invalid)?;
            task.updated_at_ms = ts.max(task.updated_at_ms.checked_add(1).ok_or(Error::Invalid)?);
            db.execute(
                "UPDATE group_tasks SET comment_count=?, rev=?, updated_at_ms=? WHERE task_id=?",
                params![
                    i64::from(task.comment_count),
                    task.rev.get() as i64,
                    task.updated_at_ms.get() as i64,
                    task.task_id.as_str(),
                ],
            )?;
            emit_event(
                db,
                GroupTaskChangedEvent {
                    kind: GroupTaskChangeKind::CommentAdded,
                    task_id: task.task_id.clone(),
                    group_id: task.group_id.clone(),
                    session_id: task.session_id.clone(),
                    task: Some(task.clone()),
                    comment: Some(comment.clone()),
                    updated_at_ms: task.updated_at_ms,
                },
            )?;
            Ok(A::GroupTaskCommentAdded {
                comment,
                task_rev: task.rev,
            })
        }
        C::DeleteGroupTask {
            task_id,
            expected_rev,
        } => {
            let task = load_task(db, &task_id)?;
            core_tasks::check_optimistic_rev(task.rev.get(), expected_rev.get())
                .map_err(map_err)?;
            withdraw_task(db, &task_id)?;
            let deleted = db.execute(
                "DELETE FROM group_tasks WHERE task_id=? AND rev=?",
                params![task_id.as_str(), expected_rev.get() as i64],
            )?;
            require(deleted == 1)?;
            let ts = now()?;
            emit_event(
                db,
                GroupTaskChangedEvent {
                    kind: GroupTaskChangeKind::Deleted,
                    task_id: task_id.clone(),
                    group_id: task.group_id,
                    session_id: task.session_id,
                    task: None,
                    comment: None,
                    updated_at_ms: ts,
                },
            )?;
            Ok(A::GroupTaskDeleted { task_id })
        }
        _ => Err(Error::Invalid),
    }
}

fn append_comment(
    db: &Connection,
    task: &mut GroupTask,
    body: String,
    reply_to_comment_id: Option<GroupTaskCommentId>,
    author: Option<&Bot>,
) -> Result<GroupTaskComment> {
    core_tasks::check_comment_quota(task.comment_count as usize).map_err(map_err)?;
    core_tasks::validate_comment_body(&body, &SecretRedactor::new()).map_err(map_err)?;
    if let Some(reply_id) = &reply_to_comment_id {
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM group_task_comments WHERE comment_id=? AND task_id=?)",
            params![reply_id.as_str(), task.task_id.as_str()],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::Rpc(ErrorCode::NotFound));
        }
    }
    let ts = now()?;
    let comment = GroupTaskComment {
        comment_id: GroupTaskCommentId::new(fresh()),
        task_id: task.task_id.clone(),
        author_kind: if author.is_some() {
            GroupTaskCommentAuthorKind::Bot
        } else {
            GroupTaskCommentAuthorKind::User
        },
        author_bot_id: author.map(|b| b.bot_id.clone()),
        author_display: author.map_or_else(|| "User".into(), |b| b.display_name.clone()),
        body,
        reply_to_comment_id,
        created_at_ms: ts,
    };
    task.comment_count = task.comment_count.checked_add(1).ok_or(Error::Invalid)?;
    db.execute(
        "INSERT INTO group_task_comments VALUES(?,?,?,?,?,?,?,?)",
        params![
            comment.comment_id.as_str(),
            comment.task_id.as_str(),
            author_kind_str(comment.author_kind),
            comment.author_bot_id.as_ref().map(|v| v.as_str()),
            &comment.author_display,
            &comment.body,
            comment.reply_to_comment_id.as_ref().map(|v| v.as_str()),
            comment.created_at_ms.get() as i64,
        ],
    )?;
    Ok(comment)
}

pub(super) fn comment(db: &Connection, task: &GroupTaskId, body: String, bot: &Bot) -> Result<()> {
    apply(
        db,
        C::AddGroupTaskComment {
            task_id: task.clone(),
            body,
            reply_to_comment_id: None,
        },
        &PrivacyShield::absent(),
        Some(bot),
        None,
    )?;
    Ok(())
}
