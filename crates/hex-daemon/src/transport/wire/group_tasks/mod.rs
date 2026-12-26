//! Persistent four-state collaborative group task board (schema, queries, and live turn enrichment).
use super::*;
use hex_core::group_tasks::{
    self as core_tasks, GroupTaskCounts, GroupTaskError, GroupTaskErrorCategory,
};
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;

mod mutations;
pub(super) use mutations::command;

const MAX_TOOL_SUMMARY_CHARS: usize = 160;
const MAX_OFFSET: u32 = 10_000;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS group_tasks (
            task_id TEXT PRIMARY KEY NOT NULL,
            group_id TEXT NOT NULL,
            session_id TEXT,
            title TEXT NOT NULL,
            done_means TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL CHECK(status IN ('planned','in_progress','needs_you','done','cancelled')),
            priority TEXT NOT NULL CHECK(priority IN ('low','medium','high')),
            owner_bot_id TEXT,
            linked_turn_id TEXT,
            linked_needs_you_id TEXT,
            linked_rel_paths_json TEXT NOT NULL DEFAULT '[]',
            rev INTEGER NOT NULL DEFAULT 1 CHECK(rev >= 1),
            comment_count INTEGER NOT NULL DEFAULT 0 CHECK(comment_count >= 0),
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_group_tasks_group_status
            ON group_tasks(group_id, status, updated_at_ms DESC);
        CREATE INDEX IF NOT EXISTS idx_group_tasks_session
            ON group_tasks(session_id, updated_at_ms DESC) WHERE session_id IS NOT NULL;
        CREATE TABLE IF NOT EXISTS group_task_comments (
            comment_id TEXT PRIMARY KEY NOT NULL,
            task_id TEXT NOT NULL REFERENCES group_tasks(task_id) ON DELETE CASCADE,
            author_kind TEXT NOT NULL CHECK(author_kind IN ('user','bot','system')),
            author_bot_id TEXT,
            author_display TEXT NOT NULL,
            body TEXT NOT NULL,
            reply_to_comment_id TEXT,
            created_at_ms INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_group_task_comments_task
            ON group_task_comments(task_id, created_at_ms ASC);",
    )?;
    db.prepare(
        "SELECT task_id,group_id,session_id,title,done_means,status,priority,owner_bot_id,
         linked_turn_id,linked_needs_you_id,linked_rel_paths_json,rev,comment_count,
         created_at_ms,updated_at_ms FROM group_tasks",
    )?;
    db.prepare(
        "SELECT comment_id,task_id,author_kind,author_bot_id,author_display,body,
         reply_to_comment_id,created_at_ms FROM group_task_comments",
    )?;
    Ok(())
}

pub(super) fn delete_group(db: &Connection, group_id: &GroupId) -> Result<()> {
    db.execute(
        "DELETE FROM group_tasks WHERE group_id=?",
        [group_id.as_str()],
    )?;
    Ok(())
}

pub(super) fn unlink_session(db: &Connection, session_id: &SessionId) -> Result<()> {
    db.execute(
        "UPDATE group_tasks SET session_id=NULL, linked_turn_id=NULL WHERE session_id=?",
        [session_id.as_str()],
    )?;
    Ok(())
}

pub(super) fn map_err(err: GroupTaskError) -> Error {
    match err.category() {
        GroupTaskErrorCategory::InvalidArgument => Error::Invalid,
        GroupTaskErrorCategory::Conflict => Error::Stale,
        GroupTaskErrorCategory::QuotaExhausted => Error::Rpc(ErrorCode::QuotaExhausted),
        GroupTaskErrorCategory::SecretRedactionBlocked => {
            Error::Rpc(ErrorCode::SecretRedactionBlocked)
        }
        GroupTaskErrorCategory::PrivacyShieldBlocked => Error::Denied,
    }
}

pub(super) fn to_core_status(status: GroupTaskStatus) -> Result<core_tasks::GroupTaskStatus> {
    match status {
        GroupTaskStatus::Planned => Ok(core_tasks::GroupTaskStatus::Planned),
        GroupTaskStatus::InProgress => Ok(core_tasks::GroupTaskStatus::InProgress),
        GroupTaskStatus::Waiting => Err(Error::Rpc(ErrorCode::Unsupported)),
        GroupTaskStatus::NeedsYou => Ok(core_tasks::GroupTaskStatus::NeedsYou),
        GroupTaskStatus::Done => Ok(core_tasks::GroupTaskStatus::Done),
        GroupTaskStatus::Cancelled => Ok(core_tasks::GroupTaskStatus::Cancelled),
    }
}

pub(super) const fn status_str(status: GroupTaskStatus) -> &'static str {
    match status {
        GroupTaskStatus::Planned => "planned",
        GroupTaskStatus::InProgress => "in_progress",
        GroupTaskStatus::Waiting => "waiting",
        GroupTaskStatus::NeedsYou => "needs_you",
        GroupTaskStatus::Done => "done",
        GroupTaskStatus::Cancelled => "cancelled",
    }
}

fn parse_status(raw: &str) -> Result<GroupTaskStatus> {
    match raw {
        "planned" => Ok(GroupTaskStatus::Planned),
        "in_progress" => Ok(GroupTaskStatus::InProgress),
        "needs_you" => Ok(GroupTaskStatus::NeedsYou),
        "done" => Ok(GroupTaskStatus::Done),
        "cancelled" => Ok(GroupTaskStatus::Cancelled),
        _ => Err(Error::Invalid),
    }
}

pub(super) const fn priority_str(priority: GroupTaskPriority) -> &'static str {
    match priority {
        GroupTaskPriority::Low => "low",
        GroupTaskPriority::Medium => "medium",
        GroupTaskPriority::High => "high",
    }
}

fn parse_priority(raw: &str) -> Result<GroupTaskPriority> {
    match raw {
        "low" => Ok(GroupTaskPriority::Low),
        "medium" => Ok(GroupTaskPriority::Medium),
        "high" => Ok(GroupTaskPriority::High),
        _ => Err(Error::Invalid),
    }
}

pub(super) const fn author_kind_str(kind: GroupTaskCommentAuthorKind) -> &'static str {
    match kind {
        GroupTaskCommentAuthorKind::User => "user",
        GroupTaskCommentAuthorKind::Bot => "bot",
        GroupTaskCommentAuthorKind::System => "system",
    }
}

fn parse_author_kind(raw: &str) -> Result<GroupTaskCommentAuthorKind> {
    match raw {
        "user" => Ok(GroupTaskCommentAuthorKind::User),
        "bot" => Ok(GroupTaskCommentAuthorKind::Bot),
        "system" => Ok(GroupTaskCommentAuthorKind::System),
        _ => Err(Error::Invalid),
    }
}

fn decode_task_row(r: &rusqlite::Row<'_>) -> Result<GroupTask> {
    let linked_rel_paths: Vec<String> = decode(r.get(10)?)?;
    Ok(GroupTask {
        task_id: GroupTaskId::new(r.get::<_, String>(0)?),
        group_id: GroupId::new(r.get::<_, String>(1)?),
        session_id: r.get::<_, Option<String>>(2)?.map(SessionId::new),
        title: r.get(3)?,
        done_means: r.get(4)?,
        status: parse_status(&r.get::<_, String>(5)?)?,
        priority: parse_priority(&r.get::<_, String>(6)?)?,
        owner_bot_id: r.get::<_, Option<String>>(7)?.map(BotId::new),
        linked_turn_id: r.get::<_, Option<String>>(8)?.map(TurnId::new),
        linked_needs_you_id: r.get::<_, Option<String>>(9)?.map(NeedsYouEntryId::new),
        linked_rel_paths,
        rev: safe(u64::try_from(r.get::<_, i64>(11)?).map_err(|_| Error::Invalid)?)?,
        comment_count: u32::try_from(r.get::<_, i64>(12)?).map_err(|_| Error::Invalid)?,
        created_at_ms: safe(u64::try_from(r.get::<_, i64>(13)?).map_err(|_| Error::Invalid)?)?,
        updated_at_ms: safe(u64::try_from(r.get::<_, i64>(14)?).map_err(|_| Error::Invalid)?)?,
        active_tool_summary: None,
        started_at_ms: None,
    })
}

fn decode_comment_row(r: &rusqlite::Row<'_>) -> Result<GroupTaskComment> {
    Ok(GroupTaskComment {
        comment_id: GroupTaskCommentId::new(r.get::<_, String>(0)?),
        task_id: GroupTaskId::new(r.get::<_, String>(1)?),
        author_kind: parse_author_kind(&r.get::<_, String>(2)?)?,
        author_bot_id: r.get::<_, Option<String>>(3)?.map(BotId::new),
        author_display: r.get(4)?,
        body: r.get(5)?,
        reply_to_comment_id: r.get::<_, Option<String>>(6)?.map(GroupTaskCommentId::new),
        created_at_ms: safe(u64::try_from(r.get::<_, i64>(7)?).map_err(|_| Error::Invalid)?)?,
    })
}

pub(super) fn load_task(db: &Connection, task_id: &GroupTaskId) -> Result<GroupTask> {
    db.query_row(
        "SELECT task_id,group_id,session_id,title,done_means,status,priority,owner_bot_id,
         linked_turn_id,linked_needs_you_id,linked_rel_paths_json,rev,comment_count,
         created_at_ms,updated_at_ms FROM group_tasks WHERE task_id=?",
        [task_id.as_str()],
        |r| Ok(decode_task_row(r)),
    )
    .optional()?
    .ok_or(Error::Rpc(ErrorCode::NotFound))?
}

pub(super) fn group_counts(db: &Connection, group_id: &GroupId) -> Result<GroupTaskCounts> {
    let (total, active): (i64, i64) = db.query_row(
        "SELECT count(*), coalesce(sum(CASE WHEN status IN ('planned','in_progress','needs_you') THEN 1 ELSE 0 END), 0)
         FROM group_tasks WHERE group_id=?",
        [group_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(GroupTaskCounts {
        active_tasks: usize::try_from(active).map_err(|_| Error::Invalid)?,
        total_tasks: usize::try_from(total).map_err(|_| Error::Invalid)?,
    })
}

fn truncate_summary(raw: &str) -> String {
    let text: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_TOOL_SUMMARY_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_TOOL_SUMMARY_CHARS - 1).collect();
    out.push('…');
    out
}

fn enrich_live(
    db: &Connection,
    task: &mut GroupTask,
    active_map: &HashMap<TurnId, (SessionId, TurnSummary)>,
) -> Result<()> {
    task.active_tool_summary = None;
    task.started_at_ms = None;
    let Some(turn_id) = task.linked_turn_id.as_ref() else {
        return Ok(());
    };
    let Some((session_id, summary)) = active_map.get(turn_id) else {
        return Ok(());
    };
    task.started_at_ms = Some(summary.started_at_ms);
    let topic = json(&StreamTopic::SessionTimeline {
        session_id: session_id.clone(),
    })?;
    let latest_tool: Option<String> = db
        .query_row(
            "SELECT body FROM wire_log WHERE topic=?
             AND json_extract(body,'$.delta.kind')='tool_event'
             AND json_extract(body,'$.delta.turn_id')=?
             ORDER BY seq DESC LIMIT 1",
            params![topic, turn_id.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = latest_tool
        && let Ok(StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::ToolEvent { receipt, .. },
        }) = decode::<StreamPayload>(raw)
    {
        let label = if receipt.summary.trim().is_empty() {
            receipt.tool_name
        } else {
            format!("{}: {}", receipt.tool_name, receipt.summary)
        };
        task.active_tool_summary = Some(truncate_summary(&label));
    }
    let pending: Option<(String, String)> = db
        .query_row(
            "SELECT json_extract(body,'$.entry.item_id'), json_extract(body,'$.entry.summary')
             FROM tool_approvals
             WHERE resolution IS NULL AND session=? AND json_extract(body,'$.turn.turn_id')=?
             ORDER BY rowid DESC LIMIT 1",
            params![session_id.as_str(), turn_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((item_id, summary_text)) = pending {
        if task.linked_needs_you_id.is_none() {
            task.linked_needs_you_id = Some(NeedsYouEntryId::new(item_id));
        }
        if task.active_tool_summary.is_none() {
            task.active_tool_summary = Some(truncate_summary(&summary_text));
        }
    }
    Ok(())
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    match q {
        Q::ListGroupTasks {
            group_id,
            session_id,
            include_closed,
            limit,
            offset,
        } => {
            let offset = offset.unwrap_or(0);
            valid(offset <= MAX_OFFSET)?;
            k.store.db.call(move |db| {
                let mut budget =
                    core_tasks::TaskPageBudget::new(limit, core_tasks::MAX_TASK_PAGE_BYTES);
                let g = group_id.as_ref().map(|id| id.as_str());
                let sid = session_id.as_ref().map(|id| id.as_str());
                let inc = i64::from(include_closed);
                let total_count: i64 = db.query_row(
                    "SELECT count(*) FROM group_tasks
                     WHERE (?1 IS NULL OR group_id=?1)
                       AND (?2 IS NULL OR session_id=?2)
                       AND (?3 = 1 OR status IN ('planned','in_progress','needs_you'))",
                    params![g, sid, inc],
                    |r| r.get(0),
                )?;
                let fetch_limit = (budget.max_items() + 1) as i64;
                let active_map: HashMap<TurnId, (SessionId, TurnSummary)> = turns::active_all(db)?
                    .into_iter()
                    .map(|(sess, sum)| (sum.turn_id.clone(), (sess, sum)))
                    .collect();
                let mut stmt = db.prepare(
                    "SELECT task_id,group_id,session_id,title,done_means,status,priority,owner_bot_id,
                     linked_turn_id,linked_needs_you_id,linked_rel_paths_json,rev,comment_count,
                     created_at_ms,updated_at_ms FROM group_tasks
                     WHERE (?1 IS NULL OR group_id=?1)
                       AND (?2 IS NULL OR session_id=?2)
                       AND (?3 = 1 OR status IN ('planned','in_progress','needs_you'))
                     ORDER BY CASE status
                       WHEN 'in_progress' THEN 0 WHEN 'needs_you' THEN 1
                       WHEN 'planned' THEN 2 ELSE 3 END,
                       updated_at_ms DESC, task_id DESC
                     LIMIT ?4 OFFSET ?5",
                )?;
                let mut rows = stmt.query(params![g, sid, inc, fetch_limit, i64::from(offset)])?;
                let mut tasks = Vec::new();
                while let Some(row) = rows.next()? {
                    let mut task = decode_task_row(row)?;
                    enrich_live(db, &mut task, &active_map)?;
                    if !budget.try_accept(json(&task)?.len() + 1) {
                        break;
                    }
                    tasks.push(task);
                }
                Ok(R::GroupTaskList {
                    tasks,
                    total_count: safe(u64::try_from(total_count).map_err(|_| Error::Invalid)?)?,
                    has_more: budget.has_more(),
                })
            })
        }
        Q::GetGroupTask {
            task_id,
            comment_limit,
            comment_offset,
        } => {
            let offset = comment_offset.unwrap_or(0);
            valid(offset <= MAX_OFFSET)?;
            k.store.db.call(move |db| {
                let mut task = load_task(db, &task_id)?;
                let active_map: HashMap<TurnId, (SessionId, TurnSummary)> = turns::active_all(db)?
                    .into_iter()
                    .map(|(sess, sum)| (sum.turn_id.clone(), (sess, sum)))
                    .collect();
                enrich_live(db, &mut task, &active_map)?;
                let mut budget = core_tasks::TaskPageBudget::new(
                    comment_limit,
                    core_tasks::MAX_TASK_PAGE_BYTES.saturating_sub(json(&task)?.len()),
                );
                let fetch_limit = (budget.max_items() + 1) as i64;
                let mut stmt = db.prepare(
                    "SELECT comment_id,task_id,author_kind,author_bot_id,author_display,body,
                     reply_to_comment_id,created_at_ms FROM group_task_comments
                     WHERE task_id=?1 ORDER BY created_at_ms ASC, rowid ASC LIMIT ?2 OFFSET ?3",
                )?;
                let mut rows =
                    stmt.query(params![task_id.as_str(), fetch_limit, i64::from(offset)])?;
                let mut comments = Vec::new();
                while let Some(row) = rows.next()? {
                    let comment = decode_comment_row(row)?;
                    if !budget.try_accept(json(&comment)?.len() + 1) {
                        break;
                    }
                    comments.push(comment);
                }
                Ok(R::GroupTaskDetail {
                    task,
                    comments,
                    has_more_comments: budget.has_more(),
                })
            })
        }
        _ => Err(Error::Invalid),
    }
}
