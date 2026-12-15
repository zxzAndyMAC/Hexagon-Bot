//! Online plane only. Each pool ID must include the host-resolved project,
//! plan, model set and limit identity. A metric is never inferred from units.
use hex_core::{BasisPoints, LogicalTime, MeasurementSource, PoolId, Revision};
pub use hex_core::{
    BillingScope, QuotaFreshness as Freshness, QuotaSnapshot, RateLimitEnforcement as Enforcement,
    RateLimitWindow as Window,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Canonical window ID for the 5-hour rolling subscription window.
pub const WINDOW_ID_FIVE_HOUR: &str = "five_hour";
/// Canonical window ID for the 7-day weekly subscription window.
pub const WINDOW_ID_SEVEN_DAY: &str = "seven_day";
/// Duration of the 5-hour rolling window in seconds (`18_000s`).
pub const FIVE_HOUR_SECS: u64 = 18_000;
/// Duration of the 7-day weekly window in seconds (`604_800s`).
pub const SEVEN_DAY_SECS: u64 = 604_800;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Metric {
    Requests,
    Tokens,
    Spend,
    Subscription,
}

/// Alias aligning with canonical quota-window key terminology.
pub type LimitMetric = Metric;

/// Three-tier honest source trust hierarchy (`Authoritative > LocalLedger > Estimated`).
///
/// Precedence order is strictly `Authoritative < LocalLedger < Estimated` so `min()` selects
/// the strongest trust tier and `max()` selects the weakest trust tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum QuotaTrustTier {
    Authoritative,
    LocalLedger,
    Estimated,
}

impl QuotaTrustTier {
    /// Derives the honest trust tier from a [`QuotaSnapshot`].
    #[must_use]
    pub fn from_snapshot(snapshot: &QuotaSnapshot) -> Self {
        if snapshot.authoritative
            && known(&snapshot.scope)
            && snapshot.measurement_source == MeasurementSource::Exact
        {
            Self::Authoritative
        } else if snapshot.measurement_source == MeasurementSource::ObservedLocal {
            Self::LocalLedger
        } else {
            Self::Estimated
        }
    }

    /// Only fresh [`QuotaTrustTier::Authoritative`] entries may ever activate `HardStop`.
    #[must_use]
    pub const fn can_trigger_hard_stop(self) -> bool {
        matches!(self, Self::Authoritative)
    }
}

/// Canonical 5-tuple storage key preventing single-window collapse across windows and trust tiers.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QuotaWindowKey {
    pub scope: BillingScope,
    pub pool_id: PoolId,
    pub metric: Metric,
    pub window_id: String,
    pub trust_tier: QuotaTrustTier,
}

impl QuotaWindowKey {
    /// Constructs a canonical 5-tuple key with `pool_id` synchronized to `scope.pool_id`.
    #[must_use]
    pub fn new(
        scope: BillingScope,
        metric: Metric,
        window_id: impl Into<String>,
        trust_tier: QuotaTrustTier,
    ) -> Self {
        let pool_id = scope.pool_id.clone();
        Self {
            scope,
            pool_id,
            metric,
            window_id: window_id.into(),
            trust_tier,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    AppServer,
    StatusLine,
}

fn known(scope: &BillingScope) -> bool {
    !scope.account_key.is_empty()
        && !scope.provider.is_empty()
        && !scope.pool_id.as_str().is_empty()
        && !scope.host_id.as_str().is_empty()
}
fn normalized(mut s: QuotaSnapshot) -> QuotaSnapshot {
    s.authoritative &= known(&s.scope) && s.measurement_source == MeasurementSource::Exact;
    if !s.authoritative {
        for w in &mut s.windows {
            w.enforcement = Enforcement::SoftWarn;
        }
    }
    s
}
/// Adapter for one provider limit. Percentages alone are always advisory.
/// Anchor absolute reset timestamps to the host's paired wall / logical reading.
pub fn parse(
    scope: BillingScope,
    source: Source,
    v: &Value,
    now: LogicalTime,
    wall: hex_core::TimestampMs,
    ttl_ms: u64,
    revision: Revision,
) -> QuotaSnapshot {
    let fields = match source {
        Source::AppServer => [("primary", None), ("secondary", None)],
        Source::StatusLine => [("five_hour", Some(18000)), ("seven_day", Some(604800))],
    };
    let windows = fields
        .into_iter()
        .filter_map(|(key, duration)| {
            let x = if source == Source::StatusLine {
                &v["rate_limits"][key]
            } else {
                &v[key]
            };
            let used = x["usedPercent"]
                .as_f64()
                .or(x["used_percentage"].as_f64())?;
            if !(0.0..=100.0).contains(&used) {
                return None;
            }
            let reset_at = match x["resetsAt"].as_u64().or(x["resets_at"].as_u64()) {
                Some(sec) => {
                    Some(now.saturating_add(sec.checked_mul(1000)?.saturating_sub(wall.as_u64())))
                }
                None => None,
            };
            Some(Window {
                window_id: key.into(),
                duration_secs: duration
                    .or_else(|| x["windowDurationMins"].as_u64()?.checked_mul(60)),
                used_bps: BasisPoints::new((used * 100.0).round() as u16),
                remaining_units: None,
                reset_at,
                observed_at: now,
                valid_until: now.saturating_add(ttl_ms),
                enforcement: Enforcement::SoftWarn,
            })
        })
        .collect();
    normalized(QuotaSnapshot {
        scope,
        revision,
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        windows,
        observed_at: now,
    })
}

/// The adapter uses half-open intervals and rejects observations from the future.
pub fn freshness(w: &Window, now: LogicalTime) -> Freshness {
    if now < w.observed_at || w.reset_at.is_some_and(|r| now >= r) {
        Freshness::Unknown
    } else if now >= w.valid_until {
        Freshness::Stale
    } else {
        w.effective_freshness(now)
    }
}

#[derive(Default)]
struct TieredSlot {
    authoritative: Option<QuotaSnapshot>,
    local_ledger: Option<QuotaSnapshot>,
    estimated: Option<QuotaSnapshot>,
    low: bool,
}

impl TieredSlot {
    fn effective(&self) -> Option<(QuotaTrustTier, &QuotaSnapshot)> {
        if let Some(s) = self.authoritative.as_ref() {
            Some((QuotaTrustTier::Authoritative, s))
        } else if let Some(s) = self.local_ledger.as_ref() {
            Some((QuotaTrustTier::LocalLedger, s))
        } else {
            self.estimated
                .as_ref()
                .map(|s| (QuotaTrustTier::Estimated, s))
        }
    }

    fn by_tier(&self, tier: QuotaTrustTier) -> Option<&QuotaSnapshot> {
        match tier {
            QuotaTrustTier::Authoritative => self.authoritative.as_ref(),
            QuotaTrustTier::LocalLedger => self.local_ledger.as_ref(),
            QuotaTrustTier::Estimated => self.estimated.as_ref(),
        }
    }

    fn by_tier_mut(&mut self, tier: QuotaTrustTier) -> &mut Option<QuotaSnapshot> {
        match tier {
            QuotaTrustTier::Authoritative => &mut self.authoritative,
            QuotaTrustTier::LocalLedger => &mut self.local_ledger,
            QuotaTrustTier::Estimated => &mut self.estimated,
        }
    }

    fn is_winning_tier(&self, tier: QuotaTrustTier) -> bool {
        match tier {
            QuotaTrustTier::Authoritative => true,
            QuotaTrustTier::LocalLedger => self.authoritative.is_none(),
            QuotaTrustTier::Estimated => {
                self.authoritative.is_none() && self.local_ledger.is_none()
            }
        }
    }
}

#[derive(Default)]
pub struct QuotaBook {
    scopes: HashMap<BillingScope, BTreeMap<(Metric, String), TieredSlot>>,
}

/// Owned multi-window quota entry ready for daemon/UI summary and hover-popover views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaWindowEntry {
    pub key: QuotaWindowKey,
    pub duration_secs: Option<u64>,
    pub remaining_bps: Option<BasisPoints>,
    pub used_bps: Option<BasisPoints>,
    pub remaining_units: Option<u64>,
    pub reset_at: Option<LogicalTime>,
    pub observed_at: LogicalTime,
    pub valid_until: LogicalTime,
    pub freshness: Freshness,
    pub enforcement: Enforcement,
    pub revision: Revision,
    pub authoritative: bool,
    pub hard_stop_active: bool,
}

/// Multi-window view for a [`BillingScope`] keeping every window (e.g. `five_hour` + `seven_day`)
/// independent while exposing a deterministic [`Self::tightest_window`] micro-card selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiWindowQuotaView {
    pub scope: BillingScope,
    pub windows: Vec<QuotaWindowEntry>,
    pub low_quota_warning: bool,
    pub hard_stop_active: bool,
}

impl MultiWindowQuotaView {
    #[must_use]
    pub fn windows(&self) -> &[QuotaWindowEntry] {
        &self.windows
    }

    #[must_use]
    pub fn window(&self, metric: Metric, window_id: &str) -> Option<&QuotaWindowEntry> {
        self.windows
            .iter()
            .find(|entry| entry.key.metric == metric && entry.key.window_id == window_id)
    }

    #[must_use]
    pub fn fresh_windows(&self) -> Vec<&QuotaWindowEntry> {
        self.windows
            .iter()
            .filter(|entry| entry.freshness == Freshness::Fresh)
            .collect()
    }

    /// Selects the tightest fresh window with a known remaining percentage for micro-card display.
    ///
    /// Ordering: lowest `remaining_bps`, then strongest `trust_tier`, then earliest `reset_at`,
    /// then shortest `duration_secs`, then lexicographical `window_id`.
    #[must_use]
    pub fn tightest_window(&self) -> Option<&QuotaWindowEntry> {
        self.windows
            .iter()
            .filter(|entry| entry.freshness == Freshness::Fresh && entry.remaining_bps.is_some())
            .min_by(|a, b| {
                let a_rem = a.remaining_bps.map_or(u16::MAX, BasisPoints::as_u16);
                let b_rem = b.remaining_bps.map_or(u16::MAX, BasisPoints::as_u16);
                a_rem
                    .cmp(&b_rem)
                    .then_with(|| a.key.trust_tier.cmp(&b.key.trust_tier))
                    .then_with(|| {
                        a.reset_at
                            .map_or(u64::MAX, LogicalTime::as_u64)
                            .cmp(&b.reset_at.map_or(u64::MAX, LogicalTime::as_u64))
                    })
                    .then_with(|| {
                        a.duration_secs
                            .unwrap_or(u64::MAX)
                            .cmp(&b.duration_secs.unwrap_or(u64::MAX))
                    })
                    .then_with(|| a.key.window_id.cmp(&b.key.window_id))
            })
    }
}

fn build_window_entry(
    scope: &BillingScope,
    metric: Metric,
    tier: QuotaTrustTier,
    snapshot: &QuotaSnapshot,
    now: LogicalTime,
) -> QuotaWindowEntry {
    let w = &snapshot.windows[0];
    let age = if snapshot.observed_at > now {
        Freshness::Unknown
    } else {
        freshness(w, now)
    };
    let is_unknown = age == Freshness::Unknown;
    let remaining_bps = if is_unknown { None } else { w.remaining_bps() };
    let used_bps = if is_unknown { None } else { w.used_bps };
    let remaining_units = if is_unknown {
        None
    } else {
        w.remaining_units
    };
    let authoritative = tier == QuotaTrustTier::Authoritative && snapshot.authoritative;
    let hard_stop_active =
        age == Freshness::Fresh && tier.can_trigger_hard_stop() && authoritative && w.is_hard_exhausted(now);

    QuotaWindowEntry {
        key: QuotaWindowKey::new(scope.clone(), metric, w.window_id.clone(), tier),
        duration_secs: w.duration_secs,
        remaining_bps,
        used_bps,
        remaining_units,
        reset_at: w.reset_at,
        observed_at: w.observed_at,
        valid_until: w.valid_until,
        freshness: age,
        enforcement: w.enforcement,
        revision: snapshot.revision,
        authoritative,
        hard_stop_active,
    }
}

pub struct WindowView<'a> {
    pub metric: Metric,
    pub snapshot: &'a QuotaSnapshot,
    pub freshness: Freshness,
}
impl WindowView<'_> {
    pub fn window(&self) -> &Window {
        &self.snapshot.windows[0]
    }
}
#[derive(Default)]
pub struct View<'a> {
    pub windows: Vec<WindowView<'a>>,
    pub low: bool,
    pub hard_skip: bool,
}
impl View<'_> {
    pub fn available_units(&self, metric: Metric) -> Option<u64> {
        self.windows
            .iter()
            .filter(|v| {
                v.metric == metric && v.snapshot.authoritative && v.freshness == Freshness::Fresh
            })
            .filter_map(|v| v.window().remaining_units)
            .min()
    }
}
impl QuotaBook {
    /// Partial multi-window updates do not evict unrelated constraints.
    pub fn ingest(&mut self, metric: Metric, snapshot: QuotaSnapshot) {
        let inferred_tier = QuotaTrustTier::from_snapshot(&snapshot);
        let _ = self.ingest_tiered(metric, inferred_tier, snapshot);
    }

    /// Tier-aware multi-window ingestion keyed by canonical 5-tuple `(scope, pool_id, metric, window_id, trust_tier)`.
    ///
    /// - Rejects out-of-order observations per 5-tuple key (`older revision` or `older observed_at`).
    /// - Enforces fail-closed tier bounds: non-authoritative tiers NEVER escalate to `Authoritative`,
    ///   NEVER overwrite an `Authoritative` entry, and NEVER activate `HardStop`.
    /// - Returns `true` if at least one window was accepted.
    pub fn ingest_tiered(
        &mut self,
        metric: Metric,
        requested_tier: QuotaTrustTier,
        snapshot: QuotaSnapshot,
    ) -> bool {
        let mut s = normalized(snapshot);
        // Fail-closed: effective tier can NEVER be stronger than what snapshot evidence proves
        // AND can NEVER be stronger than caller's declared `requested_tier`.
        let proven_tier = QuotaTrustTier::from_snapshot(&s);
        let effective_tier = proven_tier.max(requested_tier);
        if effective_tier != QuotaTrustTier::Authoritative {
            s.authoritative = false;
            for w in &mut s.windows {
                w.enforcement = Enforcement::SoftWarn;
            }
        }

        let windows = std::mem::take(&mut s.windows);
        let mut accepted_any = false;
        for window in windows {
            if window.window_id.is_empty() {
                continue;
            }
            let slot = self
                .scopes
                .entry(s.scope.clone())
                .or_default()
                .entry((metric, window.window_id.clone()))
                .or_default();
            let update_low = slot.is_winning_tier(effective_tier);
            let target = slot.by_tier_mut(effective_tier);
            if target.as_ref().is_some_and(|old| {
                old.revision > s.revision
                    || old.windows[0].observed_at > window.observed_at
                    || (old.revision == s.revision
                        && old.windows[0].observed_at == window.observed_at)
            }) {
                continue;
            }
            let had_prev = target.is_some();
            *target = Some(QuotaSnapshot {
                windows: vec![window.clone()],
                ..s.clone()
            });
            if update_low {
                let was_low = slot.low && had_prev;
                slot.low = window.remaining_bps().is_some_and(|n| {
                    n.as_u16() <= hex_core::LOW_QUOTA_ENTER_BPS
                        || was_low && n.as_u16() <= hex_core::LOW_QUOTA_CLEAR_BPS
                });
            }
            accepted_any = true;
        }
        accepted_any
    }

    pub fn view(&self, scope: &BillingScope, now: LogicalTime) -> View<'_> {
        let mut v = View::default();
        for ((metric, _), slot) in self.scopes.get(scope).into_iter().flatten() {
            if let Some((tier, s)) = slot.effective() {
                let w = &s.windows[0];
                let age = if s.observed_at > now {
                    Freshness::Unknown
                } else {
                    freshness(w, now)
                };
                v.windows.push(WindowView {
                    metric: *metric,
                    snapshot: s,
                    freshness: age,
                });
                if age == Freshness::Fresh {
                    v.low |= slot.low;
                    v.hard_skip |=
                        tier.can_trigger_hard_stop() && s.authoritative && w.is_hard_exhausted(now);
                }
            }
        }
        v
    }

    /// Returns a Wave 3 multi-window view preserving every independent window (e.g. `five_hour`
    /// and `seven_day`) along with per-window freshness, trust tier, and `hard_stop_active`.
    #[must_use]
    pub fn multi_window_view(
        &self,
        scope: &BillingScope,
        now: LogicalTime,
    ) -> MultiWindowQuotaView {
        let mut windows = Vec::new();
        let mut low_quota_warning = false;
        let mut hard_stop_active = false;

        for ((metric, _), slot) in self.scopes.get(scope).into_iter().flatten() {
            if let Some((tier, snapshot)) = slot.effective() {
                let entry = build_window_entry(scope, *metric, tier, snapshot, now);
                if entry.freshness == Freshness::Fresh {
                    low_quota_warning |= slot.low;
                    hard_stop_active |= entry.hard_stop_active;
                }
                windows.push(entry);
            }
        }

        MultiWindowQuotaView {
            scope: scope.clone(),
            windows,
            low_quota_warning,
            hard_stop_active,
        }
    }

    /// Looks up a single window by its canonical 5-tuple [`QuotaWindowKey`].
    #[must_use]
    pub fn window_entry(
        &self,
        key: &QuotaWindowKey,
        now: LogicalTime,
    ) -> Option<QuotaWindowEntry> {
        if key.pool_id != key.scope.pool_id {
            return None;
        }
        let slot = self
            .scopes
            .get(&key.scope)?
            .get(&(key.metric, key.window_id.clone()))?;
        let snapshot = slot.by_tier(key.trust_tier)?;
        Some(build_window_entry(
            &key.scope,
            key.metric,
            key.trust_tier,
            snapshot,
            now,
        ))
    }

    /// Lists every canonical 5-tuple [`QuotaWindowKey`] currently stored for `scope`.
    #[must_use]
    pub fn tracked_keys(&self, scope: &BillingScope) -> Vec<QuotaWindowKey> {
        let mut keys = Vec::new();
        for ((metric, window_id), slot) in self.scopes.get(scope).into_iter().flatten() {
            for tier in [
                QuotaTrustTier::Authoritative,
                QuotaTrustTier::LocalLedger,
                QuotaTrustTier::Estimated,
            ] {
                if slot.by_tier(tier).is_some() {
                    keys.push(QuotaWindowKey::new(
                        scope.clone(),
                        *metric,
                        window_id.clone(),
                        tier,
                    ));
                }
            }
        }
        keys
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeError {
    SideEffectRisk,
    ScopeUnknown,
    CapabilityMissing,
    Busy,
}
pub enum Capability {
    ReadOnly,
    SessionResume,
    Missing,
}
pub trait QuotaSource {
    fn capability(&self) -> Capability;
    fn collect(&mut self, scope: &BillingScope) -> Result<Vec<QuotaSnapshot>, ProbeError>;
}
pub fn probe(
    source: &mut dyn QuotaSource,
    scope: &BillingScope,
) -> Result<Vec<QuotaSnapshot>, ProbeError> {
    match source.capability() {
        Capability::SessionResume => Err(ProbeError::SideEffectRisk),
        Capability::Missing => Err(ProbeError::CapabilityMissing),
        Capability::ReadOnly if !known(scope) => Err(ProbeError::ScopeUnknown),
        Capability::ReadOnly => {
            let rows = source.collect(scope)?;
            if rows.iter().any(|r| &r.scope != scope) {
                return Err(ProbeError::ScopeUnknown);
            }
            Ok(rows.into_iter().map(normalized).collect())
        }
    }
}
