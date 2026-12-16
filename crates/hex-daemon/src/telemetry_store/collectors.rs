//! On-demand, read-only `QuotaSource` collector with 60s per-pool cache and
//! 5-minute exponential backoff (zero background polling threads).
//!
//! Security & isolation invariants:
//! - Every probe is guarded by `hex_telemetry::quota::probe` (`Capability::ReadOnly`).
//! - Never watches or reads external `-wal` / `-shm` files (`hex_telemetry::local::watchable`).
//! - Never invokes commands that trigger `SessionResume` or side effects.
//! - Fails closed (empty / Unknown) when no authoritative source exists; never fabricates
//!   percentages and never substitutes local `turn_spend` for account quota.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex},
};

use hex_core::{BillingScope, ExecutionHostId, PoolId, QuotaSnapshot};
use hex_telemetry::{
    local::watchable,
    quota::{Capability, Metric, ProbeError, QuotaSource, probe},
};
use uuid::Uuid;

use crate::{Error, Result, telemetry_store::Telemetry};

/// Per-pool cache TTL (`60_000 ms`).
pub const CACHE_TTL_MS: u64 = 60_000;
/// Base backoff after first probe failure (`30_000 ms`).
pub const BASE_BACKOFF_MS: u64 = 30_000;
/// Maximum exponential backoff cap (`5 minutes = 300_000 ms`).
pub const MAX_BACKOFF_MS: u64 = 300_000;

/// Factory supplying a read-only `QuotaSource` for a pool + billing scope.
/// Returns `(source_label, Box<dyn QuotaSource>)`.
pub type QuotaSourceFactory =
    Arc<dyn Fn(Uuid, &BillingScope) -> Option<(&'static str, Box<dyn QuotaSource>)> + Send + Sync>;

/// Outcome of a single on-demand pool refresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshOutcome {
    CacheHit,
    BackedOff { retry_after_ms: u64 },
    Updated { windows: usize },
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default)]
struct PoolCacheEntry {
    last_success_ms: Option<u64>,
    consecutive_failures: u32,
    backoff_until_ms: Option<u64>,
}

/// Fail-closed default source: reports `Capability::Missing` unless an authoritative
/// read-only source is explicitly provided by the trusted host.
pub struct MissingQuotaSource;

impl QuotaSource for MissingQuotaSource {
    fn capability(&self) -> Capability {
        Capability::Missing
    }
    fn collect(
        &mut self,
        _scope: &BillingScope,
    ) -> std::result::Result<Vec<QuotaSnapshot>, ProbeError> {
        Err(ProbeError::CapabilityMissing)
    }
}

/// Verifies a local metadata candidate path is strictly watchable and never touches `-wal`/`-shm`.
#[must_use]
pub fn is_safe_quota_path(path: &Path, cache_root: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.ends_with("-wal") || name.ends_with("-shm") {
        return false;
    }
    watchable(path, cache_root)
}

/// Synchronous, zero-thread on-demand quota collector with 60s cache + 5m exponential backoff.
#[derive(Clone, Default)]
pub struct ReadOnlyQuotaCollector {
    pools: Arc<Mutex<HashMap<Uuid, PoolCacheEntry>>>,
    factory: Option<QuotaSourceFactory>,
}

impl ReadOnlyQuotaCollector {
    #[must_use]
    pub fn new(factory: Option<QuotaSourceFactory>) -> Self {
        Self {
            pools: Arc::new(Mutex::new(HashMap::new())),
            factory,
        }
    }

    /// Computes capped exponential backoff in milliseconds (`30s -> 60s -> 120s -> 240s -> 300s`).
    #[must_use]
    pub fn backoff_duration_ms(consecutive_failures: u32) -> u64 {
        let shift = consecutive_failures.saturating_sub(1).min(10);
        BASE_BACKOFF_MS
            .saturating_mul(1u64 << shift)
            .min(MAX_BACKOFF_MS)
    }

    /// Refreshes a single pool on demand using the wall clock.
    pub fn refresh_pool(
        &self,
        telemetry: &Telemetry,
        pool: Uuid,
        provider: &str,
    ) -> Result<RefreshOutcome> {
        let now_ms = crate::upgrade::now()?;
        self.refresh_pool_at(telemetry, pool, provider, now_ms)
    }

    /// Deterministic clock-injected refresh for testing cache TTL and exponential backoff.
    pub fn refresh_pool_at(
        &self,
        telemetry: &Telemetry,
        pool: Uuid,
        provider: &str,
        now_ms: u64,
    ) -> Result<RefreshOutcome> {
        {
            let map = self.pools.lock().map_err(|_| Error::Stopped)?;
            if let Some(entry) = map.get(&pool) {
                if let Some(last) = entry.last_success_ms
                    && now_ms.saturating_sub(last) < CACHE_TTL_MS
                {
                    return Ok(RefreshOutcome::CacheHit);
                }
                if let Some(until) = entry.backoff_until_ms
                    && now_ms < until
                {
                    return Ok(RefreshOutcome::BackedOff {
                        retry_after_ms: until.saturating_sub(now_ms),
                    });
                }
            }
        }

        let scope = BillingScope {
            host_id: ExecutionHostId::local_host(),
            provider: if provider.trim().is_empty() {
                "subscription".to_owned()
            } else {
                provider.trim().to_ascii_lowercase()
            },
            account_key: pool.to_string(),
            pool_id: PoolId::new(pool.to_string()),
        };

        let Some((source_label, mut source)) = self
            .factory
            .as_ref()
            .and_then(|f| f(pool, &scope))
            .or_else(|| Some(("unavailable", Box::new(MissingQuotaSource))))
        else {
            return Ok(RefreshOutcome::Unavailable);
        };

        // Guard EVERY probe through `hex_telemetry::quota::probe` (`Capability::ReadOnly`).
        match probe(source.as_mut(), &scope) {
            Ok(snapshots) if !snapshots.is_empty() => {
                let pairs: Vec<(Metric, QuotaSnapshot)> = snapshots
                    .into_iter()
                    .map(|snap| (Metric::Subscription, snap))
                    .collect();
                let count: usize = pairs.iter().map(|(_, s)| s.windows.len()).sum();
                let _ = telemetry.observe_quota_snapshots(pool, source_label, pairs)?;
                let mut map = self.pools.lock().map_err(|_| Error::Stopped)?;
                map.insert(
                    pool,
                    PoolCacheEntry {
                        last_success_ms: Some(now_ms),
                        consecutive_failures: 0,
                        backoff_until_ms: None,
                    },
                );
                Ok(RefreshOutcome::Updated { windows: count })
            }
            Ok(_) | Err(ProbeError::CapabilityMissing) => {
                // No authoritative source exists: fail closed (empty/Unknown), cache briefly
                // so repeated clicks do not spin.
                let mut map = self.pools.lock().map_err(|_| Error::Stopped)?;
                map.insert(
                    pool,
                    PoolCacheEntry {
                        last_success_ms: Some(now_ms),
                        consecutive_failures: 0,
                        backoff_until_ms: None,
                    },
                );
                Ok(RefreshOutcome::Unavailable)
            }
            Err(ProbeError::SideEffectRisk | ProbeError::ScopeUnknown | ProbeError::Busy) => {
                let mut map = self.pools.lock().map_err(|_| Error::Stopped)?;
                let entry = map.entry(pool).or_default();
                entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                let delay = Self::backoff_duration_ms(entry.consecutive_failures);
                entry.backoff_until_ms = Some(now_ms.saturating_add(delay));
                entry.last_success_ms = None;
                Ok(RefreshOutcome::Unavailable)
            }
        }
    }
}
