//! A checkpoint is the durable outbox row. Only a local append has a
//! restart handler. Never turn a stale external intent into a command.
use super::*;
use crate::{
    ids::ActionId,
    store::{self, Fence},
};
use hex_core::UuidV7;
use rusqlite::params;
use uuid::Uuid;
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RecoveryStatus {
    Queued,
    Completed,
    Cancelled,
    Review,
    Halted,
}
pub(super) fn schema(db: &Connection) -> Result<()> {
    crate::auth::workspace::init(db)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS resume_checkpoints(
 command BLOB PRIMARY KEY NOT NULL, action BLOB NOT NULL, turn BLOB NOT NULL REFERENCES turns,
 attempt BLOB NOT NULL REFERENCES attempts,
 scope TEXT, generation TEXT, directory TEXT,
 operation TEXT NOT NULL CHECK(operation IN ('note','approval','external')),
 payload TEXT NOT NULL, attempts INTEGER NOT NULL DEFAULT 0 CHECK(attempts BETWEEN 0 AND 3),
 state TEXT NOT NULL DEFAULT 'queued', receipt BLOB, UNIQUE(turn,action));
 CREATE INDEX IF NOT EXISTS resume_queue ON resume_checkpoints(state);
 INSERT INTO resume_checkpoints(command,action,turn,attempt,scope,operation,payload)
 SELECT e.id,e.action_key,e.turn_id,e.attempt_id,s.workspace_scope_id,'external',''
 FROM effects e JOIN turns t ON e.turn_id=t.id JOIN sessions s ON t.session_id=s.id
 WHERE e.status='OutcomeUnknown' AND NOT EXISTS (
 SELECT 1 FROM resume_checkpoints c WHERE c.turn=e.turn_id AND c.action=e.action_key);",
    )?;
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
    // W1W permits two group members to use one action key. Command IDs
    // deduplicate recovery globally, action keys only within their turn.
    db.execute(
        "INSERT INTO resume_checkpoints(command,action,turn,attempt,scope,generation,directory,operation,payload)
         SELECT ?,?,?,?,s.workspace_scope_id,n.generation,n.directory,?,? FROM sessions s
         LEFT JOIN workspace_native n ON s.id=n.session WHERE s.id=?",
        params![Uuid::now_v7(),key,f.turn,f.attempt,op,text,f.session],
    )?;
    Ok(())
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
        self.db.write(move |db| enqueue(db, f, key, "note", &text))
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
          FROM resume_checkpoints c JOIN sessions s ON s.id=?
          WHERE c.command=? AND c.attempt=? AND c.state='queued' AND c.receipt IS NULL",
        params![f.turn,f.session,key,f.attempt],
        |r|r.get(0),
    )?)
}
pub(super) fn recover(store: &Store, observer: &dyn Observer) -> Result<()> {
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
            store.db.write(move |db| {
                if !eligible(db, key, f)? {
                    return Err(Error::Denied);
                }
                let text: String = db.query_row(
                    "SELECT payload FROM resume_checkpoints WHERE command=? AND operation='note'",
                    [key],
                    |r| r.get(0),
                )?;
                let seq = store::emit(db, f, "note", &text)?;
                db.execute(
                    "UPDATE resume_checkpoints SET state='completed',receipt=? WHERE command=?",
                    params![seq.to_be_bytes(), key],
                )?;
                Ok(())
            })?;
        }
    }
    Ok(())
}
