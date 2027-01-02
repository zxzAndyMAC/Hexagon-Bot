//! Persistent collaborative group task board (schema, queries, and live turn enrichment).
use super::*;
use hex_core::group_tasks::{
    self as core_tasks, GroupTaskCounts, GroupTaskError, GroupTaskErrorCategory,
};
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;

pub(super) mod coordinator;
pub(super) mod coordinator_prompt;
mod mutations;
pub(super) use mutations::command;

const MAX_TOOL_SUMMARY_CHARS: usize = 160;
const MAX_OFFSET: u32 = 10_000;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS question_epoch_floor(
            parent TEXT NOT NULL,task TEXT NOT NULL,epoch INTEGER NOT NULL,
            PRIMARY KEY(parent,task));
        CREATE TABLE IF NOT EXISTS group_tasks (
            task_id TEXT PRIMARY KEY NOT NULL,
            group_id TEXT NOT NULL,
            session_id TEXT,
            title TEXT NOT NULL,
            done_means TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL CHECK(status IN ('planned','in_progress','waiting','needs_you','done','cancelled')),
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
    let ddl: String = db.query_row(
        "SELECT sql FROM sqlite_schema WHERE name='group_tasks'",
        [],
        |r| r.get(0),
    )?;
    if !ddl.contains("'waiting'") {
        migrate_waiting(db, &ddl)?;
    }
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
    withdraw_matching(
        db,
        "SELECT task_id FROM group_tasks WHERE group_id=?",
        group_id.as_str(),
    )?;
    db.execute(
        "DELETE FROM group_tasks WHERE group_id=?",
        [group_id.as_str()],
    )?;
    Ok(())
}

pub(super) fn unlink_session(db: &Connection, session_id: &SessionId) -> Result<()> {
    // The session and its pending inbox entries have already been removed by delete_session.
    let mut stmt = db.prepare(
        "SELECT bubble_id FROM question_bubbles WHERE child_session_id=? AND state='pending'",
    )?;
    let ids = stmt
        .query_map([session_id.as_str()], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        withdraw_wizard(db, &id.into())?;
    }
    // Keep only the parent/task counter. Purge copies in the parent's replay log too.
    db.execute(
        "INSERT INTO question_epoch_floor
        SELECT parent_session_id,child_task_id,max(bubble_epoch) FROM question_bubbles
        WHERE child_session_id=? GROUP BY parent_session_id,child_task_id
        ON CONFLICT(parent,task) DO UPDATE SET epoch=max(epoch,excluded.epoch)",
        [session_id.as_str()],
    )?;
    db.execute(
        // Replace the opening event in place. Keep the original sequence and byte watermark.
        "UPDATE wire_log SET body=json_set(body,'$.delta',json_object(
            'kind','question_bubble_resolved','session_id',json_extract(body,'$.delta.session_id'),
            'bubble_id',json_extract(body,'$.delta.bubble.bubble_id'),
            'child_task_id',json_extract(body,'$.delta.bubble.child_task_id'),
            'bubble_epoch',json_extract(body,'$.delta.bubble.bubble_epoch'),
            'state','superseded','seq',seq))
         WHERE json_extract(body,'$.delta.bubble.child_session_id')=?",
        [session_id.as_str()],
    )?;
    db.execute(
        "DELETE FROM question_epoch_floor WHERE parent=?",
        [session_id.as_str()],
    )?;
    db.execute(
        "DELETE FROM wire_records WHERE kind='needs_you_entries' AND id IN
        (SELECT needs_you_item_id FROM ask_wizards WHERE session_id=?)",
        [session_id.as_str()],
    )?;
    db.execute(
        "DELETE FROM ask_wizards WHERE session_id=?",
        [session_id.as_str()],
    )?;
    db.execute(
        "DELETE FROM question_bubbles WHERE child_session_id=?",
        [session_id.as_str()],
    )?;
    withdraw_matching(
        db,
        "SELECT task_id FROM group_tasks WHERE session_id=?",
        session_id.as_str(),
    )?;
    db.execute(
        "DELETE FROM question_bubbles WHERE parent_session_id=?",
        [session_id.as_str()],
    )?;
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
        GroupTaskStatus::Waiting => Ok(core_tasks::GroupTaskStatus::Waiting),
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
        "waiting" => Ok(GroupTaskStatus::Waiting),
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
        "SELECT count(*), coalesce(sum(CASE WHEN status IN ('planned','in_progress','waiting','needs_you') THEN 1 ELSE 0 END), 0)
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
                       AND (?3 = 1 OR status IN ('planned','in_progress','waiting','needs_you'))",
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
                       AND (?3 = 1 OR status IN ('planned','in_progress','waiting','needs_you'))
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

// prepare() already holds an IMMEDIATE transaction. An in-transaction FK pragma is
// a no-op. Move the referencing rows out before DROP so CASCADE cannot erase them.
fn migrate_waiting(db: &Connection, ddl: &str) -> Result<()> {
    require(
        !db.is_autocommit() && db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?,
    )?;
    let objects = db
        .prepare(
            "SELECT sql FROM sqlite_schema WHERE tbl_name='group_tasks' AND
        type IN ('index','trigger') AND sql IS NOT NULL ORDER BY rowid",
        )?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let (_, columns) = ddl.split_once('(').ok_or(Error::Invalid)?;
    valid(columns.contains("'in_progress'"))?;
    let next = columns.replacen("'in_progress'", "'in_progress','waiting'", 1);
    db.execute_batch(&format!("CREATE TABLE group_tasks_v2 ({next}"))?;
    db.execute_batch("INSERT INTO group_tasks_v2 SELECT * FROM group_tasks;
        CREATE TEMP TABLE saved_comments AS SELECT rowid AS original_row,* FROM group_task_comments;
        DELETE FROM group_task_comments;
        DROP TABLE group_tasks;
        ALTER TABLE group_tasks_v2 RENAME TO group_tasks;
        INSERT INTO group_task_comments(rowid,comment_id,task_id,author_kind,author_bot_id,author_display,
            body,reply_to_comment_id,created_at_ms) SELECT * FROM saved_comments;
        DROP TABLE saved_comments;")?;
    for sql in objects {
        db.execute_batch(&sql)?;
    }
    require(!db.prepare("PRAGMA foreign_key_check")?.exists([])?)
}

fn scope(db: &Connection, task: &GroupTask) -> Result<Vec<SessionId>> {
    let mut ids = vec![];
    if let Some(id) = &task.session_id {
        let root = SessionSummary::get(db, id)?;
        require(
            matches!(root.target, SessionTarget::GroupChat{group_id} if group_id==task.group_id),
        )?;
        ids.push(id.clone());
        let children = SessionSummary::all(db)?;
        let mut i = 0;
        while i < ids.len() {
            for child in &children {
                if child.parent_session_id.as_ref() == Some(&ids[i]) {
                    require(!ids.contains(&child.session_id))?;
                    ids.push(child.session_id.clone());
                }
            }
            i += 1;
        }
    }
    Ok(ids)
}

fn snapshot(
    db: &Connection,
    task: &GroupTask,
    caller_turn: Option<&TurnId>,
) -> core_tasks::GroupTaskCloseSnapshot {
    let Ok(sessions) = scope(db, task) else {
        return Default::default();
    };
    let Ok(ids) = json(&sessions) else {
        return Default::default();
    };
    let turn = task.linked_turn_id.as_ref().map(|id| id.as_str());
    let needs = task.linked_needs_you_id.as_ref().map(|id| id.as_str());
    let active = turns::active_all(db).ok().map(|list| {
        list.iter()
            .filter(|(s, t)| {
                let own_wake = Some(&t.turn_id) == caller_turn && Some(t.turn_id.as_str()) != turn;
                !own_wake && (sessions.contains(s) || Some(t.turn_id.as_str()) == turn)
            })
            .count()
    });
    let sql_count = |r: &rusqlite::Row<'_>| r.get::<_, i64>(0);
    let pending=db.query_row("SELECT
        (SELECT count(*) FROM tool_approvals WHERE resolution IS NULL AND
          (session IN (SELECT value FROM json_each(?1)) OR json_extract(body,'$.entry.item_id')=?2 OR json_extract(body,'$.turn.turn_id')=?3))+
        (SELECT count(*) FROM wire_records WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL AND
          json_type(body,'$.halt_group') IS NOT 'null' AND
          (json_extract(body,'$.entry.detail.session_id') IN (SELECT value FROM json_each(?1))
            OR id=?2 OR json_extract(body,'$.entry.detail.turn_id')=?3))",params![ids,needs,turn],sql_count).ok().and_then(|v|usize::try_from(v).ok());
    let pending = pending.and_then(|count| {
        let R::RecoveryCheckpointList { queue } = recovery::list(db, false).ok()? else {
            return None;
        };
        count.checked_add(
            queue
                .entries
                .iter()
                .filter(|r| {
                    r.status == RecoveryCheckpointStatus::Review
                        && (sessions.contains(&r.session_id)
                            || Some(r.turn_id.as_str()) == turn
                            || Some(r.command_id.as_str()) == needs)
                })
                .count(),
        )
    });
    let wizards=db.query_row("SELECT count(*) FROM ask_wizards WHERE state IN ('pending','drafted','expired_to_needs_you')
        AND (session_id IN (SELECT value FROM json_each(?)) OR turn_id=? OR wizard_id IN
        (SELECT bubble_id FROM question_bubbles WHERE child_task_id=? AND state='pending'))",
        params![ids,turn,task.task_id.as_str()],sql_count).ok().and_then(|v|usize::try_from(v).ok());
    let prs = db
        .prepare("SELECT body FROM wire_records WHERE kind='PrWatchBinding'")
        .map_err(Error::from)
        .and_then(|mut q| {
            let mut open = 0;
            for row in q.query_map([], |r| r.get::<_, String>(0))? {
                let watch: crate::scm::pr_watch::PrWatchBinding = decode(row?)?;
                if sessions.contains(&watch.session_id) && !watch.cancelled {
                    open += 1;
                }
            }
            Ok(open)
        })
        .ok();
    // A linked task has its own terminal event. Only descendant branches still need a rollup.
    let owner = task.owner_bot_id.as_ref().map(|id| id.as_str());
    let failed = db.query_row(
        "SELECT count(*) FROM (
         SELECT json_extract(body,'$.delta.kind') AS event,
         row_number() OVER(PARTITION BY topic,json_extract(body,'$.delta.bot_id') ORDER BY seq DESC) AS n
         FROM wire_log WHERE json_extract(body,'$.delta.session_id') IN
             (SELECT value FROM json_each(?1) WHERE ?2 IS NULL OR key > 0)
         AND (?2 IS NOT NULL OR ?3 IS NULL OR json_extract(body,'$.delta.bot_id') = ?3
              OR json_extract(body,'$.delta.bot_id') IS NULL)
         AND json_extract(body,'$.delta.kind') IN ('turn_failed','turn_completed'))
         WHERE n=1 AND event='turn_failed'",
        params![ids, turn, owner],
        sql_count,
    ).ok().and_then(|v| usize::try_from(v).ok());
    let completed=match turn{
        None=>Some(true),
        Some(id)=>db.query_row("SELECT json_extract(body,'$.delta.kind')='turn_completed' FROM wire_log
          WHERE json_extract(body,'$.delta.turn_id')=?1 AND json_extract(body,'$.delta.session_id') IN (SELECT value FROM json_each(?2))
          AND json_extract(body,'$.delta.kind') IN ('turn_completed','turn_cancelled','turn_failed') ORDER BY seq DESC LIMIT 1",
          params![id,ids],|r|r.get::<_,bool>(0)).optional().ok().map(|v|v.unwrap_or(false))
    };
    core_tasks::GroupTaskCloseSnapshot {
        active_child_turns: active,
        unresolved_needs_you: pending,
        unresolved_ask_wizards: wizards,
        unresolved_failed_branches: failed,
        blocking_open_prs: prs,
        last_linked_turn_completed: completed,
    }
}

fn guard(
    db: &Connection,
    task: &GroupTask,
    target: GroupTaskStatus,
    actor: core_tasks::CloseActor,
    reason: Option<&str>,
    wake: Option<&TurnId>,
) -> Result<()> {
    use core_tasks::GroupTaskCloseBlockReason as Block;
    use hex_protocol::GroupTaskCloseBlockReason::*;
    let mut dependencies = snapshot(db, task, wake);
    if target == GroupTaskStatus::Cancelled {
        dependencies.unresolved_failed_branches = Some(0);
        dependencies.last_linked_turn_completed = Some(true);
    }
    let Err(blocks) = core_tasks::evaluate_close_guard(&dependencies, actor, reason) else {
        return Ok(());
    };
    let mut reasons = Vec::with_capacity(blocks.len());
    for block in blocks {
        reasons.push(match block {
            Block::Denied => return Err(Error::Denied),
            Block::ActiveChildTurns { count } => ActiveChildTurns {
                count: count as u32,
            },
            Block::UnresolvedNeedsYou { count } => UnresolvedNeedsYou {
                count: count as u32,
            },
            Block::UnresolvedAskWizards { count } => UnresolvedAskWizards {
                count: count as u32,
            },
            Block::UnresolvedFailedBranches { count } => UnresolvedFailedBranches {
                count: count as u32,
            },
            Block::BlockingOpenPrs { count } => BlockingOpenPrs {
                count: count as u32,
            },
            Block::LastLinkedTurnNotCompleted => LastLinkedTurnNotCompleted,
            Block::DependencyQueryFailed { source } => DependencyQueryFailed {
                source: source.into(),
            },
        });
    }
    Err(Error::Protocol(Box::new(
        ProtocolError::new(ErrorCode::Conflict, "Task closure blocked")
            .with_details(json(&reasons)?),
    )))
}

use QuestionBubbleState as BubbleState;
use ask_wizard::Wizard;

fn load_bubble(db: &Connection, id: &UuidV7) -> Result<QuestionBubbleView> {
    let raw=db.query_row("SELECT json_object('bubble_id',bubble_id,'parent_session_id',parent_session_id,
        'child_task_id',child_task_id,'child_session_id',child_session_id,'workspace_scope_id',workspace_scope_id,
        'bubble_epoch',bubble_epoch,'kind',kind,'state',state,'question',question_text,'answer_text',answer_text,
        'evidence_refs',json(evidence_refs_json),'created_at_ms',created_at_ms,'updated_at_ms',updated_at_ms)
        FROM question_bubbles WHERE bubble_id=?",[id.as_str()],|r|r.get(0))?;
    decode(raw)
}

pub(super) fn bubbles(db: &Connection, parent_session_id: SessionId, include: bool) -> Result<R> {
    let parent = SessionSummary::get(db, &parent_session_id)?;
    workspace::check(db, &parent)?;
    let mut stmt = db.prepare(
        "SELECT bubble_id FROM question_bubbles WHERE parent_session_id=? AND
        (state='pending' OR ?) ORDER BY state='pending' DESC,created_at_ms DESC,rowid DESC",
    )?;
    let mut remaining = MAX_FRAME - 1024;
    let mut bubbles = vec![];
    for row in stmt.query_map(params![parent_session_id.as_str(), include], |r| {
        r.get::<_, String>(0)
    })? {
        let id = row?.into();
        let b = load_bubble(db, &id)?;
        if b.workspace_scope_id.as_ref() == parent.workspace.scope_id()
            && Wizard::visible(db, &id)?.is_some()
        {
            let Some(left) = remaining.checked_sub(json(&b)?.len() + 1) else {
                break;
            };
            remaining = left;
            bubbles.push(b);
        }
    }
    Ok(R::QuestionBubbleList {
        parent_session_id,
        bubbles,
    })
}

fn ownership(
    db: &Connection,
    w: &AskWizardView,
    task: &GroupTask,
) -> Result<(SessionId, WorkspaceScopeId)> {
    let child = SessionSummary::get(db, &w.session_id)?;
    workspace::check(db, &child)?;
    let parent = SessionSummary::get(db, child.parent_session_id.as_ref().ok_or(Error::Denied)?)?;
    workspace::check(db, &parent)?;
    let scope = parent.workspace.scope_id().ok_or(Error::Denied)?;
    let bot = w.bot_id.as_ref().ok_or(Error::Denied)?;
    if parent.archived
        || parent.session_id == child.session_id
        || child.workspace.scope_id() != Some(scope)
        || task.status.is_closed()
        || task.session_id.as_ref() != Some(&parent.session_id)
        || task.owner_bot_id.as_ref() != Some(bot)
        || task
            .linked_turn_id
            .as_ref()
            .is_some_and(|t| t != &w.turn_id)
        || !matches!(parent.target,SessionTarget::GroupChat{group_id} if group_id==task.group_id)
        || !Group::get(db, &task.group_id)?.member_bot_ids.contains(bot)
    {
        return Err(Error::Denied);
    }
    Ok((parent.session_id, scope.clone()))
}

pub(super) fn bubble(
    db: &Connection,
    w: &AskWizardView,
    task: GroupTaskId,
    kind: QuestionBubbleKind,
) -> Result<()> {
    let (parent, scope) = ownership(db, w, &load_task(db, &task)?)?;
    let (epoch, pending): (i64, bool) = db.query_row(
        "SELECT max(coalesce(max(bubble_epoch),0),coalesce(
        (SELECT epoch FROM question_epoch_floor WHERE parent=?1 AND task=?2),0))+1,
        count(*) FILTER(WHERE state='pending')>0
        FROM question_bubbles WHERE parent_session_id=?1 AND child_task_id=?2",
        [parent.as_str(), task.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    require(!pending)?;
    let value = u64::try_from(epoch).map_err(|_| Error::Invalid)?;
    safe(value + 1)?;
    let prompt = &w.questions.first().ok_or(Error::Invalid)?.prompt;
    db.execute("INSERT INTO question_bubbles(bubble_id,parent_session_id,child_task_id,child_session_id,workspace_scope_id,
        bubble_epoch,kind,question_text,created_at_ms,updated_at_ms) VALUES(?1,?2,?3,?4,?5,?6,json_extract(?7,'$'),?8,?9,?9)",
        params![w.wizard_id.as_str(),parent.as_str(),task.as_str(),w.session_id.as_str(),scope.as_str(),epoch,json(&kind)?,prompt,w.created_at_ms.get() as i64])?;
    let bubble = load_bubble(db, &w.wizard_id)?;
    streams::emit(
        db,
        &StreamTopic::SessionTimeline {
            session_id: parent.clone(),
        },
        |seq| StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::QuestionBubbleOpened {
                session_id: parent,
                bubble: Box::new(bubble),
                seq,
            },
        },
    )?;
    Ok(())
}

fn resolve(
    db: &Connection,
    b: &QuestionBubbleView,
    state: BubbleState,
    answer: Option<&str>,
    refs: &[WizardContextRef],
) -> Result<QuestionBubbleView> {
    require(db.execute("UPDATE question_bubbles SET state=json_extract(?,'$'),answer_text=?,evidence_refs_json=?,
        updated_at_ms=?,bubble_epoch=1+(SELECT max(q.bubble_epoch) FROM question_bubbles q
            WHERE q.parent_session_id=question_bubbles.parent_session_id AND q.child_task_id=question_bubbles.child_task_id)
            WHERE bubble_id=? AND parent_session_id=? AND child_task_id=?
        AND bubble_epoch=? AND state='pending'",params![json(&state)?,answer,json(&refs)?,now()?.get() as i64,b.bubble_id.as_str(),
            b.parent_session_id.as_str(),b.child_task_id.as_str(),b.bubble_epoch.get() as i64])?==1)?;
    let resolved = load_bubble(db, &b.bubble_id)?;
    let session_id = b.parent_session_id.clone();
    if SessionSummary::find(db, &session_id)?.is_none() {
        return Ok(resolved);
    }
    streams::emit(
        db,
        &StreamTopic::SessionTimeline {
            session_id: session_id.clone(),
        },
        |seq| StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::QuestionBubbleResolved {
                session_id,
                bubble_id: b.bubble_id.clone(),
                child_task_id: b.child_task_id.clone(),
                bubble_epoch: resolved.bubble_epoch,
                state,
                seq,
            },
        },
    )?;
    Ok(resolved)
}

pub(super) fn withdraw_wizard(db: &Connection, id: &UuidV7) -> Result<()> {
    if db
        .prepare("SELECT 1 FROM question_bubbles WHERE bubble_id=? AND state='pending'")?
        .exists([id.as_str()])?
    {
        resolve(
            db,
            &load_bubble(db, id)?,
            BubbleState::Superseded,
            None,
            &[],
        )?;
    }
    Ok(())
}

fn withdraw_matching(db: &Connection, sql: &str, value: &str) -> Result<()> {
    let ids = db
        .prepare(sql)?
        .query_map([value], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        withdraw_task(db, &id.into())?;
    }
    Ok(())
}

fn withdraw_task(db: &Connection, task: &GroupTaskId) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT bubble_id FROM question_bubbles WHERE child_task_id=? AND state='pending'",
    )?;
    let ids = stmt
        .query_map([task.as_str()], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        let key = id.into();
        Wizard::finish_bubble(db, &key, false)?;
        ask_wizard::wake(&key);
    }
    Ok(())
}

pub(super) fn answer(db: &Connection, c: C, caller: Option<&w3_work::files::Root>) -> Result<A> {
    let (id, epoch, text, refs) = match c {
        C::AnswerQuestionBubble {
            bubble_id,
            bubble_epoch,
            answer_text,
            evidence_refs,
        } => {
            clean_catalog_text(&answer_text, MAX_QUESTION_BUBBLE_TEXT_BYTES, true)?;
            hex_core::SecretRedactor::new()
                .inspect(&answer_text)
                .map_err(|_| Error::Denied)?;
            (bubble_id, bubble_epoch, Some(answer_text), evidence_refs)
        }
        C::DismissQuestionBubble {
            bubble_id,
            bubble_epoch,
        } if caller.is_none() => (bubble_id, bubble_epoch, None, vec![]),
        _ => return Err(Error::Denied),
    };
    let b = load_bubble(db, &id)?;
    let w = Wizard::get(db, &id)?.ok_or(Error::Denied)?;
    let (parent, scope) = ownership(db, &w, &load_task(db, &b.child_task_id)?)?;
    require(
        b.state == BubbleState::Pending
            && epoch == b.bubble_epoch
            && b.parent_session_id == parent
            && b.child_session_id.as_ref() == Some(&w.session_id)
            && b.workspace_scope_id.as_ref() == Some(&scope),
    )?;
    valid(refs.len() <= MAX_WIZARD_CONTEXT_REFS)?;
    for r in &refs {
        w3_work::files::validate_rel_path(&r.rel_path)?;
        if let Some(label) = &r.label {
            clean_catalog_text(label, 160, false)?;
        }
        valid(
            r.line_start != Some(0) && r.line_end.is_none_or(|n| n >= r.line_start.unwrap_or(1)),
        )?;
    }
    // Wizard::get validated the full persisted generation before mapping it to the core key.
    let generation = workspace::generation(db, &scope)?;
    let key = hex_core::BubbleKey {
        parent_session_id: parent.as_str().parse().map_err(|_| Error::Denied)?,
        child_task_id: b.child_task_id.to_string(),
        bubble_epoch: epoch.get(),
        workspace_scope_id: hex_core::WorkspaceScopeId::from_digest(hex_core::sha256(
            scope.as_str().as_bytes(),
        )),
        generation: u64::from_be_bytes(
            hex_core::sha256(generation.as_bytes()).as_bytes()[..8]
                .try_into()
                .map_err(|_| Error::Denied)?,
        ),
    };
    let mut policy = hex_core::QuestionBubble::new(
        key.clone(),
        match b.kind {
            QuestionBubbleKind::FactualClarification => {
                hex_core::QuestionBubbleKind::FactualClarification
            }
            QuestionBubbleKind::ProductOrRiskDecision => {
                hex_core::QuestionBubbleKind::ProductOrRiskDecision
            }
        },
    );
    let state = if let Some(root) = caller {
        root.check(db)?;
        let source = refs.first().ok_or(Error::Denied)?;
        let actor = hex_core::BubbleActor::ParentAgent {
            evidence_path: &source.rel_path,
        };
        let session = root.session.as_str().parse().map_err(|_| Error::Denied)?;
        if root.scope != scope || !policy.answer(&key, session, actor) {
            return Err(Error::Denied);
        }
        for r in &refs {
            let args =
                serde_json::json!({"rel_path":r.rel_path,"start_line":r.line_start,"line_count":1});
            let evidence = turns::live::tools::fs_tools::read_file_at_root(root, &args, &[])
                .map_err(|_| Error::Denied)?;
            require(!evidence.trim().is_empty())?;
        }
        BubbleState::AnsweredByParent
    } else if text.is_some() {
        require(policy.answer(&key, key.parent_session_id, hex_core::BubbleActor::Human))?;
        BubbleState::AnsweredByHuman
    } else {
        BubbleState::Dismissed
    };
    let bubble = resolve(db, &b, state, text.as_deref(), &refs)?;
    Wizard::finish_bubble(db, &id, text.is_some())?;
    Ok(A::QuestionBubbleUpdated {
        bubble: Box::new(bubble),
    })
}

pub(super) const RESTART_NOTICE: &str = "Interrupted during daemon restart.";

// Only the daemon writes these rows. A job and the state that consumes it commit together.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct PendingDelegation {
    pub bot: BotId,
    pub bot_rev: SafeU64,
    pub task: GroupTaskId,
    pub instruction: String,
    pub turn: Option<TurnId>,
    pub result: Option<String>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct CoordinatorWaveState {
    pub session: SessionId,
    pub group: GroupId,
    pub lead: BotId,
    pub generation: Option<String>,
    pub wave_id: TurnId,
    pub lead_turn: TurnId,
    pub source: Option<TurnSummary>,
    pub round: u8,
    pub delegated: u8,
    pub batch: Vec<PendingDelegation>,
    // The batch is cleared before the waking lead's prompt is rendered.
    #[serde(default)]
    pub interrupted: Vec<(GroupTaskId, BotId)>,
    pub job: Option<String>,
    pub halted: bool,
}
record!(CoordinatorWaveState, SessionId, session);
const MAX_PARALLEL_SPECIALISTS: usize = 4;
impl CoordinatorWaveState {
    fn new(b: &crate::mcp::ade_server::GroupCoordBinding) -> Self {
        Self {
            session: b.session.clone(),
            group: b.group.clone(),
            lead: b.lead.clone(),
            generation: b.root.as_ref().map(|r| r.0.clone()),
            wave_id: b.turn.clone(),
            lead_turn: b.turn.clone(),
            source: None,
            round: 0,
            delegated: 0,
            batch: vec![],
            interrupted: vec![],
            job: None,
            halted: false,
        }
    }
    fn queued(&self, id: &GroupTaskId, target: &BotId) -> bool {
        self.batch
            .iter()
            .any(|p| &p.task == id && &p.bot == target && p.turn.is_none() && p.result.is_none())
    }
    fn within_budget(&self, hops: u8) -> bool {
        self.global_budget(hops) && self.batch.len() < MAX_PARALLEL_SPECIALISTS
    }
    fn global_budget(&self, hops: u8) -> bool {
        !self.halted && self.delegated < 16 && self.round < hops.saturating_mul(2).clamp(2, 8)
    }
    pub(super) fn targets(&self) -> Vec<BotId> {
        if self.batch.iter().all(|p| p.result.is_some()) {
            vec![self.lead.clone()]
        } else {
            self.batch.iter().map(|p| p.bot.clone()).collect()
        }
    }
    pub(super) fn owns(&self, turn: &TurnId) -> bool {
        &self.lead_turn == turn || self.batch.iter().any(|p| p.turn.as_ref() == Some(turn))
    }
    fn enqueue(&mut self, db: &Connection, kind: &str) -> Result<()> {
        use turns::outbox::{self, EnqueueJob, OutboxLane};
        let key = format!(
            "coord-{kind}:{}:{}:{}",
            self.session, self.wave_id, self.round
        );
        self.job = Some(
            outbox::enqueue(
                db,
                EnqueueJob {
                    lane: OutboxLane::InteractiveTurn,
                    session_id: Some(self.session.as_str()),
                    dedupe_key: Some(&key),
                    payload_json: "{}",
                    priority: 1,
                    max_attempts: None,
                    now_ms: now()?.get(),
                },
            )
            .map_err(|_| Error::Stopped)?,
        );
        self.save(db)
    }
    pub(super) fn finish(
        db: &Connection,
        sid: &SessionId,
        t: &TurnSummary,
        result: &str,
        failed: bool,
    ) -> Result<()> {
        Self::settle(db, sid, t, result, failed, false)
    }
    pub(super) fn restart(db: &Connection, sid: &SessionId, t: &TurnSummary) -> Result<()> {
        Self::settle(db, sid, t, RESTART_NOTICE, true, true)
    }
    fn settle(
        db: &Connection,
        sid: &SessionId,
        t: &TurnSummary,
        result: &str,
        failed: bool,
        interrupted: bool,
    ) -> Result<()> {
        let Some(mut w) = Self::find(db, sid)? else {
            return Ok(());
        };
        if w.job.is_some() {
            return Ok(());
        }
        if w.lead_turn == t.turn_id && w.lead == t.bot_id {
            if w.halted || w.batch.is_empty() {
                return Self::remove(db, sid);
            }
            // A durable delegation was authorized before the interrupted response.
            // Only explicit cancellation or an unresolved effect fences its delivery.
            w.source = Some(t.clone());
            return w.enqueue(db, "dispatch");
        }
        let Some(p) = w.batch.iter_mut().find(|p| {
            p.turn.as_ref() == Some(&t.turn_id) && p.bot == t.bot_id && p.result.is_none()
        }) else {
            return Ok(());
        };
        let mut body = coordinator_prompt::clean(result, 720);
        if failed {
            body = if body.is_empty() {
                "Specialist turn failed.".into()
            } else {
                format!("Specialist turn failed. Cause: {body}")
            };
        } else if body.is_empty() {
            body = "Specialist turn completed.".into();
        }
        if core_tasks::validate_comment_body(&body, &hex_core::SecretRedactor::new()).is_err() {
            body = "Result withheld by privacy policy.".into();
        }
        if let Some(task) = p.assignment(db, sid, &w.group)? {
            if failed && task.status == GroupTaskStatus::InProgress {
                wait_for_reassignment(db, &task)?;
            }
            if interrupted
                && matches!(
                    task.status,
                    GroupTaskStatus::InProgress | GroupTaskStatus::Waiting
                )
            {
                w.interrupted.push((p.task.clone(), p.bot.clone()));
            }
            if (!failed || task.status == GroupTaskStatus::InProgress)
                && let Some(bot) = Bot::find(db, &p.bot)?
                && core_tasks::check_comment_quota(task.comment_count as usize).is_ok()
            {
                mutations::comment(db, &p.task, body.clone(), &bot)?;
            }
        }
        p.result = Some(body);
        if w.batch.iter().all(|p| p.result.is_some()) {
            w.round += 1;
            w.enqueue(db, "wake")
        } else {
            w.save(db)
        }
    }
    pub(super) fn cancel(db: &Connection, sid: &SessionId) -> Result<()> {
        if let Some(w) = Self::find(db, sid)? {
            let active = turns::active(db, sid)?;
            for p in w.batch.iter().filter(|p| p.result.is_none()) {
                if let Some(task) = p.assignment(db, sid, &w.group)?
                    && task.status == GroupTaskStatus::InProgress
                    && let Some(t) = active.iter().find(|t| {
                        Some(&t.turn_id) == p.turn.as_ref() && t.bot_id == p.bot
                    })
                    && t.state != TurnState::PausedUnknownSideEffect
                    && !db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM live_grants WHERE turn=? AND phase='draining')",
                        [t.turn_id.as_str()], |r| r.get::<_, bool>(0),
                    )?
                {
                    wait_for_reassignment(db, &task)?;
                }
            }
        }
        turns::outbox::cancel_session_jobs(db, sid.as_str(), now()?.get())
            .map_err(|_| Error::Stopped)?;
        Self::remove(db, sid)
    }
}

impl PendingDelegation {
    fn assignment(
        &self,
        db: &Connection,
        sid: &SessionId,
        group: &GroupId,
    ) -> Result<Option<GroupTask>> {
        let task = match load_task(db, &self.task) {
            Ok(task) => task,
            Err(Error::Rpc(ErrorCode::NotFound)) => return Ok(None),
            Err(err) => return Err(err),
        };
        Ok((task.session_id.as_ref() == Some(sid)
            && &task.group_id == group
            && task.owner_bot_id.as_ref() == Some(&self.bot)
            && self.turn.is_some()
            && task.linked_turn_id == self.turn)
            .then_some(task))
    }
}

fn wait_for_reassignment(db: &Connection, task: &GroupTask) -> Result<()> {
    set_assignment(db, task, None, None)
}

pub(super) fn link(db: &Connection, id: &GroupTaskId, turn: &TurnId, lead: &BotId) -> Result<()> {
    let task = load_task(db, id)?;
    set_assignment(db, &task, Some(turn), Some(&Bot::get(db, lead)?))
}

fn set_assignment(
    db: &Connection,
    task: &GroupTask,
    turn: Option<&TurnId>,
    author: Option<&Bot>,
) -> Result<()> {
    mutations::apply(
        db,
        C::UpdateGroupTask {
            task_id: task.task_id.clone(),
            expected_rev: task.rev,
            title: None,
            done_means: None,
            status: if turn.is_some() {
                Some(GroupTaskStatus::InProgress)
            } else {
                Some(GroupTaskStatus::Waiting)
            },
            priority: None,
            owner_bot_id: None,
            linked_turn_id: turn.map(|turn| OptionalStringPatch::Set {
                value: turn.to_string(),
            }),
            linked_rel_paths: None,
            force_reason: None,
            host_approval_receipt_id: None,
        },
        &hex_core::PrivacyShield::absent(),
        author,
        None,
    )?;
    Ok(())
}

#[cfg(test)]
mod coordination_limits {
    use super::*;
    #[test]
    fn v42_seeded_budget_boundaries_do_not_wrap() {
        let mut wave = CoordinatorWaveState {
            session: "s".into(),
            group: "g".into(),
            lead: "l".into(),
            generation: None,
            wave_id: "w".into(),
            lead_turn: "t".into(),
            source: None,
            round: 0,
            delegated: 0,
            batch: vec![],
            interrupted: vec![],
            job: None,
            halted: false,
        };
        for i in 0..4 {
            wave.batch.push(PendingDelegation {
                bot: format!("bot-{i}").into(),
                bot_rev: SafeU64::ZERO,
                task: format!("job-{i}").into(),
                instruction: "test".into(),
                turn: None,
                result: None,
            });
            wave.delegated += 1;
        }
        for i in 0..4 {
            let task = GroupTaskId::from(format!("job-{i}"));
            assert!(wave.queued(&task, &format!("bot-{i}").into()));
            assert!(!wave.queued(&task, &"other".into()));
        }
        assert!(!wave.within_budget(2) && wave.global_budget(2));
        assert!(!wave.halted && wave.targets().len() == 4);
        wave.delegated = 16;
        assert!(!wave.global_budget(2) && wave.queued(&"job-0".into(), &"bot-0".into()));
        wave.delegated = 4;
        wave.round = 4;
        assert!(!wave.global_budget(2));
        let mut seed = 0x42_0016_u32;
        for _ in 0..4096 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let hops = (seed >> 16) as u8;
            let slots = (seed as usize >> 8) % 6;
            wave.batch.resize_with(slots, || PendingDelegation {
                bot: "b".into(),
                bot_rev: SafeU64::ZERO,
                task: "j".into(),
                instruction: "test".into(),
                turn: None,
                result: None,
            });
            wave.delegated = (seed % 20) as u8;
            wave.round = ((seed >> 5) % 10) as u8;
            wave.halted = seed >> 28 == 0;
            let rounds = match hops {
                0 | 1 => 2,
                2 => 4,
                3 => 6,
                _ => 8,
            };
            assert_eq!(
                wave.global_budget(hops),
                !wave.halted && wave.delegated <= 15 && wave.round < rounds
            );
            assert_eq!(
                wave.within_budget(hops),
                !wave.halted && slots <= 3 && wave.delegated <= 15 && wave.round < rounds
            );
        }
    }
}
