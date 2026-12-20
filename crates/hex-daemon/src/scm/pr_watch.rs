//! Scoped PR watch state machine (`INV-ADE-28`) reusing `TriggerScheduler` and `ScopedQuotaGate`.
//!
//! Commits dedupe record, cursor, and `PrWatchWakeIntent` (with `watch_generation`) inside one
//! SQLite transaction BEFORE touching `TriggerScheduler`; post-commit delivery re-verifies live
//! generation and `head_sha` before idempotent submission.

pub use crate::scm::github::{QuotaReservation, QuotaSettlement, ScopedEtagCache, ScopedQuotaGate};
use crate::scm::github::{
    core_session_id, hosts_compatible, is_check_run_green, uuid_v7_from_bytes,
};
use crate::{Error, Result};
use hex_core::{
    ContentDigest, LogicalTime, SecretRedactor, Trigger, TriggerDecision, TriggerScheduler,
    TriggerSource, TriggerTarget, scm_worktree::AccountScope, sha256,
};
use hex_protocol::{
    CheckRunConclusion, CheckRunStatus, GitRemoteInfo, MAX_GITHUB_AUTO_FIX_ATTEMPTS,
    ScmAccountScope, SessionId,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const KIND_WATCH: &str = "PrWatchBinding";
const KIND_EVENT: &str = "PrWatchEvent";
const KIND_WAKE: &str = "PrWatchWake";
const MAX_STALE_HEADS: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterPrWatchRequest {
    pub session_id: SessionId,
    pub account_scope: ScmAccountScope,
    pub remote: GitRemoteInfo,
    pub repository_id: u64,
    pub pr_number: u64,
    pub auto_fix_max_attempts: u8,
    pub now_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrWatchBinding {
    pub watch_id: String,
    pub session_id: SessionId,
    pub account_scope: ScmAccountScope,
    pub remote: GitRemoteInfo,
    pub repository: String,
    pub repository_id: u64,
    pub pr_number: u64,
    pub watch_generation: u64,
    pub auto_fix_max_attempts: u8,
    pub auto_fix_attempts_used: u8,
    pub current_head_sha: Option<String>,
    pub head_ordinal: u64,
    pub stale_heads: BTreeSet<String>,
    pub cursor: Option<String>,
    pub cancelled: bool,
    pub updated_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrWatchEvent {
    pub watch_id: String,
    pub watch_generation: u64,
    pub repository_id: u64,
    pub pr_number: u64,
    pub head_sha: String,
    pub head_ordinal: u64,
    pub event_type: String,
    pub stable_event_version: String,
    pub check_status: CheckRunStatus,
    pub check_conclusion: Option<CheckRunConclusion>,
    pub now_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrWatchWakeIntent {
    pub wake_id: String,
    pub watch_id: String,
    pub watch_generation: u64,
    pub session_id: SessionId,
    pub repository_id: u64,
    pub pr_number: u64,
    pub head_sha: String,
    pub event_type: String,
    pub stable_event_version: String,
    pub attempt_number: u8,
    pub created_at_ms: u64,
    #[serde(default)]
    pub dispatched: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchEventOutcome {
    WakeEnqueued { wake_id: String, attempt_number: u8 },
    Coalesced,
    Deduplicated,
    IgnoredPending,
    IgnoredStaleHead,
    IgnoredCancelled,
    IgnoredGreen,
    IgnoredMaxAttemptsReached,
    RejectedMismatch,
}

pub fn init_watch_storage(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS wire_records(
         kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));",
    )?;
    Ok(())
}

pub fn register_watch_in_tx(
    db: &Connection,
    req: RegisterPrWatchRequest,
) -> Result<PrWatchBinding> {
    let invalid = req.pr_number == 0
        || req.repository_id == 0
        || req.auto_fix_max_attempts > MAX_GITHUB_AUTO_FIX_ATTEMPTS
        || !hosts_compatible(&req.account_scope.host, &req.remote.host);
    if invalid {
        return Err(Error::Invalid);
    }
    let norm = AccountScope::new(&req.account_scope.host, &req.account_scope.account_id)
        .map_err(|_| Error::Invalid)?;
    let repository = format!("{}/{}", req.remote.owner, req.remote.repo);
    if SecretRedactor::new().inspect(&repository).is_err() {
        return Err(Error::Invalid);
    }
    let watch_key = format!(
        "pr-watch:{}:{}:{}:{}:{}",
        req.session_id.as_str(),
        norm.host(),
        norm.account_id(),
        req.repository_id,
        req.pr_number
    );
    let watch_id = sha256(watch_key.as_bytes()).to_hex();
    let watch_generation =
        load_watch(db, &watch_id)?.map_or(1, |b| b.watch_generation.saturating_add(1));
    let binding = PrWatchBinding {
        watch_id: watch_id.clone(),
        session_id: req.session_id,
        account_scope: ScmAccountScope {
            host: norm.host().to_owned(),
            account_id: norm.account_id().to_owned(),
        },
        remote: req.remote,
        repository,
        repository_id: req.repository_id,
        pr_number: req.pr_number,
        watch_generation,
        auto_fix_max_attempts: req.auto_fix_max_attempts,
        auto_fix_attempts_used: 0,
        current_head_sha: None,
        head_ordinal: 0,
        stale_heads: BTreeSet::new(),
        cursor: None,
        cancelled: false,
        updated_at_ms: req.now_ms,
    };
    save_record(db, KIND_WATCH, &watch_id, &binding)?;
    Ok(binding)
}

pub fn cancel_watch_in_tx(db: &Connection, watch_id: &str, now_ms: u64) -> Result<bool> {
    let Some(mut binding) = load_watch(db, watch_id)? else {
        return Ok(false);
    };
    binding.cancelled = true;
    binding.watch_generation = binding.watch_generation.saturating_add(1);
    binding.updated_at_ms = now_ms;
    save_record(db, KIND_WATCH, watch_id, &binding)?;
    Ok(true)
}

/// Phase 1 (pure SQLite tx, 0 `TriggerScheduler` calls): deduplicates, updates cursor/head, and
/// persists a `PrWatchWakeIntent` bound to `watch_generation`.
pub fn record_watch_event_in_tx(db: &Connection, ev: &PrWatchEvent) -> Result<WatchEventOutcome> {
    let invalid = ev.head_sha.trim().is_empty()
        || ev.event_type.trim().is_empty()
        || ev.stable_event_version.trim().is_empty();
    if invalid {
        return Err(Error::Invalid);
    }
    let Some(mut b) = load_watch(db, &ev.watch_id)? else {
        return Ok(WatchEventOutcome::RejectedMismatch);
    };
    if b.cancelled {
        return Ok(WatchEventOutcome::IgnoredCancelled);
    }
    let mismatch = b.watch_generation != ev.watch_generation
        || b.repository_id != ev.repository_id
        || b.pr_number != ev.pr_number;
    if mismatch {
        return Ok(WatchEventOutcome::RejectedMismatch);
    }
    if b.stale_heads.contains(&ev.head_sha) {
        return Ok(WatchEventOutcome::IgnoredStaleHead);
    }
    if b.current_head_sha.as_deref() != Some(ev.head_sha.as_str()) {
        if b.current_head_sha.is_some() && ev.head_ordinal < b.head_ordinal {
            return Ok(WatchEventOutcome::IgnoredStaleHead);
        }
        if let Some(old) = b.current_head_sha.replace(ev.head_sha.clone()) {
            if b.stale_heads.len() >= MAX_STALE_HEADS {
                b.stale_heads.pop_first();
            }
            b.stale_heads.insert(old);
        }
        b.head_ordinal = ev.head_ordinal.max(b.head_ordinal.saturating_add(1));
        b.auto_fix_attempts_used = 0;
    }
    if matches!(
        ev.check_status,
        CheckRunStatus::Queued | CheckRunStatus::InProgress
    ) {
        b.updated_at_ms = ev.now_ms;
        save_record(db, KIND_WATCH, &b.watch_id, &b)?;
        return Ok(WatchEventOutcome::IgnoredPending);
    }
    let dedupe_id = dedupe(&b.watch_id, b.watch_generation, &ev.head_sha, ev).to_hex();
    let seen: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM wire_records WHERE kind=?1 AND id=?2)",
        params![KIND_EVENT, &dedupe_id],
        |r| r.get(0),
    )?;
    if seen {
        return Ok(WatchEventOutcome::Deduplicated);
    }
    let non_actionable = is_check_run_green(ev.check_status, ev.check_conclusion)
        || matches!(
            ev.check_conclusion,
            Some(CheckRunConclusion::Neutral | CheckRunConclusion::Skipped)
        );
    let early = if non_actionable {
        Some(WatchEventOutcome::IgnoredGreen)
    } else if list_wake_intents(db, &b.watch_id)?.iter().any(|w| {
        !w.dispatched && w.watch_generation == b.watch_generation && w.head_sha == ev.head_sha
    }) {
        Some(WatchEventOutcome::Coalesced)
    } else if b.auto_fix_attempts_used >= b.auto_fix_max_attempts {
        Some(WatchEventOutcome::IgnoredMaxAttemptsReached)
    } else {
        None
    };
    if let Some(outcome) = early {
        b.cursor = Some(ev.stable_event_version.clone());
        b.updated_at_ms = ev.now_ms;
        save_record(db, KIND_EVENT, &dedupe_id, &ev.stable_event_version)?;
        save_record(db, KIND_WATCH, &b.watch_id, &b)?;
        return Ok(outcome);
    }
    b.auto_fix_attempts_used = b.auto_fix_attempts_used.saturating_add(1);
    b.cursor = Some(ev.stable_event_version.clone());
    b.updated_at_ms = ev.now_ms;
    let wake_id = uuid::Uuid::now_v7().to_string();
    let intent = PrWatchWakeIntent {
        wake_id: wake_id.clone(),
        watch_id: b.watch_id.clone(),
        watch_generation: b.watch_generation,
        session_id: b.session_id.clone(),
        repository_id: b.repository_id,
        pr_number: b.pr_number,
        head_sha: ev.head_sha.clone(),
        event_type: ev.event_type.clone(),
        stable_event_version: ev.stable_event_version.clone(),
        attempt_number: b.auto_fix_attempts_used,
        created_at_ms: ev.now_ms,
        dispatched: false,
    };
    save_record(db, KIND_EVENT, &dedupe_id, &ev.stable_event_version)?;
    save_record(db, KIND_WATCH, &b.watch_id, &b)?;
    save_record(db, KIND_WAKE, &wake_id, &intent)?;
    Ok(WatchEventOutcome::WakeEnqueued {
        wake_id,
        attempt_number: intent.attempt_number,
    })
}

/// Phase 2 (post-commit only): re-verifies live generation and `head_sha`, then idempotently
/// submits pending wake intents to `TriggerScheduler` and marks them dispatched.
pub fn dispatch_pending_wakes(
    db: &mut Connection,
    scheduler: &mut TriggerScheduler,
    watch_id: &str,
    now_ms: u64,
) -> Result<Vec<PrWatchWakeIntent>> {
    let mut delivered = Vec::new();
    for mut intent in list_wake_intents(db, watch_id)?
        .into_iter()
        .filter(|w| !w.dispatched)
    {
        let valid = load_watch(db, &intent.watch_id)?.is_some_and(|live| {
            !live.cancelled
                && live.watch_generation == intent.watch_generation
                && live.current_head_sha.as_deref() == Some(intent.head_sha.as_str())
        });
        if !valid {
            intent.dispatched = true;
            save_record(db, KIND_WAKE, &intent.wake_id, &intent)?;
            continue;
        }
        let trigger = build_trigger(&intent, now_ms);
        let decision = scheduler.submit(trigger, LogicalTime::new(now_ms));
        match decision {
            TriggerDecision::RejectedDepthExceeded { .. }
            | TriggerDecision::RejectedDuplicateTriggerId { .. } => return Err(Error::Denied),
            TriggerDecision::Coalesced { .. } => {
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                if let Some(mut cur) = load_watch(&tx, &intent.watch_id)?
                    && cur.watch_generation == intent.watch_generation
                    && cur.current_head_sha.as_deref() == Some(intent.head_sha.as_str())
                {
                    cur.auto_fix_attempts_used = cur.auto_fix_attempts_used.saturating_sub(1);
                    save_record(&tx, KIND_WATCH, &cur.watch_id, &cur)?;
                }
                intent.dispatched = true;
                save_record(&tx, KIND_WAKE, &intent.wake_id, &intent)?;
                tx.commit()?;
            }
            TriggerDecision::Enqueued { .. } | TriggerDecision::DeduplicatedReplay { .. } => {
                intent.dispatched = true;
                save_record(db, KIND_WAKE, &intent.wake_id, &intent)?;
                if matches!(decision, TriggerDecision::Enqueued { .. }) {
                    delivered.push(intent);
                }
            }
        }
    }
    Ok(delivered)
}

/// Commits event persistence in an `IMMEDIATE` transaction first, then dispatches pending wakes.
pub fn ingest_watch_event_and_dispatch(
    db: &mut Connection,
    scheduler: &mut TriggerScheduler,
    event: &PrWatchEvent,
) -> Result<WatchEventOutcome> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let outcome = record_watch_event_in_tx(&tx, event)?;
    tx.commit()?;
    if matches!(outcome, WatchEventOutcome::WakeEnqueued { .. })
        && dispatch_pending_wakes(db, scheduler, &event.watch_id, event.now_ms)?.is_empty()
    {
        return Ok(WatchEventOutcome::Coalesced);
    }
    Ok(outcome)
}

/// Recovers all undispatched wake intents across daemon restart idempotently (`INV-ADE-28`).
pub fn recover_pending_wakes(
    db: &mut Connection,
    scheduler: &mut TriggerScheduler,
    now_ms: u64,
) -> Result<Vec<PrWatchWakeIntent>> {
    let ids: BTreeSet<String> = load_wakes(db, None)?
        .into_iter()
        .filter(|w| !w.dispatched)
        .map(|w| w.watch_id)
        .collect();
    let mut out = Vec::new();
    for wid in ids {
        out.extend(dispatch_pending_wakes(db, scheduler, &wid, now_ms)?);
    }
    Ok(out)
}

pub fn list_wake_intents(db: &Connection, watch_id: &str) -> Result<Vec<PrWatchWakeIntent>> {
    load_wakes(db, Some(watch_id))
}

fn load_wakes(db: &Connection, only: Option<&str>) -> Result<Vec<PrWatchWakeIntent>> {
    let mut stmt = db.prepare("SELECT body FROM wire_records WHERE kind=?1 ORDER BY rowid ASC")?;
    let mut out = Vec::new();
    for row in stmt.query_map([KIND_WAKE], |r| r.get::<_, String>(0))? {
        let w: PrWatchWakeIntent = serde_json::from_str(&row?).map_err(|_| Error::Invalid)?;
        if only.is_none_or(|id| w.watch_id == id) {
            out.push(w);
        }
    }
    Ok(out)
}

pub fn load_watch(db: &Connection, watch_id: &str) -> Result<Option<PrWatchBinding>> {
    db.query_row(
        "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
        params![KIND_WATCH, watch_id],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(|raw| serde_json::from_str(&raw).map_err(|_| Error::Invalid))
    .transpose()
}

fn save_record<T: Serialize>(db: &Connection, kind: &str, id: &str, value: &T) -> Result<()> {
    let body = serde_json::to_string(value).map_err(|_| Error::Invalid)?;
    db.execute(
        "INSERT INTO wire_records(kind,id,body) VALUES(?1,?2,?3)
         ON CONFLICT(kind,id) DO UPDATE SET body=excluded.body",
        params![kind, id, body],
    )?;
    Ok(())
}

fn build_trigger(i: &PrWatchWakeIntent, now_ms: u64) -> Trigger {
    let tid = uuid_v7_from_bytes(uuid::Uuid::now_v7().into_bytes());
    let key = format!(
        "pr-watch:{}:{}:{}",
        i.repository_id, i.pr_number, i.head_sha
    );
    let replay_key = dedupe_parts(
        &i.watch_id,
        i.watch_generation,
        &i.head_sha,
        &i.event_type,
        &i.stable_event_version,
    );
    Trigger {
        trigger_id: tid,
        root_trigger_id: tid,
        source: TriggerSource::RepoEvent,
        target: TriggerTarget::ExistingSession(core_session_id(&i.session_id)),
        replay_key,
        coalesce_key: Some(key),
        depth: 0,
        received_at: LogicalTime::new(now_ms),
    }
}

fn dedupe(wid: &str, generation: u64, sha: &str, ev: &PrWatchEvent) -> ContentDigest {
    dedupe_parts(
        wid,
        generation,
        sha,
        &ev.event_type,
        &ev.stable_event_version,
    )
}

fn dedupe_parts(wid: &str, generation: u64, sha: &str, kind: &str, ver: &str) -> ContentDigest {
    sha256(format!("{wid}\0{generation}\0{sha}\0{kind}\0{ver}").as_bytes())
}
