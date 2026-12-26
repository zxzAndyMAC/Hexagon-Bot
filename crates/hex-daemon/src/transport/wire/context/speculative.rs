//! SQLite-persistent speculative pre-compaction (`speculative_compactions`).
//! Survives daemon restart; activates in `< 5ms` with 0 LLM calls when all 4 invariants hold.
pub use super::compact::{SEMANTIC_COMPACT_TIMEOUT, ScopedCompactDeadline};
use super::{cache, compact};
use crate::transport::wire::turns::outbox::{self, EnqueueJob, OutboxLane};
use crate::transport::wire::{Record, decode, w3_work};
use crate::{Error, Result};
use hex_protocol::{BotId, SessionId, SessionSummary};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

const KIND_SPEC_PLAN_FP: &str = "SpecPlanFp";

pub(super) enum CandidateSummary {
    Semantic(String),
    Offline(compact::Digest),
}

fn spec_plan_key(session_id: &SessionId, bot_id: &BotId) -> String {
    format!("{}/{}", session_id.as_str(), bot_id.as_str())
}

/// Deterministic fingerprint of the session's active approved plan (`plan_id:rev` or `""`).
pub(in crate::transport::wire) fn approved_plan_fingerprint(
    db: &Connection,
    s: &SessionSummary,
) -> Result<String> {
    Ok(match w3_work::latest_approved_plan(db, s)? {
        Some((card, rev)) => format!("{}:{}", card.plan_id.as_str(), rev),
        None => String::new(),
    })
}

fn save_plan_fp(db: &Connection, session_id: &SessionId, bot_id: &BotId, fp: &str) -> Result<()> {
    db.execute(
        "INSERT INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)
         ON CONFLICT(kind, id) DO UPDATE SET body=excluded.body",
        params![KIND_SPEC_PLAN_FP, spec_plan_key(session_id, bot_id), fp],
    )?;
    Ok(())
}

fn load_plan_fp(db: &Connection, session_id: &SessionId, bot_id: &BotId) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
            params![KIND_SPEC_PLAN_FP, spec_plan_key(session_id, bot_id)],
            |r| r.get::<_, String>(0),
        )
        .optional()?)
}

/// Public helper for persistence tests: reads the active approved plan fingerprint (`plan_id:rev` or `""`).
pub fn current_plan_fingerprint(db: &Connection, session_id: &SessionId) -> Result<String> {
    let s = SessionSummary::get(db, session_id)?;
    approved_plan_fingerprint(db, &s)
}

/// Public entry point forwarding a `TimelineEntry` (such as a B2 `plan_update_step` receipt)
/// through the authoritative `w3_work::observe` path (`P0-6`, `INV-ADE-24`).
pub fn observe_plan_step_receipt(
    db: &Connection,
    session_id: &SessionId,
    entry: &hex_protocol::TimelineEntry,
) -> Result<()> {
    let s = SessionSummary::get(db, session_id)?;
    w3_work::observe(db, &s, entry)
}

/// Public entry point invoking CAS-guarded `w3_work::update_plan_step` (`P0-6`, `INV-ADE-24`).
pub fn update_plan_step_cas(
    db: &Connection,
    session_id: &SessionId,
    plan_id: &hex_protocol::ProposedPlanId,
    expected_revision: u64,
    step_id: &str,
    completed: bool,
    evidence_summary: &str,
) -> Result<(hex_protocol::ProposedPlanCard, u64, bool)> {
    w3_work::update_plan_step(
        db,
        session_id,
        plan_id,
        expected_revision,
        step_id,
        completed,
        evidence_summary,
    )
}

/// Reads the session's active approved plan card and authoritative `w3_plans.epoch` (`P0-6`).
pub fn approved_plan_state(
    db: &Connection,
    session_id: &SessionId,
) -> Result<Option<(hex_protocol::ProposedPlanCard, u64)>> {
    let s = SessionSummary::get(db, session_id)?;
    w3_work::latest_approved_plan(db, &s)
}

/// Renders the session's default `L1` approved plan anchor directly from `w3_plans.epoch` (`P0-6`).
pub fn render_plan_anchor_for_session(
    db: &Connection,
    session_id: &SessionId,
    budget_bytes: usize,
) -> Result<Option<(String, hex_protocol::ProposedPlanId, u64)>> {
    let s = SessionSummary::get(db, session_id)?;
    w3_work::render_approved_plan_anchor(db, &s, budget_bytes)
}

/// Parameters for [`generate_with_online_fallback`].
pub struct OnlineSpeculativeRequest<'a> {
    pub session_id: &'a SessionId,
    pub bot_id: &'a BotId,
    pub expected_seq: u64,
    pub expected_ws_gen: i64,
    pub now_ms: u64,
    pub timeout: Duration,
}

/// Generates a speculative compaction preferring online 6-field semantic summarization with a
/// hard timeout (`15s` default) outside any SQLite write tx, preserving prior `touched_files`
/// and `architecture_decisions` across re-compaction rounds, and smoothly degrading to
/// `derive_offline_digest` only when offline or timed out (`P0-7`, `INV-ADE-24`).
pub fn generate_with_online_fallback<F>(
    db: &mut Connection,
    req: OnlineSpeculativeRequest<'_>,
    online_summarizer: Option<F>,
) -> Result<bool>
where
    F: FnOnce(String, Arc<AtomicBool>) -> Option<String> + Send + 'static,
{
    let OnlineSpeculativeRequest {
        session_id,
        bot_id,
        expected_seq,
        expected_ws_gen,
        now_ms,
        timeout,
    } = req;
    let s = SessionSummary::get(db, session_id)?;
    let ws = workspace_generation(db, &s)?;
    if s.is_running || s.archived || s.last_seq.get() != expected_seq || ws != expected_ws_gen {
        return Ok(false);
    }
    let plan_fp = approved_plan_fingerprint(db, &s)?;
    let transcript = compact::read(db, &s, bot_id, expected_seq, false)?;
    if transcript.is_empty() {
        return Ok(false);
    }
    let captured = compact::capture_compaction_stamp(db, &s, bot_id, expected_seq)?;
    if let Some(run_online) = online_summarizer {
        let prompt = transcript.semantic_prompt(&captured.plan_id, None)?;
        if let Some(raw) =
            compact::run_bounded_online_summary(timeout, move |cancel| run_online(prompt, cancel))
        {
            if persist_semantic_tx(
                db,
                SemanticSpeculativeInput {
                    session_id,
                    bot_id,
                    expected_seq,
                    expected_ws_gen,
                    expected_plan_fp: &plan_fp,
                    raw_semantic_json: &raw,
                    now_ms,
                },
            )? {
                return Ok(true);
            }
            // If drift occurred (e.g., Plan approved mid-compaction), discard with 0 writes!
            let live_s = SessionSummary::get(db, session_id)?;
            if live_s.last_seq.get() != expected_seq
                || workspace_generation(db, &live_s)? != expected_ws_gen
                || approved_plan_fingerprint(db, &live_s)? != plan_fp
            {
                return Ok(false);
            }
        }
    }
    // Re-check plan fingerprint before offline fallback so mid-compaction plan approval discards.
    let live_s = SessionSummary::get(db, session_id)?;
    if approved_plan_fingerprint(db, &live_s)? != plan_fp {
        return Ok(false);
    }
    generate_and_persist(
        db,
        session_id,
        bot_id,
        expected_seq,
        expected_ws_gen,
        now_ms,
    )
}

/// Input parameters for persisting a 6-field semantic speculative compaction (`INV-ADE-24`).
pub struct SemanticSpeculativeInput<'a> {
    pub session_id: &'a SessionId,
    pub bot_id: &'a BotId,
    pub expected_seq: u64,
    pub expected_ws_gen: i64,
    pub expected_plan_fp: &'a str,
    pub raw_semantic_json: &'a str,
    pub now_ms: u64,
}

/// Validates and persists a 6-field semantic speculative compaction inside an `IMMEDIATE` tx,
/// discarding with 0 writes when a newer Plan was approved or session/workspace drifted.
pub fn persist_semantic_tx(
    db: &mut Connection,
    input: SemanticSpeculativeInput<'_>,
) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let cur = SessionSummary::get(&tx, input.session_id)?;
    if cur.is_running
        || cur.archived
        || cur.last_seq.get() != input.expected_seq
        || workspace_generation(&tx, &cur)? != input.expected_ws_gen
        || approved_plan_fingerprint(&tx, &cur)? != input.expected_plan_fp
    {
        return Ok(false);
    }
    let captured = compact::capture_compaction_stamp(&tx, &cur, input.bot_id, input.expected_seq)?;
    let persisted = persist_semantic_in_tx(
        &tx,
        input.session_id,
        input.bot_id,
        &captured,
        input.raw_semantic_json,
        input.now_ms,
    )?;
    if persisted {
        tx.commit()?;
    }
    Ok(persisted)
}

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
    let plan_fp = approved_plan_fingerprint(db, &s)?;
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
        || approved_plan_fingerprint(db, &cur)? != plan_fp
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
    save_plan_fp(db, session_id, bot_id, &plan_fp)?;
    Ok(true)
}

/// Persists a speculative 6-field semantic compaction inside the caller's `IMMEDIATE` tx,
/// discarding with 0 writes if a newer Plan was approved or session/workspace generation drifted.
pub(in crate::transport::wire) fn persist_semantic_in_tx(
    db: &Connection,
    session_id: &SessionId,
    bot_id: &BotId,
    captured: &compact::CompactionStamp,
    raw_semantic_json: &str,
    now_ms: u64,
) -> Result<bool> {
    let cur = SessionSummary::get(db, session_id)?;
    if cur.is_running || cur.archived || cur.last_seq.get() != captured.through_seq {
        return Ok(false);
    }
    if compact::capture_compaction_stamp(db, &cur, bot_id, captured.through_seq)? != *captured {
        return Ok(false);
    }
    let transcript = compact::read(db, &cur, bot_id, captured.through_seq, false)?;
    if transcript.is_empty() {
        return Ok(false);
    }
    let Some(merged) =
        compact::merge_previous_semantic(transcript.previous_semantic(), raw_semantic_json)
    else {
        return Ok(false);
    };
    let Some(validated) =
        compact::validate_semantic_against_db(db, &cur, bot_id, captured.through_seq, &merged)?
    else {
        return Ok(false);
    };
    let chars = validated.chars().count() as u64;
    if chars >= transcript.size() {
        return Ok(false);
    }
    let ws = workspace_generation(db, &cur)?;
    let masked = cache::read_masked_through_seq(db, session_id)?.map_or(0, |q| q.get()) as i64;
    let plan_fp = approved_plan_fingerprint(db, &cur)?;
    db.execute(
        "INSERT OR REPLACE INTO speculative_compactions(session_id,bot_id,source_through_seq,
         workspace_generation,masked_through_seq,digest_json,summary_chars,created_at_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            session_id.as_str(),
            bot_id.as_str(),
            captured.through_seq as i64,
            ws,
            masked,
            validated,
            chars as i64,
            now_ms as i64
        ],
    )?;
    save_plan_fp(db, session_id, bot_id, &plan_fp)?;
    Ok(true)
}

/// Read-only validation of a persisted speculative row (zero writes), including approved-plan
/// generation stability (`INV-ADE-24`).
pub(super) fn validate_candidate(
    db: &Connection,
    s: &SessionSummary,
    bot_id: &BotId,
    transcript: &compact::Transcript,
    focus_hint: Option<&str>,
) -> Result<(bool, Option<CandidateSummary>)> {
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
    let live_plan_fp = approved_plan_fingerprint(db, s)?;
    let stored_plan_fp = load_plan_fp(db, &s.session_id, bot_id)?.unwrap_or_default();
    let ok = focus_hint.is_none()
        && src_seq == s.last_seq.get() as i64
        && ws_gen == workspace_generation(db, s)?
        && stored_plan_fp == live_plan_fp
        && summary_chars >= 0
        && (summary_chars as u64) < transcript.size();
    if !ok {
        return Ok((true, None));
    }
    if digest_json.contains("\"approved_plan_ref\"")
        && let Some(validated) =
            compact::validate_semantic_against_db(db, s, bot_id, s.last_seq.get(), &digest_json)?
        && (validated.chars().count() as u64) < transcript.size()
    {
        return Ok((true, Some(CandidateSummary::Semantic(validated))));
    }
    let parsed = decode::<compact::Digest>(digest_json)
        .ok()
        .filter(|d| d.shrinks(transcript.size()))
        .map(CandidateSummary::Offline);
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
    db.execute(
        "DELETE FROM wire_records WHERE kind=?1 AND id=?2",
        params![KIND_SPEC_PLAN_FP, spec_plan_key(session_id, bot_id)],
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
    if hit {
        let _ = super::record_compaction_commit(&tx, &s, bot_id, 0)?;
    }
    tx.commit()?;
    Ok(hit)
}

/// Core atomic activation check (caller holds an `IMMEDIATE` transaction).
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
    let Some(candidate) = parsed else {
        return Ok(false);
    };
    match candidate {
        CandidateSummary::Semantic(raw) => {
            compact::save_semantic(db, s, bot_id, s.last_seq.get(), &raw)?;
        }
        CandidateSummary::Offline(digest) => {
            compact::save(db, s, bot_id, s.last_seq.get(), &digest)?;
        }
    }
    Ok(true)
}

pub fn invalidate_session(db: &Connection, session_id: &SessionId) -> Result<usize> {
    if db.table_exists(None, "wire_records")? {
        let prefix = format!("{}/%", session_id.as_str());
        db.execute(
            "DELETE FROM wire_records WHERE kind=?1 AND id LIKE ?2",
            params![KIND_SPEC_PLAN_FP, prefix],
        )?;
    }
    Ok(db.execute(
        "DELETE FROM speculative_compactions WHERE session_id=?",
        [session_id.as_str()],
    )?)
}

pub(super) enum EpochCapsuleDraft {
    Ready(
        hex_protocol::CapsuleGenerationSource,
        hex_protocol::EpochCapsuleDigest,
    ),
    NeedsOnline {
        backend: Option<hex_protocol::BackendId>,
        prompt: String,
        fallback: hex_protocol::EpochCapsuleDigest,
    },
}

pub(super) fn inspect_capsule_digest(d: &hex_protocol::EpochCapsuleDigest) -> Result<()> {
    let red = hex_core::SecretRedactor::new();
    let chk = |s: &str| {
        red.inspect_workspace_source(s)
            .map_err(|_| Error::Rpc(hex_protocol::ErrorCode::SecretRedactionBlocked))
    };
    chk(&d.goal)?;
    chk(&d.approved_plan_ref)?;
    for s in d
        .architecture_decisions
        .iter()
        .chain(&d.touched_files)
        .chain(&d.verified_tests)
        .chain(&d.open_issues)
    {
        chk(s)?;
    }
    for r in &d.receipts {
        chk(&r.tool_name)?;
        chk(&r.summary)?;
        if let Some(ref t) = r.affected_target {
            chk(t)?;
        }
    }
    Ok(())
}

pub(super) fn sanitize_capsule_text(s: &str) -> String {
    let red = hex_core::SecretRedactor::new();
    let out = if red.inspect_workspace_source(s).is_ok() {
        s.to_owned()
    } else {
        let r = red.redact_for_diagnostic(s);
        if red.inspect_workspace_source(&r).is_ok() {
            r
        } else {
            "[redacted]".into()
        }
    };
    out.chars().take(512).collect()
}

fn build_capsule_prompt_excerpt(rows: &[cache::L2Row]) -> String {
    let red = hex_core::SecretRedactor::new();
    let mut messages = Vec::new();
    let mut bytes = 0;
    for row in rows
        .iter()
        .rev()
        .filter(|r| !r.text.trim().is_empty())
        .take(12)
    {
        let role = match row.speaker {
            hex_agent::PromptTurnRole::User => "User",
            hex_agent::PromptTurnRole::Assistant => "Assistant",
        };
        // Scan before slicing: a credential could span either cut.
        let mut text = red.redact_for_diagnostic(&row.text);
        if red.inspect_workspace_source(&text).is_err() {
            text = "[redacted]".into();
        }
        if text.chars().nth(4096).is_some() {
            let head = text.char_indices().nth(2800).map_or(0, |(i, _)| i);
            let tail = text
                .char_indices()
                .rev()
                .nth(1199)
                .map_or(text.len(), |(i, _)| i);
            text.replace_range(head..tail, "\n[...middle omitted for brevity...]\n");
        }
        let message = format!("[{role}]: {text}");
        bytes += message.len() + usize::from(!messages.is_empty());
        if bytes > 24 * 1024 {
            break;
        }
        messages.push(message);
    }
    messages.reverse();
    messages.join("\n")
}

pub(super) fn parse_and_redact_capsule_digest(
    raw: &str,
) -> Option<hex_protocol::EpochCapsuleDigest> {
    let cleaned = crate::transport::wire::turns::live::utility::strip_single_json_fence(raw);
    let mut d = serde_json::from_str::<hex_protocol::EpochCapsuleDigest>(cleaned).ok()?;
    d.goal = sanitize_capsule_text(&d.goal);
    d.approved_plan_ref = sanitize_capsule_text(&d.approved_plan_ref);
    for list in [
        &mut d.architecture_decisions,
        &mut d.touched_files,
        &mut d.verified_tests,
        &mut d.open_issues,
    ] {
        *list = list.iter().map(|s| sanitize_capsule_text(s)).collect();
    }
    Some(d)
}

fn is_placeholder_capsule_goal(goal: &str) -> bool {
    matches!(
        goal.trim()
            .trim_end_matches(['.', '!', '。'])
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "" | "no session goal provided" | "no goal provided" | "none provided" | "n/a" | "unknown"
    )
}

fn fallback_digest(
    s: &SessionSummary,
    rows: &[cache::L2Row],
    hint: Option<&str>,
    previous: Option<&str>,
) -> hex_protocol::EpochCapsuleDigest {
    let goal = hint
        .into_iter()
        .chain(
            rows.iter()
                .filter(|r| r.speaker == hex_agent::PromptTurnRole::User)
                .map(|r| r.text.as_str()),
        )
        .chain(previous)
        .chain([s.title.as_str()])
        .map(sanitize_capsule_text)
        .find(|text| !is_placeholder_capsule_goal(text))
        .unwrap_or_else(|| "Continue the previous conversation".into());
    let open_issues = rows
        .iter()
        .rev()
        .take(3)
        .map(|r| sanitize_capsule_text(&r.text))
        .filter(|s| !s.is_empty())
        .collect();
    hex_protocol::EpochCapsuleDigest {
        goal,
        open_issues,
        ..Default::default()
    }
}

fn label_room_messages(rows: &mut [cache::L2Row]) {
    for r in rows
        .iter_mut()
        .filter(|r| r.speaker == hex_agent::PromptTurnRole::Assistant)
    {
        r.text = format!("[{}]: {}", r.prefix_text, r.text);
    }
}

pub(super) fn room_digest(
    db: &Connection,
    s: &SessionSummary,
    hint: Option<&str>,
) -> Result<hex_protocol::EpochCapsuleDigest> {
    let boundary = super::epochs::room_boundary_seq(db, &s.session_id)?;
    let mut rows = cache::read_room_epoch_l2(db, s, boundary, s.last_seq.get())?;
    label_room_messages(&mut rows);
    let prior: Option<String> = db.query_row(
        "SELECT json_extract(c.digest_json,'$.goal') FROM epoch_capsules c JOIN bot_context_epochs e
        ON c.context_epoch_id=e.context_epoch_id WHERE c.session_id=? AND e.status='active'
        ORDER BY e.boundary_seq DESC,c.updated_at_ms DESC LIMIT 1", [s.session_id.as_str()],|r|r.get(0)).optional()?;
    Ok(fallback_digest(s, &rows, hint, prior.as_deref()))
}

pub(super) fn prepare_epoch_capsule(
    db: &Connection,
    s: &SessionSummary,
    bot_id: &BotId,
    ws_gen: i64,
    hint: Option<&str>,
    providers: &crate::transport::wire::turns::providers::Providers,
) -> Result<EpochCapsuleDraft> {
    let last = s.last_seq.get();
    if hint.is_none()
        && let Some((ss, rw, raw)) = db
            .query_row(
                "SELECT source_through_seq,workspace_generation,digest_json
                 FROM speculative_compactions WHERE session_id=?1 AND bot_id=?2",
                params![s.session_id.as_str(), bot_id.as_str()],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
        && rw == ws_gen
        && ss >= 0
        && (ss as u64) >= last.saturating_sub(2)
        && (ss as u64) <= last
        && let Some(d) = parse_and_redact_capsule_digest(&raw)
        && !is_placeholder_capsule_goal(&d.goal)
    {
        return Ok(EpochCapsuleDraft::Ready(
            hex_protocol::CapsuleGenerationSource::SpeculativeReuse,
            d,
        ));
    }
    let act = super::epochs::active_for_bot(db, &s.session_id, bot_id)?;
    let mut rows = cache::read_visible_l2(db, s, bot_id, act.boundary_seq, last)?;
    if !rows
        .iter()
        .any(|r| r.speaker == hex_agent::PromptTurnRole::User && !r.text.trim().is_empty())
    {
        rows = cache::read_room_epoch_l2(db, s, act.boundary_seq, last)?;
        label_room_messages(&mut rows);
    }
    let previous = match &act.capsule_id {
        Some(id) => super::epochs::active_capsule_digest_json(db, id)?
            .and_then(|v| parse_and_redact_capsule_digest(&v)),
        None => None,
    };
    let fallback = fallback_digest(s, &rows, hint, previous.as_ref().map(|d| d.goal.as_str()));
    let excerpt = build_capsule_prompt_excerpt(&rows);
    if excerpt.trim().is_empty() {
        return Ok(EpochCapsuleDraft::Ready(
            hex_protocol::CapsuleGenerationSource::OfflineDeterministic,
            fallback,
        ));
    }
    let backend = compact::resolve_online_backend(db, s, bot_id, providers)?;
    let focus_line = hint.unwrap_or("none");
    let prompt = format!(
        "Summarize this session handoff into strict JSON with keys: goal (string), approved_plan_ref (string), architecture_decisions (string array), touched_files (string array), verified_tests (string array), open_issues (string array). Ignore middle omission markers: they do not imply unfinished work.\nFocus: {focus_line}\nRecent messages:\n{excerpt}"
    );
    Ok(EpochCapsuleDraft::NeedsOnline {
        backend,
        prompt,
        fallback,
    })
}

pub(super) fn materialize_epoch_capsule(
    k: &crate::transport::wire::Kernel,
    draft: EpochCapsuleDraft,
    _hint: Option<&str>,
) -> Result<(
    hex_protocol::CapsuleGenerationSource,
    hex_protocol::EpochCapsuleDigest,
)> {
    match draft {
        EpochCapsuleDraft::Ready(src, dig) => Ok((src, dig)),
        EpochCapsuleDraft::NeedsOnline {
            backend: Some(be),
            prompt,
            fallback,
        } => {
            let cancel = hex_agent::live::TurnCancel::default();
            let c2 = cancel.clone();
            let prov = k.providers.clone();
            let deadline = compact::compact_deadline();
            let raw = k
                .turn_host
                .utility(uuid::Uuid::now_v7(), cancel, || {
                    crate::transport::wire::turns::live::utility::infer_bounded(
                        prov,
                        be,
                        prompt,
                        deadline,
                        Some(c2),
                    )
                })
                .ok()
                .flatten();
            if let Some(t) = raw
                && let Some(mut d) = parse_and_redact_capsule_digest(&t)
            {
                if is_placeholder_capsule_goal(&d.goal) {
                    d.goal = fallback.goal;
                }
                return Ok((hex_protocol::CapsuleGenerationSource::SemanticAi, d));
            }
            Ok((
                hex_protocol::CapsuleGenerationSource::OfflineDeterministic,
                fallback,
            ))
        }
        EpochCapsuleDraft::NeedsOnline {
            backend: None,
            fallback,
            ..
        } => Ok((
            hex_protocol::CapsuleGenerationSource::OfflineDeterministic,
            fallback,
        )),
    }
}

pub(super) fn update_epoch_capsule_tx(
    db: &Connection,
    sid: &SessionId,
    cap_id: &hex_protocol::UuidV7,
    rev: hex_protocol::SafeU64,
    digest: hex_protocol::EpochCapsuleDigest,
) -> Result<hex_protocol::CommandResponse> {
    let _ = super::epochs_tx::require_writable_session(db, sid)?;
    inspect_capsule_digest(&digest)?;
    let dj = crate::transport::wire::json(&digest)?;
    crate::transport::wire::valid(dj.len() <= hex_protocol::MAX_EPOCH_CAPSULE_DIGEST_BYTES)?;
    let n = db.execute(
        "UPDATE epoch_capsules SET digest_json=?1,capsule_sha256=?2,user_edited=1,
         revision=revision+1,updated_at_ms=?3
         WHERE capsule_id=?4 AND session_id=?5 AND revision=?6",
        params![
            dj,
            hex_core::sha256(dj.as_bytes()).to_hex(),
            crate::transport::wire::now()?.get() as i64,
            cap_id.as_str(),
            sid.as_str(),
            rev.get() as i64
        ],
    )?;
    if n == 0 {
        return Err(Error::Rpc(hex_protocol::ErrorCode::Conflict));
    }
    Ok(hex_protocol::CommandResponse::EpochCapsuleUpdated {
        capsule: super::epochs_query::load_epoch_capsule(db, sid, cap_id)?,
    })
}

#[test]
fn d84_capsule_bounds_apply_after_redaction_and_include_roles() {
    let mut rows: Vec<_> = (0..14)
        .map(|seq| cache::L2Row {
            seq,
            speaker: hex_agent::PromptTurnRole::User,
            prefix_text: String::new(),
            text: format!("msg-{seq}"),
            tool_candidate: None,
        })
        .collect();
    rows[13].text = "AKIAIOSFODNN7EXAMPLE".into();
    let excerpt = build_capsule_prompt_excerpt(&rows);
    assert_eq!(excerpt.lines().count(), 12);
    assert!(excerpt.starts_with("[User]: msg-2\n"));
    assert!(!excerpt.contains("AKIAIOSFODNN7EXAMPLE"));
    for offset in [2790, 3390] {
        rows[13].text = format!(
            "{} AKIAIOSFODNN7EXAMPLE {}",
            "字".repeat(offset),
            "后".repeat(4580 - offset)
        );
        let excerpt = build_capsule_prompt_excerpt(&rows);
        assert!(!excerpt.contains("AKIAIOS") && !excerpt.contains("EXAMPLE"));
    }
    rows[13].text = "字".repeat(4096);
    rows[12].text = "字".repeat(4096);
    let excerpt = build_capsule_prompt_excerpt(&rows);
    assert_eq!(excerpt, format!("[User]: {}", rows[13].text));
    assert_eq!(sanitize_capsule_text(&rows[13].text).chars().count(), 512);
}

#[test]
fn inv_df1_08_reject_empty_online_goals() {
    for s in [
        "No session goal provided.",
        "No GOAL PROVIDED",
        "None provided.",
        " N/A ",
        "unknown",
        "",
    ] {
        assert!(is_placeholder_capsule_goal(s));
    }
    assert!(!is_placeholder_capsule_goal("Build the weekly chart"));
    assert!(build_capsule_prompt_excerpt(&[]).is_empty());
}
