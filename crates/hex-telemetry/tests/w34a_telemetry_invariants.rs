//! W34A-TELEMETRY unit, boundary, decompression-bomb, and 256-case fixed-seed property
//! invariant tests for `quota_headers`, `pricing_catalog`, and `zstd_stream`.

use std::io::{self, Read};

use hex_core::{
    BasisPoints, BillingScope, ExecutionHostId, LogicalTime, MeasurementSource, PoolId,
    RateLimitEnforcement, Revision, TimestampMs, TokenCounts,
};
use hex_telemetry::{
    BoundedZstdDecoder, CostAggregator, CurrencyCode, FIVE_HOUR_SECS, MAX_UPGRADE_ARCHIVE_BYTES,
    OFFICIAL_CATALOG_EFFECTIVE_MS, OfficialProvider, PricedUsageOutcome, PricingCatalog, QuotaBook,
    QuotaTrustTier, SEVEN_DAY_SECS, UnknownPricingReason, WINDOW_ID_FIVE_HOUR, WINDOW_ID_SEVEN_DAY,
    ZstdOutputLimitExceeded, decompress_zstd_bounded, match_official_provider,
    parse_rate_limit_headers, parse_rate_limit_headers_for_scope, parse_reset_ms,
    quota::{Freshness, Metric},
};

type Check = Result<(), Box<dyn std::error::Error>>;

struct SplitMix64(u64);
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

// ============================================================================
// Part 1: quota_headers (Anthropic, OpenAI, retry-after, fail-closed + 256-case property)
// ============================================================================

#[test]
fn quota_headers_parse_anthropic_openai_unified_and_retry_after() -> Check {
    let now_ms = 1_765_800_000_000u64;
    let anth_headers = [
        ("Anthropic-RateLimit-Requests-Limit", "100"),
        ("anthropic-ratelimit-requests-remaining", "25"),
        ("anthropic-ratelimit-requests-reset", "2025-12-15T12:01:00Z"),
        ("anthropic-ratelimit-tokens-limit", "200000"),
        ("anthropic-ratelimit-tokens-remaining", "0"),
        (
            "anthropic-ratelimit-tokens-reset",
            "2025-12-15T12:02:00.500Z",
        ),
        ("anthropic-ratelimit-unified-5h-utilization", "0.42"),
        ("anthropic-ratelimit-unified-5h-reset", "1765818000"),
        ("anthropic-ratelimit-unified-7d-utilization", "0.15"),
        ("anthropic-ratelimit-unified-7d-reset", "1766404800"),
        ("Retry-After", "45"),
    ];
    let snaps = parse_rate_limit_headers("Anthropic", &anth_headers, now_ms);
    assert_eq!(snaps.len(), 5);
    for s in &snaps {
        assert_eq!(s.measurement_source, MeasurementSource::Exact);
        assert!(s.authoritative);
        assert_eq!(
            QuotaTrustTier::from_snapshot(s),
            QuotaTrustTier::Authoritative
        );
    }

    let scope = BillingScope {
        host_id: ExecutionHostId::local_host(),
        provider: "anthropic".to_owned(),
        account_key: "acct-1".to_owned(),
        pool_id: PoolId::new("anthropic:direct"),
    };
    let scoped =
        parse_rate_limit_headers_for_scope(&scope, &anth_headers, now_ms, 60_000, Revision::new(1));
    let mut book = QuotaBook::default();
    for (metric, snap) in scoped {
        assert!(book.ingest_tiered(metric, QuotaTrustTier::Authoritative, snap));
    }
    let view = book.multi_window_view(&scope, LogicalTime::new(now_ms + 1_000));
    let rpm = view.window(Metric::Requests, "rpm").ok_or("missing rpm")?;
    assert_eq!(rpm.used_bps.map(BasisPoints::as_u16), Some(7_500));
    assert_eq!(rpm.remaining_units, Some(25));
    assert_eq!(rpm.enforcement, RateLimitEnforcement::SoftWarn);

    let tpm = view.window(Metric::Tokens, "tpm").ok_or("missing tpm")?;
    assert_eq!(tpm.used_bps, Some(BasisPoints::FULL));
    assert_eq!(tpm.remaining_units, Some(0));
    assert_eq!(tpm.enforcement, RateLimitEnforcement::HardStop);

    let w5h = view
        .window(Metric::Subscription, WINDOW_ID_FIVE_HOUR)
        .ok_or("missing 5h")?;
    let w7d = view
        .window(Metric::Subscription, WINDOW_ID_SEVEN_DAY)
        .ok_or("missing 7d")?;
    assert_eq!(w5h.duration_secs, Some(FIVE_HOUR_SECS));
    assert_eq!(w7d.duration_secs, Some(SEVEN_DAY_SECS));
    assert_eq!(w5h.used_bps.map(BasisPoints::as_u16), Some(4_200));
    assert_eq!(w7d.used_bps.map(BasisPoints::as_u16), Some(1_500));

    let ra = view
        .window(Metric::Requests, "retry_after")
        .ok_or("missing retry_after")?;
    assert_eq!(ra.reset_at, Some(LogicalTime::new(now_ms + 45_000)));
    assert_eq!(ra.freshness, Freshness::Fresh);

    // OpenAI duration strings & HTTP-date retry-after.
    let oai_headers = [
        ("X-RateLimit-Limit-Requests", "500"),
        ("X-RateLimit-Remaining-Requests", "400"),
        ("X-RateLimit-Reset-Requests", "1h2m3s"),
        ("X-RateLimit-Limit-Tokens", "100000"),
        ("X-RateLimit-Remaining-Tokens", "50000"),
        ("X-RateLimit-Reset-Tokens", "6m0s"),
        ("retry-after", "Wed, 21 Oct 2026 07:28:00 GMT"),
    ];
    let oai_snaps = parse_rate_limit_headers("openai", &oai_headers, now_ms);
    assert_eq!(oai_snaps.len(), 3);
    assert_eq!(
        oai_snaps[0].windows[0].reset_at,
        Some(LogicalTime::new(now_ms + 3_723_000))
    );
    assert_eq!(
        oai_snaps[1].windows[0].reset_at,
        Some(LogicalTime::new(now_ms + 360_000))
    );
    assert_eq!(parse_reset_ms("500ms", now_ms), Some(now_ms + 500));
    assert_eq!(parse_reset_ms("2d3h", now_ms), Some(now_ms + 183_600_000));
    Ok(())
}

#[test]
fn quota_headers_256_case_fixed_seed_fail_closed_invariants() {
    let mut rng = SplitMix64(0x34A0_0001);
    let now_ms = 1_765_800_000_000u64;

    // 256 random valid + adversarial cases.
    for i in 0..256u64 {
        let lim = rng.next_u64() % 100_000;
        let rem = rng.next_u64() % 150_000;
        let lim_s = lim.to_string();
        let rem_s = rem.to_string();
        let headers = [
            ("x-ratelimit-limit-requests", lim_s.as_str()),
            ("x-ratelimit-remaining-requests", rem_s.as_str()),
            (
                "x-ratelimit-reset-requests",
                if i.is_multiple_of(3) {
                    "not-a-duration"
                } else {
                    "15s"
                },
            ),
            (
                "anthropic-ratelimit-unified-5h-utilization",
                if i.is_multiple_of(2) { "NaN" } else { "1.5" },
            ),
            ("retry-after", if i.is_multiple_of(4) { "-5" } else { "0" }),
            ("x-unknown-garbage", "!!!"),
        ];
        let snaps = parse_rate_limit_headers("openai", &headers, now_ms);
        if lim == 0 || rem > lim {
            assert!(
                snaps.is_empty(),
                "case {i}: invalid limit={lim} rem={rem} must be ignored"
            );
        } else {
            assert_eq!(snaps.len(), 1);
            let w = &snaps[0].windows[0];
            assert_eq!(w.remaining_units, Some(rem));
            let bps = w.used_bps.map_or(u16::MAX, BasisPoints::as_u16);
            assert!(bps <= 10_000);
            if i.is_multiple_of(3) {
                assert_eq!(w.reset_at, None);
            } else {
                assert_eq!(w.reset_at, Some(LogicalTime::new(now_ms + 15_000)));
            }
        }
    }

    // Empty provider always fails closed.
    assert!(
        parse_rate_limit_headers("   ", &[("x-ratelimit-limit-requests", "10")], now_ms).is_empty()
    );
}

// ============================================================================
// Part 2: pricing_catalog (builtin_official + strict canonical domain + never $0.00)
// ============================================================================

#[test]
fn pricing_catalog_builtin_official_and_strict_domain_boundaries() -> Check {
    let catalog = PricingCatalog::builtin_official();
    let ts = TimestampMs::new(OFFICIAL_CATALOG_EFFECTIVE_MS + 86_400_000);
    let counts = TokenCounts {
        input: Some(1_000_000),
        output: Some(1_000_000),
        ..Default::default()
    };

    for (endpoint, expected_prov, model, expected_micro_usd) in [
        (
            "https://api.openai.com/v1/responses",
            OfficialProvider::OpenAi,
            "gpt-4o",
            12_500_000u64,
        ),
        (
            "https://api.openai.com:443/v1/chat/completions",
            OfficialProvider::OpenAi,
            "gpt-4.1-mini",
            2_000_000,
        ),
        (
            "https://api.anthropic.com/v1/messages",
            OfficialProvider::Anthropic,
            "claude-sonnet-4-5-20250929",
            18_000_000,
        ),
        (
            "https://generativelanguage.googleapis.com/v1beta/models",
            OfficialProvider::Gemini,
            "gemini-2.5-pro",
            11_250_000,
        ),
        (
            "https://api.deepseek.com/v1/chat/completions",
            OfficialProvider::DeepSeek,
            "deepseek-chat",
            1_370_000,
        ),
        (
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            OfficialProvider::Qwen,
            "qwen-max",
            8_000_000,
        ),
        (
            "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
            OfficialProvider::Qwen,
            "qwen-plus",
            1_600_000,
        ),
    ] {
        assert_eq!(match_official_provider(endpoint), Some(expected_prov));
        assert!(catalog.lookup_official(endpoint, model, ts).is_some());
        assert_eq!(
            catalog.price_official_tokens(endpoint, model, ts, counts),
            PricedUsageOutcome::Priced {
                currency: CurrencyCode::usd(),
                micro_usd: expected_micro_usd,
            }
        );
    }

    // Spoofed, insecure, proxy, IP, or loopback endpoints MUST return None / UnknownPricing (NEVER $0.00!).
    let mut agg = CostAggregator::new();
    for bad_endpoint in [
        "http://api.openai.com/v1",
        "https://api.openai.com.evil.com/v1",
        "https://evil.api.openai.com/v1",
        "https://api.openai.com@evil.com/v1",
        "https://user:pass@api.openai.com/v1",
        "https://api.openai.com:8443/v1",
        "https://api.openai.com./v1",
        "https://openrouter.ai/api/v1",
        "http://127.0.0.1:11434/v1",
        "https://[::1]/v1",
    ] {
        assert_eq!(
            match_official_provider(bad_endpoint),
            None,
            "must reject {bad_endpoint}"
        );
        let outcome = catalog.price_official_tokens(bad_endpoint, "gpt-4o", ts, counts);
        assert_eq!(
            outcome,
            PricedUsageOutcome::UnknownPricing {
                reason: UnknownPricingReason::UnpricedCustomModel
            }
        );
        agg.record(outcome);
    }

    // Unknown model & pre-effective timestamp also stay UnknownPricing.
    let unknown_model =
        catalog.price_official_tokens("https://api.openai.com/v1", "custom-ft-model", ts, counts);
    let pre_effective = catalog.price_official_tokens(
        "https://api.openai.com/v1",
        "gpt-4o",
        TimestampMs::new(OFFICIAL_CATALOG_EFFECTIVE_MS - 1),
        counts,
    );
    assert!(matches!(
        unknown_model,
        PricedUsageOutcome::UnknownPricing { .. }
    ));
    assert!(matches!(
        pre_effective,
        PricedUsageOutcome::UnknownPricing { .. }
    ));
    agg.record(unknown_model);
    agg.record(pre_effective);
    assert!(agg.known_micro_usd_by_currency().is_empty());
    assert_eq!(agg.priced_count(), 0);
    assert_eq!(agg.unknown_pricing_count(), 12);
    Ok(())
}

#[test]
fn pricing_catalog_256_case_fixed_seed_spoof_rejection() {
    let mut rng = SplitMix64(0x34A0_0002);
    let catalog = PricingCatalog::builtin_official();
    let ts = TimestampMs::new(OFFICIAL_CATALOG_EFFECTIVE_MS + 10_000);
    let counts = TokenCounts {
        input: Some(100),
        output: Some(100),
        ..Default::default()
    };
    let suffixes = [
        ".evil.com",
        ".proxy.local",
        ":8080",
        "@attacker.test",
        ".nip.io",
    ];
    for _ in 0..256 {
        let sfx = suffixes[(rng.next_u64() as usize) % suffixes.len()];
        let scheme = if rng.next_u64().is_multiple_of(2) {
            "https://"
        } else {
            "http://"
        };
        let url = format!("{scheme}api.openai.com{sfx}/v1");
        assert_eq!(match_official_provider(&url), None);
        assert!(matches!(
            catalog.price_official_tokens(&url, "gpt-4o", ts, counts),
            PricedUsageOutcome::UnknownPricing { .. }
        ));
    }
}

// ============================================================================
// Part 3: BoundedZstdDecoder (streaming round-trip + decompression bomb rejection)
// ============================================================================

#[test]
fn bounded_zstd_decoder_streaming_roundtrip_and_bomb_rejection() -> Check {
    assert_eq!(MAX_UPGRADE_ARCHIVE_BYTES, 256 * 1024 * 1024);

    // Normal streaming round-trip with small reads + exact boundary check.
    let payload: Vec<u8> = (0..12_345u32)
        .map(|i| (i.wrapping_mul(31) & 0xff) as u8)
        .collect();
    let compressed = zstd::encode_all(payload.as_slice(), 1)?;

    let mut dec = BoundedZstdDecoder::new(compressed.as_slice(), payload.len() as u64)?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 257];
    loop {
        let n = dec.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    assert_eq!(out, payload);
    assert_eq!(dec.bytes_emitted(), payload.len() as u64);

    // Exact 1-byte over limit fails closed with InvalidData + ZstdOutputLimitExceeded.
    let err = decompress_zstd_bounded(compressed.as_slice(), (payload.len() - 1) as u64);
    let Err(io_err) = err else {
        return Err("expected ZstdOutputLimitExceeded error".into());
    };
    assert_eq!(io_err.kind(), io::ErrorKind::InvalidData);
    assert!(
        io_err
            .get_ref()
            .and_then(|e| e.downcast_ref::<ZstdOutputLimitExceeded>())
            .is_some()
    );

    // Highly-compressible 2 MiB zero bomb rejected immediately at 64 KiB cap (zero OOM).
    let bomb = zstd::encode_all(io::repeat(0u8).take(2 * 1024 * 1024), 1)?;
    assert!(bomb.len() < 4096);
    let bomb_res = decompress_zstd_bounded(bomb.as_slice(), 64 * 1024);
    let Err(bomb_err) = bomb_res else {
        return Err("expected decompression bomb rejection".into());
    };
    assert_eq!(bomb_err.kind(), io::ErrorKind::InvalidData);
    let inner = bomb_err
        .get_ref()
        .and_then(|e| e.downcast_ref::<ZstdOutputLimitExceeded>())
        .ok_or("missing ZstdOutputLimitExceeded payload")?;
    assert_eq!(inner.max_output_bytes, 64 * 1024);
    Ok(())
}

// ============================================================================
// Part 4: R2 Regression Tests (P0-1 RFC 3339 fractional seconds & non-ASCII)
// ============================================================================

#[test]
fn r2_time_parse_rfc3339_fractional_seconds_and_non_ascii_fail_closed() -> Check {
    let now_ms = 1_797_328_800_000u64; // 2026-12-15T10:00:00Z
    let base_ms = parse_reset_ms("2026-12-15T10:00:00Z", now_ms)
        .ok_or("expected valid base RFC 3339 timestamp")?;
    assert_eq!(base_ms, 1_797_328_800_000);

    // Fractional digits must NEVER read past digit length into '+', '-', or 'Z'.
    assert_eq!(
        parse_reset_ms("2026-12-15T10:00:00.5Z", now_ms),
        Some(base_ms + 500)
    );
    assert_eq!(
        parse_reset_ms("2026-12-15T10:00:00.5+00:00", now_ms),
        Some(base_ms + 500)
    );
    assert_eq!(
        parse_reset_ms("2026-12-15T10:00:00.25-05:00", now_ms),
        Some(base_ms + 5 * 3_600_000 + 250)
    );
    assert_eq!(
        parse_reset_ms("2026-12-15T10:00:00.123456Z", now_ms),
        Some(base_ms + 123)
    );
    assert_eq!(parse_reset_ms("2026-12-15T10:00:00.Z", now_ms), None);

    // Non-ASCII UTF-8 header values (CJK/emoji/multi-byte) must cleanly fail closed with 0 panic.
    for bad_utf8 in [
        "2026-12-15T10:00:00🚀",
        "2026-12-15T10:00:00.5秒Z",
        "2026年12月15日T10:00:00Z",
        "5秒",
        "🎉10s",
        "1m中文2s",
    ] {
        assert_eq!(parse_reset_ms(bad_utf8, now_ms), None, "input={bad_utf8}");
        let snaps = parse_rate_limit_headers(
            "openai",
            &[
                ("x-ratelimit-limit-requests", "100"),
                ("x-ratelimit-remaining-requests", "80"),
                ("x-ratelimit-reset-requests", bad_utf8),
            ],
            now_ms,
        );
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0].windows.len(), 1);
        assert_eq!(snaps[0].windows[0].reset_at, None);
    }
    Ok(())
}
