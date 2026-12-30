//! Only local notes and canonical message indexing have restart handlers.
//! External intents and approval records are barriers, never executable work.
use super::*;
use crate::{
    ids::ActionId,
    store::{self, Fence},
};
use hex_core::UuidV7;
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RecoveryStatus {
    Queued,
    Completed,
    Cancelled,
    Review,
    Halted,
}
pub(super) fn old_outbox(db: &Connection) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table'
        AND name='outbox_effects' AND (instr(sql,'live_start')=0 OR instr(sql,'live_switch')=0 OR instr(sql,'live_cancel')=0))",[],|r|r.get(0))?)
}
pub(super) fn schema(db: &Connection) -> Result<()> {
    crate::auth::workspace::init(db)?;
    // The old outbox CHECK has only local work. Rebuild inside the boot
    // transaction, preserving every existing command and foreign key.
    let old = old_outbox(db)?;
    if old {
        db.execute_batch("ALTER TABLE outbox_effects RENAME TO previous_outbox")?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS resume_checkpoints(
 command BLOB PRIMARY KEY NOT NULL, action BLOB NOT NULL, turn BLOB NOT NULL REFERENCES turns,
 attempt BLOB NOT NULL REFERENCES attempts,
 scope TEXT, generation TEXT, directory TEXT,
 operation TEXT NOT NULL CHECK(operation IN ('note','approval','external')),
 payload TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 3),
 state TEXT NOT NULL DEFAULT 'queued', receipt BLOB, UNIQUE(turn,action));
 CREATE TABLE IF NOT EXISTS recovery_resolutions(
 checkpoint BLOB PRIMARY KEY NOT NULL REFERENCES resume_checkpoints(command),
 decision_key TEXT UNIQUE NOT NULL, payload TEXT NOT NULL, answer TEXT NOT NULL,
 session BLOB NOT NULL, seq INTEGER NOT NULL, FOREIGN KEY(session,seq) REFERENCES canonical_events(session_id,seq));
 CREATE INDEX IF NOT EXISTS resume_queue ON resume_checkpoints(state);
 CREATE TABLE IF NOT EXISTS command_receipts(
 command BLOB PRIMARY KEY REFERENCES resume_checkpoints(command) NOT NULL,
 session BLOB NOT NULL, seq INTEGER NOT NULL,
 FOREIGN KEY(session,seq) REFERENCES canonical_events(session_id,seq));
 CREATE TABLE IF NOT EXISTS command_heads(
 session BLOB PRIMARY KEY NOT NULL, seq INTEGER NOT NULL,
 FOREIGN KEY(session,seq) REFERENCES canonical_events(session_id,seq));
 CREATE TABLE IF NOT EXISTS outbox_effects(
 command BLOB PRIMARY KEY REFERENCES command_receipts(command) NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('index_message','append_note','live_start','live_cancel','live_switch')));
 CREATE TABLE IF NOT EXISTS message_index(
 session BLOB NOT NULL, seq INTEGER NOT NULL, PRIMARY KEY(session,seq),
 FOREIGN KEY(session,seq) REFERENCES canonical_events(session_id,seq));
 INSERT INTO resume_checkpoints(command,action,turn,attempt,scope,operation,payload)
 SELECT e.id,e.action_key,e.turn_id,e.attempt_id,s.workspace_scope_id,'external',''
 FROM effects e JOIN turns t ON e.turn_id=t.id JOIN sessions s ON t.session_id=s.id
 WHERE e.status='OutcomeUnknown' AND NOT EXISTS (
 SELECT 1 FROM resume_checkpoints c WHERE c.turn=e.turn_id AND c.action=e.action_key);",
    )?;
    if old {
        db.execute_batch(
            "INSERT INTO outbox_effects SELECT * FROM previous_outbox; DROP TABLE previous_outbox",
        )?;
    }
    Ok(())
}
pub(crate) fn enqueue(
    db: &Connection,
    f: Fence,
    key: ActionId,
    op: &str,
    text: &str,
) -> Result<()> {
    store::check(db, f)?;
    checkpoint(db, f, key, op, text, Uuid::now_v7())
}
fn checkpoint(
    db: &Connection,
    f: Fence,
    key: ActionId,
    op: &str,
    text: &str,
    command: Uuid,
) -> Result<()> {
    // W1W permits two group members to use one action key. Command IDs
    // deduplicate recovery globally, action keys only within their turn.
    db.execute(
        "INSERT INTO resume_checkpoints(command,action,turn,attempt,scope,generation,directory,operation,payload)
         SELECT ?,?,?,?,s.workspace_scope_id,n.generation,n.directory,?,? FROM sessions s
         LEFT JOIN workspace_native n ON s.id=n.session WHERE s.id=?",
        params![command,key,f.turn,f.attempt,op,text,f.session],
    )?;
    Ok(())
}
// Receipt, event, projection and work share the caller's BEGIN IMMEDIATE.
// "note" is the v2 local-only checkpoint class. Only an explicit outbox
// discriminator can select indexing, never a payload or external operation.
fn accept(
    db: &Connection,
    f: Fence,
    key: ActionId,
    text: &str,
    message: bool,
) -> Result<(Uuid, i64)> {
    store::check(db, f)?;
    let command = Uuid::now_v7();
    let (event, body, kind, payload) = if message {
        ("message", text, "index_message", "")
    } else {
        ("note_queued", "", "append_note", text)
    };
    let seq = store::emit(db, f, event, body)?;
    db.execute(
        "INSERT INTO command_heads VALUES(?,?) ON CONFLICT(session) DO UPDATE SET seq=excluded.seq",
        params![f.session, seq],
    )?;
    checkpoint(db, f, key, "note", payload, command)?;
    db.execute(
        "INSERT INTO command_receipts VALUES(?,?,?)",
        params![command, f.session, seq],
    )?;
    db.execute(
        "INSERT INTO outbox_effects VALUES(?,?)",
        params![command, kind],
    )?;
    Ok((command, seq))
}

fn uuid(id: impl Into<Uuid>) -> Result<UuidV7> {
    UuidV7::try_from_bytes(*id.into().as_bytes()).map_err(|_| Error::Invalid)
}
impl Store {
    /// Schedule an idempotent local session event. The caller supplies a
    /// stable command ID and cannot mark arbitrary external work as safe.
    pub fn queue_note(&self, f: Fence, key: ActionId, text: &str) -> Result<()> {
        hex_core::SecretRedactor::new()
            .inspect(text)
            .map_err(|_| Error::Denied)?;
        if text.is_empty() || text.len() > 8192 {
            return Err(Error::Invalid);
        }
        let text = text.to_owned();
        self.db
            .write(move |db| accept(db, f, key, &text, false).map(|_| ()))
    }

    /// Accept a native batch once. A retry with the identical fence, key
    /// and bytes returns its original sequence without posting another job.
    pub fn append_once(&self, f: Fence, key: ActionId, body: &str) -> Result<i64> {
        let text = body.to_owned();
        let (new,seq)=self.db.write(move |db|{
            store::check(db,f)?;
            let prior=db.query_row("SELECT r.seq,e.body FROM resume_checkpoints c
                JOIN command_receipts r USING(command) JOIN outbox_effects o USING(command)
                JOIN canonical_events e ON e.session_id=r.session AND e.seq=r.seq
                WHERE c.turn=? AND c.action=? AND c.attempt=? AND r.session=? AND o.kind='index_message'",
                params![f.turn,key,f.attempt,f.session],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).optional()?;
            if let Some((seq,previous))=prior {
                return if previous==text {Ok((None,seq))} else {Err(Error::Denied)};
            }
            let (command,seq)=accept(db,f,key,&text,true)?;
            Ok((Some(command),seq))
        })?;
        if let Some(id) = new {
            // The batch acknowledgement means durable acceptance. A full
            // queue, shutdown or projection error leaves a recoverable job.
            self.db.try_post(move |db| {
                let _ = (|| -> Result<()> {
                    let tx =
                        db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    if eligible(&tx, id, f)? {
                        dispatch(&tx, id, f)?;
                    }
                    tx.commit()?;
                    Ok(())
                })();
            });
        }
        Ok(seq)
    }
    /// Local, committed message cursors for incremental host reads.
    pub fn indexed_messages(&self, session: crate::ids::SessionId, after: i64) -> Result<Vec<i64>> {
        self.db.call(move |db| {
            let mut q = db.prepare(
                // Never let an incremental consumer advance past a gap
                // that can still be filled on restart. Terminally rejected
                // commands cannot reappear and do not block later cursors.
                "SELECT seq FROM message_index WHERE session=?1 AND seq>?2
                 AND NOT EXISTS(SELECT 1 FROM command_receipts r
                   JOIN outbox_effects o USING(command) JOIN resume_checkpoints c USING(command)
                   WHERE r.session=?1 AND r.seq<=message_index.seq
                   AND o.kind='index_message' AND c.state='queued')
                 ORDER BY seq LIMIT 256",
            )?;
            Ok(q.query_map(params![session, after], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })
    }
    pub fn await_approval(&self, f: Fence, key: ActionId) -> Result<()> {
        self.db.write(move |db| enqueue(db, f, key, "approval", ""))
    }
    pub fn recovery(&self, f: Fence, key: ActionId) -> Result<(RecoveryStatus, u8)> {
        self.db.call(move |db| {
            let (s, n): (String, u8) = db.query_row(
                "SELECT c.state,c.attempts FROM resume_checkpoints c JOIN turns t ON t.id=c.turn
                 WHERE c.action=? AND c.attempt=? AND t.id=? AND t.session_id=? AND t.bot_id=?",
                params![key, f.attempt, f.turn, f.session, f.bot],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            use RecoveryStatus::*;
            Ok((
                match s.as_str() {
                    "queued" => Queued,
                    "completed" => Completed,
                    "review" => Review,
                    "cancelled" => Cancelled,
                    "halted" => Halted,
                    _ => return Err(Error::Invalid),
                },
                n,
            ))
        })
    }
}
fn eligible(db: &Connection, key: Uuid, f: Fence) -> Result<bool> {
    if store::check(db, f).is_err() {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT c.scope IS s.workspace_scope_id AND
          (c.scope IS NULL OR EXISTS(SELECT 1 FROM workspace_native n JOIN workspace_bindings b USING(generation)
           WHERE n.session=s.id AND n.directory=c.directory AND n.generation=c.generation AND b.scope=c.scope))
          AND NOT EXISTS(SELECT 1 FROM effects e WHERE e.turn_id=? AND e.status!='Committed')
          AND NOT EXISTS(SELECT 1 FROM resume_checkpoints blocker WHERE blocker.turn=c.turn
              AND ((blocker.operation IN ('approval','external') AND blocker.state!='completed')
                   OR blocker.state='cancelled'))
          FROM resume_checkpoints c JOIN sessions s ON s.id=?
          WHERE c.command=? AND c.attempt=? AND c.turn=? AND c.state='queued' AND c.receipt IS NULL",
        params![f.turn,f.session,key,f.attempt,f.turn],
        |r|r.get(0),
    ).optional()?.unwrap_or(false))
}
pub(crate) fn dispatch(db: &Connection, key: Uuid, f: Fence) -> Result<()> {
    let (payload, kind, accepted): (String, Option<String>, Option<i64>) = db.query_row(
        "SELECT c.payload,o.kind,r.seq FROM resume_checkpoints c
        LEFT JOIN command_receipts r ON r.command=c.command AND r.session=?
        LEFT JOIN outbox_effects o ON o.command=r.command
        WHERE c.command=? AND c.operation='note' AND c.state='queued'",
        params![f.session, key],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let seq = match (kind.as_deref(), accepted) {
        (Some("index_message"), Some(seq)) if payload.is_empty() => {
            db.execute(
                "INSERT INTO message_index VALUES(?,?)",
                params![f.session, seq],
            )?;
            seq
        }
        // Original v2 checkpoints had no separate acceptance receipt.
        (None, None) | (Some("append_note"), Some(_)) if !payload.is_empty() => {
            store::emit(db, f, "note", &payload)?
        }
        _ => return Err(Error::Invalid),
    };
    db.execute(
        "UPDATE resume_checkpoints SET state='completed',receipt=? WHERE command=?",
        params![seq.to_be_bytes(), key],
    )?;
    Ok(())
}
pub(super) fn recover(store: &Store, observer: &dyn Observer) -> Result<()> {
    // Startup owns the ledger. A lifecycle marker cannot dispatch work after restart.
    store.db.write(|db| {
        db.execute(
            "UPDATE resume_checkpoints AS c SET state='cancelled'
             WHERE state='queued' AND operation='external' AND payload='' AND receipt IS NULL
             AND scope IS NULL AND generation IS NULL AND directory IS NULL AND action=command
             AND EXISTS(SELECT 1 FROM outbox_effects o WHERE o.command=c.command
                 AND o.kind IN ('live_start','live_cancel','live_switch'))
             AND NOT EXISTS(SELECT 1 FROM effects e WHERE e.id=c.command
                 OR (e.turn_id=c.turn AND e.action_key=c.action))",
            [],
        )?;
        Ok(())
    })?;
    let rows = store.db.call(|db| {
        let mut q = db.prepare(
            "SELECT c.command,t.session_id,t.id,t.bot_id,a.id,a.attempt_epoch,a.backend_id,
             c.operation,c.attempts,t.status='cancelled',c.scope
             FROM resume_checkpoints c JOIN attempts a ON a.id=c.attempt JOIN turns t ON t.id=a.turn_id
             WHERE c.state='queued' ORDER BY c.rowid",
        )?;
        let items = q.query_map([],|r| {
            let f = Fence {session:r.get(1)?,turn:r.get(2)?,bot:r.get(3)?,attempt:r.get(4)?,epoch:r.get(5)?,backend:r.get(6)?};
            Ok((r.get::<_,Uuid>(0)?,f,r.get::<_,String>(7)?,r.get::<_,u8>(8)?,r.get::<_,bool>(9)?,r.get::<_,Option<String>>(10)?))
        })?;
        Ok(items.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    let mut reducer = RecoveryReducer::new();
    for (key, f, op, n, cancelled, scope) in rows {
        let bound = scope.is_none()
            || crate::auth::workspace::native(store, f.session).is_ok_and(|s| s == scope);
        let action = reducer.evaluate(&ResumeCheckpoint {
            session_id: hex_core::SessionId::from_uuid(uuid(f.session)?),
            turn_id: hex_core::TurnId::from_uuid(uuid(f.turn)?),
            command_id: uuid(key)?,
            attempt_count: n,
            max_recovery_attempts: DEFAULT_MAX_RECOVERY_ATTEMPTS,
            phase: CheckpointPhase::InFlight,
            has_unknown_external_write: op == "external",
            has_pending_human_approval: op == "approval",
            user_cancelled: cancelled,
            idempotent_safe: op == "note" && bound,
        });
        let claimed=store.db.write(move|db|{
            let state=match action{
                RecoveryAction::AutoResume{next_attempt} if eligible(db,key,f)?=>{
                    let updated=db.execute(
                        "UPDATE resume_checkpoints SET attempts=? WHERE command=? AND attempts=? AND state='queued'",
                        params![next_attempt,key,n],
                    )?;
                    return Ok(updated==1);
                }
                RecoveryAction::HaltMaxAttempts{..}=>"halted",
                RecoveryAction::NoOpAlreadyTerminal=>"cancelled",
                _=>"review"
            };
            db.execute(
                "UPDATE resume_checkpoints SET state=? WHERE command=? AND state='queued'",
                params![state,key],
            )?;
            Ok(false)
        })?;
        if claimed {
            // A power cut here must cost an attempt, even before dispatch.
            observer.reached(Window::Claimed)?;
            let bound = scope.is_none()
                || crate::auth::workspace::native(store, f.session).is_ok_and(|s| s == scope);
            store.db.write(move |db| {
                if !bound || !eligible(db, key, f)? {
                    db.execute("UPDATE resume_checkpoints SET state='review' WHERE command=? AND state='queued'",[key])?;
                    return Ok(());
                }
                dispatch(db,key,f)
            })?;
        }
    }
    Ok(())
}
