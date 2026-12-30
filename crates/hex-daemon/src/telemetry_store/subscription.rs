//! The trusted collector binds one pool UUID to one account, project, plan and model set.
use super::Telemetry;
mod snapshot;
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
pub(super) use snapshot::{Database, open};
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

const HARD_STOP_TTL_MS: u64 = 60_000;
const TTL: u64 = HARD_STOP_TTL_MS;
const DISPLAY_MS: u64 = 7 * 86_400_000;

fn local_source(source: &str) -> bool {
    matches!(source, "codex_local_jsonl" | "opencode_local_db")
}

fn allowed_source(source: &str) -> bool {
    local_source(source)
        || matches!(
            source,
            "claude_status_line" | "codex_app_server" | "provider_http_headers" | "agy_usage_cli"
        )
}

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
        if at > received.saturating_add(5000) {
            return Err(Error::Invalid);
        }
        let scope = quota_scope(pool);
        let sample = quota::parse(
            scope.clone(),
            format,
            observation,
            LogicalTime::new(at),
            TimestampMs::new(at),
            TTL,
            Revision::initial(),
        );
        let source = format.label();
        let mut book = QuotaBook::default();
        book.ingest_tiered(Metric::Subscription, tier, sample);
        let view = book.multi_window_view(&scope, LogicalTime::new(at));
        // Validate against the original observation, independently of today's display TTL.
        if view.fresh_windows().is_empty() {
            return Err(Error::Invalid);
        }
        self.update_subscription(pool, move |db| {
            write_quota_view(db, &scope, pool, source, &view, collected.is_none())
        })
    }

    pub(crate) fn observe_codex_limits_async(
        &self,
        pool: Uuid,
        payload: &serde_json::Value,
        at: u64,
        on_changed: impl FnOnce() + Send + 'static,
    ) {
        let scope = quota_scope(pool);
        let snapshot = quota::parse(
            scope.clone(),
            Source::AppServer,
            payload,
            LogicalTime::new(at),
            TimestampMs::new(at),
            TTL,
            Revision::initial(),
        );
        let view = build_quota_view(&scope, at, vec![(Metric::Subscription, snapshot)]);
        self.update_subscription_async(
            pool,
            move |db| write_quota_view(db, &scope, pool, Source::AppServer.label(), &view, false),
            on_changed,
        );
    }

    /// Passively ingests allowlisted HTTP rate-limit headers from a DirectLlm response
    /// as `Authoritative` quota windows (`source = "provider_http_headers"`).
    pub fn observe_http_rate_limit_headers(
        &self,
        pool: Uuid,
        _provider: &str,
        headers: &[(String, String)],
    ) -> Result<bool> {
        let Some((scope, view)) = parse_http_headers_view(pool, headers)? else {
            return Ok(false);
        };
        self.update_subscription(pool, move |db| {
            write_quota_view(db, &scope, pool, "provider_http_headers", &view, false)
        })
    }

    /// Non-blocking ingestion of passive HTTP rate-limit headers via `Actor::try_post`
    /// so single-threaded Tokio HTTP hot paths never block on SQLite before TTFT.
    pub fn observe_http_rate_limit_headers_async(
        &self,
        pool: Uuid,
        _provider: &str,
        headers: &[(String, String)],
        on_changed: impl FnOnce() + Send + 'static,
    ) {
        let Ok(Some((scope, view))) = parse_http_headers_view(pool, headers) else {
            return;
        };
        self.update_subscription_async(
            pool,
            move |db| write_quota_view(db, &scope, pool, "provider_http_headers", &view, false),
            on_changed,
        );
    }

    /// Persists authoritative quota snapshots emitted by a read-only `QuotaSource`
    /// or passive HTTP rate-limit header parser.
    pub(crate) fn observe_quota_snapshots(
        &self,
        pool: Uuid,
        source_label: &str,
        snapshots: Vec<(Metric, quota::QuotaSnapshot)>,
    ) -> Result<bool> {
        if !allowed_source(source_label)
            || snapshots.is_empty()
            || snapshots
                .iter()
                .any(|(_, s)| s.scope.pool_id != quota_scope(pool).pool_id)
        {
            return Err(Error::Invalid);
        }
        let received = clock()?;
        let scope = quota_scope(pool);
        let view = build_quota_view(&scope, received, snapshots);
        let source = source_label.to_owned();
        self.update_subscription(pool, move |db| {
            write_quota_view(db, &scope, pool, &source, &view, false)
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
        self.refresh_subscription(pool)?;
        self.fresh_subscription(pool)
    }
}

#[test]
fn reset_before_observation_cannot_enter_subscription() -> Result<()> {
    // proptest 0x1500_2026, cc 00a407bfc7e5dcd595fe88667d7d8456f3533c73d8384376ded2986f7f3e708a
    let home = tempfile::tempdir()?;
    let ledger = Telemetry::open_database(home.path())?;
    let pool = Uuid::now_v7();
    let stale =
        serde_json::json!({"rate_limits":{"five_hour":{"used_percentage":0,"resets_at":1}}});
    assert!(matches!(
        ledger.record_subscription(
            pool,
            (Source::StatusLine, Tier::Authoritative),
            None,
            &stale
        ),
        Err(Error::Invalid)
    ));
    assert!(ledger.subscription_windows(pool)?.is_empty());
    Ok(())
}

fn quota_scope(pool: Uuid) -> quota::BillingScope {
    quota::BillingScope {
        host_id: ExecutionHostId::local_host(),
        provider: "subscription".into(),
        account_key: pool.to_string(),
        pool_id: PoolId::new(pool.to_string()),
    }
}

fn build_quota_view(
    scope: &quota::BillingScope,
    received: u64,
    snapshots: Vec<(Metric, quota::QuotaSnapshot)>,
) -> quota::MultiWindowQuotaView {
    let mut book = QuotaBook::default();
    let mut latest = received;
    for (metric, mut snap) in snapshots {
        let at = snap.observed_at.as_u64();
        if at > received.saturating_add(5000) {
            continue;
        }
        latest = latest.max(at);
        snap.scope = scope.clone();
        book.ingest_tiered(metric, Tier::Authoritative, snap);
    }
    book.multi_window_view(scope, LogicalTime::new(latest))
}

fn parse_http_headers_view(
    pool: Uuid,
    headers: &[(String, String)],
) -> Result<Option<(quota::BillingScope, quota::MultiWindowQuotaView)>> {
    if headers.is_empty() {
        return Ok(None);
    }
    let received = clock()?;
    let scope = quota_scope(pool);
    let parsed = hex_telemetry::quota_headers::parse_rate_limit_headers_for_scope(
        &scope,
        headers,
        received,
        TTL,
        Revision::initial(),
    );
    if parsed.is_empty() {
        return Ok(None);
    }
    let view = build_quota_view(&scope, received, parsed);
    Ok(Some((scope, view)))
}

fn write_quota_view(
    db: &Connection,
    scope: &quota::BillingScope,
    pool: Uuid,
    source: &str,
    view: &quota::MultiWindowQuotaView,
    untimed: bool,
) -> Result<bool> {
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
    let received = clock()?;
    let mut changed = false;
    for w in view.windows() {
        if !allowed_window_id(&w.key.window_id)
            || w.observed_at.as_u64() > received.saturating_add(5000)
            || w.reset_at.is_some_and(|r| r.as_u64() <= received)
        {
            continue;
        }
        let tier = if local_source(source) {
            w.key.trust_tier.max(Tier::LocalLedger)
        } else {
            w.key.trust_tier
        };
        let trust = match tier {
            Tier::Authoritative => "authoritative",
            Tier::LocalLedger => "local_ledger",
            Tier::Estimated => "estimated",
        };
        let Some(remaining) = w.remaining_bps.map(hex_core::BasisPoints::as_u16) else {
            continue;
        };
        let reset = w.reset_at.map(LogicalTime::as_u64);
        reset.map(safe).transpose()?;
        w.duration_secs.map(safe).transpose()?;
        let duration = w.duration_secs.map(|s| s as i64);
        let reset = reset.map(|s| s as i64);
        let at = w.observed_at.as_u64();
        changed |= db.execute(
            "INSERT INTO subscription_windows
             SELECT ?1,?2,?3,?4,'usage_pct',?5,?6,?7,?8,?9,?10,?11
             WHERE NOT coalesce((
                SELECT observed>=?8 OR (?12 AND remaining=?9 AND duration IS ?10 AND reset IS ?11)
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
                untimed,
            ],
        )? == 1;
    }
    if changed {
        // Preserve a replay fence per source even outside the forecasting horizon.
        db.execute(
            "DELETE FROM subscription_windows AS old WHERE pool_id=? AND observed<? AND EXISTS (
             SELECT 1 FROM subscription_windows AS newer WHERE
             (newer.host_id,newer.provider,newer.account_key,newer.pool_id,newer.metric,
              newer.window_id,newer.trust_tier,newer.source) =
             (old.host_id,old.provider,old.account_key,old.pool_id,old.metric,
              old.window_id,old.trust_tier,old.source) AND newer.observed>old.observed)",
            params![pool, received.saturating_sub(DEFAULT_BURN_WINDOW_MS) as i64],
        )?;
    }
    Ok(changed)
}

fn allowed_window_id(id: &str) -> bool {
    matches!(
        id,
        "five_hour"
            | "seven_day"
            | "primary"
            | "secondary"
            | "rpm"
            | "tpm"
            | "input_tpm"
            | "output_tpm"
            | "retry_after"
            | "1h"
    ) || id
        .strip_suffix('m')
        .is_some_and(|n| matches!(n.parse::<u8>(), Ok(1..=60)))
}

fn current(w: &QuotaWindow, at: u64) -> bool {
    w.trust_tier == QuotaTrustTier::Authoritative
        && w.observed_at_ms.get() <= at
        && at - w.observed_at_ms.get() < HARD_STOP_TTL_MS
        && w.valid_until_ms.is_some_and(|v| v.get() > at)
        && w.reset_at_ms.is_none_or(|v| v.get() > at)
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
            at.saturating_sub(DISPLAY_MS) as i64,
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
            if !allowed_source(&source) || !allowed_window_id(&window_id) {
                return Err(Error::Invalid);
            }
            let (tier, trust_tier) = match r.get::<_, String>(6)?.as_str() {
                "authoritative" if !local_source(&source) => {
                    (Tier::Authoritative, QuotaTrustTier::Authoritative)
                }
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
        w.observed_at_ms.get() <= at.saturating_add(5000)
            && at.saturating_sub(w.observed_at_ms.get()) <= DISPLAY_MS
            && w.reset_at_ms.is_none_or(|r| r.get() > at)
    });
    // Keep the legacy fallback until projection: a modern window can expire first.
    if exists(db, "subscription_samples")?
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
