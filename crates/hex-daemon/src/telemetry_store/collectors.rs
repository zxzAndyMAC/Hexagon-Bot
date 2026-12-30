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
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use hex_core::{BillingScope, ExecutionHostId, PoolId, QuotaSnapshot};
use hex_telemetry::{
    local::{self, watchable},
    quota::{self, Capability, Metric, ProbeError, QuotaSource, Source, probe},
};
use uuid::Uuid;

use crate::{Error, Result, telemetry_store::Telemetry};

#[path = "agy_quota.rs"]
mod agy_quota;

struct AgyUsageCliSource {
    pub home: PathBuf,
    pub live: Option<Arc<crate::platform::probe_cache::Live>>,
}

impl QuotaSource for AgyUsageCliSource {
    fn capability(&self) -> Capability {
        Capability::ReadOnly
    }

    fn collect(&mut self, scope: &BillingScope) -> Probe<Vec<QuotaSnapshot>> {
        let live = self.live.as_deref().ok_or(ProbeError::Offline)?;
        agy_quota::run(live, &self.home, scope)
    }
}

type Probe<T> = std::result::Result<T, ProbeError>;

fn parse_windows(
    scope: &BillingScope,
    source: Source,
    at: u64,
    v: &serde_json::Value,
) -> Probe<Vec<QuotaSnapshot>> {
    let mut sample = quota::parse(
        scope.clone(),
        source,
        v,
        hex_core::LogicalTime::new(at),
        hex_core::TimestampMs::new(at),
        CACHE_TTL_MS,
        hex_core::Revision::initial(),
    );
    if source == Source::StatusLine {
        sample.authoritative = false;
        sample.measurement_source = hex_core::MeasurementSource::ObservedLocal;
    }
    if sample.windows.is_empty() {
        return Ok(vec![]);
    }
    Ok(vec![sample])
}

fn claude_cache(root: &Path, excluded: &Path) -> Probe<(u64, serde_json::Value)> {
    use nix::fcntl::{OFlag, open, openat};
    use nix::sys::stat::Mode;
    const NAME: &str = "claude-status-line.json";
    if !watchable(&root.join("cache").join(NAME), excluded) {
        return Err(ProbeError::ScopeUnknown);
    }
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
    let dir = flags | OFlag::O_DIRECTORY;
    let root = open(root, dir, Mode::empty()).map_err(|_| ProbeError::Busy)?;
    let cache = openat(&root, "cache", dir, Mode::empty()).map_err(|_| ProbeError::Busy)?;
    let fd = openat(&cache, NAME, flags | OFlag::O_NONBLOCK, Mode::empty())
        .map_err(|_| ProbeError::Busy)?;
    local::status_line_cache(fd.into()).map_err(|_| ProbeError::Busy)
}

struct PassiveSource {
    root: PathBuf,
    excluded: PathBuf,
    source: Source,
}

impl QuotaSource for PassiveSource {
    fn capability(&self) -> Capability {
        Capability::ReadOnly
    }

    fn collect(&mut self, scope: &BillingScope) -> Probe<Vec<QuotaSnapshot>> {
        let observation = match self.source {
            Source::CodexLocalJsonl => {
                local::scan_codex_rate_limits_tail(&self.root, &self.excluded)
                    .map_err(|_| ProbeError::Busy)?
                    .and_then(|row| Some((row.observed_ms?, row.limits)))
            }
            Source::OpenCodeLocalDb => {
                local::opencode_go_usage(&self.root, &self.excluded)
                    .map_err(|_| ProbeError::Busy)?;
                None
            }
            Source::StatusLine => Some(claude_cache(&self.root, &self.excluded)?),
            _ => return Err(ProbeError::CapabilityMissing),
        };
        let Some((at, limits)) = observation else {
            return Ok(vec![]);
        };
        parse_windows(scope, self.source, at, &limits)
    }
}

pub(crate) fn default_production_quota_source_factory(
    home: Option<PathBuf>,
    v2_root: PathBuf,
    status_line: Option<&std::ffi::OsStr>,
    verified: impl Fn(Uuid) -> Option<Arc<crate::platform::probe_cache::Live>> + Send + Sync + 'static,
) -> QuotaSourceFactory {
    let enabled = status_line == Some(std::ffi::OsStr::new("1"));
    let home = home.filter(|p| p.is_absolute());
    Arc::new(move |pool, scope| {
        let (source, root) = match scope.provider.as_str() {
            "codex" => (
                Source::CodexLocalJsonl,
                home.as_ref()?.join(".codex/sessions"),
            ),
            "opencode" => (
                Source::OpenCodeLocalDb,
                home.as_ref()?.join(".local/share/opencode"),
            ),
            "claude" if enabled && v2_root.is_absolute() => (Source::StatusLine, v2_root.clone()),
            "agy" => {
                return Some((
                    Source::AgyUsageCli.label(),
                    Box::new(AgyUsageCliSource {
                        home: home.clone()?,
                        live: verified(pool),
                    }),
                ));
            }
            _ => return None,
        };
        let excluded = v2_root.join("db");
        Some((
            source.label(),
            Box::new(PassiveSource {
                root,
                excluded,
                source,
            }),
        ))
    })
}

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
    watchable(path, cache_root) && !path.is_symlink()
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
            let mut map = self.pools.lock().map_err(|_| Error::Stopped)?;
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
            // Reserve before I/O so concurrent hover/refresh calls share one probe.
            map.entry(pool).or_default().backoff_until_ms =
                Some(now_ms.saturating_add(CACHE_TTL_MS));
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

        let (source_label, mut source) = self
            .factory
            .as_ref()
            .and_then(|f| f(pool, &scope))
            .unwrap_or_else(|| ("unavailable", Box::new(MissingQuotaSource)));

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
            Err(error) => {
                let mut map = self.pools.lock().map_err(|_| Error::Stopped)?;
                let entry = map.entry(pool).or_default();
                entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                let delay = if error == ProbeError::Offline {
                    MAX_BACKOFF_MS
                } else {
                    Self::backoff_duration_ms(entry.consecutive_failures)
                };
                entry.backoff_until_ms = Some(now_ms.saturating_add(delay));
                entry.last_success_ms = None;
                Ok(RefreshOutcome::Unavailable)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::agy_quota::supported;
    #[test]
    fn version_floor_rejects_malformed_and_older_versions() {
        for v in ["1.5.2", "1.5.21", "1.5.22-beta", "1.6", "2.1.0.0"] {
            assert!(!supported(v));
        }
        assert!(supported("1.5.22") && supported("1.6.0"));
    }

    use super::*;

    use serde_json::json;
    use std::{ffi::OsStr, fs, os::unix::fs::symlink};

    struct AgyFixture(Vec<u8>);

    impl QuotaSource for AgyFixture {
        fn capability(&self) -> Capability {
            Capability::ReadOnly
        }

        fn collect(&mut self, scope: &BillingScope) -> Probe<Vec<QuotaSnapshot>> {
            agy_quota::decode(&self.0, scope, 1_790_000_000_000)
        }
    }

    fn agy_scope(pool: Uuid) -> BillingScope {
        BillingScope {
            host_id: ExecutionHostId::local_host(),
            provider: "agy".into(),
            account_key: pool.to_string(),
            pool_id: PoolId::new(pool.to_string()),
        }
    }

    #[test]
    fn agy_groups_select_tightest_then_earliest_in_any_order() -> Result<()> {
        let scope = agy_scope(Uuid::now_v7());
        let mut groups = [
            json!({"buckets":[
                {"window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-31T00:00:00Z"},
                {"window":"weekly","remaining_fraction":0.4,"reset_time":null}
            ]}),
            json!({"buckets":[
                {"window":"5h","remaining_fraction":0.03125,"reset_time":"2027-01-02T00:00:00Z"},
                {"window":"weekly","remaining_fraction":1}
            ]}),
            json!({"buckets":[
                {"window":"5h","remaining_fraction":0.03125},
                {"window":"weekly","remaining_fraction":0.4,"reset_time":"2027-01-01T00:00:00Z"}
            ]}),
            json!({"buckets":[
                {"window":"5h","remaining_fraction":0.03125,"reset_time":"2027-01-01T01:00:00.125+01:00"}
            ]}),
        ];
        for _ in 0..2 {
            for _ in 0..groups.len() {
                let v = json!({"status":"SUCCESS","num_turns":0,"conversation_id":"",
                    "command":{"name":"usage","data":{"groups":groups}}});
                let rows = probe(&mut AgyFixture(v.to_string().into_bytes()), &scope)
                    .map_err(|_| Error::Invalid)?;
                assert_eq!(rows.len(), 1);
                let windows = &rows[0].windows;
                assert_eq!(windows.len(), 2);
                for (w, (id, duration, remaining, reset)) in windows.iter().zip([
                    ("five_hour", 18_000, 313, 1_798_761_600_125),
                    ("seven_day", 604_800, 4000, 1_798_761_600_000),
                ]) {
                    assert_eq!(w.window_id, id);
                    assert_eq!(w.duration_secs, Some(duration));
                    assert_eq!(
                        w.remaining_bps().map(hex_core::BasisPoints::as_u16),
                        Some(remaining)
                    );
                    assert_eq!(w.reset_at.map(hex_core::LogicalTime::as_u64), Some(reset));
                }
                groups.rotate_left(1);
            }
            groups.reverse();
        }
        Ok(())
    }

    #[test]
    fn agy_command_rejects_invalid_buckets_and_never_falls_back() -> Result<()> {
        let scope = agy_scope(Uuid::now_v7());
        let read =
            |v: &serde_json::Value| probe(&mut AgyFixture(v.to_string().into_bytes()), &scope);
        let mut v = json!({"status":"SUCCESS","num_turns":0,"conversation_id":"",
        "rate_limits":{"primary":{"used_percent":80,"window_minutes":300}},
        "command":{"name":"usage","data":{"groups":[{"buckets":[
            {"window":"weekly","remaining_fraction":1},
            {"window":"5h","remaining_fraction":0,"reset_time":"2027-02-29T00:00:00Z"},
            {"window":"5h","remaining_fraction":0,"reset_time":1800000000},
            {"window":"5h","remaining_fraction":-0.01},
            {"window":"5h","remaining_fraction":1.01},
            {"window":"5h","remaining_fraction":"0.5"},
            {"window":"5h","remaining_fraction":null},
            {"window":"5h"},
            {"window":"7d","remaining_fraction":0}
        ]}]}}});
        let rows = read(&v).map_err(|_| Error::Invalid)?;
        assert_eq!(rows.len(), 1);
        let windows = &rows[0].windows;
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].window_id, "seven_day");
        assert_eq!(
            windows[0]
                .remaining_bps()
                .map(hex_core::BasisPoints::as_u16),
            Some(10_000)
        );
        assert_eq!(windows[0].reset_at, None);
        v["command"]["name"] = json!("other");
        assert!(read(&v).is_ok_and(|rows| rows.is_empty()));
        v["command"] = json!(null);
        assert!(read(&v).is_ok_and(|rows| rows.is_empty()));
        Ok(())
    }

    #[test]
    fn agy_accepts_only_read_only_envelopes_and_backs_off() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ledger = Telemetry::open_database(dir.path())?;
        let pool = Uuid::now_v7();
        let scope = agy_scope(pool);
        let valid = json!({"status":"SUCCESS","num_turns":0,"rate_limits":{"primary":{
            "used_percent":25,"window_minutes":300,"resets_at":1800000000}}});
        let read =
            |v: &serde_json::Value| probe(&mut AgyFixture(v.to_string().into_bytes()), &scope);
        let mut sample = valid.clone();
        for _ in 0..2 {
            let snapshots = read(&sample).map_err(|_| Error::Invalid)?;
            assert_eq!(snapshots.len(), 1);
            let windows = &snapshots[0].windows;
            assert_eq!(windows.len(), 1);
            assert_eq!(windows[0].window_id, "five_hour");
            assert_eq!(
                windows[0]
                    .remaining_bps()
                    .map(hex_core::BasisPoints::as_u16),
                Some(7500)
            );
            assert_eq!(
                windows[0].reset_at.map(hex_core::LogicalTime::as_u64),
                Some(1_800_000_000_000)
            );
            sample["conversation_id"] = serde_json::Value::Null;
        }
        let factory = default_production_quota_source_factory(
            Some(dir.path().to_owned()),
            dir.path().to_owned(),
            None,
            |_| None,
        );
        assert_eq!(
            factory(pool, &scope).ok_or(Error::Invalid)?.0,
            "agy_usage_cli"
        );
        for v in [
            json!({"status":"SUCCESS","num_turns":0}),
            json!({"status":"SUCCESS","num_turns":0,"quota":{"opaque":25}}),
        ] {
            assert!(read(&v).is_ok_and(|rows| rows.is_empty()));
        }
        let check_backoff = |bytes: Vec<u8>, delay: u64| -> Result<()> {
            let reader = ReadOnlyQuotaCollector::new(Some(Arc::new(move |_, _| {
                Some(("agy_usage_cli", Box::new(AgyFixture(bytes.clone()))))
            })));
            assert_eq!(
                reader.refresh_pool_at(&ledger, pool, "agy", 1)?,
                RefreshOutcome::Unavailable
            );
            assert_eq!(
                reader.refresh_pool_at(&ledger, pool, "agy", 2)?,
                RefreshOutcome::BackedOff {
                    retry_after_ms: delay - 1
                }
            );
            Ok(())
        };
        let mut missing = valid.clone();
        assert!(
            missing
                .as_object_mut()
                .ok_or(Error::Invalid)?
                .remove("num_turns")
                .is_some()
        );
        check_backoff(missing.to_string().into_bytes(), 30_000)?;
        let mut bytes = valid.to_string().into_bytes();
        bytes.resize(64 * 1024, b' ');
        assert!(probe(&mut AgyFixture(bytes.clone()), &scope).is_ok());
        bytes.push(b' ');
        check_backoff(bytes, 30_000)?;
        for (key, value, delay) in [
            ("status", json!("OFFLINE"), 300_000),
            ("status", json!("NOT_LOGGED_IN"), 300_000),
            ("status", json!("ERROR"), 30_000),
            ("num_turns", json!(1), 300_000),
            ("num_turns", json!(-1), 300_000),
            ("num_turns", json!(0.0), 30_000),
            ("num_turns", json!(false), 30_000),
            ("num_turns", json!("0"), 30_000),
            ("num_turns", json!(null), 30_000),
            ("conversation_id", json!("nonempty"), 30_000),
            ("conversation_id", json!(" "), 30_000),
            ("conversation_id", json!(false), 30_000),
            ("conversation_id", json!(0), 30_000),
        ] {
            let mut bad = valid.clone();
            bad[key] = value;
            check_backoff(bad.to_string().into_bytes(), delay)?;
        }
        assert!(ledger.subscription_windows(pool)?.is_empty());
        Ok(())
    }

    #[test]
    fn claude_cache_requires_opt_in_and_uses_only_the_injected_root() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let cache = root.join("cache");
        fs::create_dir(&cache)?;
        let path = cache.join("claude-status-line.json");
        let mut data = json!({"rate_limits":{"five_hour":{"used_percentage":100},
            "seven_day":{"used_percentage":25},"primary":{"used_percent":50}}})
        .to_string()
        .into_bytes();
        data.resize(64 * 1024, b' ');
        fs::write(&path, &data)?;
        let ledger = Telemetry::open_database(&root)?;
        let pool = Uuid::now_v7();
        let refresh = |flag: Option<&OsStr>| {
            let factory =
                default_production_quota_source_factory(None, root.clone(), flag, |_| None);
            ReadOnlyQuotaCollector::new(Some(factory)).refresh_pool_at(&ledger, pool, "claude", 1)
        };
        for off in [None, Some(OsStr::new("0")), Some(OsStr::new("true"))] {
            assert_eq!(refresh(off)?, RefreshOutcome::Unavailable);
        }
        assert!(ledger.subscription_windows(pool)?.is_empty());
        let enabled = Some(OsStr::new("1"));
        assert_eq!(refresh(enabled)?, RefreshOutcome::Updated { windows: 2 });
        let windows = ledger.subscription_windows(pool)?;
        assert_eq!(windows.len(), 2);
        assert!(windows.iter().all(|w| w.source == "claude_status_line"
            && w.trust_tier == hex_protocol::QuotaTrustTier::LocalLedger
            && w.enforcement != hex_protocol::QuotaEnforcement::HardStop));
        assert_eq!(windows[0].window_id, "five_hour");
        assert_eq!(windows[0].remaining_bps, Some(0));
        assert_eq!(windows[1].window_id, "seven_day");
        assert!(ledger.fresh_subscription(pool)?.is_none());
        for invalid in [
            b"{".as_slice(),
            br#"{"five_hour":{"used_percentage":20}}"#,
            br#"{"rate_limits":{"primary":{"used_percent":50}}}"#,
        ] {
            fs::write(&path, invalid)?;
            assert_eq!(refresh(enabled)?, RefreshOutcome::Unavailable);
        }
        data.push(b' ');
        fs::write(&path, &data)?;
        assert_eq!(refresh(enabled)?, RefreshOutcome::Unavailable);
        fs::remove_file(&path)?;
        let other = root.join("other.json");
        fs::write(&other, &data[..64 * 1024])?;
        symlink(&other, &path)?;
        assert_eq!(refresh(enabled)?, RefreshOutcome::Unavailable);
        fs::remove_file(&path)?;
        fs::create_dir(&path)?;
        assert_eq!(refresh(enabled)?, RefreshOutcome::Unavailable);
        fs::remove_dir(&path)?;
        fs::remove_dir(&cache)?;
        symlink(&root, &cache)?;
        fs::rename(&other, root.join("claude-status-line.json"))?;
        assert_eq!(refresh(enabled)?, RefreshOutcome::Unavailable);
        assert_eq!(ledger.subscription_windows(pool)?, windows);
        Ok(())
    }

    #[test]
    fn opencode_without_a_limit_does_not_invent_a_percentage() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().canonicalize()?;
        let root = home.join(".local/share/opencode");
        std::fs::create_dir_all(&root)?;
        let db = rusqlite::Connection::open(root.join("opencode.db"))?;
        db.execute_batch("CREATE TABLE message(id TEXT PRIMARY KEY, data TEXT)")?;
        for (provider, output) in [("opencode-go", 5), ("other", 1000)] {
            let data = serde_json::json!({"role":"assistant","providerID":provider,
                "time":{"completed":1_790_000_000_000_u64},"rate_limits":{"primary":{"used_percent":90}},
                "tokens":{"input":10,"output":output,"cache":{"read":2}}});
            db.execute(
                "INSERT INTO message VALUES(?,?)",
                [provider, &data.to_string()],
            )?;
        }
        drop(db);
        let usage =
            local::opencode_go_usage(&root, &home.join("cache")).map_err(|_| Error::Invalid)?;
        assert_eq!(usage, 17);
        let ledger = Telemetry::open_database(&home)?;
        let pool = Uuid::now_v7();
        let factory =
            default_production_quota_source_factory(Some(home.clone()), home, None, |_| None);
        let reader = ReadOnlyQuotaCollector::new(Some(factory));
        assert_eq!(
            reader.refresh_pool_at(&ledger, pool, "opencode", 1)?,
            RefreshOutcome::Unavailable
        );
        assert!(ledger.subscription_windows(pool)?.is_empty());
        Ok(())
    }

    #[test]
    fn passive_refresh_is_advisory_and_offline_backs_off() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let home = dir.path().canonicalize()?;
        let ledger = Telemetry::open_database(&home)?;
        let sessions = home.join(".codex/sessions");
        std::fs::create_dir_all(&sessions)?;
        std::fs::write(
            sessions.join("a.jsonl"),
            r#"{"type":"event_msg","payload":{"type":"token_count","rate_limits":{"primary":{"window_minutes":10080,"used_percent":100}}}}"#,
        )?;
        let factory =
            default_production_quota_source_factory(Some(home.clone()), home, None, |_| None);
        let reader = ReadOnlyQuotaCollector::new(Some(factory));
        let pool = Uuid::now_v7();
        assert_eq!(
            reader.refresh_pool_at(&ledger, pool, "codex", 1)?,
            RefreshOutcome::Updated { windows: 1 }
        );
        assert_eq!(
            reader.refresh_pool_at(&ledger, pool, "codex", 60_000)?,
            RefreshOutcome::CacheHit
        );
        assert!(ledger.fresh_subscription(pool)?.is_none());
        assert_eq!(
            ledger.subscription_windows(pool)?[0].source,
            "codex_local_jsonl"
        );
        let agy = Uuid::now_v7();
        assert_eq!(
            reader.refresh_pool_at(&ledger, agy, "agy", 1)?,
            RefreshOutcome::Unavailable
        );
        assert_eq!(
            reader.refresh_pool_at(&ledger, agy, "agy", 2)?,
            RefreshOutcome::BackedOff {
                retry_after_ms: 299_999
            }
        );
        Ok(())
    }
}
