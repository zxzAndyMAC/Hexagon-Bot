//! W32B2-CORE unit, boundary, and 256-case fixed-seed property-based invariant tests
//! for `crates/hex-core/src/condenser.rs` and reused `prompt_trigger` / `telemetry` primitives:
//! 1. L0/L1 prefix byte invariance under L3 mutations, L2 observation masking, and tool reordering.
//! 2. `SpoolSummary` UTF-8 panic-freedom, 64 KiB / 100 KiB single-line boundedness, and zero path leak.
//! 3. `ObservationMasker` monotonic reduction, protected sets, and hysteresis watermark stability.
//! 4. `compute_cache_hit_rate_bps` and `evaluate_cache_regression` overflow/div-zero/floor safety.

use hex_core::{
    AppendOnlyEntry, CacheRegressionSignal, CompactionAnchor, DeterministicIdGen,
    KEEP_RECENT_TOOL_OUTPUTS, L0Frozen, L1VersionedMemory, L2AppendOnly, L3Volatile,
    MASK_MIN_BYTES, MIN_CACHEABLE_PREFIX_TOKENS, MaskCandidate, MemoryId, ObservationMasker,
    PromptCacheKey, PromptEnvelope, Revision, SPOOL_HALF_MAX_BYTES, SPOOL_HEAD_LINES,
    SPOOL_SUMMARY_MAX_BYTES, SPOOL_TAIL_LINES, SPOOL_THRESHOLD_BYTES, STAGE1_MASK_THRESHOLD_PCT,
    Seq, SoulRev, SpoolDecision, SpoolSummary, TimestampMs, TokenCounts, WorkspaceScopeId,
    compute_cache_hit_rate_bps, detect_cache_regression, evaluate_cache_regression, mask_batch,
    sha256, summarize_for_spool,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed, TestRunner};

fn fixed_config(offset: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(322_000u64.wrapping_add(offset)),
        failure_persistence: None,
        ..Config::default()
    }
}

fn edge_or_any_u64() -> impl Strategy<Value = u64> {
    prop_oneof![
        Just(0u64),
        Just(1u64),
        Just(1_024u64),
        Just(u64::MAX - 1),
        Just(u64::MAX),
        any::<u64>(),
    ]
}

fn make_candidate(
    seq: u64,
    tool_name: &str,
    target_label: &str,
    raw_text: String,
    spool_ref: Option<&str>,
    retain_across_windows: bool,
) -> MaskCandidate {
    MaskCandidate {
        seq: Seq::new(seq),
        tool_name: tool_name.to_owned(),
        target_label: target_label.to_owned(),
        raw_text,
        spool_ref: spool_ref.map(str::to_owned),
        retain_across_windows,
    }
}

fn expect_spooled(decision: SpoolDecision, label: &str) -> Result<SpoolSummary, String> {
    match decision {
        SpoolDecision::Spooled(summary) => Ok(summary),
        SpoolDecision::Inline => Err(format!("expected Spooled for {label}, got Inline")),
    }
}

// ============================================================================
// Invariant Group 1: L0 / L1 Prefix Byte Invariance
// ============================================================================

#[test]
fn l0_l1_proptest_prefix_invariance_under_l3_mutations_and_l2_masking() {
    let mut runner = TestRunner::new(fixed_config(1));
    let strategy = (
        any::<u64>(),
        prop::option::of("[a-zA-Z0-9 _/:.-]{0,64}"),
        prop::option::of("[a-zA-Z0-9 %:.]{0,48}"),
        "[a-zA-Z0-9 权限🚀\n]{0,120}",
        8usize..=14,
        1_200usize..=2_200,
    );

    let res = runner.run(
        &strategy,
        |(ts, git_dirty, quota_warn, user_input, count, payload_len)| {
            let mut id_gen = DeterministicIdGen::new(1_750_000_000_000, 1);
            let l0 = L0Frozen::new(
                SoulRev::initial(),
                "immutable system constitution",
                vec![
                    ("read_file".to_owned(), sha256(b"schema-read")),
                    ("grep_search".to_owned(), sha256(b"schema-grep")),
                ],
            );
            let l1 = L1VersionedMemory::new(
                Some(WorkspaceScopeId::from_digest(sha256(b"ws-w32b2"))),
                vec![(
                    MemoryId::generate(&mut id_gen),
                    Revision::initial(),
                    sha256(b"memory-v1"),
                )],
                "<workspace_instructions>strict rules</workspace_instructions>",
            );

            let candidates: Vec<MaskCandidate> = (1..=count)
                .map(|i| {
                    make_candidate(
                        i as u64,
                        "read_file",
                        "crates/hex-core/src/condenser.rs",
                        "x".repeat(payload_len),
                        Some("0123456789abcdef"),
                        false,
                    )
                })
                .collect();

            let mut l2_raw = L2AppendOnly::new(None);
            for c in &candidates {
                let appended = l2_raw.append_entry(AppendOnlyEntry {
                    seq: c.seq,
                    content_digest: sha256(c.raw_text.as_bytes()),
                    rendered_text: c.raw_text.clone(),
                });
                prop_assert!(appended.is_ok());
            }

            let env_before = PromptEnvelope::new(
                l0.clone(),
                l1.clone(),
                l2_raw,
                L3Volatile {
                    observed_at: TimestampMs::new(1_000),
                    git_dirty_summary: None,
                    quota_warning: None,
                    current_user_input: "initial turn".to_owned(),
                    citations: Vec::new(),
                },
            );
            prop_assert!(env_before.is_ok());
            let Ok(mut env_before) = env_before else {
                return Ok(());
            };
            let l0_digest_initial = env_before.l0().digest();
            let l1_digest_initial = env_before.l1().digest();

            // Mutating L3 volatile fields never alters L0 or L1 digests.
            let replaced = env_before.replace_volatile(L3Volatile {
                observed_at: TimestampMs::new(ts),
                git_dirty_summary: git_dirty.clone(),
                quota_warning: quota_warn.clone(),
                current_user_input: user_input.clone(),
                citations: Vec::new(),
            });
            prop_assert!(replaced.is_ok());
            prop_assert_eq!(env_before.l0().digest(), l0_digest_initial);
            prop_assert_eq!(env_before.l1().digest(), l1_digest_initial);

            // Applying ObservationMasker to L2 leaves L0 and L1 digests byte-identical.
            let report = ObservationMasker::apply(&candidates, 80_000, 100_000, None);
            prop_assert!(report.masked_count > 0);

            let mut l2_masked = L2AppendOnly::new(Some(CompactionAnchor {
                through_seq: Seq::ZERO,
                summary_digest: sha256(b"anchor"),
            }));
            for entry in &report.entries {
                let appended = l2_masked.append_entry(AppendOnlyEntry {
                    seq: entry.seq,
                    content_digest: sha256(entry.text.as_bytes()),
                    rendered_text: entry.text.clone(),
                });
                prop_assert!(appended.is_ok());
            }

            let env_after = PromptEnvelope::new(
                l0,
                l1,
                l2_masked,
                L3Volatile {
                    observed_at: TimestampMs::new(ts),
                    git_dirty_summary: git_dirty,
                    quota_warning: quota_warn,
                    current_user_input: user_input,
                    citations: Vec::new(),
                },
            );
            prop_assert!(env_after.is_ok());
            let Ok(env_after) = env_after else {
                return Ok(());
            };
            prop_assert_eq!(env_after.l0().digest(), l0_digest_initial);
            prop_assert_eq!(env_after.l1().digest(), l1_digest_initial);
            Ok(())
        },
    );
    assert!(res.is_ok(), "l0/l1 invariance proptest failed: {res:?}");
}

#[test]
fn l0_proptest_tool_definition_permutation_invariance() {
    let mut runner = TestRunner::new(fixed_config(2));
    let strategy = (
        prop::collection::vec(("[a-z_]{1,16}", "[a-z0-9]{1,24}"), 1..=12),
        any::<usize>(),
    );

    let res = runner.run(&strategy, |(tools, rotate_by)| {
        let base_pairs: Vec<(String, _)> = tools
            .into_iter()
            .map(|(name, body)| (name, sha256(body.as_bytes())))
            .collect();
        let mut reversed = base_pairs.clone();
        reversed.reverse();
        let mut rotated = base_pairs.clone();
        let shift = rotate_by % rotated.len();
        rotated.rotate_left(shift);

        let l0_base = L0Frozen::new(SoulRev::new(3), "constitution", base_pairs);
        let l0_rev = L0Frozen::new(SoulRev::new(3), "constitution", reversed);
        let l0_rot = L0Frozen::new(SoulRev::new(3), "constitution", rotated);

        prop_assert_eq!(l0_base.digest(), l0_rev.digest());
        prop_assert_eq!(l0_base.digest(), l0_rot.digest());
        prop_assert_eq!(l0_base.sorted_tool_digests(), l0_rev.sorted_tool_digests());
        prop_assert_eq!(l0_base.sorted_tool_digests(), l0_rot.sorted_tool_digests());
        Ok(())
    });
    assert!(res.is_ok(), "l0 tool permutation proptest failed: {res:?}");
}

// ============================================================================
// Invariant Group 2: SpoolSummary UTF-8 Safety & Boundedness
// ============================================================================

#[test]
fn spool_summary_proptest_utf8_panic_freedom_bounded_and_no_path_leak() {
    let mut runner = TestRunner::new(fixed_config(3));
    let chunk_strategy = prop_oneof![
        Just("a".to_owned()),
        Just("权".to_owned()),
        Just("日".to_owned()),
        Just("한".to_owned()),
        Just("🚀".to_owned()),
        Just("😀".to_owned()),
        Just("e\u{0301}".to_owned()),
        Just("\n".to_owned()),
        Just("\r\n".to_owned()),
        Just("\0".to_owned()),
        Just("{\"k\":\"v\"},".to_owned()),
    ];
    let ref_strategy = prop_oneof![
        Just("0123456789abcdef".to_owned()),
        Just("ABCDEF0123456789deadbeef".to_owned()),
        Just("a1b2".to_owned()),
        Just(String::new()),
        Just("/Users/alice/.hexagon/v2/spool/abcdef0123456789".to_owned()),
        Just("C:\\Users\\bob\\secret\\abcdef01".to_owned()),
        Just("../etc/passwd".to_owned()),
        Just("deadbeef\n/evil".to_owned()),
        "[a-zA-Z0-9/\\\\._:\n-]{0,48}",
    ];
    let strategy = (
        prop::collection::vec(chunk_strategy, 1..=64),
        1usize..=420,
        ref_strategy,
    );

    let res = runner.run(&strategy, |(chunks, repeat_factor, short_ref)| {
        let unit: String = chunks.concat();
        let mut raw = String::with_capacity(unit.len().saturating_mul(repeat_factor).min(24_000));
        for _ in 0..repeat_factor {
            if raw.len() >= 18_000 {
                break;
            }
            raw.push_str(&unit);
        }

        let decision = summarize_for_spool(&raw, &short_ref);
        if raw.len() <= SPOOL_THRESHOLD_BYTES {
            prop_assert_eq!(decision, SpoolDecision::Inline);
        } else {
            let SpoolDecision::Spooled(summary) = decision else {
                return Err(TestCaseError::fail(format!(
                    "expected Spooled for {} bytes",
                    raw.len()
                )));
            };
            prop_assert!(summary.text.len() <= SPOOL_SUMMARY_MAX_BYTES);
            prop_assert_eq!(summary.total_bytes, raw.len());
            prop_assert!(summary.omitted_bytes <= raw.len());
            prop_assert!(!summary.spool_ref.contains('/'));
            prop_assert!(!summary.spool_ref.contains('\\'));
            let valid_ref = summary.spool_ref == "inline"
                || ((1..=16).contains(&summary.spool_ref.len())
                    && summary
                        .spool_ref
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
            prop_assert!(valid_ref, "invalid spool_ref: {}", summary.spool_ref);
            let expected_tag = format!("spool={}", summary.spool_ref);
            prop_assert!(summary.text.contains(&expected_tag));
        }
        Ok(())
    });
    assert!(res.is_ok(), "spool_summary proptest failed: {res:?}");
}

#[test]
fn spool_summary_exact_threshold_and_single_line_64kib_and_100kib_payloads() -> Result<(), String> {
    // Exact 8_192 B stays inline; 8_193 B spools.
    let at_limit = "a".repeat(SPOOL_THRESHOLD_BYTES);
    assert_eq!(
        summarize_for_spool(&at_limit, "0123456789abcdef"),
        SpoolDecision::Inline
    );

    let over_limit = "a".repeat(SPOOL_THRESHOLD_BYTES + 1);
    let over_summary = expect_spooled(
        summarize_for_spool(&over_limit, "0123456789abcdef"),
        "SPOOL_THRESHOLD_BYTES + 1",
    )?;
    assert!(over_summary.text.len() <= SPOOL_SUMMARY_MAX_BYTES);
    assert_eq!(over_summary.total_bytes, SPOOL_THRESHOLD_BYTES + 1);
    assert_eq!(over_summary.total_lines, 1);
    assert_eq!(
        over_summary.omitted_bytes,
        (SPOOL_THRESHOLD_BYTES + 1) - (SPOOL_HALF_MAX_BYTES * 2)
    );
    assert_eq!(over_summary.spool_ref, "0123456789abcdef");

    // 64 KiB and 100 KiB zero-newline minified JSON payloads stay strictly <= 4_096 B.
    let json_64k = format!("[{}]", "\"item\",".repeat(9_500));
    assert!(json_64k.len() > 65_536);
    let json_summary = expect_spooled(
        summarize_for_spool(&json_64k, "ABCDEF012345678900001111"),
        "64 KiB single-line JSON",
    )?;
    assert!(json_summary.text.len() <= SPOOL_SUMMARY_MAX_BYTES);
    assert_eq!(json_summary.spool_ref, "abcdef0123456789");
    assert_eq!(json_summary.total_lines, 1);
    assert!(json_summary.text.contains("... [omitted "));
    assert!(json_summary.text.contains("spool=abcdef0123456789] ..."));

    // 100 KiB single-line multi-byte UTF-8 (offset by 1 ASCII byte to split 4-byte emoji boundaries).
    let emoji_100k = format!("a{}", "🚀".repeat(25_600));
    assert!(emoji_100k.len() > 100_000);
    let emoji_summary = expect_spooled(
        summarize_for_spool(&emoji_100k, "deadbeef"),
        "100 KiB single-line emoji",
    )?;
    assert!(emoji_summary.text.len() <= SPOOL_SUMMARY_MAX_BYTES);
    assert_eq!(emoji_summary.spool_ref, "deadbeef");

    // 200-line output preserves 40 head lines, 40 tail lines, and omits 120 lines.
    let lines_200: String = (1..=200)
        .map(|n| format!("line-{n:03}: {}\n", "z".repeat(48)))
        .collect();
    assert!(lines_200.len() > SPOOL_THRESHOLD_BYTES);
    let multi = expect_spooled(
        summarize_for_spool(&lines_200, "/Users/alice/.hexagon/v2/spool/abc"),
        "200-line output",
    )?;
    assert!(multi.text.len() <= SPOOL_SUMMARY_MAX_BYTES);
    assert_eq!(multi.total_lines, 200);
    assert_eq!(multi.spool_ref, "inline");
    assert!(!multi.text.contains("/Users/alice"));
    assert!(multi.text.contains("line-001:"));
    assert!(multi.text.contains("line-200:"));
    assert!(multi.omitted_lines >= 200 - SPOOL_HEAD_LINES - SPOOL_TAIL_LINES);

    // Adversarial Windows path short_ref falls back to "inline".
    let win_ref = expect_spooled(
        summarize_for_spool(&over_limit, "C:\\Users\\bob\\secret"),
        "adversarial Windows ref",
    )?;
    assert_eq!(win_ref.spool_ref, "inline");
    assert!(!win_ref.text.contains("C:\\Users"));
    Ok(())
}

// ============================================================================
// Invariant Group 3: ObservationMasker Monotonic Reduction & Hysteresis
// ============================================================================

#[test]
fn observation_masker_proptest_monotonic_reduction_and_protected_set() {
    let mut runner = TestRunner::new(fixed_config(4));
    let candidate_strategy = (
        prop_oneof![
            Just("read_file".to_owned()),
            Just("bash\n\r\0exec".to_owned()),
            Just("   \t\n".to_owned()),
            Just("tool_🚀_name_exceeding_thirty_two_bytes_1234567890".to_owned()),
        ],
        prop_oneof![
            Just(String::new()),
            Just("src/condenser.rs".to_owned()),
            Just("/Users/alice/repo/src/lib.rs".to_owned()),
            Just("/Users/alice".to_owned()),
            Just("/home/bob/work/main.rs".to_owned()),
            Just("C:\\Users\\carol\\app\\mod.rs".to_owned()),
            Just("/etc/hosts\r\n\0injected".to_owned()),
            Just("权".repeat(40)),
        ],
        prop_oneof![0usize..=1_024, 1_025usize..=2_400],
        prop::option::of(prop_oneof![
            Just("0123456789abcdef".to_owned()),
            Just("/Users/alice/.hexagon/v2/spool/abc".to_owned()),
            Just("C:\\Users\\bob\\bad".to_owned()),
            Just("DEADBEEF".to_owned()),
        ]),
        any::<bool>(),
    );
    let strategy = (
        prop::collection::vec(candidate_strategy, 0..=18),
        prop_oneof![0u32..=120_000, Just(u32::MAX)],
        prop_oneof![Just(0u32), Just(100_000u32), 1u32..=150_000, Just(u32::MAX)],
        prop::option::of(1u64..=20),
    );

    let res = runner.run(&strategy, |(raw_specs, used, budget, prior_raw)| {
        let candidates: Vec<MaskCandidate> = raw_specs
            .into_iter()
            .enumerate()
            .map(
                |(i, (tool, target, len, spool_ref, retain))| MaskCandidate {
                    seq: Seq::new((i + 1) as u64),
                    tool_name: tool,
                    target_label: target,
                    raw_text: "a".repeat(len),
                    spool_ref,
                    retain_across_windows: retain,
                },
            )
            .collect();
        let prior = prior_raw.map(Seq::new);
        let report = mask_batch(&candidates, used, budget, prior);

        prop_assert_eq!(report.entries.len(), candidates.len());
        prop_assert!(report.bytes_after <= report.bytes_before);

        let sum_after: usize = report.entries.iter().map(|e| e.text.len()).sum();
        prop_assert_eq!(report.bytes_after, sum_after);

        let actual_masked = report.entries.iter().filter(|e| e.was_masked).count();
        prop_assert_eq!(report.masked_count, actual_masked);

        let threshold_reached = budget > 0
            && u64::from(used) * 100 >= u64::from(budget) * u64::from(STAGE1_MASK_THRESHOLD_PCT);

        if !threshold_reached && prior.is_none() {
            prop_assert_eq!(report.masked_count, 0);
            prop_assert_eq!(report.bytes_after, report.bytes_before);
            prop_assert_eq!(report.masked_through_seq, None);
        }

        let protected_start = candidates.len().saturating_sub(KEEP_RECENT_TOOL_OUTPUTS);
        for (idx, (cand, entry)) in candidates.iter().zip(report.entries.iter()).enumerate() {
            prop_assert_eq!(entry.seq, cand.seq);
            if idx >= protected_start
                || cand.retain_across_windows
                || cand.raw_text.len() <= MASK_MIN_BYTES
            {
                prop_assert!(!entry.was_masked);
                prop_assert_eq!(&entry.text, &cand.raw_text);
            }
            if entry.was_masked {
                prop_assert!(entry.text.len() < cand.raw_text.len());
                prop_assert!(entry.text.starts_with("[masked: "));
                prop_assert!(entry.text.ends_with(']'));
                prop_assert!(!entry.text.contains('\n'));
                prop_assert!(!entry.text.contains('\r'));
                prop_assert!(!entry.text.contains('\0'));
                prop_assert!(!entry.text.contains("/Users/alice"));
                prop_assert!(!entry.text.contains("/home/bob"));
                prop_assert!(!entry.text.contains("C:\\Users\\carol"));
                if let Some(tag) = entry.text.rsplit("spool=").next() {
                    let clean_tag = tag.trim_end_matches(']');
                    prop_assert!(!clean_tag.contains('/'));
                    prop_assert!(!clean_tag.contains('\\'));
                }
            }
        }
        Ok(())
    });
    assert!(res.is_ok(), "observation_masker proptest failed: {res:?}");
}

#[test]
fn observation_masker_hysteresis_watermark_prevents_sliding_cache_busting() {
    // Turn A: 10 large outputs at 75% utilization -> masks seq 1..=4, protects 5..=10.
    let mut candidates: Vec<MaskCandidate> = (1..=10)
        .map(|seq| {
            make_candidate(
                seq,
                "read_file",
                &format!("src/file_{seq}.rs"),
                format!("line1\nline2\n{}", "b".repeat(1_500)),
                Some("0123456789abcdef"),
                false,
            )
        })
        .collect();

    let report_a = ObservationMasker::apply(&candidates, 75_000, 100_000, None);
    assert_eq!(report_a.masked_count, 4);
    assert_eq!(report_a.masked_through_seq, Some(Seq::new(4)));
    for entry in &report_a.entries[..4] {
        assert!(entry.was_masked);
    }
    for (entry, cand) in report_a.entries[4..10].iter().zip(&candidates[4..10]) {
        assert!(!entry.was_masked);
        assert_eq!(entry.text, cand.raw_text);
    }

    // Turn B: append 2 new outputs while utilization stays below 70% (55%).
    // Existing masked entries (seq 1..=4) stay 100% byte-identical; seq 5..=12 stay verbatim!
    for seq in 11..=12 {
        candidates.push(make_candidate(
            seq,
            "read_file",
            &format!("src/file_{seq}.rs"),
            format!("line1\nline2\n{}", "c".repeat(1_500)),
            Some("fedcba9876543210"),
            false,
        ));
    }
    let report_b =
        ObservationMasker::mask_batch(&candidates, 55_000, 100_000, report_a.masked_through_seq);
    assert_eq!(report_b.masked_count, 4);
    assert_eq!(report_b.masked_through_seq, Some(Seq::new(4)));
    for (entry_b, entry_a) in report_b.entries[..4].iter().zip(&report_a.entries[..4]) {
        assert!(entry_b.was_masked);
        assert_eq!(entry_b.text, entry_a.text);
    }
    for (entry, cand) in report_b.entries[4..12].iter().zip(&candidates[4..12]) {
        assert!(!entry.was_masked);
        assert_eq!(entry.text, cand.raw_text);
    }

    // Turn C: append 2 more outputs and cross 70% again (72%).
    // seq 1..=4 remain byte-identical, seq 5..=8 batch-mask, seq 9..=14 (last 6) stay verbatim.
    for seq in 13..=14 {
        candidates.push(make_candidate(
            seq,
            "read_file",
            &format!("src/file_{seq}.rs"),
            format!("line1\nline2\n{}", "d".repeat(1_500)),
            None,
            false,
        ));
    }
    let report_c =
        ObservationMasker::apply(&candidates, 72_000, 100_000, report_b.masked_through_seq);
    assert_eq!(report_c.masked_count, 8);
    assert_eq!(report_c.masked_through_seq, Some(Seq::new(8)));
    for (entry_c, entry_a) in report_c.entries[..4].iter().zip(&report_a.entries[..4]) {
        assert_eq!(entry_c.text, entry_a.text);
    }
    for entry in &report_c.entries[4..8] {
        assert!(entry.was_masked);
    }
    for (entry, cand) in report_c.entries[8..14].iter().zip(&candidates[8..14]) {
        assert!(!entry.was_masked);
        assert_eq!(entry.text, cand.raw_text);
    }
}

#[test]
fn observation_masker_boundary_conditions_and_label_sanitization() {
    let mut candidates = vec![
        make_candidate(
            1,
            "  \r\n\0 ",
            "",
            "x".repeat(MASK_MIN_BYTES + 1),
            Some("/Users/alice/.hexagon/v2/spool/abc"),
            false,
        ),
        make_candidate(
            2,
            "grep_search",
            "/Users/alice/repo/src/lib.rs\r\n",
            "y".repeat(MASK_MIN_BYTES + 1),
            Some("ABCDEF0123456789deadbeef"),
            false,
        ),
        make_candidate(
            3,
            "bash",
            "C:/Users/bob/src/app.rs",
            "k".repeat(MASK_MIN_BYTES + 1),
            Some("1234"),
            false,
        ),
        make_candidate(
            4,
            "read_file",
            "/etc/hosts",
            "m".repeat(MASK_MIN_BYTES + 1),
            Some("abcd"),
            false,
        ),
        make_candidate(
            5,
            "bash",
            "src/short.rs",
            "z".repeat(MASK_MIN_BYTES),
            Some("1234"),
            false,
        ),
        make_candidate(
            6,
            "read_file",
            "src/pinned.rs",
            "w".repeat(MASK_MIN_BYTES + 10),
            Some("abcd"),
            true,
        ),
    ];
    // Add 6 recent tail items so items 0..6 are outside the last-6 protection window.
    for seq in 7..=12 {
        candidates.push(make_candidate(
            seq,
            "tail",
            "",
            "t".repeat(2_000),
            None,
            false,
        ));
    }

    // 69.999% does not trigger.
    let below = mask_batch(&candidates, 69_999, 100_000, None);
    assert_eq!(below.masked_count, 0);
    assert_eq!(below.bytes_after, below.bytes_before);

    // Zero budget never triggers.
    let zero_budget = mask_batch(&candidates, 100_000, 0, None);
    assert_eq!(zero_budget.masked_count, 0);

    // Exact 70.000% triggers.
    let exact = mask_batch(&candidates, 70_000, 100_000, None);
    assert_eq!(exact.masked_count, 4);
    assert_eq!(
        exact.entries[0].text,
        "[masked: tool, 1 lines, spool=inline]"
    );
    assert_eq!(
        exact.entries[1].text,
        "[masked: grep_search <home>/repo/src/lib.rs, 1 lines, spool=abcdef0123456789]"
    );
    assert_eq!(
        exact.entries[2].text,
        "[masked: bash <home>/src/app.rs, 1 lines, spool=1234]"
    );
    assert_eq!(
        exact.entries[3].text,
        "[masked: read_file etc/hosts, 1 lines, spool=abcd]"
    );
    // Exact 1_024 B entry is protected.
    assert!(!exact.entries[4].was_masked);
    // retain_across_windows entry is protected.
    assert!(!exact.entries[5].was_masked);
}

// ============================================================================
// Invariant Group 4: Cache Hit Rate BPS & Regression Gate Exhaustiveness
// ============================================================================

#[test]
fn cache_hit_rate_bps_proptest_exhaustiveness_no_overflow_or_div_zero() {
    let mut runner = TestRunner::new(fixed_config(5));
    let strategy = (
        prop::option::of(edge_or_any_u64()),
        prop::option::of(edge_or_any_u64()),
        prop::option::of(edge_or_any_u64()),
        prop::option::of(edge_or_any_u64()),
        prop::option::of(edge_or_any_u64()),
        any::<bool>(),
        any::<bool>(),
    );

    let res = runner.run(
        &strategy,
        |(input, output, cache_read, cache_write, reasoning, inc_in, inc_out)| {
            let counts = TokenCounts {
                input,
                output,
                cache_read,
                cache_write,
                reasoning,
                cache_read_included_in_input: inc_in,
                reasoning_included_in_output: inc_out,
            };
            let result = compute_cache_hit_rate_bps(counts);
            if cache_read.is_none() {
                prop_assert_eq!(result, None);
            }
            if let Some(bps) = result {
                prop_assert!(bps <= 10_000);
            }
            Ok(())
        },
    );
    assert!(res.is_ok(), "cache_hit_rate_bps proptest failed: {res:?}");
}

#[test]
fn evaluate_cache_regression_proptest_prefix_floor_and_delegation() {
    let mut runner = TestRunner::new(fixed_config(6));
    let strategy = (
        any::<[u8; 4]>(),
        any::<[u8; 4]>(),
        any::<bool>(),
        any::<bool>(),
        edge_or_any_u64(),
        prop_oneof![
            0u32..MIN_CACHEABLE_PREFIX_TOKENS,
            Just(MIN_CACHEABLE_PREFIX_TOKENS - 1),
            Just(MIN_CACHEABLE_PREFIX_TOKENS),
            MIN_CACHEABLE_PREFIX_TOKENS..=200_000u32,
        ],
    );

    let res = runner.run(
        &strategy,
        |(seed_a, seed_b, same_l0, same_l1, cache_read_tokens, estimated_prefix)| {
            let prev = PromptCacheKey {
                l0_digest: sha256(&seed_a),
                l1_digest: sha256(&seed_b),
                l2_digest: sha256(b"l2-prev"),
            };
            let curr = PromptCacheKey {
                l0_digest: if same_l0 {
                    prev.l0_digest
                } else {
                    sha256(b"l0-other")
                },
                l1_digest: if same_l1 {
                    prev.l1_digest
                } else {
                    sha256(b"l1-other")
                },
                l2_digest: sha256(b"l2-curr"),
            };

            let signal =
                evaluate_cache_regression(&prev, &curr, cache_read_tokens, estimated_prefix);
            if estimated_prefix < MIN_CACHEABLE_PREFIX_TOKENS {
                prop_assert_eq!(signal, CacheRegressionSignal::CacheHitHealthy);
            } else {
                prop_assert_eq!(
                    signal,
                    detect_cache_regression(&prev, &curr, cache_read_tokens)
                );
            }
            Ok(())
        },
    );
    assert!(
        res.is_ok(),
        "evaluate_cache_regression proptest failed: {res:?}"
    );
}

#[test]
fn cache_hit_rate_bps_and_regression_gate_vendor_unit_cases() {
    // Anthropic (cache_read_included_in_input = false): input=200, cache_read=800, cache_write=100 -> 800/1000 = 8000 bps.
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(200),
            output: Some(50),
            cache_read: Some(800),
            cache_write: Some(100),
            reasoning: None,
            cache_read_included_in_input: false,
            reasoning_included_in_output: false,
        }),
        Some(8_000)
    );

    // Anthropic cold write: input=200, cache_read=0, cache_write=1000 -> 0 bps (not None, not 100%).
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(200),
            cache_read: Some(0),
            cache_write: Some(1_000),
            cache_read_included_in_input: false,
            ..TokenCounts::default()
        }),
        Some(0)
    );

    // OpenAI / DeepSeek / Gemini (cache_read_included_in_input = true): 852 / 1000 = 8520 bps.
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(1_000),
            cache_read: Some(852),
            cache_read_included_in_input: true,
            ..TokenCounts::default()
        }),
        Some(8_520)
    );

    // Inclusive with cache_write subtracted from input: 800 / (1200 - 200) = 8000 bps.
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(1_200),
            cache_read: Some(800),
            cache_write: Some(200),
            cache_read_included_in_input: true,
            ..TokenCounts::default()
        }),
        Some(8_000)
    );

    // Missing cache_read -> None (never fabricates 0%).
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(1_000),
            cache_read: None,
            cache_read_included_in_input: true,
            ..TokenCounts::default()
        }),
        None
    );

    // eligible_input == 0 -> None (never divides by zero).
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(0),
            cache_read: Some(0),
            cache_read_included_in_input: false,
            ..TokenCounts::default()
        }),
        None
    );
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(500),
            cache_read: Some(100),
            cache_write: Some(500),
            cache_read_included_in_input: true,
            ..TokenCounts::default()
        }),
        None
    );

    // Malformed cache_read > eligible_input clamps cleanly to 10_000 bps.
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(500),
            cache_read: Some(900),
            cache_read_included_in_input: true,
            ..TokenCounts::default()
        }),
        Some(10_000)
    );

    // Extreme u64::MAX values never overflow.
    assert_eq!(
        compute_cache_hit_rate_bps(TokenCounts {
            input: Some(u64::MAX),
            cache_read: Some(u64::MAX),
            cache_read_included_in_input: false,
            ..TokenCounts::default()
        }),
        Some(5_000)
    );

    // evaluate_cache_regression floor at 1_024 tokens.
    let key = PromptCacheKey {
        l0_digest: sha256(b"l0"),
        l1_digest: sha256(b"l1"),
        l2_digest: sha256(b"l2"),
    };
    assert_eq!(
        evaluate_cache_regression(&key, &key, 0, MIN_CACHEABLE_PREFIX_TOKENS - 1),
        CacheRegressionSignal::CacheHitHealthy
    );
    assert_eq!(
        evaluate_cache_regression(&key, &key, 0, MIN_CACHEABLE_PREFIX_TOKENS),
        CacheRegressionSignal::UnexpectedPrefixCacheMiss {
            unchanged_l0: key.l0_digest,
            unchanged_l1: key.l1_digest,
            observed_cache_read_tokens: 0,
        }
    );
    assert_eq!(
        evaluate_cache_regression(&key, &key, 512, MIN_CACHEABLE_PREFIX_TOKENS),
        CacheRegressionSignal::CacheHitHealthy
    );

    let changed_l1 = PromptCacheKey {
        l1_digest: sha256(b"l1-updated"),
        ..key
    };
    assert_eq!(
        evaluate_cache_regression(&key, &changed_l1, 0, MIN_CACHEABLE_PREFIX_TOKENS),
        CacheRegressionSignal::PrefixChangedExpectedMiss {
            l0_changed: false,
            l1_changed: true,
        }
    );
}
