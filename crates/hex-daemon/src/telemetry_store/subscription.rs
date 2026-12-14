//! Trusted local collector boundary. A pool UUID names exactly one account,
//! project, plan and model set. Never derive balances from transport errors.
use super::Telemetry;
use crate::{
    Error, Result,
    auth::{AuthGate, Op, Session},
    platform::Permit,
};
use hex_core::{ExecutionHostId, LogicalTime, PoolId, Revision, TimestampMs};
use hex_telemetry::quota::{self, Metric, QuotaBook, Source};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;
pub struct Subscription {
    pub hard_skip: bool,
    pub remaining_bps: u16,
    pub observed_ms: u64,
    pub reset_ms: Option<u64>,
}
fn clock() -> Result<u64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis() as u64)
}
impl Telemetry {
    /// A collector passes a read-only AppServer or StatusLine observation.
    /// Keep only normalized counters, never provider JSON or account labels.
    pub fn observe_subscription(
        &self,
        gate: &AuthGate,
        session: &Session,
        permit: Permit,
        pool: Uuid,
        source: Source,
        observation: &serde_json::Value,
    ) -> Result<bool> {
        gate.consume(session, pool, Op::Write, permit)?;
        let at = clock()?;
        let now = LogicalTime::new(at);
        let scope = quota::BillingScope {
            host_id: ExecutionHostId::local_host(),
            provider: "subscription".into(),
            account_key: pool.to_string(),
            pool_id: PoolId::new(pool.to_string()),
        };
        let sample = quota::parse(
            scope.clone(),
            source,
            observation,
            now,
            TimestampMs::new(at),
            60000,
            Revision::initial(),
        );
        let mut book = QuotaBook::default();
        book.ingest(Metric::Subscription, sample);
        let view = book.view(&scope, now);
        let hard_skip = view.hard_skip;
        let (remaining, reset) = view
            .windows
            .iter()
            .filter(|w| w.freshness == quota::Freshness::Fresh && w.snapshot.authoritative)
            .filter_map(|w| {
                Some((
                    w.window().remaining_bps()?.as_u16(),
                    match w.window().reset_at {
                        Some(t) => Some(i64::try_from(t.as_u64()).ok()?),
                        None => None,
                    },
                ))
            })
            .min()
            .ok_or(Error::Invalid)?;
        self.0.write(move |db| {
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS subscription_samples(
                 pool BLOB PRIMARY KEY, observed INTEGER NOT NULL, remaining INTEGER NOT NULL,
                 reset INTEGER, hard_skip INTEGER NOT NULL)",
            )?;
            let changed = db.execute(
                "INSERT INTO subscription_samples VALUES(?,?,?,?,?)
                 ON CONFLICT(pool) DO UPDATE SET observed=excluded.observed,
                 remaining=excluded.remaining,reset=excluded.reset,hard_skip=excluded.hard_skip
                 WHERE excluded.observed>=observed AND (excluded.remaining!=remaining
                   OR excluded.reset IS NOT reset OR excluded.hard_skip!=hard_skip
                   OR excluded.observed-observed>=60000)",
                params![pool, at as i64, remaining, reset, hard_skip],
            )?;
            Ok(changed == 1)
        })
    }
    pub fn subscription(
        &self,
        gate: &AuthGate,
        session: &Session,
        permit: Permit,
        pool: Uuid,
    ) -> Result<Option<Subscription>> {
        gate.consume(session, pool, Op::Read, permit)?;
        self.fresh_subscription(pool)
    }
    pub(crate) fn fresh_subscription(&self, pool: Uuid) -> Result<Option<Subscription>> {
        let time = clock()? as i64;
        self.0.call(move |db| {
            // A separate authorized collector may have created this table
            // since this connection last ran a statement. Read the schema
            // through SQLite so the connection refreshes its schema cookie.
            let available: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='subscription_samples')",
                [],|r|r.get(0),
            )?;
            if !available {
                return Ok(None);
            }
            Ok(db.query_row(
                "SELECT remaining,observed,reset,hard_skip FROM subscription_samples
                 WHERE pool=?1 AND observed>=0 AND observed<=?2 AND observed+60000>?2 AND (reset IS NULL OR reset>?2)",
                params![pool,time],
                |r| Ok(Subscription {
                    hard_skip: r.get(3)?,
                    remaining_bps: r.get(0)?,
                    observed_ms: r.get::<_, i64>(1)? as u64,
                    reset_ms: r.get::<_, Option<i64>>(2)?.map(|t| t as u64),
                }),
            ).optional()?)
        })
    }
}
