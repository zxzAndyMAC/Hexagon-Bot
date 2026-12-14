//! Online account plane. No local history input or file access.
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
/// Opaque host-issued keys, never account names, paths or addresses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BillingScope {
    pub host: u64,
    pub provider: u64,
    pub account_key: Option<u64>,
    pub project: u64,
    pub pool_kind: u64,
    pub model_set: u64,
}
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
    Provider,
    Estimate,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    Stale,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enforcement {
    Informational,
    ConfirmedHardStop,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: u64,
    pub metric: Metric,
    pub duration_s: Option<u64>,
    pub reset_s: Option<u64>,
    pub observed_s: u64,
    pub valid_until_s: u64,
    /// Provider-reported units only. Never infer from a percentage.
    pub remaining_units: Option<u64>,
    pub remaining_bps: Option<u16>,
    pub enforcement: Enforcement,
}
impl Window {
    pub fn freshness(&self, now: u64) -> Freshness {
        if now < self.observed_s || self.reset_s.is_some_and(|r| r <= now) {
            Freshness::Unknown
        } else if now >= self.valid_until_s {
            Freshness::Stale
        } else {
            Freshness::Fresh
        }
    }
}
#[derive(Clone, Debug)]
pub struct QuotaSnapshot {
    pub scope: BillingScope,
    pub source: Source,
    pub authoritative: bool,
    pub window: Window,
}
impl QuotaSnapshot {
    pub fn new(scope: BillingScope, source: Source, mut window: Window) -> Self {
        let authoritative = source != Source::Estimate && scope.account_key.is_some();
        if !authoritative {
            window.enforcement = Enforcement::Informational
        }
        Self {
            scope,
            source,
            authoritative,
            window,
        }
    }
    fn normalized(self) -> Self {
        let claimed = self.authoritative;
        let mut s = Self::new(self.scope, self.source, self.window);
        if !claimed {
            s.authoritative = false;
            s.window.enforcement = Enforcement::Informational;
        }
        s
    }
    /// One already scope-bound limitId at a time. Do not guess lengths from primary/secondary.
    pub fn parse(scope: BillingScope, source: Source, v: &Value, now: u64, ttl: u64) -> Vec<Self> {
        let windows = match source {
            Source::AppServer => [("primary", None), ("secondary", None)],
            Source::StatusLine => [("five_hour", Some(18000)), ("seven_day", Some(604800))],
            _ => return vec![],
        };
        windows
            .into_iter()
            .enumerate()
            .filter_map(|(id, (key, duration))| {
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
                Some(Self::new(
                    scope.clone(),
                    source,
                    Window {
                        id: id as u64,
                        metric: Metric::Subscription,
                        duration_s: duration
                            .or_else(|| x["windowDurationMins"].as_u64()?.checked_mul(60)),
                        reset_s: x["resetsAt"].as_u64().or(x["resets_at"].as_u64()),
                        observed_s: now,
                        valid_until_s: now.saturating_add(ttl),
                        remaining_units: None,
                        remaining_bps: Some(10000 - (used * 100.0).round() as u16),
                        enforcement: Enforcement::Informational,
                    },
                ))
            })
            .collect()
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
    scopes: HashMap<BillingScope, BTreeMap<(Metric, u64), Pair>>,
}
#[derive(Default, Debug)]
pub struct View<'a> {
    pub windows: Vec<(&'a QuotaSnapshot, Freshness)>,
    pub low: bool,
    pub hard_skip: bool,
}
impl View<'_> {
    /// Lower bound across applicable windows of one metric, for the host's
    /// single-writer reservation transaction. Missing quantities stay unknown.
    pub fn available_units(&self, metric: Metric) -> Option<u64> {
        self.windows
            .iter()
            .filter(|(s, f)| s.authoritative && *f == Freshness::Fresh && s.window.metric == metric)
            .filter_map(|(s, _)| s.window.remaining_units)
            .min()
    }
}
impl QuotaBook {
    pub fn ingest(&mut self, s: QuotaSnapshot) {
        let s = s.normalized();
        if s.window.remaining_bps.is_some_and(|n| n > 10000) {
            return;
        }
        let p = self
            .scopes
            .entry(s.scope.clone())
            .or_default()
            .entry((s.window.metric, s.window.id))
            .or_default();
        let update = s.authoritative || p.authoritative.is_none();
        let target = if s.authoritative {
            &mut p.authoritative
        } else {
            &mut p.advisory
        };
        if target
            .as_ref()
            .is_some_and(|old| old.window.observed_s >= s.window.observed_s)
        {
            return;
        }
        if update {
            let was_low = p.low && target.is_some();
            p.low = s
                .window
                .remaining_bps
                .is_some_and(|bps| bps <= 1000 || was_low && bps <= 1500);
        }
        *target = Some(s)
    }
    pub fn view(&self, scope: &BillingScope, now: u64) -> View<'_> {
        let mut v = View::default();
        for p in self.scopes.get(scope).into_iter().flat_map(|m| m.values()) {
            if let Some(s) = p.authoritative.as_ref().or(p.advisory.as_ref()) {
                let age = s.window.freshness(now);
                v.windows.push((s, age));
                if age == Freshness::Fresh {
                    v.low |= p.low;
                    v.hard_skip |=
                        s.authoritative && s.window.enforcement == Enforcement::ConfirmedHardStop;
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
        Capability::ReadOnly if scope.account_key.is_none() => Err(ProbeError::ScopeUnknown),
        Capability::ReadOnly => {
            let rows = source.collect(scope)?;
            if rows.iter().any(|r| &r.scope != scope) {
                return Err(ProbeError::ScopeUnknown);
            }
            Ok(rows.into_iter().map(QuotaSnapshot::normalized).collect())
        }
    }
}
