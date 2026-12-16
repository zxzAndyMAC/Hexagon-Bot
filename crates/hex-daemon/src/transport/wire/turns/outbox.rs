//! Single-writer SQLite WAL bounded-lease outbox (`daemon_outbox`), orthogonal to `outbox_effects`.
use crate::Result;
use hex_agent::live::TurnCancel;
use hex_protocol::WorkspaceScope;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

pub const DEFAULT_LEASE_TTL_MS: u64 = 30_000;
pub const HEARTBEAT_INTERVAL_MS: u64 = 10_000;
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
pub const MAX_OUTBOX_PAYLOAD_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutboxLane {
    InteractiveTurn,
    Background,
    TitleGen,
    SpeculativeCompact,
}
impl OutboxLane {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InteractiveTurn => "interactive_turn",
            Self::Background => "background",
            Self::TitleGen => "title_gen",
            Self::SpeculativeCompact => "speculative_compact",
        }
    }
    pub const fn is_background_pool(self) -> bool {
        !matches!(self, Self::InteractiveTurn)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutboxState {
    Queued,
    Leased,
    Completed,
    Cancelled,
    DeadLetter,
}
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OutboxError {
    #[error("outbox payload {bytes} B exceeds {max} B cap")]
    PayloadTooLarge { bytes: usize, max: usize },
    #[error("outbox lease lost (CAS mismatch)")]
    LeaseLost,
    #[error("invalid outbox argument: {0}")]
    InvalidArgument(&'static str),
    #[error("outbox database error: {0}")]
    Database(String),
}
impl From<rusqlite::Error> for OutboxError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e.to_string())
    }
}
pub type OutboxResult<T> = std::result::Result<T, OutboxError>;
#[derive(Clone, Debug)]
pub struct EnqueueJob<'a> {
    pub lane: OutboxLane,
    pub session_id: Option<&'a str>,
    pub dedupe_key: Option<&'a str>,
    pub payload_json: &'a str,
    pub priority: i64,
    pub max_attempts: Option<u32>,
    pub now_ms: u64,
}
#[derive(Clone)]
pub struct OutboxLease {
    pub job_id: String,
    pub lane: OutboxLane,
    pub session_id: Option<String>,
    pub payload_json: String,
    pub lease_owner: String,
    pub lease_epoch: i64,
    pub attempts: u32,
    pub lease_expires_at_ms: u64,
    pub cancel: TurnCancel,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReclaimCounts {
    pub requeued: usize,
    pub dead_lettered: usize,
}
/// Fast-Path #2: unbound/pure-chat sessions bypass Shadow Git and L3/L5 locks.
pub const fn bypasses_workspace_locks(workspace: &WorkspaceScope) -> bool {
    workspace.is_unbound()
}
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS daemon_outbox (
          job_id TEXT PRIMARY KEY NOT NULL, lane TEXT NOT NULL, session_id TEXT,
          dedupe_key TEXT, payload_json TEXT NOT NULL, state TEXT NOT NULL,
          priority INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0,
          max_attempts INTEGER NOT NULL DEFAULT 3, lease_owner TEXT,
          lease_epoch INTEGER NOT NULL DEFAULT 0, lease_expires_at_ms INTEGER,
          created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL, last_error TEXT);
        CREATE INDEX IF NOT EXISTS idx_daemon_outbox_claim ON daemon_outbox(state, lane, priority DESC, created_at_ms ASC);
        CREATE INDEX IF NOT EXISTS idx_daemon_outbox_lease ON daemon_outbox(state, lease_expires_at_ms);
        CREATE INDEX IF NOT EXISTS idx_daemon_outbox_session ON daemon_outbox(session_id, state);
        CREATE UNIQUE INDEX IF NOT EXISTS idx_daemon_outbox_dedupe ON daemon_outbox(dedupe_key)
          WHERE dedupe_key IS NOT NULL AND state IN ('queued', 'leased');",
    )?;
    db.prepare("SELECT job_id,lane,state,lease_epoch FROM daemon_outbox LIMIT 1")?;
    Ok(())
}
pub fn enqueue(db: &Connection, job: EnqueueJob<'_>) -> OutboxResult<String> {
    if job.payload_json.len() > MAX_OUTBOX_PAYLOAD_BYTES {
        return Err(OutboxError::PayloadTooLarge {
            bytes: job.payload_json.len(),
            max: MAX_OUTBOX_PAYLOAD_BYTES,
        });
    }
    let ma = i64::from(job.max_attempts.unwrap_or(DEFAULT_MAX_ATTEMPTS));
    if ma == 0 {
        return Err(OutboxError::InvalidArgument("max_attempts must be >= 1"));
    }
    if let Some(dk) = job.dedupe_key
        && let Some(id) = db
            .query_row(
                "SELECT job_id FROM daemon_outbox WHERE dedupe_key=?1 AND state IN ('queued','leased')",
                [dk],
                |r| r.get::<_, String>(0),
            )
            .optional()?
    {
        return Ok(id);
    }
    let id = Uuid::now_v7().to_string();
    let lane = job.lane.as_str();
    let now = job.now_ms as i64;
    db.execute(
        "INSERT INTO daemon_outbox(job_id,lane,session_id,dedupe_key,payload_json,state,priority,
         attempts,max_attempts,lease_owner,lease_epoch,lease_expires_at_ms,created_at_ms,updated_at_ms)
         VALUES(?1,?2,?3,?4,?5,'queued',?6,0,?7,NULL,0,NULL,?8,?8)",
        params![id, lane, job.session_id, job.dedupe_key, job.payload_json, job.priority, ma, now],
    )?;
    Ok(id)
}
pub fn reclaim_expired(db: &Connection, now_ms: u64) -> OutboxResult<ReclaimCounts> {
    let now = now_ms as i64;
    let dead_lettered = db.execute(
        "UPDATE daemon_outbox SET state='dead_letter', lease_owner=NULL, lease_expires_at_ms=NULL,
         last_error='lease_expired_max_attempts', updated_at_ms=?1
         WHERE state='leased' AND lease_expires_at_ms <= ?1 AND attempts >= max_attempts",
        [now],
    )?;
    let requeued = db.execute(
        "UPDATE daemon_outbox SET state='queued', lease_owner=NULL, lease_expires_at_ms=NULL,
         updated_at_ms=?1 WHERE state='leased' AND lease_expires_at_ms <= ?1 AND attempts < max_attempts",
        [now],
    )?;
    Ok(ReclaimCounts {
        requeued,
        dead_lettered,
    })
}
pub fn claim_next(
    db: &mut Connection,
    lane: OutboxLane,
    worker: &str,
    now_ms: u64,
    ttl_ms: u64,
    concurrency: usize,
) -> OutboxResult<Option<OutboxLease>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let claimed = claim_in_tx(&tx, lane, worker, now_ms, ttl_ms, concurrency)?;
    tx.commit()?;
    Ok(claimed)
}
pub fn claim_in_tx(
    db: &Connection,
    lane: OutboxLane,
    worker: &str,
    now_ms: u64,
    ttl_ms: u64,
    concurrency: usize,
) -> OutboxResult<Option<OutboxLease>> {
    if worker.trim().is_empty() || ttl_ms == 0 {
        return Err(OutboxError::InvalidArgument("invalid worker_id or ttl"));
    }
    let _ = reclaim_expired(db, now_ms)?;
    let cap = concurrency.max(1);
    let (bg, int): (usize, usize) = db.query_row(
        "SELECT count(*) FILTER (WHERE lane IN ('background','title_gen','speculative_compact')),
                count(*) FILTER (WHERE lane='interactive_turn') FROM daemon_outbox WHERE state='leased'",
        [],
        |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
    )?;
    // Fast-Path #1: bg pool <= max(1, cap-1); interactive_turn always keeps >= 1 slot.
    let ok = if lane.is_background_pool() {
        bg < cap.saturating_sub(1).max(1) && (cap == 1 || bg + int < cap)
    } else {
        int == 0 || int + bg < cap
    };
    if !ok {
        return Ok(None);
    }
    let Some((job_id, session_id, payload_json, ep, att)) = db
        .query_row(
            "SELECT job_id, session_id, payload_json, lease_epoch, attempts FROM daemon_outbox
             WHERE state='queued' AND lane=?1 ORDER BY priority DESC, created_at_ms ASC LIMIT 1",
            [lane.as_str()],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let exp = now_ms.saturating_add(ttl_ms);
    let n = db.execute(
        "UPDATE daemon_outbox SET state='leased', lease_owner=?2, lease_epoch=lease_epoch+1,
         attempts=attempts+1, lease_expires_at_ms=?3, updated_at_ms=?4 WHERE job_id=?1 AND state='queued'",
        params![job_id, worker, exp as i64, now_ms as i64],
    )?;
    Ok((n == 1).then(|| OutboxLease {
        job_id,
        lane,
        session_id,
        payload_json,
        lease_owner: worker.to_owned(),
        lease_epoch: ep + 1,
        attempts: (att + 1).max(1) as u32,
        lease_expires_at_ms: exp,
        cancel: TurnCancel::default(),
    }))
}
fn cas(changed: usize, l: &OutboxLease) -> OutboxResult<()> {
    if changed == 0 {
        l.cancel.cancel();
        return Err(OutboxError::LeaseLost);
    }
    Ok(())
}
pub fn renew_lease(
    db: &Connection,
    l: &mut OutboxLease,
    now_ms: u64,
    ttl_ms: u64,
) -> OutboxResult<()> {
    let exp = now_ms.saturating_add(ttl_ms);
    let n = db.execute(
        "UPDATE daemon_outbox SET lease_expires_at_ms=?4, updated_at_ms=?5
         WHERE job_id=?1 AND state='leased' AND lease_owner=?2 AND lease_epoch=?3",
        params![
            l.job_id,
            l.lease_owner,
            l.lease_epoch,
            exp as i64,
            now_ms as i64
        ],
    )?;
    cas(n, l)?;
    l.lease_expires_at_ms = exp;
    Ok(())
}
pub fn complete(db: &Connection, l: &OutboxLease, now_ms: u64) -> OutboxResult<()> {
    cas(
        db.execute(
            "UPDATE daemon_outbox SET state='completed', lease_owner=NULL, lease_expires_at_ms=NULL,
             updated_at_ms=?4 WHERE job_id=?1 AND state='leased' AND lease_owner=?2 AND lease_epoch=?3",
            params![l.job_id, l.lease_owner, l.lease_epoch, now_ms as i64],
        )?,
        l,
    )
}
pub fn fail(db: &Connection, l: &OutboxLease, now_ms: u64, err: &str) -> OutboxResult<OutboxState> {
    let next: Option<String> = db
        .query_row(
            "UPDATE daemon_outbox SET state = CASE WHEN attempts >= max_attempts THEN 'dead_letter'
             ELSE 'queued' END, lease_owner=NULL, lease_expires_at_ms=NULL, last_error=?4,
             updated_at_ms=?5 WHERE job_id=?1 AND state='leased' AND lease_owner=?2 AND lease_epoch=?3
             RETURNING state",
            params![l.job_id, l.lease_owner, l.lease_epoch, err, now_ms as i64],
            |r| r.get(0),
        )
        .optional()?;
    match next.as_deref() {
        Some("queued") => Ok(OutboxState::Queued),
        Some("dead_letter") => Ok(OutboxState::DeadLetter),
        None => {
            l.cancel.cancel();
            Err(OutboxError::LeaseLost)
        }
        _ => Err(OutboxError::InvalidArgument("unexpected outbox state")),
    }
}
/// Fast-Path #3: atomic preemption for CancelTurn / EmergencyStopCua / ManualSwitch.
pub fn cancel_session_jobs(db: &Connection, session_id: &str, now_ms: u64) -> OutboxResult<usize> {
    Ok(db.execute(
        "UPDATE daemon_outbox SET state='cancelled', lease_epoch=lease_epoch+1, lease_owner=NULL,
         lease_expires_at_ms=NULL, updated_at_ms=?2 WHERE session_id=?1 AND state IN ('queued','leased')",
        params![session_id, now_ms as i64],
    )?)
}
pub fn revoke_job(db: &Connection, job_id: &str, now_ms: u64) -> OutboxResult<bool> {
    Ok(db.execute(
        "UPDATE daemon_outbox SET state='cancelled', lease_epoch=lease_epoch+1, lease_owner=NULL,
         lease_expires_at_ms=NULL, updated_at_ms=?2 WHERE job_id=?1 AND state IN ('queued','leased')",
        params![job_id, now_ms as i64],
    )? > 0)
}
