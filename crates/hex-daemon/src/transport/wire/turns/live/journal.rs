//! Wire turns use a distinct status, so a legacy P1 process fence cannot
//! authorize I/O against a wire turn even with all its public identifiers.
use super::*;
use rusqlite::params;
fn id(value: &impl std::fmt::Display) -> Result<Uuid> {
    parse(&value.to_string())
}
pub(in crate::transport::wire::turns) fn begin(
    db: &Connection,
    l: &Lane,
    s: &SessionSummary,
) -> Result<()> {
    let a = &l.active;
    let t = &a.summary;
    let bot = id(&t.bot_id)?;
    let session = id(&a.session_id)?;
    let (target, owner) = match &s.target {
        SessionTarget::DirectBot { bot_id } => ("bot", id(bot_id)?),
        SessionTarget::GroupChat { group_id } => ("group", id(group_id)?),
    };
    let chain = id(&Bot::get(db, &t.bot_id)?.fallback_chain_id)?;
    db.execute("INSERT OR IGNORE INTO fallback_chains VALUES(?)", [chain])?;
    db.execute(
        "INSERT OR IGNORE INTO bots VALUES(?,?)",
        params![bot, chain],
    )?;
    db.execute(
        "INSERT OR IGNORE INTO sessions VALUES(?,?,?,?)",
        params![
            session,
            target,
            owner,
            s.workspace.scope_id().map(|v| v.as_str())
        ],
    )?;
    db.execute(
        "INSERT INTO turns VALUES(?,?,?,?,'live')",
        params![id(&t.turn_id)?, session, bot, t.attempt_epoch.get() as i64],
    )?;
    attempt(db, l)
}
fn attempt(db: &Connection, l: &Lane) -> Result<()> {
    let t = &l.active.summary;
    db.execute(
        "INSERT INTO attempts VALUES(?,?,?,?,'live',0)",
        params![
            id(&l.attempt)?,
            id(&t.turn_id)?,
            t.attempt_epoch.get() as i64,
            id(&t.backend_id)?
        ],
    )?;
    Ok(())
}
pub(super) fn command(db: &Connection, l: &Lane, kind: &str) -> Result<Uuid> {
    let command = Uuid::now_v7();
    let session = id(&l.active.session_id)?;
    let turn = id(&l.active.turn_id)?;
    let attempt = id(&l.attempt)?;
    let seq: i64 = db.query_row(
        "INSERT INTO canonical_events SELECT ?,?,coalesce(max(seq),0)+1,?,?,''
         FROM canonical_events WHERE session_id=? RETURNING seq",
        params![Uuid::now_v7(), session, attempt, kind, session],
        |r| r.get(0),
    )?;
    db.execute(
        "INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state)
         VALUES(?,?,?,?,'external','','queued')",
        params![command, command, turn, attempt],
    )?;
    db.execute(
        "INSERT INTO command_receipts VALUES(?,?,?)",
        params![command, session, seq],
    )?;
    db.execute(
        "INSERT INTO outbox_effects VALUES(?,?)",
        params![command, kind],
    )?;
    Ok(command)
}
pub(super) fn switch(db: &Connection, l: &mut Lane, old: u64) -> Result<()> {
    let t = &l.active.summary;
    let turn = id(&t.turn_id)?;
    require(
        db.execute(
            "UPDATE turns SET attempt_epoch=?
         WHERE id=? AND session_id=? AND bot_id=? AND attempt_epoch=? AND status='live'",
            params![
                t.attempt_epoch.get() as i64,
                turn,
                id(&l.active.session_id)?,
                id(&t.bot_id)?,
                old as i64
            ],
        )? == 1,
    )?;
    require(
        db.execute(
            "UPDATE attempts SET status='fenced',fenced=1
         WHERE id=? AND turn_id=? AND attempt_epoch=? AND fenced=0",
            params![id(&l.attempt)?, turn, old as i64],
        )? == 1,
    )?;
    db.execute(
        "UPDATE live_grants SET phase=CASE WHEN phase='dispatched' THEN 'fenced' ELSE 'closed' END WHERE attempt=? AND phase IN ('reserved','claimed','dispatched')",
        [&l.attempt],
    )?;
    command(db, l, "live_cancel")?;
    l.attempt = fresh();
    attempt(db, l)?;
    command(db, l, "live_switch")?;
    Ok(())
}
pub(super) fn settle(db: &Connection, l: &Lane) -> Result<()> {
    db.execute(
        "UPDATE resume_checkpoints SET state='completed' WHERE turn=? AND state='queued'
         AND command IN (SELECT command FROM outbox_effects WHERE kind IN ('live_switch','live_cancel'))",
        [id(&l.active.turn_id)?],
    )?;
    Ok(())
}
pub(in crate::transport::wire::turns) fn synced(
    db: &Connection,
    l: &Lane,
    through: SafeU64,
) -> Result<()> {
    let t = &l.active.summary;
    // A fresh stateless request imports this exact capsule. Never advertise
    // the watermark of an older native binding as the new request's state.
    require(
        db.execute(
            "INSERT INTO backend_bindings VALUES(?,?,?,?,?,?)
         ON CONFLICT(session_id,bot_id,backend_id) DO UPDATE SET
         native_session_id=excluded.native_session_id,synced_through_seq=excluded.synced_through_seq
         WHERE backend_bindings.synced_through_seq<=excluded.synced_through_seq",
            params![
                Uuid::now_v7(),
                id(&l.active.session_id)?,
                id(&t.bot_id)?,
                id(&t.backend_id)?,
                id(&l.attempt)?,
                through.get() as i64
            ],
        )? == 1,
    )?;
    Ok(())
}
pub(in crate::transport::wire::turns) fn finish(
    db: &Connection,
    a: &Active,
    failed: bool,
) -> Result<()> {
    let turn = id(&a.turn_id)?;
    db.execute("UPDATE live_grants SET phase='closed' WHERE turn=? AND phase IN ('reserved','claimed','dispatched','draining')",[a.turn_id.as_str()])?;
    require(
        db.execute(
            "UPDATE turns SET status=? WHERE id=? AND status='live' AND attempt_epoch=?",
            params![
                if failed { "failed" } else { "closed" },
                turn,
                a.summary.attempt_epoch.get() as i64
            ],
        )? == 1,
    )?;
    db.execute(
        "UPDATE attempts SET fenced=1,status='closed' WHERE turn_id=? AND fenced=0",
        [turn],
    )?;
    db.execute(
        "UPDATE resume_checkpoints SET state='cancelled' WHERE turn=? AND state='queued'",
        [turn],
    )?;
    Ok(())
}
