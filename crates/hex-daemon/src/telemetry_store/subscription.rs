//! The trusted collector binds one pool UUID to one account, project, plan and model set.
use super::Telemetry;
use crate::{
    Error, Result,
    auth::{AuthGate, Op, Session},
    platform::Permit,
};
use hex_core::{ExecutionHostId, LogicalTime, PoolId, Revision, TimestampMs};
use hex_protocol::{QuotaEnforcement, QuotaTrustTier, QuotaWindow, SafeU64};
use hex_telemetry::{
    BurnRateForecaster, BurnRateSample, DEFAULT_BURN_WINDOW_MS,
    quota::{self, Metric, QuotaBook, QuotaTrustTier as Tier, Source},
};
use rusqlite::{Connection, OptionalExtension, params};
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

fn safe(n: u64) -> Result<SafeU64> {
    SafeU64::new(n).map_err(|_| Error::Invalid)
}

fn exists(db: &Connection, table: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        [table],
        |r| r.get(0),
    )?)
}

const TTL: u64 = 60_000;

impl Telemetry {
    pub fn observe_subscription(
        &self,
        gate: &AuthGate,
        session: &Session,
        permit: Permit,
        pool: Uuid,
        source: Source,
        observation: &serde_json::Value,
    ) -> Result<bool> {
        self.observe_tiered_subscription(
            gate,
            session,
            permit,
            pool,
            (source, Tier::Authoritative),
            observation,
        )
    }

    /// The host supplies provenance separately. No field in provider JSON grants trust.
    pub fn observe_tiered_subscription(
        &self,
        gate: &AuthGate,
        session: &Session,
        permit: Permit,
        pool: Uuid,
        provenance: (Source, Tier),
        observation: &serde_json::Value,
    ) -> Result<bool> {
        gate.consume(session, pool, Op::Write, permit)?;
        self.record_subscription(pool, provenance, None, observation)
    }

    /// L2 supplies the original acquisition time outside the provider payload.
    /// Forwarding a cached observation must preserve that time.
    pub fn observe_collected_subscription(
        &self,
        gate: &AuthGate,
        session: &Session,
        permit: Permit,
        pool: Uuid,
        provenance: (Source, Tier, TimestampMs),
        observation: &serde_json::Value,
    ) -> Result<bool> {
        gate.consume(session, pool, Op::Write, permit)?;
        let (format, tier, observed) = provenance;
        self.record_subscription(pool, (format, tier), Some(observed), observation)
    }

    fn record_subscription(
        &self,
        pool: Uuid,
        provenance: (Source, Tier),
        collected: Option<TimestampMs>,
        observation: &serde_json::Value,
    ) -> Result<bool> {
        let (format, tier) = provenance;
        let received = clock()?;
        let at = collected.map_or(received, |t| t.as_u64());
        if at > received || received - at >= TTL {
            return Err(Error::Invalid);
        }

        let now = LogicalTime::new(at);
        let scope = quota::BillingScope {
            host_id: ExecutionHostId::local_host(),
            provider: "subscription".into(),
            account_key: pool.to_string(),
            pool_id: PoolId::new(pool.to_string()),
        };
        let mut sample = quota::parse(
            scope.clone(),
            format,
            observation,
            now,
            TimestampMs::new(at),
            TTL,
            Revision::initial(),
        );
        let source = match format {
            Source::AppServer => "codex_app_server",
            Source::StatusLine => "claude_status_line",
        };
        for w in &mut sample.windows {
            match w.duration_secs {
                Some(quota::FIVE_HOUR_SECS) => w.window_id = quota::WINDOW_ID_FIVE_HOUR.into(),
                Some(quota::SEVEN_DAY_SECS) => w.window_id = quota::WINDOW_ID_SEVEN_DAY.into(),
                _ => {}
            }
        }
        let mut book = QuotaBook::default();
        book.ingest_tiered(Metric::Subscription, tier, sample);
        let view = book.multi_window_view(&scope, LogicalTime::new(received));
        self.0.write(move |db| {
            // Keep the sample time in the history key so forecasts survive a restart.
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS subscription_windows(
                host_id TEXT NOT NULL, provider TEXT NOT NULL,
                account_key TEXT NOT NULL, pool_id BLOB NOT NULL,
                metric TEXT NOT NULL, window_id TEXT NOT NULL, trust_tier TEXT NOT NULL,
                source TEXT NOT NULL, observed INTEGER NOT NULL, remaining INTEGER NOT NULL,
                duration INTEGER, reset INTEGER,
                PRIMARY KEY(host_id,provider,account_key,pool_id,metric,
                            window_id,trust_tier,source,observed)) WITHOUT ROWID;",
            )?;
            let windows = view.fresh_windows();
            if windows.is_empty() {
                return Err(Error::Invalid);
            }
            let mut changed = false;
            for w in windows {
                let trust = match w.key.trust_tier {
                    Tier::Authoritative => "authoritative",
                    Tier::LocalLedger => "local_ledger",
                    Tier::Estimated => "estimated",
                };
                let remaining = w.remaining_bps.ok_or(Error::Invalid)?.as_u16();
                let reset = w.reset_at.map(LogicalTime::as_u64);
                reset.map(safe).transpose()?;
                w.duration_secs.map(safe).transpose()?;
                let duration = w.duration_secs.map(|s| s as i64);
                let reset = reset.map(|s| s as i64);
                changed |= db.execute(
                    "INSERT INTO subscription_windows
                     SELECT ?1,?2,?3,?4,'usage_pct',?5,?6,?7,?8,?9,?10,?11
                     WHERE NOT coalesce((
                        SELECT observed>=?8 OR (?12 AND remaining=?9
                            AND duration IS ?10 AND reset IS ?11)
                        FROM subscription_windows WHERE host_id=?1 AND provider=?2
                            AND account_key=?3 AND pool_id=?4 AND metric='usage_pct'
                            AND window_id=?5 AND trust_tier=?6 AND source=?7
                        ORDER BY observed DESC LIMIT 1),0)",
                    params![
                        scope.host_id.as_str(),
                        scope.provider,
                        scope.account_key,
                        pool,
                        w.key.window_id,
                        trust,
                        source,
                        at as i64,
                        remaining,
                        duration,
                        reset,
                        collected.is_none(),
                    ],
                )? == 1;
            }
            // Keep the latest sample per source as a replay fence after its forecast ages out.
            db.execute(
                "DELETE FROM subscription_windows AS old WHERE host_id=? AND provider=?
                   AND account_key=? AND pool_id=? AND observed<? AND EXISTS (
                     SELECT 1 FROM subscription_windows AS newer WHERE
                     (newer.host_id,newer.provider,newer.account_key,newer.pool_id,newer.metric,
                      newer.window_id,newer.trust_tier,newer.source) =
                     (old.host_id,old.provider,old.account_key,old.pool_id,old.metric,
                      old.window_id,old.trust_tier,old.source) AND newer.observed>old.observed)",
                params![
                    scope.host_id.as_str(),
                    scope.provider,
                    scope.account_key,
                    pool,
                    at.saturating_sub(DEFAULT_BURN_WINDOW_MS) as i64,
                ],
            )?;
            Ok(changed)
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
        let windows = self.subscription_windows(pool)?;
        let authoritative = windows
            .iter()
            .filter(|w| w.trust_tier == QuotaTrustTier::Authoritative);
        let hard_skip = authoritative
            .clone()
            .any(|w| w.enforcement == QuotaEnforcement::HardStop);
        Ok(authoritative
            .min_by_key(|w| (w.remaining_bps, w.reset_at_ms))
            .and_then(|w| {
                Some(Subscription {
                    hard_skip,
                    remaining_bps: w.remaining_bps?,
                    observed_ms: w.observed_at_ms.get(),
                    reset_ms: w.reset_at_ms.map(SafeU64::get),
                })
            }))
    }

    pub(crate) fn subscription_windows(&self, pool: Uuid) -> Result<Vec<QuotaWindow>> {
        self.0.call(move |db| read_windows(db, pool, clock()?))
    }
}

fn read_windows(db: &Connection, pool: Uuid, at: u64) -> Result<Vec<QuotaWindow>> {
    let mut windows: Vec<QuotaWindow> = Vec::new();
    if exists(db, "subscription_windows")? {
        let mut stmt = db.prepare(
            "SELECT window_id,source,observed,remaining,duration,reset,trust_tier
             FROM subscription_windows
             WHERE host_id=? AND provider='subscription' AND account_key=?
               AND pool_id=? AND metric='usage_pct' AND observed>=?
             ORDER BY window_id,trust_tier,source,observed",
        )?;
        let mut rows = stmt.query(params![
            ExecutionHostId::local_host().as_str(),
            pool.to_string(),
            pool,
            at.saturating_sub(DEFAULT_BURN_WINDOW_MS) as i64,
        ])?;
        let mut burn = BurnRateForecaster::new();
        let forecast = |burn: &BurnRateForecaster| {
            burn.forecast(LogicalTime::new(at))
                .eta_exhaustion_secs
                .map(safe)
                .transpose()
        };
        while let Some(r) = rows.next()? {
            let window_id: String = r.get(0)?;
            let source: String = r.get(1)?;
            if !matches!(source.as_str(), "claude_status_line" | "codex_app_server")
                || !matches!(
                    window_id.as_str(),
                    "five_hour" | "seven_day" | "primary" | "secondary"
                )
            {
                return Err(Error::Invalid);
            }
            let (tier, trust_tier) = match r.get::<_, String>(6)?.as_str() {
                "authoritative" => (Tier::Authoritative, QuotaTrustTier::Authoritative),
                "local_ledger" => (Tier::LocalLedger, QuotaTrustTier::LocalLedger),
                "estimated" => (Tier::Estimated, QuotaTrustTier::Estimated),
                _ => return Err(Error::Invalid),
            };
            let observed = r.get::<_, i64>(2)? as u64;
            let remaining = r.get(3)?;
            let duration_s = r
                .get::<_, Option<i64>>(4)?
                .map(|v| safe(v as u64))
                .transpose()?;
            let reset_at_ms = r
                .get::<_, Option<i64>>(5)?
                .map(|v| safe(v as u64))
                .transpose()?;
            if let Some(last) = windows.last_mut() {
                if last.window_id == window_id
                    && last.source == source
                    && last.trust_tier == trust_tier
                {
                    if last.reset_at_ms != reset_at_ms || last.duration_s != duration_s {
                        burn.clear();
                    }
                    windows.pop();
                } else {
                    last.burn_rate_eta_s = forecast(&burn)?;
                    burn.clear();
                }
            }
            burn.record(
                BurnRateSample::new(LogicalTime::new(observed), remaining, tier)
                    .ok_or(Error::Invalid)?,
            );
            windows.push(QuotaWindow {
                backend_id: None,
                pool_ref: pool.to_string(),
                metric: "usage_pct".into(),
                window_id,
                duration_s,
                remaining_bps: Some(remaining),
                reset_at_ms,
                observed_at_ms: safe(observed)?,
                valid_until_ms: Some(safe(observed.saturating_add(TTL))?),
                source,
                trust_tier,
                enforcement: if tier == Tier::Authoritative {
                    QuotaEnforcement::SoftWarn
                } else {
                    QuotaEnforcement::Informational
                },
                burn_rate_eta_s: None,
            });
        }
        if let Some(last) = windows.last_mut() {
            last.burn_rate_eta_s = forecast(&burn)?;
        }
    }
    windows.retain(|w| {
        w.observed_at_ms.get() <= at
            && w.valid_until_ms.is_some_and(|v| v.get() > at)
            && w.reset_at_ms.is_none_or(|v| v.get() > at)
    });
    // Legacy rows cannot prove which window supplied the minimum.
    if !windows
        .iter()
        .any(|w| w.trust_tier == QuotaTrustTier::Authoritative)
        && exists(db, "subscription_samples")?
        && let Some((remaining, observed, reset, stop)) = db
            .query_row(
                "SELECT remaining,observed,reset,hard_skip FROM subscription_samples
             WHERE pool=?1 AND observed>=0 AND observed<=?2 AND observed+60000>?2
               AND (reset IS NULL OR reset>?2)",
                params![pool, at as i64],
                |r| {
                    Ok((
                        r.get::<_, u16>(0)?,
                        r.get::<_, i64>(1)? as u64,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, bool>(3)?,
                    ))
                },
            )
            .optional()?
    {
        if remaining > 10000 {
            return Err(Error::Invalid);
        }
        windows.push(QuotaWindow {
            backend_id: None,
            pool_ref: pool.to_string(),
            metric: "usage_pct".into(),
            window_id: "legacy".into(),
            duration_s: None,
            remaining_bps: Some(remaining),
            reset_at_ms: reset.map(|v| safe(v as u64)).transpose()?,
            observed_at_ms: safe(observed)?,
            valid_until_ms: Some(safe(observed + TTL)?),
            source: "legacy".into(),
            trust_tier: QuotaTrustTier::Authoritative,
            enforcement: if stop && remaining == 0 {
                QuotaEnforcement::HardStop
            } else {
                QuotaEnforcement::SoftWarn
            },
            burn_rate_eta_s: None,
        });
    }
    Ok(windows)
}
