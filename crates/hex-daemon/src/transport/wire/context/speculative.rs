//! SQLite-persistent speculative pre-compaction (`speculative_compactions`).
//! Survives daemon restart; activates in `< 5ms` with 0 LLM calls when all 4 invariants hold.
use super::{cache, compact};
use crate::transport::wire::turns::outbox::{self, EnqueueJob, OutboxLane};
use crate::transport::wire::{Record, decode};
use crate::{Error, Result};
use hex_protocol::{BotId, SessionId, SessionSummary};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;

#[derive(Deserialize)]
struct SpeculativeJobPayload {
    session_id: SessionId,
    bot_id: BotId,
    source_through_seq: u64,
    workspace_generation: i64,
}

pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS speculative_compactions (
            session_id TEXT NOT NULL, bot_id TEXT NOT NULL,
            source_through_seq INTEGER NOT NULL, workspace_generation INTEGER NOT NULL,
            masked_through_seq INTEGER NOT NULL, digest_json TEXT NOT NULL,
            summary_chars INTEGER NOT NULL, created_at_ms INTEGER NOT NULL,
            PRIMARY KEY (session_id, bot_id));",
    )?;
    db.prepare(
        "SELECT source_through_seq,workspace_generation,summary_chars FROM speculative_compactions LIMIT 1",
    )?;
    Ok(())
}

/// Deterministic integer generation derived from the session's active workspace binding (`0` = unbound).
pub fn workspace_generation(db: &Connection, s: &SessionSummary) -> Result<i64> {
    let Some(scope) = s.workspace.scope_id() else {
        return Ok(0);
    };
    let g: Option<String> = db
        .query_row(
            "SELECT generation FROM workspace_bindings WHERE scope=?",
            [scope.as_str()],
            |r| r.get(0),
        )
        .optional()?;
    let seed = g.map_or_else(
        || scope.as_str().to_owned(),
        |v| format!("{}:{v}", scope.as_str()),
    );
    let b = *hex_core::sha256(seed.as_bytes()).as_bytes();
    let raw = u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
    Ok(((raw & (i64::MAX as u64)) as i64).max(1))
}

pub const fn should_schedule(
    used_pct: u8,
    auto_compact_threshold_pct: u8,
    is_running: bool,
) -> bool {
    let sub = auto_compact_threshold_pct.saturating_sub(10);
    !is_running && used_pct >= if sub > 40 { sub } else { 40 }
}

pub fn maybe_enqueue(
    db: &Connection,
    s: &SessionSummary,
    bot_id: &BotId,
    used_pct: u8,
    threshold_pct: u8,
    now_ms: u64,
) -> Result<Option<String>> {
    if !should_schedule(used_pct, threshold_pct, s.is_running) {
        return Ok(None);
    }
    let ws = workspace_generation(db, s)?;
    let seq = s.last_seq.get() as i64;
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM speculative_compactions
         WHERE session_id=?1 AND bot_id=?2 AND source_through_seq=?3 AND workspace_generation=?4)",
        params![s.session_id.as_str(), bot_id.as_str(), seq, ws],
        |r| r.get(0),
    )?;
    if exists {
        return Ok(None);
    }
    let dedupe = format!(
        "spec_compact:{}:{}:{}",
        s.session_id,
        bot_id,
        s.last_seq.get()
    );
    let payload = format!(
        r#"{{"session_id":"{}","bot_id":"{}","source_through_seq":{},"workspace_generation":{}}}"#,
        s.session_id,
        bot_id,
        s.last_seq.get(),
        ws
    );
    let job = EnqueueJob {
        lane: OutboxLane::SpeculativeCompact,
        session_id: Some(s.session_id.as_str()),
        dedupe_key: Some(&dedupe),
        payload_json: &payload,
        priority: -10,
        max_attempts: None,
        now_ms,
    };
    Ok(Some(outbox::enqueue(db, job).map_err(|_| Error::Invalid)?))
}

/// Claims and executes at most one queued `SpeculativeCompact` job from `daemon_outbox`
/// inside the caller's `IMMEDIATE` transaction, finalizing via `lease_epoch` CAS.
pub fn drain_next_in_tx(
    db: &Connection,
    worker_id: &str,
    now_ms: u64,
    global_concurrency: usize,
) -> Result<bool> {
    let Some(lease) = outbox::claim_in_tx(
        db,
        OutboxLane::SpeculativeCompact,
        worker_id,
        now_ms,
        outbox::DEFAULT_LEASE_TTL_MS,
        global_concurrency,
    )
    .map_err(|_| Error::Invalid)?
    else {
        return Ok(false);
    };
    let Ok(payload) = serde_json::from_str::<SpeculativeJobPayload>(&lease.payload_json) else {
        let _ = outbox::fail(db, &lease, now_ms, "invalid_speculative_payload");
        return Ok(true);
    };
    match generate_in_tx(
        db,
        &payload.session_id,
        &payload.bot_id,
        payload.source_through_seq,
        payload.workspace_generation,
        now_ms,
    ) {
        Ok(_) => {
            let _ = outbox::complete(db, &lease, now_ms);
        }
        Err(_) => {
            let _ = outbox::fail(db, &lease, now_ms, "speculative_generate_failed");
        }
    }
    Ok(true)
}

/// Computes and persists a speculative digest inside a single `IMMEDIATE` tx; discards on drift.
pub fn generate_and_persist(
    db: &mut Connection,
    session_id: &SessionId,
    bot_id: &BotId,
    expected_seq: u64,
    expected_ws_gen: i64,
    now_ms: u64,
) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let ok = generate_in_tx(
        &tx,
        session_id,
        bot_id,
        expected_seq,
        expected_ws_gen,
        now_ms,
    )?;
    tx.commit()?;
    Ok(ok)
}

pub fn generate_in_tx(
    db: &Connection,
    session_id: &SessionId,
    bot_id: &BotId,
    expected_seq: u64,
    expected_ws_gen: i64,
    now_ms: u64,
) -> Result<bool> {
    let s = SessionSummary::get(db, session_id)?;
    let ws = workspace_generation(db, &s)?;
    if s.is_running || s.archived || s.last_seq.get() != expected_seq || ws != expected_ws_gen {
        return Ok(false);
    }
    let transcript = compact::read(db, &s, bot_id, expected_seq, false)?;
    if transcript.is_empty() {
        return Ok(false);
    }
    let masked = cache::read_masked_through_seq(db, session_id)?.map_or(0, |q| q.get()) as i64;
    let digest = compact::derive_offline_digest(db, &s, &transcript)?;
    if !digest.shrinks(transcript.size()) {
        return Ok(false);
    }
    let body = digest.checked()?;
    let chars = body.chars().count() as i64;
    let cur = SessionSummary::get(db, session_id)?;
    if cur.is_running
        || cur.last_seq.get() != expected_seq
        || workspace_generation(db, &cur)? != expected_ws_gen
    {
        return Ok(false);
    }
    let (sid, bid, seq, ts) = (
        session_id.as_str(),
        bot_id.as_str(),
        expected_seq as i64,
        now_ms as i64,
    );
    db.execute(
        "INSERT OR REPLACE INTO speculative_compactions(session_id,bot_id,source_through_seq,
         workspace_generation,masked_through_seq,digest_json,summary_chars,created_at_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![sid, bid, seq, ws, masked, body, chars, ts],
    )?;
    Ok(true)
}

/// Read-only 4-condition validation of a persisted speculative row (zero writes).
/// Returns `(row_existed, Option<Digest>)` so callers can clean stale rows atomically.
pub(super) fn validate_candidate(
    db: &Connection,
    s: &SessionSummary,
    bot_id: &BotId,
    transcript: &compact::Transcript,
    focus_hint: Option<&str>,
) -> Result<(bool, Option<compact::Digest>)> {
    let (sid, bid) = (s.session_id.as_str(), bot_id.as_str());
    let row = db
        .query_row(
            "SELECT source_through_seq, workspace_generation, digest_json, summary_chars
             FROM speculative_compactions WHERE session_id=?1 AND bot_id=?2",
            params![sid, bid],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((src_seq, ws_gen, digest_json, summary_chars)) = row else {
        return Ok((false, None));
    };
    let ok = focus_hint.is_none()
        && src_seq == s.last_seq.get() as i64
        && ws_gen == workspace_generation(db, s)?
        && summary_chars >= 0
        && (summary_chars as u64) < transcript.size();
    let parsed = ok
        .then(|| decode::<compact::Digest>(digest_json).ok())
        .flatten()
        .filter(|d| d.shrinks(transcript.size()));
    Ok((true, parsed))
}

pub(super) fn delete_bot_row(
    db: &Connection,
    session_id: &SessionId,
    bot_id: &BotId,
) -> Result<()> {
    db.execute(
        "DELETE FROM speculative_compactions WHERE session_id=?1 AND bot_id=?2",
        params![session_id.as_str(), bot_id.as_str()],
    )?;
    Ok(())
}

/// Activates a persisted speculative compaction in a single `IMMEDIATE` tx (`< 5ms`, 0 LLM).
pub fn try_activate_tx(
    db: &mut Connection,
    session_id: &SessionId,
    bot_id: &BotId,
    focus_hint: Option<&str>,
) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let s = SessionSummary::get(&tx, session_id)?;
    let transcript = compact::read(&tx, &s, bot_id, s.last_seq.get(), false)?;
    let hit = try_activate(&tx, &s, bot_id, &transcript, focus_hint)?;
    tx.commit()?;
    Ok(hit)
}

/// Core 4-condition atomic activation check (caller holds an `IMMEDIATE` transaction).
pub(super) fn try_activate(
    db: &Connection,
    s: &SessionSummary,
    bot_id: &BotId,
    transcript: &compact::Transcript,
    focus_hint: Option<&str>,
) -> Result<bool> {
    let (existed, parsed) = validate_candidate(db, s, bot_id, transcript, focus_hint)?;
    if !existed {
        return Ok(false);
    }
    delete_bot_row(db, &s.session_id, bot_id)?;
    let Some(digest) = parsed else {
        return Ok(false);
    };
    compact::save(db, s, bot_id, s.last_seq.get(), &digest)?;
    Ok(true)
}

pub fn invalidate_session(db: &Connection, session_id: &SessionId) -> Result<usize> {
    Ok(db.execute(
        "DELETE FROM speculative_compactions WHERE session_id=?",
        [session_id.as_str()],
    )?)
}
