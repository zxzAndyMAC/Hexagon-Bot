//! Keep room for a terminal warning before accepting a billable turn.
use super::*;
use inbox::Question;
use rusqlite::params;

// Match the scheduler's maximum fan-out. A full group queue must not block direct chats.
const SLOTS: i64 = 64;

pub(super) fn init(db: &Connection) -> Result<()> {
    validate(db)?;
    db.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS halt_admission(
            id TEXT PRIMARY KEY, is_group INTEGER NOT NULL, slots INTEGER NOT NULL CHECK(slots BETWEEN 1 AND 64));
         CREATE INDEX IF NOT EXISTS question_live ON wire_records(
            json_extract(body,'$.entry.detail.session_id'), json_extract(body,'$.generation'),
            json_extract(body,'$.halt_group'), json_extract(body,'$.entry.bot_id'))
            WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
            AND json_type(body,'$.halt_group') IS NOT 'null';
         CREATE INDEX IF NOT EXISTS question_answer_member ON wire_records(
            json_extract(body,'$.entry.detail.session_id'), json_extract(body,'$.entry.detail.bot_id'))
            WHERE kind='needs_you_entries'
            AND json_extract(body,'$.queued') IS NULL AND json_extract(body,'$.answer') IS NOT NULL;
         CREATE INDEX IF NOT EXISTS question_front ON wire_records(kind)
            WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
            AND json_type(body,'$.halt_group') IS NULL;
         CREATE INDEX IF NOT EXISTS question_waiting ON wire_records(kind)
            WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
            AND json_extract(body,'$.halt_group') IS NOT NULL;
         CREATE INDEX IF NOT EXISTS question_slots ON wire_records(json_extract(body,'$.halt_group'))
            WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
            AND json_extract(body,'$.halt_group') IS NOT NULL;
         CREATE INDEX IF NOT EXISTS question_scope ON wire_records(json_extract(body,'$.entry.workspace_scope_id'))
            WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
            AND json_type(body,'$.halt_group') IS NOT 'null';
         UPDATE wire_records AS q SET body=json_set(body,'$.halt_group',json(CASE
            WHEN json_extract(q.body,'$.generation') IS NOT NULL AND NOT EXISTS(
                SELECT 1 FROM workspace_bindings WHERE generation=json_extract(q.body,'$.generation')
                AND scope=json_extract(q.body,'$.entry.workspace_scope_id')) THEN 'null'
            WHEN (SELECT json_extract(s.body,'$.target.kind') FROM wire_records s
                  WHERE s.kind='SessionSummary' AND s.id=json_extract(q.body,'$.entry.detail.session_id'))
            ='group_chat' THEN 'true' ELSE 'false' END))
            WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
            AND json_type(body,'$.halt_group') IS NULL AND (
                json_extract(body,'$.queued')=1 OR json_extract(body,'$.generation') IS NOT
                (SELECT generation FROM workspace_sessions WHERE id=json_extract(q.body,'$.entry.detail.session_id'))
                OR json_extract(body,'$.entry.workspace_scope_id') IS NOT
                (SELECT json_extract(s.body,'$.workspace.scope_id') FROM wire_records s
                 WHERE s.kind='SessionSummary' AND s.id=json_extract(q.body,'$.entry.detail.session_id')));",
    )?;
    // A previous daemon may already have sealed the parent. Fresh stores create this table later.
    if db.table_exists(None, "session_handoffs")? {
        db.execute(
            "UPDATE wire_records SET body=json_set(body,'$.halt_group',NULL)
             WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
             AND json_type(body,'$.halt_group') IS NOT 'null'
             AND json_extract(body,'$.entry.detail.session_id') IN (SELECT parent FROM session_handoffs)",
            [],
        )?;
    }
    Ok(())
}

fn validate(db: &Connection) -> Result<()> {
    // Validate old records one at a time, including answers and oversized legacy queues.
    let mut stmt = db.prepare("SELECT body FROM wire_records WHERE kind='needs_you_entries'")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        decode::<Question>(row.get(0)?)?;
    }
    Ok(())
}

// Lane::start calls this in the writer just before inserting Active. Completion,
// cancellation and a relay's remove/insert transfer the slot in the same transaction.
pub(in crate::transport::wire) fn check_halt_capacity(
    db: &Connection,
    s: &SessionSummary,
    needed: i64,
) -> Result<()> {
    if needed == 0 {
        return Ok(());
    }
    let group = matches!(s.target, SessionTarget::GroupChat { .. });
    let used: i64 = db.query_row(
        "SELECT (SELECT count(*) FROM (
            SELECT 1 FROM wire_records INDEXED BY question_slots
            WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
            AND json_extract(body,'$.halt_group') IS NOT NULL AND json_extract(body,'$.halt_group')=?1 LIMIT ?2))
         + (SELECT count(*) FROM wire_records a JOIN wire_records s
            ON s.kind='SessionSummary' AND s.id=json_extract(a.body,'$.session_id')
            WHERE a.kind='Active' AND json_extract(a.body,'$.online')=1
            AND json_extract(a.body,'$.summary.state')!='paused_unknown_side_effect'
            AND (json_extract(s.body,'$.target.kind')='group_chat')=?1)
         + (SELECT coalesce(sum(slots),0) FROM temp.halt_admission WHERE is_group=?1)",
        params![group, SLOTS],
        |r| r.get(0),
    )?;
    if used + needed > SLOTS {
        return Err(Error::Rpc(ErrorCode::QuotaExhausted));
    }
    Ok(())
}

// Missing halt_group is the ordinary bounded inbox. Moving an item off that
// list must acquire a slot first. JSON null retires it without forging an answer.
pub(in crate::transport::wire) fn hide_questions(
    db: &Connection,
    s: &SessionSummary,
) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT rowid FROM wire_records INDEXED BY question_live
         WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
         AND json_type(body,'$.halt_group') IS NOT 'null' AND json_extract(body,'$.halt_group') IS NULL
         AND json_extract(body,'$.entry.detail.session_id')=?1
         AND json_extract(body,'$.generation') IS (SELECT generation FROM workspace_sessions WHERE id=?1)
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![s.session_id.as_str(), SLOTS + 1], |row| {
            row.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !rows.is_empty() {
        check_halt_capacity(db, s, rows.len() as i64)?;
        let group = matches!(s.target, SessionTarget::GroupChat { .. });
        db.execute(
            "UPDATE wire_records SET body=json_set(body,'$.halt_group',json(?))
             WHERE rowid IN (SELECT value FROM json_each(?))",
            params![json(&group)?, json(&rows)?],
        )?;
    }
    Ok(())
}

pub(super) fn revoke(db: &Connection, scope: &WorkspaceScopeId) -> Result<()> {
    // The workspace generation has already been revoked. Retire its questions,
    // but leave other generations (including the unbound one) recoverable.
    let mut affected = db.prepare(
        "SELECT DISTINCT json_extract(body,'$.entry.detail.session_id')
         FROM wire_records INDEXED BY question_scope
         WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
         AND json_type(body,'$.halt_group') IS NOT 'null' AND json_extract(body,'$.entry.workspace_scope_id')=?",
    )?;
    for id in affected.query_map([scope.as_str()], |r| r.get::<_, String>(0))? {
        refresh_pending(db, &id?.into())?;
    }
    db.execute(
        "UPDATE wire_records INDEXED BY question_scope SET body=json_set(body,'$.halt_group',NULL)
         WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
         AND json_type(body,'$.halt_group') IS NOT 'null' AND json_extract(body,'$.entry.workspace_scope_id')=?",
        [scope.as_str()],
    )?;
    Ok(())
}

pub(in crate::transport::wire) fn seal_questions(db: &Connection, id: &SessionId) -> Result<()> {
    db.execute(
        "UPDATE wire_records INDEXED BY question_live SET body=json_set(body,'$.halt_group',NULL)
         WHERE kind='needs_you_entries' AND json_extract(body,'$.answer') IS NULL
         AND json_type(body,'$.halt_group') IS NOT 'null' AND json_extract(body,'$.entry.detail.session_id')=?",
        [id.as_str()],
    )?;
    Ok(())
}

pub(super) fn pending(db: &Connection, id: &SessionId) -> Result<bool> {
    let mut stmt = db.prepare(
        "SELECT body FROM wire_records INDEXED BY question_live WHERE kind='needs_you_entries'
         AND json_extract(body,'$.entry.detail.session_id')=?1 AND json_extract(body,'$.answer') IS NULL
         AND json_type(body,'$.halt_group') IS NOT 'null'
         AND json_extract(body,'$.generation') IS (SELECT generation FROM workspace_sessions WHERE id=?1)",
    )?;
    let mut rows = stmt.query([id.as_str()])?;
    while let Some(row) = rows.next()? {
        if decode::<Question>(row.get(0)?)?.visible(db)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn answers(db: &Connection, id: &SessionId, bot: &BotId) -> Result<Vec<Question>> {
    let mut stmt = db.prepare(
        "SELECT body FROM wire_records INDEXED BY question_answer_member WHERE kind='needs_you_entries'
         AND json_extract(body,'$.entry.detail.session_id')=? AND json_extract(body,'$.queued') IS NULL
         AND json_extract(body,'$.entry.detail.bot_id')=? AND json_extract(body,'$.answer') IS NOT NULL ORDER BY rowid",
    )?;
    stmt.query_map([id.as_str(), bot.as_str()], |r| r.get(0))?
        .map(|row| decode(row?))
        .collect()
}

// Repeated stops still append individual timeline warnings and settle individually.
// One pending action is enough for the same bot, policy reason and workspace generation.
pub(in crate::transport::wire) fn queue_halt(
    db: &Connection,
    id: &SessionId,
    turn: &TurnSummary,
    message: &str,
) -> Result<bool> {
    let mut question = inbox::question(
        db,
        id,
        turn,
        serde_json::json!({
            "question":message,"allow_multiple":false,"options":[
                {"option_id":"stop","label":"Keep stopped","description":"","recommended":true},
                {"option_id":"review","label":"Review limits before retrying","description":"","recommended":false}
            ]
        }),
    )?;
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM wire_records INDEXED BY question_live
         WHERE kind='needs_you_entries' AND json_extract(body,'$.entry.detail.session_id')=?
         AND json_extract(body,'$.answer') IS NULL AND json_extract(body,'$.queued') IS NOT NULL
         AND json_type(body,'$.halt_group') IS NOT 'null' AND json_extract(body,'$.halt_group') IS NOT NULL
         AND json_extract(body,'$.entry.bot_id')=? AND json_extract(body,'$.generation') IS ?
         AND json_extract(body,'$.entry.summary')=? AND json_extract(body,'$.soul_rev')=?)",
        params![
            id.as_str(),
            turn.bot_id.as_str(),
            question.generation,
            message,
            question.soul_rev.map(|rev| rev.get() as i64)
        ],
        |r| r.get::<_, bool>(0),
    )? {
        return Ok(true);
    }
    let waiting: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM wire_records INDEXED BY question_slots WHERE kind='needs_you_entries'
         AND json_extract(body,'$.answer') IS NULL AND json_extract(body,'$.halt_group') IS NOT NULL)",
        [],
        |r| r.get(0),
    )?;
    let deferred = if waiting {
        true
    } else {
        let mut items = inbox::entries(db, false)?;
        items.push(question.entry.clone());
        json(&items)?.len() > LIST_BYTES
    };
    question.queued = Some(deferred);
    if deferred {
        let session = SessionSummary::get(db, id)?;
        question.halt_group = Some(matches!(session.target, SessionTarget::GroupChat { .. }));
    }
    question.save(db)?;
    refresh_pending(db, id)?;
    Ok(deferred)
}

// Oldest first. Never let a new ordinary item displace an existing waiting prefix.
// A legacy queue above the new cap drains on reads, without scanning it on writes.
pub(super) fn project(
    db: &Connection,
    items: &mut Vec<NeedsYouEntry>,
    resolved: bool,
) -> Result<bool> {
    let sql = if resolved {
        "SELECT body FROM wire_records WHERE kind='needs_you_entries'
         AND json_extract(body,'$.halt_group') IS NOT NULL ORDER BY rowid"
    } else {
        "SELECT body FROM wire_records INDEXED BY question_waiting WHERE kind='needs_you_entries'
         AND json_extract(body,'$.answer') IS NULL
         AND json_extract(body,'$.halt_group') IS NOT NULL ORDER BY rowid"
    };
    let mut stmt = db.prepare(sql)?;
    let mut rows = stmt.query([])?;
    // Old stores may have restored too many unqueued questions before shutdown.
    // Keep a resolvable prefix on reads and reject additional items on writes.
    let mut used = 2;
    for (index, item) in items.iter().enumerate() {
        used += usize::from(index != 0) + json(item)?.len();
        if used > LIST_BYTES {
            items.truncate(index);
            return Ok(false);
        }
    }
    let mut remaining = 2 * SLOTS;
    while let Some(row) = rows.next()? {
        if !db.is_autocommit() && remaining == 0 {
            return Ok(false);
        }
        remaining -= 1;
        let q: Question = decode(row.get(0)?)?;
        if !q.visible(db)? {
            continue;
        }
        used += usize::from(!items.is_empty()) + json(&q.entry)?.len();
        if used > LIST_BYTES {
            return Ok(false);
        }
        items.push(q.entry);
    }
    Ok(true)
}
