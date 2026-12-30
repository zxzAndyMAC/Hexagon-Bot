//! Serialize refreshes and subscription commits on the same database actor.
//! Live dispatch reads only the bounded set of authoritative windows for a pool.
use super::*;
use crate::store::actor::Actor;
use rusqlite::TransactionBehavior;
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{Arc, LazyLock, Mutex, RwLock, Weak},
};

type Identity = (u64, u64);
type Pools = HashMap<Uuid, Option<Vec<QuotaWindow>>>;
type Registry = HashMap<Identity, Weak<Database>>;
static OPEN: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

pub(in crate::telemetry_store) struct Database {
    pub(in crate::telemetry_store) actor: Actor,
    pools: RwLock<Pools>,
}

fn identity(path: &Path) -> Result<Identity> {
    let m = path.symlink_metadata()?;
    if !m.is_file() {
        return Err(Error::Invalid);
    }
    Ok((m.dev(), m.ino()))
}

pub(in crate::telemetry_store) fn open(
    path: &Path,
    create: impl FnOnce() -> Result<Actor>,
) -> Result<Telemetry> {
    let prior = if path.try_exists()? {
        Some(identity(path)?)
    } else {
        None
    };
    if let Some(id) = prior
        && let Some(db) = OPEN
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(&id)
            .and_then(Weak::upgrade)
    {
        return Ok(Telemetry(db));
    }
    let actor = create()?;
    let id = identity(path)?;
    if prior.is_some_and(|old| old != id) {
        return Err(Error::Stale);
    }
    let pools = actor.call(restore)?;
    let candidate = Arc::new(Database {
        actor,
        pools: RwLock::new(pools),
    });
    // Concurrent openers converge before either can publish a write. No
    // registry lock spans SQLite work or the losing actor's shutdown.
    let mut open = OPEN.lock().map_err(|_| Error::Stopped)?;
    open.retain(|_, db| db.strong_count() != 0);
    if let Some(db) = open.get(&id).and_then(Weak::upgrade) {
        return Ok(Telemetry(db));
    }
    open.insert(id, Arc::downgrade(&candidate));
    Ok(Telemetry(candidate))
}

fn restore(db: &mut Connection) -> Result<Pools> {
    let tx = db.transaction()?;
    let at = clock()?;
    let mut ids = HashSet::new();
    for (table, key) in [
        ("subscription_windows", "pool_id"),
        ("subscription_samples", "pool"),
    ] {
        if exists(&tx, table)? {
            let mut stmt = tx.prepare(&format!(
                "SELECT DISTINCT {key} FROM {table} WHERE observed > ?"
            ))?;
            for id in stmt.query_map([at.saturating_sub(TTL) as i64], |r| r.get::<_, Uuid>(0))? {
                ids.insert(id?);
            }
        }
    }
    let mut pools = Pools::new();
    for pool in ids {
        publish(&mut pools, pool, read_windows(&tx, pool, at)?);
    }
    tx.commit()?;
    Ok(pools)
}

fn publish(pools: &mut Pools, pool: Uuid, mut windows: Vec<QuotaWindow>) {
    windows.retain(|w| w.trust_tier == QuotaTrustTier::Authoritative);
    if windows.is_empty() {
        pools.remove(&pool);
    } else {
        pools.insert(pool, Some(windows));
    }
}

fn modern(w: &QuotaWindow) -> bool {
    w.trust_tier == QuotaTrustTier::Authoritative && w.window_id != "legacy"
}

fn sample(windows: &[QuotaWindow], at: u64) -> Option<Subscription> {
    let fresh = windows.iter().filter(|w| current(w, at));
    let preferred = fresh.clone().any(modern);
    let eligible = fresh.filter(|w| !preferred || modern(w));
    let hard_skip = eligible
        .clone()
        .any(|w| w.enforcement == QuotaEnforcement::HardStop);
    let w = eligible.min_by_key(|w| (w.remaining_bps, w.reset_at_ms))?;
    Some(Subscription {
        hard_skip,
        remaining_bps: w.remaining_bps?,
        observed_ms: w.observed_at_ms.get(),
        reset_ms: w.reset_at_ms.map(SafeU64::get),
    })
}

impl Database {
    fn invalidate(&self, pool: Uuid) -> Result<()> {
        self.pools
            .write()
            .map_err(|_| Error::Stopped)?
            .insert(pool, None);
        Ok(())
    }

    fn publish(&self, pool: Uuid, windows: Vec<QuotaWindow>) -> Result<()> {
        let mut pools = self.pools.write().map_err(|_| Error::Stopped)?;
        publish(&mut pools, pool, windows);
        Ok(())
    }
}

impl Telemetry {
    pub(super) fn update_subscription(
        &self,
        pool: Uuid,
        write: impl FnOnce(&Connection) -> Result<bool> + Send + 'static,
    ) -> Result<bool> {
        let shared = self.0.clone();
        self.actor().call(move |db| {
            // A failed write or commit must not leave an old entitlement usable.
            shared.invalidate(pool)?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let changed = write(&tx)?;
            let windows = read_windows(&tx, pool, clock()?)?;
            tx.commit()?;
            shared.publish(pool, windows)?;
            Ok(changed)
        })
    }

    pub(super) fn update_subscription_async(
        &self,
        pool: Uuid,
        write: impl FnOnce(&Connection) -> Result<bool> + Send + 'static,
        on_changed: impl FnOnce() + Send + 'static,
    ) {
        let shared = self.0.clone();
        self.actor().try_post(move |db| {
            let res = (|| -> Result<bool> {
                shared.invalidate(pool)?;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let changed = write(&tx)?;
                let windows = read_windows(&tx, pool, clock()?)?;
                tx.commit()?;
                shared.publish(pool, windows)?;
                Ok(changed)
            })();
            if matches!(res, Ok(true)) {
                on_changed();
            }
        });
    }

    pub(crate) fn refresh_subscription(&self, pool: Uuid) -> Result<()> {
        self.subscription_windows(pool).map(drop)
    }

    pub(crate) fn subscription_windows(&self, pool: Uuid) -> Result<Vec<QuotaWindow>> {
        let shared = self.0.clone();
        self.actor().call(move |db| {
            let mut load = || -> Result<_> {
                let tx = db.transaction()?;
                let windows = read_windows(&tx, pool, clock()?)?;
                tx.commit()?;
                Ok(windows)
            };
            let mut windows = match load() {
                Ok(w) => w,
                Err(e) => {
                    shared.invalidate(pool)?;
                    return Err(e);
                }
            };
            shared.publish(pool, windows.clone())?;
            // Prefer fresh authority over a passive duplicate, then use the newest observation.
            let at = clock()?;
            let mut best = HashMap::new();
            for w in windows
                .iter()
                .filter(|w| modern(w) || local_source(&w.source))
            {
                let rank = (current(w, at), w.observed_at_ms, modern(w));
                let entry = best.entry(w.window_id.clone()).or_insert(rank);
                *entry = (*entry).max(rank);
            }
            windows.retain(|w| {
                (!modern(w) && !local_source(&w.source))
                    || best.get(&w.window_id)
                        == Some(&(current(w, at), w.observed_at_ms, modern(w)))
            });
            if windows.iter().any(modern) {
                windows.retain(|w| w.window_id != "legacy");
            }
            Ok(windows)
        })
    }

    pub(crate) fn fresh_subscription(&self, pool: Uuid) -> Result<Option<Subscription>> {
        let pools = self.0.pools.read().map_err(|_| Error::Stopped)?;
        match pools.get(&pool) {
            Some(Some(windows)) => Ok(sample(windows, clock()?)),
            Some(None) => Err(Error::Stale),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_file_publishes_only_committed_authority_and_failed_refresh_closes() -> Result<()> {
        let home = tempfile::tempdir()?;
        let separate = tempfile::tempdir()?;
        let first = Telemetry::open_database(home.path())?;
        let second = Telemetry::open_database(home.path())?;
        let isolated = Telemetry::open_database(separate.path())?;
        let pool = Uuid::now_v7();
        let observation = serde_json::json!({"primary":{"usedPercent":25}});
        first.record_subscription(
            pool,
            (Source::AppServer, Tier::Authoritative),
            None,
            &observation,
        )?;
        assert_eq!(
            second
                .fresh_subscription(pool)?
                .ok_or(Error::Invalid)?
                .remaining_bps,
            7500
        );
        assert!(isolated.fresh_subscription(pool)?.is_none());

        let (arrived, wait) = std::sync::mpsc::sync_channel(1);
        let (release, resume) = std::sync::mpsc::sync_channel(1);
        let writer = std::thread::spawn(move || {
            first.update_subscription(pool, move |tx| {
                tx.execute("DELETE FROM subscription_windows", [])?;
                arrived.send(()).map_err(|_| Error::Stopped)?;
                resume
                    .recv_timeout(std::time::Duration::from_secs(3))
                    .map_err(|_| Error::Timeout)?;
                Err(Error::Invalid)
            })
        });
        wait.recv_timeout(std::time::Duration::from_secs(3))
            .map_err(|_| Error::Timeout)?;
        assert!(second.fresh_subscription(pool).is_err());
        release.send(()).map_err(|_| Error::Stopped)?;
        assert!(matches!(
            writer.join().map_err(|_| Error::Stopped)?,
            Err(Error::Invalid)
        ));
        assert!(second.fresh_subscription(pool).is_err());
        second.refresh_subscription(pool)?;
        assert_eq!(
            second
                .fresh_subscription(pool)?
                .ok_or(Error::Invalid)?
                .remaining_bps,
            7500
        );
        drop(second);

        let reopened = Telemetry::open_database(home.path())?;
        assert_eq!(
            reopened
                .fresh_subscription(pool)?
                .ok_or(Error::Invalid)?
                .remaining_bps,
            7500
        );
        let external = Connection::open(home.path().join("telemetry.sqlite"))?;
        external.execute("UPDATE subscription_windows SET remaining=12000", [])?;
        assert!(reopened.refresh_subscription(pool).is_err());
        assert!(reopened.fresh_subscription(pool).is_err());
        external.execute("DELETE FROM subscription_windows", [])?;
        assert!(reopened.subscription_windows(pool)?.is_empty());
        assert!(reopened.fresh_subscription(pool)?.is_none());
        Ok(())
    }

    #[test]
    fn expiry_reselects_live_windows_then_legacy_without_querying_an_actor() -> Result<()> {
        let home = tempfile::tempdir()?;
        let ledger = Telemetry::open_database(home.path())?;
        let pool = Uuid::now_v7();
        let db = Connection::open(home.path().join("telemetry.sqlite"))?;
        db.execute_batch("CREATE TABLE subscription_samples(pool BLOB PRIMARY KEY, observed INTEGER NOT NULL, remaining INTEGER NOT NULL, reset INTEGER, hard_skip INTEGER NOT NULL)")?;
        let at = clock()?;
        db.execute(
            "INSERT INTO subscription_samples VALUES(?,?,0,NULL,1)",
            params![pool, at as i64],
        )?;
        ledger.refresh_subscription(pool)?;
        assert!(
            ledger
                .fresh_subscription(pool)?
                .ok_or(Error::Invalid)?
                .hard_skip
        );
        ledger.record_subscription(
            pool,
            (Source::AppServer, Tier::Authoritative),
            None,
            &serde_json::json!({"primary":{"usedPercent":20},"secondary":{"usedPercent":90}}),
        )?;
        let mut windows = read_windows(&db, pool, clock()?)?;
        assert_eq!(windows.len(), 3);
        let time = clock()?;
        for w in &mut windows {
            match w.window_id.as_str() {
                "secondary" => w.reset_at_ms = Some(safe(time + 1)?),
                "primary" => w.valid_until_ms = Some(safe(time + 2)?),
                "legacy" => w.valid_until_ms = Some(safe(time + 3)?),
                _ => return Err(Error::Invalid),
            }
        }
        let at = |d: u64| sample(&windows, time + d).ok_or(Error::Invalid);
        assert_eq!(at(0)?.remaining_bps, 1000);
        assert_eq!(at(1)?.remaining_bps, 8000);
        assert!(!at(1)?.hard_skip);
        assert!(at(2)?.hard_skip);
        assert!(sample(&windows, time + 3).is_none());
        Ok(())
    }
}

#[test]
fn sparse_quota_keeps_original_times_but_only_fresh_authority_dispatches() -> Result<()> {
    let home = tempfile::tempdir()?;
    let ledger = Telemetry::open_database(home.path())?;
    let pool = Uuid::now_v7();
    let now = clock()?;
    let ingest = |src: Source, age, payload| {
        let at = now - age;
        let snap = quota::parse(
            quota_scope(pool),
            src,
            &payload,
            LogicalTime::new(at),
            TimestampMs::new(at),
            TTL,
            Revision::initial(),
        );
        ledger.observe_quota_snapshots(pool, src.label(), vec![(Metric::Subscription, snap)])
    };
    let week = serde_json::json!({"primary":{"window_minutes":10080,"used_percent":100}});
    assert!(ingest(Source::AppServer, DISPLAY_MS + 1, week.clone())?);
    assert!(ledger.subscription_windows(pool)?.is_empty());
    assert!(ingest(Source::AppServer, 61_000, week.clone())?);
    assert!(ledger.fresh_subscription(pool)?.is_none());
    let stale = ledger.subscription_windows(pool)?;
    assert_eq!(stale.len(), 1);
    assert_eq!(stale[0].valid_until_ms, Some(safe(now - 1000)?));
    assert!(ingest(Source::CodexLocalJsonl, 10, week.clone())?);
    assert!(ledger.fresh_subscription(pool)?.is_none());
    assert!(ingest(
        Source::AppServer,
        0,
        serde_json::json!({"primary":null,
        "secondary":{"windowDurationMins":300,"usedPercent":30}})
    )?);
    assert_eq!(
        ledger
            .fresh_subscription(pool)?
            .ok_or(Error::Invalid)?
            .remaining_bps,
        7000
    );
    assert_eq!(ledger.subscription_windows(pool)?.len(), 2);
    assert!(ingest(Source::AppServer, 0, week)?);
    let windows = ledger.subscription_windows(pool)?;
    assert_eq!(windows.len(), 2);
    assert!(windows.iter().all(|w| w.source == "codex_app_server"));
    Ok(())
}
