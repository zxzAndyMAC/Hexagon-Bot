//! Online plane only. Each pool ID must include the host-resolved project,
//! plan, model set and limit identity. A metric is never inferred from units.
use hex_core::{BasisPoints, LogicalTime, MeasurementSource, Revision};
pub use hex_core::{
    BillingScope, QuotaFreshness as Freshness, QuotaSnapshot, RateLimitEnforcement as Enforcement,
    RateLimitWindow as Window,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Ord, PartialOrd)]
pub enum Metric {
    Requests,
    Tokens,
    Spend,
    Subscription,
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
struct Pair {
    authoritative: Option<QuotaSnapshot>,
    advisory: Option<QuotaSnapshot>,
    low: bool,
}
#[derive(Default)]
pub struct QuotaBook {
    scopes: HashMap<BillingScope, BTreeMap<(Metric, String), Pair>>,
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
        let mut s = normalized(snapshot);
        let windows = std::mem::take(&mut s.windows);
        for window in windows {
            if window.window_id.is_empty() {
                continue;
            }
            let p = self
                .scopes
                .entry(s.scope.clone())
                .or_default()
                .entry((metric, window.window_id.clone()))
                .or_default();
            let update = s.authoritative || p.authoritative.is_none();
            let target = if s.authoritative {
                &mut p.authoritative
            } else {
                &mut p.advisory
            };
            if target.as_ref().is_some_and(|old| {
                old.revision > s.revision
                    || old.windows[0].observed_at > window.observed_at
                    || old.revision == s.revision
                        && old.windows[0].observed_at == window.observed_at
            }) {
                continue;
            }
            if update {
                let was_low = p.low && target.is_some();
                p.low = window.remaining_bps().is_some_and(|n| {
                    n.as_u16() <= hex_core::LOW_QUOTA_ENTER_BPS
                        || was_low && n.as_u16() <= hex_core::LOW_QUOTA_CLEAR_BPS
                });
            }
            *target = Some(QuotaSnapshot {
                windows: vec![window],
                ..s.clone()
            });
        }
    }
    pub fn view(&self, scope: &BillingScope, now: LogicalTime) -> View<'_> {
        let mut v = View::default();
        for ((metric, _), p) in self.scopes.get(scope).into_iter().flatten() {
            if let Some(s) = p.authoritative.as_ref().or(p.advisory.as_ref()) {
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
                    v.low |= p.low;
                    v.hard_skip |= s.authoritative && w.is_hard_exhausted(now);
                }
            }
        }
        v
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
