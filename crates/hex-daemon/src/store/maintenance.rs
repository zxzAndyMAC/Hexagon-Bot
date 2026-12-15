//! Event-triggered SQLite incremental vacuum (<= 10% duty cycle) and bounded
//! idle migration for small legacy (`auto_vacuum == 0`) databases.
use crate::{Result, store::actor::Actor};
use rusqlite::Connection;
use std::time::{Duration, Instant};

pub const FREELIST_START_THRESHOLD: u64 = 64;
pub const FREELIST_STOP_THRESHOLD: u64 = 16;
pub const PAGES_PER_BATCH: u32 = 4;
pub const MAX_BATCHES_PER_ROUND: usize = 64;
pub const MAX_IDLE_MIGRATION_BYTES: u64 = 32 * 1024 * 1024;
pub const IDLE_MIGRATION_DELAY: Duration = Duration::from_secs(30);
pub const MIN_BATCH_COOLDOWN: Duration = Duration::from_millis(2);

#[derive(Default)]
pub struct MaintenanceState {
    idle_since: Option<Instant>,
    idle_migration_attempted: bool,
    next_batch_at: Option<Instant>,
    batches_in_round: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReclaimReport {
    pub batches_run: usize,
    pub freelist_before: u64,
    pub freelist_after: u64,
    pub last_cooldown: Duration,
}

#[must_use]
pub fn batch_cooldown(d: Duration) -> Duration {
    MIN_BATCH_COOLDOWN.max(d.saturating_mul(9))
}
fn pragma_i64(db: &Connection, sql: &str) -> Result<i64> {
    Ok(db.query_row(sql, [], |r| r.get(0))?)
}
pub fn vacuum_status(actor: &Actor) -> Result<(i64, u64)> {
    actor.call(|db| {
        Ok((
            pragma_i64(db, "PRAGMA auto_vacuum")?,
            pragma_i64(db, "PRAGMA freelist_count")?.max(0) as u64,
        ))
    })
}

pub fn step_incremental_batch(
    actor: &Actor,
    min_free: u64,
    active_turns: bool,
) -> Result<Option<(u64, u64, Duration)>> {
    if !actor.incremental_vacuum_enabled() || active_turns || !actor.is_queue_idle() {
        return Ok(None);
    }
    let res = actor.call(move |db| {
        if pragma_i64(db, "PRAGMA auto_vacuum")? != 2 {
            return Ok(Err(()));
        }
        let before = pragma_i64(db, "PRAGMA freelist_count")?.max(0) as u64;
        if before < min_free {
            return Ok(Ok(None));
        }
        let t0 = Instant::now();
        let mut s = db.prepare(&format!("PRAGMA incremental_vacuum({PAGES_PER_BATCH})"))?;
        let _ = s.query_map([], |_| Ok(()))?.count();
        let cd = batch_cooldown(t0.elapsed());
        let after = pragma_i64(db, "PRAGMA freelist_count")?.max(0) as u64;
        Ok(Ok(Some((before, after, cd))))
    })?;
    match res {
        Err(()) => {
            actor.set_incremental_vacuum_enabled(false);
            Ok(None)
        }
        Ok(step) => Ok(step),
    }
}

pub fn run_reclaim_round(
    actor: &Actor,
    active_turns: impl Fn() -> bool,
    sleep_fn: impl Fn(Duration),
) -> Result<ReclaimReport> {
    let mut r = ReclaimReport::default();
    for batch in 0..MAX_BATCHES_PER_ROUND {
        let min = if batch == 0 {
            FREELIST_START_THRESHOLD
        } else {
            FREELIST_STOP_THRESHOLD
        };
        let Some((b, a, cd)) = step_incremental_batch(actor, min, active_turns())? else {
            break;
        };
        if batch == 0 {
            r.freelist_before = b;
        }
        r.batches_run += 1;
        r.freelist_after = a;
        r.last_cooldown = cd;
        if a < FREELIST_STOP_THRESHOLD || a >= b || active_turns() || !actor.is_queue_idle() {
            break;
        }
        sleep_fn(cd);
    }
    Ok(r)
}

pub fn maybe_idle_migrate(
    state: &mut MaintenanceState,
    actor: &Actor,
    active_turns: bool,
    now: Instant,
) -> Result<bool> {
    if actor.incremental_vacuum_enabled() || state.idle_migration_attempted {
        return Ok(false);
    }
    if active_turns {
        state.idle_since = None;
        return Ok(false);
    }
    if now.duration_since(*state.idle_since.get_or_insert(now)) < IDLE_MIGRATION_DELAY {
        return Ok(false);
    }
    state.idle_migration_attempted = true;
    let size = std::fs::metadata(actor.db_path()).map_or(u64::MAX, |m| m.len());
    if size > MAX_IDLE_MIGRATION_BYTES || !actor.is_queue_idle() {
        return Ok(false);
    }
    let switched = actor.call(|db| match pragma_i64(db, "PRAGMA auto_vacuum")? {
        2 => Ok(true),
        0 => {
            db.execute_batch("PRAGMA auto_vacuum = INCREMENTAL; VACUUM;")?;
            Ok(pragma_i64(db, "PRAGMA auto_vacuum")? == 2)
        }
        _ => Ok(false),
    })?;
    if switched {
        actor.set_incremental_vacuum_enabled(true);
    }
    Ok(switched)
}

pub fn tick(
    state: &mut MaintenanceState,
    actor: &Actor,
    active_turns: bool,
    now: Instant,
) -> Result<()> {
    if active_turns {
        state.idle_since = None;
        state.batches_in_round = 0;
        state.next_batch_at = None;
        return Ok(());
    }
    let _ = maybe_idle_migrate(state, actor, false, now)?;
    if !actor.reclaim_pending() || state.next_batch_at.is_some_and(|at| now < at) {
        return Ok(());
    }
    let min = if state.batches_in_round == 0 {
        FREELIST_START_THRESHOLD
    } else {
        FREELIST_STOP_THRESHOLD
    };
    match step_incremental_batch(actor, min, false)? {
        Some((b, a, cd))
            if a >= FREELIST_STOP_THRESHOLD
                && a < b
                && state.batches_in_round + 1 < MAX_BATCHES_PER_ROUND =>
        {
            state.batches_in_round += 1;
            state.next_batch_at = Some(Instant::now() + cd);
        }
        _ => {
            actor.clear_reclaim_pending();
            state.batches_in_round = 0;
            state.next_batch_at = None;
        }
    }
    Ok(())
}
