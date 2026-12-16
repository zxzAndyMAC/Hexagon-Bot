//! Pure fail-closed HTTP rate-limit header parser for Anthropic, OpenAI/compatible,
//! and `retry-after` responses, emitting exact authoritative [`QuotaSnapshot`] values.

use std::collections::{BTreeMap, BTreeSet};

use hex_core::{
    BasisPoints, BillingScope, ExecutionHostId, LogicalTime, MeasurementSource, PoolId,
    QuotaSnapshot, RateLimitEnforcement, RateLimitWindow, Revision,
};

use crate::quota::{
    FIVE_HOUR_SECS, Metric, SEVEN_DAY_SECS, WINDOW_ID_FIVE_HOUR, WINDOW_ID_SEVEN_DAY,
};
pub use crate::time_parse::parse_reset_ms;
use crate::time_parse::parse_retry_after_ms;

/// Default freshness TTL for HTTP header quota observations (60 seconds).
pub const DEFAULT_HEADER_TTL_MS: u64 = 60_000;

/// Parses provider HTTP rate-limit headers into authoritative [`QuotaSnapshot`] values.
#[must_use]
pub fn parse_rate_limit_headers<K: AsRef<str>, V: AsRef<str>>(
    provider: &str,
    headers: &[(K, V)],
    now_ms: u64,
) -> Vec<QuotaSnapshot> {
    let prov = provider.trim().to_ascii_lowercase();
    if prov.is_empty() {
        return Vec::new();
    }
    let scope = BillingScope {
        host_id: ExecutionHostId::local_host(),
        provider: prov.clone(),
        account_key: "provider_http_headers".to_owned(),
        pool_id: PoolId::new(format!("{prov}:http_headers")),
    };
    parse_rate_limit_headers_for_scope(
        &scope,
        headers,
        now_ms,
        DEFAULT_HEADER_TTL_MS,
        Revision::initial(),
    )
    .into_iter()
    .map(|(_, snap)| snap)
    .collect()
}

/// Scope-aware variant returning `(Metric, QuotaSnapshot)` pairs for direct [`crate::QuotaBook`] ingestion.
#[must_use]
pub fn parse_rate_limit_headers_for_scope<K: AsRef<str>, V: AsRef<str>>(
    scope: &BillingScope,
    headers: &[(K, V)],
    now_ms: u64,
    ttl_ms: u64,
    revision: Revision,
) -> Vec<(Metric, QuotaSnapshot)> {
    let mut map: BTreeMap<String, &str> = BTreeMap::new();
    for (k, v) in headers {
        let (key, val) = (k.as_ref().trim().to_ascii_lowercase(), v.as_ref().trim());
        if !key.is_empty() && !val.is_empty() {
            map.insert(key, val);
        }
    }
    let obs = LogicalTime::new(now_ms);
    let valid = LogicalTime::new(now_ms.saturating_add(ttl_ms));
    let snap = |w: RateLimitWindow| QuotaSnapshot {
        scope: scope.clone(),
        revision,
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        windows: vec![w],
        observed_at: obs,
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    const SPECS: &[(&str, Metric, &str, bool)] = &[
        (
            "rpm",
            Metric::Requests,
            "anthropic-ratelimit-requests",
            true,
        ),
        ("tpm", Metric::Tokens, "anthropic-ratelimit-tokens", true),
        (
            "input_tpm",
            Metric::Tokens,
            "anthropic-ratelimit-input-tokens",
            true,
        ),
        (
            "output_tpm",
            Metric::Tokens,
            "anthropic-ratelimit-output-tokens",
            true,
        ),
        ("rpm", Metric::Requests, "requests", false),
        ("tpm", Metric::Tokens, "tokens", false),
    ];
    for &(id, metric, pfx, is_anth) in SPECS {
        if seen.contains(id) {
            continue;
        }
        let (k_lim, k_rem, k_rst) = if is_anth {
            (
                format!("{pfx}-limit"),
                format!("{pfx}-remaining"),
                format!("{pfx}-reset"),
            )
        } else {
            (
                format!("x-ratelimit-limit-{pfx}"),
                format!("x-ratelimit-remaining-{pfx}"),
                format!("x-ratelimit-reset-{pfx}"),
            )
        };
        let (Some(ls), Some(rs)) = (map.get(&k_lim), map.get(&k_rem)) else {
            continue;
        };
        let (Ok(lim), Ok(rem)) = (ls.parse::<u64>(), rs.parse::<u64>()) else {
            continue;
        };
        if lim == 0 || rem > lim {
            continue;
        }
        let bps = ((u128::from(lim - rem) * 10_000 + u128::from(lim) / 2) / u128::from(lim))
            .min(10_000) as u16;
        let reset_at = map
            .get(&k_rst)
            .and_then(|s| parse_reset_ms(s, now_ms))
            .map(LogicalTime::new);
        seen.insert(id);
        out.push((
            metric,
            snap(RateLimitWindow {
                window_id: id.to_owned(),
                duration_secs: Some(60),
                used_bps: BasisPoints::new(bps),
                remaining_units: Some(rem),
                reset_at,
                observed_at: obs,
                valid_until: valid,
                enforcement: if rem == 0 {
                    RateLimitEnforcement::HardStop
                } else {
                    RateLimitEnforcement::SoftWarn
                },
            }),
        ));
    }
    for (id, dur, pfx) in [
        (
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            "anthropic-ratelimit-unified-5h",
        ),
        (
            WINDOW_ID_SEVEN_DAY,
            SEVEN_DAY_SECS,
            "anthropic-ratelimit-unified-7d",
        ),
    ] {
        let Some(u) = map
            .get(&format!("{pfx}-utilization"))
            .and_then(|s| s.parse::<f64>().ok())
        else {
            continue;
        };
        if !u.is_finite() || !(0.0..=1.0).contains(&u) {
            continue;
        }
        let bps = (u * 10_000.0).round().clamp(0.0, 10_000.0) as u16;
        let hard = bps == 10_000
            || map
                .get(&format!("{pfx}-status"))
                .is_some_and(|s| s.eq_ignore_ascii_case("rejected"));
        let reset_at = map
            .get(&format!("{pfx}-reset"))
            .and_then(|s| parse_reset_ms(s, now_ms))
            .map(LogicalTime::new);
        out.push((
            Metric::Subscription,
            snap(RateLimitWindow {
                window_id: id.to_owned(),
                duration_secs: Some(dur),
                used_bps: BasisPoints::new(bps),
                remaining_units: None,
                reset_at,
                observed_at: obs,
                valid_until: valid,
                enforcement: if hard {
                    RateLimitEnforcement::HardStop
                } else {
                    RateLimitEnforcement::SoftWarn
                },
            }),
        ));
    }
    if let Some(ra) = map.get("retry-after")
        && let Some(reset_ms) = parse_retry_after_ms(ra, now_ms)
        && reset_ms > now_ms
    {
        out.push((
            Metric::Requests,
            snap(RateLimitWindow {
                window_id: "retry_after".to_owned(),
                duration_secs: Some((reset_ms - now_ms).div_ceil(1_000)),
                used_bps: Some(BasisPoints::FULL),
                remaining_units: Some(0),
                reset_at: Some(LogicalTime::new(reset_ms)),
                observed_at: obs,
                valid_until: LogicalTime::new(reset_ms.max(now_ms.saturating_add(ttl_ms))),
                enforcement: RateLimitEnforcement::HardStop,
            }),
        ));
    }
    out
}
