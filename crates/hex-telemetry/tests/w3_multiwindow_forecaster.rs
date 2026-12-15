//! Wave 3 integration and boundary tests for `crates/hex-telemetry` (B1–B3):
//! - B1 Multi-window `QuotaBook`: `five_hour` (18000s) + `seven_day` (604800s) coexistence
//!   without collapse, out-of-order rejection, partial update isolation, single-window
//!   expiration/reset isolation, 3-tier trust hierarchy (`Authoritative > LocalLedger > Estimated`),
//!   non-authoritative never triggering `HardStop` even at 0 bps, and `tightest_window()`.
//! - B2 `BurnRateForecaster`: 15-min slope ETA math, `<2` samples / idle / post-reset honestly
//!   returning `None`, out-of-order rejection, `advisory_only == true` always.
//! - B3 `PricingCatalog` & `CostAggregator`: versioned `effective_from <= observed_at` lookup,
//!   exact integer micro-USD arithmetic, partial known totals + separate `unknown_pricing_count`,
//!   and NEVER reporting `$0.00` for unpriced calls.

use hex_core::{
    AttemptId, BackendId, BasisPoints, BillingMode, BillingScope, BotId, DeterministicIdGen,
    ExecutionEpoch, ExecutionHostId, IdentityConfidence, LogicalTime, MeasurementSource, PoolId,
    QuotaSnapshot, RateLimitEnforcement, RateLimitWindow, RequestId, Revision, SessionId,
    TimestampMs, TokenCounts, TurnId, UsageRecord, UsageRecordId,
};
use hex_telemetry::{
    BurnRateForecaster, BurnRateSample, CostAggregator, CurrencyCode, DEFAULT_BURN_WINDOW_MS,
    FIVE_HOUR_SECS, ModelPriceEntry, PricedUsageOutcome, PricingCatalog, QuotaBook, QuotaTrustTier,
    QuotaWindowKey, SEVEN_DAY_SECS, UnknownPricingReason, WINDOW_ID_FIVE_HOUR, WINDOW_ID_SEVEN_DAY,
    quota::{self, Freshness, Metric, Source},
};
use serde_json::json;

fn test_scope(pool: &str) -> BillingScope {
    BillingScope {
        host_id: ExecutionHostId::local_host(),
        provider: "claude".to_owned(),
        account_key: "acct-primary".to_owned(),
        pool_id: PoolId::new(pool),
    }
}

fn make_window(
    window_id: &str,
    duration_secs: u64,
    used_bps: u16,
    observed_ms: u64,
    valid_until_ms: u64,
    reset_at_ms: Option<u64>,
    enforcement: RateLimitEnforcement,
) -> RateLimitWindow {
    RateLimitWindow {
        window_id: window_id.to_owned(),
        duration_secs: Some(duration_secs),
        used_bps: BasisPoints::new(used_bps),
        remaining_units: None,
        reset_at: reset_at_ms.map(LogicalTime::new),
        observed_at: LogicalTime::new(observed_ms),
        valid_until: LogicalTime::new(valid_until_ms),
        enforcement,
    }
}

#[test]
fn dual_window_five_hour_and_seven_day_coexist_and_expire_independently() {
    let scope = test_scope("claude:max:sonnet-opus");
    let mut book = QuotaBook::default();

    // Parse dual-window Claude StatusLine observation:
    // 5h used 80% (20% remaining), resets at wall + 10s;
    // 7d used 25% (75% remaining), resets at wall + 300s.
    let parsed = quota::parse(
        scope.clone(),
        Source::StatusLine,
        &json!({
            "rate_limits": {
                "five_hour": { "used_percentage": 80.0, "resets_at": 1_700_000_010 },
                "seven_day": { "used_percentage": 25.0, "resets_at": 1_700_000_300 }
            }
        }),
        LogicalTime::new(1_000),
        TimestampMs::new(1_700_000_000_000),
        60_000,
        Revision::new(1),
    );
    book.ingest(Metric::Subscription, parsed);

    // At t = 5_000 ms, BOTH windows coexist independently and are Fresh.
    let view_t5 = book.multi_window_view(&scope, LogicalTime::new(5_000));
    assert_eq!(view_t5.windows().len(), 2);
    let w5h = view_t5.window(Metric::Subscription, WINDOW_ID_FIVE_HOUR);
    let w7d = view_t5.window(Metric::Subscription, WINDOW_ID_SEVEN_DAY);
    assert!(w5h.is_some() && w7d.is_some());
    if let (Some(five), Some(seven)) = (w5h, w7d) {
        assert_eq!(five.duration_secs, Some(FIVE_HOUR_SECS));
        assert_eq!(seven.duration_secs, Some(SEVEN_DAY_SECS));
        assert_eq!(five.remaining_bps.map(BasisPoints::as_u16), Some(2_000));
        assert_eq!(seven.remaining_bps.map(BasisPoints::as_u16), Some(7_500));
        assert_eq!(five.freshness, Freshness::Fresh);
        assert_eq!(seven.freshness, Freshness::Fresh);
        assert_eq!(five.key.trust_tier, QuotaTrustTier::Authoritative);
        assert_eq!(seven.key.trust_tier, QuotaTrustTier::Authoritative);
        assert_eq!(five.key.pool_id, scope.pool_id);
    }
    // Tightest window for micro-card is five_hour (20% remaining < 75% remaining).
    assert_eq!(
        view_t5.tightest_window().map(|w| w.key.window_id.as_str()),
        Some(WINDOW_ID_FIVE_HOUR)
    );

    // Partial update to ONLY five_hour (rev 2) MUST NOT delete or overwrite seven_day!
    let partial_5h = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(2),
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        observed_at: LogicalTime::new(6_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            8500, // 15% remaining
            6_000,
            66_000,
            Some(11_000),
            RateLimitEnforcement::SoftWarn,
        )],
    };
    assert!(book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::Authoritative,
        partial_5h
    ));

    let view_t7 = book.multi_window_view(&scope, LogicalTime::new(7_000));
    assert_eq!(view_t7.windows().len(), 2);
    assert_eq!(
        view_t7
            .window(Metric::Subscription, WINDOW_ID_FIVE_HOUR)
            .and_then(|w| w.remaining_bps)
            .map(BasisPoints::as_u16),
        Some(1_500)
    );
    assert_eq!(
        view_t7
            .window(Metric::Subscription, WINDOW_ID_SEVEN_DAY)
            .and_then(|w| w.remaining_bps)
            .map(BasisPoints::as_u16),
        Some(7_500)
    );

    // At t = 11_000 ms, five_hour hits reset_at -> ONLY five_hour turns Unknown (and hides
    // stale pre-reset bps!), while seven_day stays Fresh with exact 7500 bps & reset_at!
    let view_t11 = book.multi_window_view(&scope, LogicalTime::new(11_000));
    let five_after = view_t11.window(Metric::Subscription, WINDOW_ID_FIVE_HOUR);
    let seven_after = view_t11.window(Metric::Subscription, WINDOW_ID_SEVEN_DAY);
    assert!(five_after.is_some() && seven_after.is_some());
    if let (Some(five), Some(seven)) = (five_after, seven_after) {
        assert_eq!(five.freshness, Freshness::Unknown);
        assert_eq!(five.remaining_bps, None);
        assert_eq!(five.used_bps, None);
        assert_eq!(seven.freshness, Freshness::Fresh);
        assert_eq!(seven.remaining_bps.map(BasisPoints::as_u16), Some(7_500));
        assert_eq!(seven.reset_at, Some(LogicalTime::new(301_000)));
    }
    // Tightest fresh window now falls cleanly to seven_day!
    assert_eq!(
        view_t11.tightest_window().map(|w| w.key.window_id.as_str()),
        Some(WINDOW_ID_SEVEN_DAY)
    );
}

#[test]
fn out_of_order_observations_are_rejected_per_canonical_key() {
    let scope = test_scope("codex:pro:gpt5");
    let mut book = QuotaBook::default();

    let newer = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(5),
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        observed_at: LogicalTime::new(50_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            4_000, // 60% remaining
            50_000,
            110_000,
            Some(200_000),
            RateLimitEnforcement::SoftWarn,
        )],
    };
    assert!(book.ingest_tiered(Metric::Subscription, QuotaTrustTier::Authoritative, newer));

    // Older revision MUST be rejected even with a newer timestamp.
    let older_rev = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(4),
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        observed_at: LogicalTime::new(60_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            9_900,
            60_000,
            120_000,
            Some(200_000),
            RateLimitEnforcement::SoftWarn,
        )],
    };
    assert!(!book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::Authoritative,
        older_rev
    ));

    // Same revision with older observed_at MUST also be rejected.
    let older_ts = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(5),
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        observed_at: LogicalTime::new(49_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            9_900,
            49_000,
            120_000,
            Some(200_000),
            RateLimitEnforcement::SoftWarn,
        )],
    };
    assert!(!book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::Authoritative,
        older_ts
    ));

    let view = book.multi_window_view(&scope, LogicalTime::new(60_000));
    let w = view.window(Metric::Subscription, WINDOW_ID_FIVE_HOUR);
    assert_eq!(w.and_then(|e| e.remaining_bps).map(BasisPoints::as_u16), Some(6_000));
    assert_eq!(w.map(|e| e.revision), Some(Revision::new(5)));
}

#[test]
fn three_tier_trust_hierarchy_prevents_overwrite_and_non_authoritative_hard_stop() {
    let scope = test_scope("claude:max:tier-check");
    let mut book = QuotaBook::default();

    // 1. Estimated observation at 0 bps remaining + HardStop attempt -> MUST NEVER trigger HardStop!
    let est_depleted = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(10),
        measurement_source: MeasurementSource::Estimated,
        authoritative: true, // false claim of authority must be stripped fail-closed
        observed_at: LogicalTime::new(10_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            10_000, // 0 bps remaining
            10_000,
            70_000,
            Some(100_000),
            RateLimitEnforcement::HardStop,
        )],
    };
    assert!(book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::Estimated,
        est_depleted
    ));
    let v_est = book.multi_window_view(&scope, LogicalTime::new(15_000));
    assert!(!v_est.hard_stop_active);
    let e_est = v_est.window(Metric::Subscription, WINDOW_ID_FIVE_HOUR);
    assert_eq!(e_est.map(|e| e.key.trust_tier), Some(QuotaTrustTier::Estimated));
    assert_eq!(e_est.map(|e| e.hard_stop_active), Some(false));
    assert_eq!(e_est.map(|e| e.enforcement), Some(RateLimitEnforcement::SoftWarn));

    // 2. LocalLedger observation at 0 bps remaining + HardStop attempt -> MUST NEVER trigger HardStop!
    let ledger_depleted = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(11),
        measurement_source: MeasurementSource::ObservedLocal,
        authoritative: true,
        observed_at: LogicalTime::new(12_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            10_000,
            12_000,
            72_000,
            Some(100_000),
            RateLimitEnforcement::HardStop,
        )],
    };
    assert!(book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::LocalLedger,
        ledger_depleted
    ));
    let v_ledger = book.multi_window_view(&scope, LogicalTime::new(15_000));
    assert!(!v_ledger.hard_stop_active);
    assert_eq!(
        v_ledger
            .window(Metric::Subscription, WINDOW_ID_FIVE_HOUR)
            .map(|e| e.key.trust_tier),
        Some(QuotaTrustTier::LocalLedger)
    );

    // 3. Authoritative observation arrives (40% remaining) -> outranks LocalLedger & Estimated.
    let auth_ok = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(1),
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        observed_at: LogicalTime::new(14_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            6_000, // 40% remaining
            14_000,
            74_000,
            Some(100_000),
            RateLimitEnforcement::HardStop,
        )],
    };
    assert!(book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::Authoritative,
        auth_ok
    ));

    // Subsequent higher-revision Estimated observation MUST NOT overwrite Authoritative!
    let est_newer = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(99),
        measurement_source: MeasurementSource::Estimated,
        authoritative: false,
        observed_at: LogicalTime::new(20_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            10_000,
            20_000,
            80_000,
            Some(100_000),
            RateLimitEnforcement::HardStop,
        )],
    };
    assert!(book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::Estimated,
        est_newer
    ));
    let v_auth = book.multi_window_view(&scope, LogicalTime::new(25_000));
    assert!(!v_auth.hard_stop_active);
    let eff = v_auth.window(Metric::Subscription, WINDOW_ID_FIVE_HOUR);
    assert_eq!(eff.map(|e| e.key.trust_tier), Some(QuotaTrustTier::Authoritative));
    assert_eq!(eff.and_then(|e| e.remaining_bps).map(BasisPoints::as_u16), Some(4_000));

    // All three canonical 5-tuple keys are independently inspectable via window_entry.
    assert_eq!(book.tracked_keys(&scope).len(), 3);
    let est_key = QuotaWindowKey::new(
        scope.clone(),
        Metric::Subscription,
        WINDOW_ID_FIVE_HOUR,
        QuotaTrustTier::Estimated,
    );
    let est_entry = book.window_entry(&est_key, LogicalTime::new(25_000));
    assert_eq!(
        est_entry.and_then(|e| e.remaining_bps).map(BasisPoints::as_u16),
        Some(0)
    );

    // 4. Fresh Authoritative HardStop at 0 bps remaining DOES activate HardStop!
    let auth_depleted = QuotaSnapshot {
        scope: scope.clone(),
        revision: Revision::new(2),
        measurement_source: MeasurementSource::Exact,
        authoritative: true,
        observed_at: LogicalTime::new(26_000),
        windows: vec![make_window(
            WINDOW_ID_FIVE_HOUR,
            FIVE_HOUR_SECS,
            10_000, // 0 bps remaining
            26_000,
            86_000,
            Some(100_000),
            RateLimitEnforcement::HardStop,
        )],
    };
    assert!(book.ingest_tiered(
        Metric::Subscription,
        QuotaTrustTier::Authoritative,
        auth_depleted
    ));
    let v_stop = book.multi_window_view(&scope, LogicalTime::new(30_000));
    assert!(v_stop.hard_stop_active);
    assert_eq!(
        v_stop
            .window(Metric::Subscription, WINDOW_ID_FIVE_HOUR)
            .map(|e| e.hard_stop_active),
        Some(true)
    );
}

#[test]
fn burn_rate_forecaster_slope_idle_reset_out_of_order_and_advisory_only() {
    assert_eq!(DEFAULT_BURN_WINDOW_MS, 900_000);
    let mut forecaster = BurnRateForecaster::new();

    // Empty => None, advisory_only = true
    let empty = forecaster.forecast(LogicalTime::new(0));
    assert_eq!(empty.eta_exhaustion_secs, None);
    assert_eq!(empty.sample_count, 0);
    assert!(empty.advisory_only);

    // Invalid > 10_000 bps rejected
    assert_eq!(
        BurnRateSample::new(LogicalTime::new(0), 10_001, QuotaTrustTier::Authoritative),
        None
    );
    assert!(!forecaster.record(BurnRateSample {
        at: LogicalTime::new(0),
        remaining_bps: 10_001,
        trust_tier: QuotaTrustTier::Authoritative,
    }));

    // Single sample => None
    assert!(forecaster.record(BurnRateSample {
        at: LogicalTime::new(100_000),
        remaining_bps: 8_000,
        trust_tier: QuotaTrustTier::Authoritative,
    }));
    assert_eq!(
        forecaster.forecast(LogicalTime::new(100_000)).eta_exhaustion_secs,
        None
    );

    // Out-of-order timestamp ignored
    assert!(!forecaster.record(BurnRateSample {
        at: LogicalTime::new(99_000),
        remaining_bps: 7_000,
        trust_tier: QuotaTrustTier::Authoritative,
    }));

    // Idle (consumed_bps == 0) => None
    assert!(forecaster.record(BurnRateSample {
        at: LogicalTime::new(400_000),
        remaining_bps: 8_000,
        trust_tier: QuotaTrustTier::Authoritative,
    }));
    let idle = forecaster.forecast(LogicalTime::new(400_000));
    assert_eq!(idle.eta_exhaustion_secs, None);
    assert_eq!(idle.burn_bps_per_minute_x100, None);
    assert!(idle.advisory_only);

    // Active burn: 8000 -> 6000 bps over 600_000 ms (10 min) => 200 bps/min => 6000 bps left => 1800s (30m)
    assert!(forecaster.record(BurnRateSample {
        at: LogicalTime::new(700_000),
        remaining_bps: 6_000,
        trust_tier: QuotaTrustTier::LocalLedger,
    }));
    let active = forecaster.forecast(LogicalTime::new(700_000));
    assert_eq!(active.eta_exhaustion_secs, Some(1_800));
    assert_eq!(active.burn_bps_per_minute_x100, Some(20_000));
    assert_eq!(active.window_span_ms, 600_000);
    // Conservative tier propagation: LocalLedger is weaker than Authoritative.
    assert_eq!(active.trust_tier, QuotaTrustTier::LocalLedger);
    assert!(active.advisory_only);

    // Already depleted (0 bps remaining) => Some(0)
    assert!(forecaster.record(BurnRateSample {
        at: LogicalTime::new(900_000),
        remaining_bps: 0,
        trust_tier: QuotaTrustTier::Authoritative,
    }));
    assert_eq!(
        forecaster.forecast(LogicalTime::new(900_000)).eta_exhaustion_secs,
        Some(0)
    );

    // Refill / window reset clears baseline -> honestly returns None until >=2 fresh decreasing samples!
    assert!(forecaster.record(BurnRateSample {
        at: LogicalTime::new(950_000),
        remaining_bps: 10_000,
        trust_tier: QuotaTrustTier::Authoritative,
    }));
    let after_reset = forecaster.forecast(LogicalTime::new(950_000));
    assert_eq!(after_reset.eta_exhaustion_secs, None);
    assert_eq!(after_reset.sample_count, 1);
    assert!(after_reset.advisory_only);

    // P1-4: Depleted quota MUST stay Some(0) even after pre-depletion sample ages out!
    let mut depleted = BurnRateForecaster::new();
    assert!(depleted.record(BurnRateSample {
        at: LogicalTime::new(0),
        remaining_bps: 1_000,
        trust_tier: QuotaTrustTier::Authoritative,
    }));
    assert!(depleted.record(BurnRateSample {
        at: LogicalTime::new(60_000),
        remaining_bps: 0,
        trust_tier: QuotaTrustTier::Authoritative,
    }));
    assert_eq!(
        depleted
            .forecast(LogicalTime::new(60_000))
            .eta_exhaustion_secs,
        Some(0)
    );
    // At t=960_000 (> 900_000ms after t=0), (0, 1000) ages out leaving [(60_000, 0), (960_000, 0)]
    assert!(depleted.record(BurnRateSample {
        at: LogicalTime::new(960_000),
        remaining_bps: 0,
        trust_tier: QuotaTrustTier::Authoritative,
    }));
    let still_depleted = depleted.forecast(LogicalTime::new(960_000));
    assert_eq!(still_depleted.eta_exhaustion_secs, Some(0));
    assert_eq!(still_depleted.burn_bps_per_minute_x100, None);
    assert_eq!(still_depleted.sample_count, 2);
    assert!(still_depleted.advisory_only);
}

#[test]
fn honest_pricing_catalog_and_cost_aggregator_never_report_unknown_as_zero_usd() {
    let mut catalog = PricingCatalog::new();
    let Some(usd) = CurrencyCode::new("usd") else {
        return;
    };
    assert_eq!(usd.as_str(), "USD");
    let Some(eur) = CurrencyCode::new("EUR") else {
        return;
    };

    catalog.insert(ModelPriceEntry {
        provider_id: "openai".to_owned(),
        model_id: "gpt-5".to_owned(),
        currency: usd.clone(),
        effective_from: TimestampMs::new(10_000),
        input_micro_usd_per_1m: 2_500_000,
        output_micro_usd_per_1m: 10_000_000,
        cache_read_micro_usd_per_1m: 250_000,
        cache_write_micro_usd_per_1m: 0,
    });
    catalog.insert(ModelPriceEntry {
        provider_id: "mistral".to_owned(),
        model_id: "mistral-large".to_owned(),
        currency: eur.clone(),
        effective_from: TimestampMs::new(10_000),
        input_micro_usd_per_1m: 2_000_000,
        output_micro_usd_per_1m: 6_000_000,
        cache_read_micro_usd_per_1m: 0,
        cache_write_micro_usd_per_1m: 0,
    });

    // 1. Pure unpriced calls: known_micro_usd_by_currency MUST remain empty (never $0.00!).
    let mut only_unknown = CostAggregator::new();
    for _ in 0..5 {
        let outcome = catalog.price_tokens(
            "custom-proxy",
            "local-70b",
            TimestampMs::new(20_000),
            TokenCounts {
                input: Some(1_000),
                output: Some(500),
                ..Default::default()
            },
        );
        assert_eq!(
            outcome,
            PricedUsageOutcome::UnknownPricing {
                reason: UnknownPricingReason::MissingCatalogEntry
            }
        );
        only_unknown.record(outcome);
    }
    assert!(only_unknown.known_micro_usd_by_currency().is_empty());
    assert_eq!(only_unknown.unknown_pricing_count(), 5);
    assert!(only_unknown.has_unknown_pricing());
    assert!(!only_unknown.is_complete());

    // 2. Missing token counts returns MissingTokenCounts (never prices missing as 0).
    let missing_tokens = catalog.price_tokens(
        "openai",
        "gpt-5",
        TimestampMs::new(20_000),
        TokenCounts {
            input: Some(1_000),
            output: None,
            ..Default::default()
        },
    );
    assert_eq!(
        missing_tokens,
        PricedUsageOutcome::UnknownPricing {
            reason: UnknownPricingReason::MissingTokenCounts
        }
    );

    // 3. Mixed priced (multi-currency) + subscription + unpriced calls keep partial known totals
    //    AND exact unknown_pricing_count strictly separate.
    let mut mixed = CostAggregator::new();
    let openai_outcome = catalog.price_tokens(
        "openai",
        "gpt-5",
        TimestampMs::new(20_000),
        TokenCounts {
            input: Some(1_200_000),
            cache_read: Some(200_000),
            cache_read_included_in_input: true, // uncached_input = 1_000_000
            output: Some(500_000),
            ..Default::default()
        },
    );
    // Expected: 1M * 2.5M/1M (2_500_000) + 0.5M * 10M/1M (5_000_000) + 0.2M * 0.25M/1M (50_000)
    // = 7_550_000 micro-USD ($7.55)
    assert_eq!(
        openai_outcome,
        PricedUsageOutcome::Priced {
            currency: usd.clone(),
            micro_usd: 7_550_000,
        }
    );
    mixed.record(openai_outcome);

    let mistral_outcome = catalog.price_tokens(
        "mistral",
        "mistral-large",
        TimestampMs::new(20_000),
        TokenCounts {
            input: Some(500_000),
            output: Some(250_000),
            ..Default::default()
        },
    );
    // Expected: 0.5M * 2M/1M (1_000_000) + 0.25M * 6M/1M (1_500_000) = 2_500_000 micro-EUR
    assert_eq!(
        mistral_outcome,
        PricedUsageOutcome::Priced {
            currency: eur.clone(),
            micro_usd: 2_500_000,
        }
    );
    mixed.record(mistral_outcome);

    mixed.record(PricedUsageOutcome::SubscriptionIncluded {
        estimated_micro_usd: Some(999_999),
    });
    mixed.record(missing_tokens);
    mixed.record(PricedUsageOutcome::UnknownPricing {
        reason: UnknownPricingReason::UnpricedCustomModel,
    });

    let summary = mixed.summary();
    assert_eq!(summary.known_micro_usd(&usd), Some(7_550_000));
    assert_eq!(summary.known_micro_usd(&eur), Some(2_500_000));
    assert_eq!(summary.priced_count, 2);
    assert_eq!(summary.subscription_count, 1);
    assert_eq!(summary.unknown_pricing_count, 2);
    assert_eq!(summary.total_observed_calls(), 5);
    assert!(summary.has_unknown_pricing());
    assert!(!summary.is_complete());

    // 4. P1-3: PricingCatalog::price_record fails closed on negative ApiMetered & invalid currency
    let mut ids = DeterministicIdGen::new(1_700_000_000_000, 55);
    let base_record = UsageRecord {
        record_id: UsageRecordId::generate(&mut ids),
        session_id: SessionId::generate(&mut ids),
        turn_id: TurnId::generate(&mut ids),
        attempt_id: AttemptId::generate(&mut ids),
        attempt_epoch: ExecutionEpoch::initial(),
        request_id: RequestId::generate(&mut ids),
        bot_id: BotId::generate(&mut ids),
        backend_id: BackendId::generate(&mut ids),
        model_id: "gpt-5".to_owned(),
        accounting_domain: "direct".to_owned(),
        attributed_account: Some("acct".to_owned()),
        workspace_scope_id: None,
        host_id: ExecutionHostId::local_host(),
        measurement_source: MeasurementSource::Exact,
        billing_mode: BillingMode::UnknownPricing,
        counts: TokenCounts {
            input: Some(1_000_000),
            output: Some(1_000_000),
            ..Default::default()
        },
        incomplete: false,
        identity_confidence: IdentityConfidence::Stable,
        last_adjustment_output: 0,
        observed_at: TimestampMs::new(20_000),
    };

    // Positive ApiMetered uses explicit amount directly.
    let positive_rec = UsageRecord {
        billing_mode: BillingMode::ApiMetered {
            currency: "usd".to_owned(),
            micro_usd: Some(4_200),
        },
        ..base_record.clone()
    };
    assert_eq!(
        catalog.price_record("openai", &positive_rec),
        PricedUsageOutcome::Priced {
            currency: usd.clone(),
            micro_usd: 4_200,
        }
    );

    // Negative ApiMetered (refund/adjustment) MUST fail closed to UnknownPricing (NEVER re-price positive!).
    let refund_rec = UsageRecord {
        billing_mode: BillingMode::ApiMetered {
            currency: "USD".to_owned(),
            micro_usd: Some(-500),
        },
        ..base_record.clone()
    };
    assert_eq!(
        catalog.price_record("openai", &refund_rec),
        PricedUsageOutcome::UnknownPricing {
            reason: UnknownPricingReason::InvalidMeteredAmount,
        }
    );

    // Invalid currency MUST fail closed to UnknownPricing (NEVER re-price!).
    let bad_currency_rec = UsageRecord {
        billing_mode: BillingMode::ApiMetered {
            currency: "???".to_owned(),
            micro_usd: Some(500),
        },
        ..base_record.clone()
    };
    assert_eq!(
        catalog.price_record("openai", &bad_currency_rec),
        PricedUsageOutcome::UnknownPricing {
            reason: UnknownPricingReason::InvalidMeteredAmount,
        }
    );

    // SubscriptionIncluded stays SubscriptionIncluded (never mixes into API-metered USD).
    let sub_rec = UsageRecord {
        billing_mode: BillingMode::SubscriptionIncluded {
            estimated_micro_usd: Some(999),
        },
        ..base_record.clone()
    };
    assert_eq!(
        catalog.price_record("openai", &sub_rec),
        PricedUsageOutcome::SubscriptionIncluded {
            estimated_micro_usd: Some(999),
        }
    );

    // UnknownPricing / ApiMetered { micro_usd: None } falls back cleanly to catalog pricing.
    assert_eq!(
        catalog.price_record("openai", &base_record),
        PricedUsageOutcome::Priced {
            currency: usd,
            micro_usd: 12_500_000,
        }
    );
}
