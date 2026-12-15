//! W33A-CORE exhaustive unit, boundary, and 256-case fixed-seed property-based
//! invariant tests for `steer_policy` and `patch_engine` (`crates/hex-core`).

use hex_core::{
    ACP_STEER_GRACE_MS, AppliedHunk, MAX_AUTO_STEER_DEPTH, MatchLevel, PatchError, PatchHunk,
    SteerAction, SteerCapability, SteerEvalInput, SteerRejectReason, TurnSteerPhase,
    UnattendedGuardInput, apply_hunks, evaluate_steer, format_hashline, line_hash4,
    normalize_unicode_ascii, revert_single_hunk, seek_sequence, sha256,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed, TestRunner};

const ALL_CAPABILITIES: [SteerCapability; 4] = [
    SteerCapability::ActiveToolBoundary,
    SteerCapability::OverlappingPrompt,
    SteerCapability::CancelAndRequeue,
    SteerCapability::Unsupported,
];

const ALL_PHASES: [TurnSteerPhase; 6] = [
    TurnSteerPhase::OpeningOrPreparing,
    TurnSteerPhase::StreamingOrToolLoop,
    TurnSteerPhase::CompactingOrMaintenance,
    TurnSteerPhase::AwaitingApproval,
    TurnSteerPhase::PausedUnknownSideEffect,
    TurnSteerPhase::TerminalOrIdle,
];

fn fixed_config(offset: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(331_000u64.wrapping_add(offset)),
        failure_persistence: None,
        ..Config::default()
    }
}

fn arb_capability() -> impl Strategy<Value = SteerCapability> {
    prop_oneof![
        Just(SteerCapability::ActiveToolBoundary),
        Just(SteerCapability::OverlappingPrompt),
        Just(SteerCapability::CancelAndRequeue),
        Just(SteerCapability::Unsupported),
    ]
}

fn arb_phase() -> impl Strategy<Value = TurnSteerPhase> {
    prop_oneof![
        Just(TurnSteerPhase::OpeningOrPreparing),
        Just(TurnSteerPhase::StreamingOrToolLoop),
        Just(TurnSteerPhase::CompactingOrMaintenance),
        Just(TurnSteerPhase::AwaitingApproval),
        Just(TurnSteerPhase::PausedUnknownSideEffect),
        Just(TurnSteerPhase::TerminalOrIdle),
    ]
}

fn arb_unattended() -> impl Strategy<Value = UnattendedGuardInput> {
    (
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(
                is_unattended_origin,
                active_turn_running,
                has_pending_human_approval,
                has_unknown_side_effect,
                workspace_dirty_conflict,
                quota_hard_skipped,
                spend_cap_reached,
                session_archived_or_handed_off,
                steer_depth_exceeded,
            )| UnattendedGuardInput {
                is_unattended_origin,
                active_turn_running,
                has_pending_human_approval,
                has_unknown_side_effect,
                workspace_dirty_conflict,
                quota_hard_skipped,
                spend_cap_reached,
                session_archived_or_handed_off,
                steer_depth_exceeded,
            },
        )
}

fn arb_steer_text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("   \t\r\n  ".to_owned()),
        Just("/compact".to_owned()),
        Just("  /handoff now".to_owned()),
        Just("\t/clear".to_owned()),
        Just("focus on unit tests".to_owned()),
        Just("请优先修复边界问题 🚀".to_owned()),
        "[a-zA-Z0-9 /_\t\n中文🚀]{0,40}",
    ]
}

fn is_active_injection_or_interrupt(action: SteerAction) -> bool {
    matches!(
        action,
        SteerAction::InjectAtToolBoundary
            | SteerAction::InjectOverlappingPrompt
            | SteerAction::InterruptAndRequeue
    )
}

fn clean_interactive_guard() -> UnattendedGuardInput {
    UnattendedGuardInput::default()
}

fn clean_unattended_guard(active_turn_running: bool) -> UnattendedGuardInput {
    UnattendedGuardInput {
        is_unattended_origin: true,
        active_turn_running,
        ..UnattendedGuardInput::default()
    }
}

fn reference_steer_oracle(input: &SteerEvalInput<'_>) -> SteerAction {
    if input.unattended.session_archived_or_handed_off {
        return SteerAction::Reject(SteerRejectReason::SessionArchivedOrHandedOff);
    }
    if input.phase == TurnSteerPhase::PausedUnknownSideEffect
        || input.unattended.has_unknown_side_effect
    {
        return SteerAction::Reject(SteerRejectReason::PausedUnknownSideEffect);
    }
    if input.text.trim().is_empty() {
        return SteerAction::Reject(SteerRejectReason::EmptyInput);
    }
    if input.text.trim_start().starts_with('/') {
        return SteerAction::Reject(SteerRejectReason::SlashCommandForbidden);
    }
    if input.phase == TurnSteerPhase::CompactingOrMaintenance {
        return SteerAction::Reject(SteerRejectReason::MaintenanceTurnForbidden);
    }
    if input.unattended.is_unattended_origin
        && (input.unattended.has_pending_human_approval
            || input.phase == TurnSteerPhase::AwaitingApproval
            || input.unattended.has_unknown_side_effect
            || input.unattended.workspace_dirty_conflict
            || input.unattended.quota_hard_skipped
            || input.unattended.spend_cap_reached
            || input.unattended.session_archived_or_handed_off
            || input.unattended.steer_depth_exceeded)
    {
        return SteerAction::Reject(SteerRejectReason::UnattendedGuardBlocked);
    }
    if input.is_disconnected_or_grace_expired {
        return SteerAction::ReportHonestUnknown;
    }
    if input.unattended.is_unattended_origin && !input.unattended.active_turn_running {
        return SteerAction::QueueAfterActive;
    }
    if matches!(
        input.phase,
        TurnSteerPhase::OpeningOrPreparing | TurnSteerPhase::TerminalOrIdle
    ) {
        return SteerAction::QueueAfterActive;
    }
    if input.phase == TurnSteerPhase::AwaitingApproval {
        return if input.capability == SteerCapability::ActiveToolBoundary {
            SteerAction::InjectAtToolBoundary
        } else {
            SteerAction::QueueAfterActive
        };
    }
    match input.capability {
        SteerCapability::ActiveToolBoundary => SteerAction::InjectAtToolBoundary,
        SteerCapability::OverlappingPrompt => SteerAction::InjectOverlappingPrompt,
        SteerCapability::CancelAndRequeue => {
            if input.allow_cancel_requeue_fallback {
                SteerAction::InterruptAndRequeue
            } else {
                SteerAction::QueueAfterActive
            }
        }
        SteerCapability::Unsupported => SteerAction::Reject(SteerRejectReason::UnsupportedBackend),
    }
}

fn render_lines(lines: &[String], crlf: bool, trailing_newline: bool) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let sep = if crlf { "\r\n" } else { "\n" };
    let mut out = lines.join(sep);
    if trailing_newline {
        out.push_str(sep);
    }
    out
}

fn to_owned_lines(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|s| (*s).to_owned()).collect()
}

// ============================================================================
// Part 1: steer_policy Exhaustive & 256-Case Fixed-Seed Proptests
// ============================================================================

#[test]
fn steer_policy_constants_defaults_and_exhaustive_cartesian_matrix() {
    assert_eq!(ACP_STEER_GRACE_MS, 1_500);
    assert_eq!(MAX_AUTO_STEER_DEPTH, 3);
    assert_eq!(SteerCapability::default(), SteerCapability::Unsupported);

    let texts = [
        "",
        "   \t\n ",
        "/compact",
        "  /handoff",
        "keep changes minimal",
    ];
    let guards = [
        clean_interactive_guard(),
        clean_unattended_guard(true),
        clean_unattended_guard(false),
        UnattendedGuardInput {
            is_unattended_origin: true,
            active_turn_running: true,
            has_pending_human_approval: true,
            ..UnattendedGuardInput::default()
        },
        UnattendedGuardInput {
            is_unattended_origin: true,
            active_turn_running: true,
            workspace_dirty_conflict: true,
            ..UnattendedGuardInput::default()
        },
        UnattendedGuardInput {
            is_unattended_origin: true,
            active_turn_running: true,
            quota_hard_skipped: true,
            ..UnattendedGuardInput::default()
        },
        UnattendedGuardInput {
            is_unattended_origin: true,
            active_turn_running: true,
            spend_cap_reached: true,
            ..UnattendedGuardInput::default()
        },
        UnattendedGuardInput {
            is_unattended_origin: true,
            active_turn_running: true,
            steer_depth_exceeded: true,
            ..UnattendedGuardInput::default()
        },
        UnattendedGuardInput {
            has_unknown_side_effect: true,
            ..UnattendedGuardInput::default()
        },
        UnattendedGuardInput {
            session_archived_or_handed_off: true,
            ..UnattendedGuardInput::default()
        },
    ];

    for capability in ALL_CAPABILITIES {
        for phase in ALL_PHASES {
            for text in texts {
                for has_attachments in [false, true] {
                    for disconnected in [false, true] {
                        for allow_cancel in [false, true] {
                            for unattended in guards {
                                let input = SteerEvalInput {
                                    capability,
                                    phase,
                                    text,
                                    has_attachments,
                                    is_disconnected_or_grace_expired: disconnected,
                                    allow_cancel_requeue_fallback: allow_cancel,
                                    unattended,
                                };
                                let actual = evaluate_steer(&input);
                                let expected = reference_steer_oracle(&input);
                                assert_eq!(actual, expected, "mismatch for {input:?}");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn steer_policy_unattended_every_negative_flag_and_phase_rules() {
    let blocked_variants = [
        UnattendedGuardInput {
            has_pending_human_approval: true,
            ..clean_unattended_guard(true)
        },
        UnattendedGuardInput {
            workspace_dirty_conflict: true,
            ..clean_unattended_guard(true)
        },
        UnattendedGuardInput {
            quota_hard_skipped: true,
            ..clean_unattended_guard(true)
        },
        UnattendedGuardInput {
            spend_cap_reached: true,
            ..clean_unattended_guard(true)
        },
        UnattendedGuardInput {
            steer_depth_exceeded: true,
            ..clean_unattended_guard(true)
        },
    ];

    for unattended in blocked_variants {
        let input = SteerEvalInput {
            capability: SteerCapability::ActiveToolBoundary,
            phase: TurnSteerPhase::StreamingOrToolLoop,
            text: "continue verification",
            has_attachments: false,
            is_disconnected_or_grace_expired: false,
            allow_cancel_requeue_fallback: true,
            unattended,
        };
        assert_eq!(
            evaluate_steer(&input),
            SteerAction::Reject(SteerRejectReason::UnattendedGuardBlocked)
        );
    }

    // Unattended during AwaitingApproval is also blocked.
    let awaiting_unattended = SteerEvalInput {
        capability: SteerCapability::ActiveToolBoundary,
        phase: TurnSteerPhase::AwaitingApproval,
        text: "continue",
        has_attachments: false,
        is_disconnected_or_grace_expired: false,
        allow_cancel_requeue_fallback: false,
        unattended: clean_unattended_guard(true),
    };
    assert_eq!(
        evaluate_steer(&awaiting_unattended),
        SteerAction::Reject(SteerRejectReason::UnattendedGuardBlocked)
    );

    // Clean unattended with no active turn safely degrades to QueueAfterActive.
    let idle_unattended = SteerEvalInput {
        capability: SteerCapability::ActiveToolBoundary,
        phase: TurnSteerPhase::StreamingOrToolLoop,
        text: "follow up",
        has_attachments: false,
        is_disconnected_or_grace_expired: false,
        allow_cancel_requeue_fallback: true,
        unattended: clean_unattended_guard(false),
    };
    assert_eq!(
        evaluate_steer(&idle_unattended),
        SteerAction::QueueAfterActive
    );

    // Priority precedence: archived > unknown side effect > empty > slash > maintenance.
    let all_bad = SteerEvalInput {
        capability: SteerCapability::ActiveToolBoundary,
        phase: TurnSteerPhase::PausedUnknownSideEffect,
        text: "   ",
        has_attachments: true,
        is_disconnected_or_grace_expired: true,
        allow_cancel_requeue_fallback: true,
        unattended: UnattendedGuardInput {
            is_unattended_origin: true,
            active_turn_running: true,
            has_pending_human_approval: true,
            has_unknown_side_effect: true,
            workspace_dirty_conflict: true,
            quota_hard_skipped: true,
            spend_cap_reached: true,
            session_archived_or_handed_off: true,
            steer_depth_exceeded: true,
        },
    };
    assert_eq!(
        evaluate_steer(&all_bad),
        SteerAction::Reject(SteerRejectReason::SessionArchivedOrHandedOff)
    );

    // Reject reason Display formatting is non-empty for every variant.
    let reasons = [
        SteerRejectReason::EmptyInput,
        SteerRejectReason::SlashCommandForbidden,
        SteerRejectReason::MaintenanceTurnForbidden,
        SteerRejectReason::PausedUnknownSideEffect,
        SteerRejectReason::UnsupportedBackend,
        SteerRejectReason::UnattendedGuardBlocked,
        SteerRejectReason::SessionArchivedOrHandedOff,
    ];
    for reason in reasons {
        assert!(!reason.to_string().is_empty());
    }
}

#[test]
fn steer_policy_proptest_256_invariants() {
    let mut runner = TestRunner::new(fixed_config(1));
    let strategy = (
        arb_capability(),
        arb_phase(),
        arb_steer_text(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        arb_unattended(),
    );

    let res = runner.run(
        &strategy,
        |(
            capability,
            phase,
            text,
            has_attachments,
            is_disconnected_or_grace_expired,
            allow_cancel_requeue_fallback,
            unattended,
        )| {
            let input = SteerEvalInput {
                capability,
                phase,
                text: &text,
                has_attachments,
                is_disconnected_or_grace_expired,
                allow_cancel_requeue_fallback,
                unattended,
            };
            let action = evaluate_steer(&input);
            prop_assert_eq!(action, evaluate_steer(&input));
            prop_assert_eq!(action, reference_steer_oracle(&input));

            let is_hard_reject = unattended.session_archived_or_handed_off
                || phase == TurnSteerPhase::PausedUnknownSideEffect
                || unattended.has_unknown_side_effect
                || text.trim().is_empty()
                || text.trim_start().starts_with('/')
                || phase == TurnSteerPhase::CompactingOrMaintenance;

            if is_hard_reject {
                prop_assert!(!is_active_injection_or_interrupt(action));
                prop_assert!(matches!(action, SteerAction::Reject(_)));
            }

            let is_unattended_block = unattended.is_unattended_origin
                && (unattended.has_pending_human_approval
                    || phase == TurnSteerPhase::AwaitingApproval
                    || unattended.has_unknown_side_effect
                    || unattended.workspace_dirty_conflict
                    || unattended.quota_hard_skipped
                    || unattended.spend_cap_reached
                    || unattended.session_archived_or_handed_off
                    || unattended.steer_depth_exceeded);

            if !is_hard_reject && is_unattended_block {
                prop_assert_eq!(
                    action,
                    SteerAction::Reject(SteerRejectReason::UnattendedGuardBlocked)
                );
            }

            if !is_hard_reject && !is_unattended_block && is_disconnected_or_grace_expired {
                prop_assert_eq!(action, SteerAction::ReportHonestUnknown);
            }

            if !is_hard_reject
                && !is_unattended_block
                && !is_disconnected_or_grace_expired
                && matches!(
                    phase,
                    TurnSteerPhase::OpeningOrPreparing | TurnSteerPhase::TerminalOrIdle
                )
            {
                prop_assert_eq!(action, SteerAction::QueueAfterActive);
            }

            Ok(())
        },
    );
    assert!(
        res.is_ok(),
        "steer_policy 256-case proptest failed: {res:?}"
    );
}

// ============================================================================
// Part 2: patch_engine 256-Case Fixed-Seed Proptests & Boundary Unit Tests
// ============================================================================

fn arb_patch_line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        Just("fn alpha() -> i32 { 42 }".to_owned()),
        Just("  // 中文注释 — “引号”\u{00A0}🚀🔥🦀  ".to_owned()),
        "[a-zA-Z0-9 \t\u{00A0}\u{2013}\u{2014}\u{2018}\u{2019}\u{201C}\u{201D}中文🚀🦀-]{0,36}",
    ]
}

#[test]
fn patch_engine_proptest_256_no_panic_unicode_cjk_emoji_and_underflow() {
    let mut runner = TestRunner::new(fixed_config(2));
    let strategy = (
        prop::collection::vec(arb_patch_line(), 0..=10),
        prop::collection::vec(arb_patch_line(), 0..=14),
        prop::collection::vec(arb_patch_line(), 0..=6),
        prop::option::of(0usize..=16),
        any::<bool>(),
        any::<bool>(),
    );

    let res = runner.run(
        &strategy,
        |(doc_lines, pat_lines, new_lines, start_hint, crlf, trailing)| {
            let doc = render_lines(&doc_lines, crlf, trailing);
            for (idx, line) in doc_lines.iter().enumerate() {
                let tag = format_hashline(idx + 1, line);
                prop_assert!(tag.contains('|'));
                let _ = line_hash4(line);
                let _ = normalize_unicode_ascii(line);
            }

            let doc_refs: Vec<&str> = doc_lines.iter().map(String::as_str).collect();
            let pat_refs: Vec<&str> = pat_lines.iter().map(String::as_str).collect();
            let seek_res = seek_sequence(&doc_refs, &pat_refs, start_hint);

            if pat_lines.is_empty() {
                prop_assert_eq!(seek_res, Err(PatchError::EmptyPattern));
            } else if pat_lines.len() > doc_lines.len() {
                prop_assert_eq!(seek_res, Err(PatchError::NoMatch { hunk_index: 0 }));
            }

            let new_empty = new_lines.is_empty();
            let hunk = PatchHunk {
                old_start_hint: start_hint,
                old_lines: pat_lines,
                new_lines,
                anchor_hashes: Vec::new(),
            };
            let _ = apply_hunks(&doc, core::slice::from_ref(&hunk));
            let revert_res = revert_single_hunk(&doc, &hunk);
            if new_empty {
                prop_assert_eq!(
                    revert_res,
                    Err(PatchError::RevertConflict { hunk_index: 0 })
                );
            }
            Ok(())
        },
    );
    assert!(
        res.is_ok(),
        "patch_engine no-panic 256-case proptest failed: {res:?}"
    );
}

#[test]
fn patch_engine_proptest_256_byte_for_byte_roundtrip_lf_and_crlf() {
    let mut runner = TestRunner::new(fixed_config(3));
    let payload_strat = "[a-zA-Z0-9 _:=.,中文🚀🦀]{0,24}";
    let strategy = (
        prop::collection::vec(payload_strat, 4..=16),
        prop::collection::vec(payload_strat, 1..=4),
        any::<usize>(),
        1usize..=3,
        any::<bool>(),
        any::<bool>(),
    );

    let res = runner.run(
        &strategy,
        |(raw_lines, raw_new, start_seed, slice_len_raw, crlf, trailing)| {
            // Tag each original line with its unique line index so every hunk is unique.
            let orig_lines: Vec<String> = raw_lines
                .iter()
                .enumerate()
                .map(|(idx, body)| format!("ORIG_{idx:02}:{body}"))
                .collect();
            let total = orig_lines.len();
            // Keep at least one untouched line so dominant CRLF/LF always survives even without trailing newline.
            let slice_len = slice_len_raw.min(total - 1);
            let start = start_seed % (total - slice_len + 1);
            let old_lines = orig_lines[start..start + slice_len].to_vec();
            let new_lines: Vec<String> = raw_new
                .iter()
                .enumerate()
                .map(|(idx, body)| format!("NEW_{idx:02}:{body}"))
                .collect();

            let orig = render_lines(&orig_lines, crlf, trailing);
            let hunk = PatchHunk {
                old_start_hint: None,
                old_lines,
                new_lines,
                anchor_hashes: Vec::new(),
            };

            let applied = apply_hunks(&orig, core::slice::from_ref(&hunk));
            prop_assert!(applied.is_ok(), "apply failed: {applied:?}");
            let Ok(applied) = applied else {
                return Ok(());
            };
            prop_assert_eq!(
                applied.applied_hunks,
                vec![AppliedHunk {
                    hunk_index: 0,
                    start_line: start + 1,
                    match_level: MatchLevel::Exact,
                }]
            );

            if crlf {
                prop_assert!(applied.content.contains("\r\n"));
                prop_assert_eq!(applied.content.ends_with("\r\n"), trailing);
            } else {
                prop_assert!(!applied.content.contains("\r\n"));
                prop_assert_eq!(applied.content.ends_with('\n'), trailing);
            }

            let reverted = revert_single_hunk(&applied.content, &hunk);
            prop_assert_eq!(reverted, Ok(orig));
            Ok(())
        },
    );
    assert!(
        res.is_ok(),
        "patch_engine roundtrip 256-case proptest failed: {res:?}"
    );
}

#[test]
fn patch_engine_proptest_256_ambiguity_fail_closed_and_disambiguation() {
    let mut runner = TestRunner::new(fixed_config(4));
    let strategy = (
        "[a-zA-Z0-9_]{1,16}",
        "[a-zA-Z0-9_]{1,16}",
        2usize..=4,
        any::<bool>(),
    );

    let res = runner.run(&strategy, |(token_a, token_b, dup_count, crlf)| {
        let block = vec![
            format!("let a = \"{token_a}\";"),
            format!("let b = \"{token_b}\";"),
        ];
        let mut lines = Vec::new();
        let mut expected_starts_1based = Vec::new();
        for copy in 0..dup_count {
            lines.push(format!("// section_{copy}"));
            expected_starts_1based.push(lines.len() + 1);
            lines.extend(block.iter().cloned());
        }
        let doc = render_lines(&lines, crlf, true);

        // Without hint, duplicate blocks MUST fail closed with AmbiguousMatch.
        let ambiguous_hunk = PatchHunk {
            old_start_hint: None,
            old_lines: block.clone(),
            new_lines: vec!["let replaced = true;".to_owned()],
            anchor_hashes: Vec::new(),
        };
        let err = apply_hunks(&doc, &[ambiguous_hunk]);
        prop_assert_eq!(
            err,
            Err(PatchError::AmbiguousMatch {
                hunk_index: 0,
                level: MatchLevel::Exact,
                match_count: dup_count,
                first_lines: expected_starts_1based.clone(),
            })
        );

        // Off-by-one hint MUST NOT pick closest match; still fails closed.
        let off_by_one_hint = expected_starts_1based[0] - 1;
        let bad_hint_hunk = PatchHunk {
            old_start_hint: Some(off_by_one_hint),
            old_lines: block.clone(),
            new_lines: vec!["let replaced = true;".to_owned()],
            anchor_hashes: Vec::new(),
        };
        let bad_hint_err = apply_hunks(&doc, &[bad_hint_hunk]);
        let is_ambiguous = matches!(bad_hint_err, Err(PatchError::AmbiguousMatch { .. }));
        prop_assert!(
            is_ambiguous,
            "off-by-one hint must stay ambiguous: {bad_hint_err:?}"
        );

        // Exact 1-based hint uniquely selects the second occurrence.
        let target_line = expected_starts_1based[1];
        let disambiguated_hunk = PatchHunk {
            old_start_hint: Some(target_line),
            old_lines: block.clone(),
            new_lines: vec!["let replaced_second = true;".to_owned()],
            anchor_hashes: Vec::new(),
        };
        let ok = apply_hunks(&doc, &[disambiguated_hunk]);
        prop_assert!(ok.is_ok(), "exact hint should disambiguate: {ok:?}");
        if let Ok(applied) = ok {
            prop_assert_eq!(applied.applied_hunks[0].start_line, target_line);
            prop_assert_eq!(applied.applied_hunks[0].match_level, MatchLevel::Exact);
        }

        // Mismatched anchor hash returns HashlineMismatch.
        let real_hash = line_hash4(&block[0]);
        let wrong_hash = [real_hash[0] ^ 0xff, real_hash[1]];
        let wrong_anchor_hunk = PatchHunk {
            old_start_hint: Some(target_line),
            old_lines: block,
            new_lines: vec!["let never = true;".to_owned()],
            anchor_hashes: vec![(0, wrong_hash)],
        };
        prop_assert_eq!(
            apply_hunks(&doc, &[wrong_anchor_hunk]),
            Err(PatchError::HashlineMismatch {
                hunk_index: 0,
                line_index: 0,
            })
        );
        Ok(())
    });
    assert!(
        res.is_ok(),
        "patch_engine ambiguity 256-case proptest failed: {res:?}"
    );
}

#[test]
fn patch_engine_proptest_256_levels_l2_l3_l4_crlf_and_strict_l1_revert() {
    let mut runner = TestRunner::new(fixed_config(5));
    let strategy = ("[a-zA-Z0-9_]{3,16}", any::<bool>(), any::<bool>(), 0u8..=2);

    let res = runner.run(&strategy, |(ident, crlf, trailing, level_choice)| {
        let base_line = format!("let {ident} = \"a-b\";");
        let orig_lines = match level_choice {
            0 => vec![
                "fn top() {".to_owned(),
                format!("{base_line}   \t"),
                "}".to_owned(),
            ],
            1 => vec![
                "fn top() {".to_owned(),
                format!("    {base_line}  "),
                "}".to_owned(),
            ],
            _ => vec![
                "fn top() {".to_owned(),
                format!("  let\u{00A0}{ident} = \u{201C}a\u{2014}b\u{201D};"),
                "}".to_owned(),
            ],
        };
        let expected_level = match level_choice {
            0 => MatchLevel::TrimEnd,
            1 => MatchLevel::TrimBoth,
            _ => MatchLevel::UnicodeNormalized,
        };

        let orig = render_lines(&orig_lines, crlf, trailing);
        let replacement = format!("let {ident} = \"updated\";");
        let hunk = PatchHunk {
            old_start_hint: None,
            old_lines: vec![base_line],
            new_lines: vec![replacement.clone()],
            anchor_hashes: Vec::new(),
        };

        let applied = apply_hunks(&orig, core::slice::from_ref(&hunk));
        prop_assert!(applied.is_ok(), "fuzzy level apply failed: {applied:?}");
        let Ok(applied) = applied else {
            return Ok(());
        };
        prop_assert_eq!(applied.applied_hunks[0].match_level, expected_level);
        prop_assert_eq!(applied.applied_hunks[0].start_line, 2);

        // Preserve original line-ending style and trailing newline.
        if crlf {
            prop_assert!(applied.content.contains("\r\n"));
            prop_assert_eq!(applied.content.ends_with("\r\n"), trailing);
        } else {
            prop_assert!(!applied.content.contains("\r\n"));
            prop_assert_eq!(applied.content.ends_with('\n'), trailing);
        }

        // Strict L1 revert: adding even a trailing space to the patched line causes RevertConflict.
        let manually_tweaked =
            applied
                .content
                .replacen(&replacement, &format!("{replacement} "), 1);
        prop_assert_eq!(
            revert_single_hunk(&manually_tweaked, &hunk),
            Err(PatchError::RevertConflict { hunk_index: 0 })
        );

        // Strict L1 revert: changing straight quote to curly quote causes RevertConflict.
        let curly_tweaked = applied
            .content
            .replacen("\"updated\"", "\u{201C}updated\u{201D}", 1);
        prop_assert_eq!(
            revert_single_hunk(&curly_tweaked, &hunk),
            Err(PatchError::RevertConflict { hunk_index: 0 })
        );
        Ok(())
    });
    assert!(
        res.is_ok(),
        "patch_engine L2/L3/L4 + strict L1 revert 256-case proptest failed: {res:?}"
    );
}

#[test]
fn patch_engine_hashline_unicode_table_multi_hunk_and_boundary_cases()
-> Result<(), Box<dyn std::error::Error>> {
    // 1. line_hash4 matches sha256(line.trim_end()) prefix and ignores trailing spaces.
    let expected_digest = sha256(b"fn hello()");
    let expected_prefix = [expected_digest.as_bytes()[0], expected_digest.as_bytes()[1]];
    assert_eq!(line_hash4("fn hello()"), expected_prefix);
    assert_eq!(line_hash4("fn hello()   \t "), expected_prefix);
    assert_eq!(
        format_hashline(7, "fn hello()"),
        format!(
            "7:{:02x}{:02x}|fn hello()",
            expected_prefix[0], expected_prefix[1]
        )
    );

    // 2. normalize_unicode_ascii exact table + CJK/Emoji preservation.
    let dashes = "\u{2010}\u{2011}\u{2012}\u{2013}\u{2014}\u{2015}\u{2212}";
    assert_eq!(normalize_unicode_ascii(dashes), "-------");
    let single_quotes = "\u{2018}\u{2019}\u{201A}\u{201B}";
    assert_eq!(normalize_unicode_ascii(single_quotes), "''''");
    let double_quotes = "\u{201C}\u{201D}\u{201E}\u{201F}";
    assert_eq!(normalize_unicode_ascii(double_quotes), "\"\"\"\"");
    let spaces = "a\u{00A0}b\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200A}c\u{202F}d\u{205F}e\u{3000}f";
    assert_eq!(normalize_unicode_ascii(spaces), "a b         c d e f");
    assert_eq!(
        normalize_unicode_ascii("\u{3000} 中文🚀\u{2014}测试 \u{00A0}"),
        "中文🚀-测试"
    );

    // 3. Empty hunks slice is an exact no-op.
    let sample_crlf = "line1\r\nline2\r\n";
    let noop = apply_hunks(sample_crlf, &[])?;
    assert_eq!(noop.content, sample_crlf);
    assert!(noop.applied_hunks.is_empty());

    // 4. Out-of-order non-overlapping multi-hunk atomic apply (including adjacent hunks).
    let multi_orig = "l1\nl2\nl3\nl4\nl5\n";
    let h_bottom = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["l4", "l5"]),
        new_lines: to_owned_lines(&["L4_NEW"]),
        anchor_hashes: Vec::new(),
    };
    let h_top = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["l2", "l3"]),
        new_lines: to_owned_lines(&["L2_NEW", "L2_EXTRA", "L3_NEW"]),
        anchor_hashes: Vec::new(),
    };
    let multi_applied = apply_hunks(multi_orig, &[h_bottom, h_top])?;
    assert_eq!(
        multi_applied.content,
        "l1\nL2_NEW\nL2_EXTRA\nL3_NEW\nL4_NEW\n"
    );
    assert_eq!(
        multi_applied.applied_hunks,
        vec![
            AppliedHunk {
                hunk_index: 0,
                start_line: 4,
                match_level: MatchLevel::Exact,
            },
            AppliedHunk {
                hunk_index: 1,
                start_line: 2,
                match_level: MatchLevel::Exact,
            },
        ]
    );

    // 5. Overlapping hunks fail atomically with OverlappingHunks.
    let overlap_a = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["l3", "l4"]),
        new_lines: to_owned_lines(&["x"]),
        anchor_hashes: Vec::new(),
    };
    let overlap_b = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["l2", "l3"]),
        new_lines: to_owned_lines(&["y"]),
        anchor_hashes: Vec::new(),
    };
    assert_eq!(
        apply_hunks(multi_orig, &[overlap_a, overlap_b]),
        Err(PatchError::OverlappingHunks {
            first_index: 1,
            second_index: 0,
        })
    );

    // 6. Anchor hashes disambiguate L3 indentation duplicates cleanly.
    let indent_doc = "  let x = 1;\n    let x = 1;\n";
    let deep_hash = line_hash4("    let x = 1;");
    let anchor_hunk = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["let x = 1;"]),
        new_lines: to_owned_lines(&["    let x = 2;"]),
        anchor_hashes: vec![(0, deep_hash)],
    };
    let anchor_res = apply_hunks(indent_doc, &[anchor_hunk])?;
    assert_eq!(anchor_res.content, "  let x = 1;\n    let x = 2;\n");
    assert_eq!(anchor_res.applied_hunks[0].start_line, 2);
    assert_eq!(
        anchor_res.applied_hunks[0].match_level,
        MatchLevel::TrimBoth
    );

    // 7. Out-of-range anchor_hashes index returns HashlineMismatch.
    let oob_anchor = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["l1"]),
        new_lines: to_owned_lines(&["L1"]),
        anchor_hashes: vec![(3, line_hash4("l1"))],
    };
    assert_eq!(
        apply_hunks(multi_orig, &[oob_anchor]),
        Err(PatchError::HashlineMismatch {
            hunk_index: 0,
            line_index: 3,
        })
    );

    // 8. AmbiguousMatch bounds first_lines to 8 entries even when 12 duplicates exist.
    let twelve_dups = "dup\n".repeat(12);
    let dup_hunk = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["dup"]),
        new_lines: to_owned_lines(&["one"]),
        anchor_hashes: Vec::new(),
    };
    assert_eq!(
        apply_hunks(&twelve_dups, &[dup_hunk]),
        Err(PatchError::AmbiguousMatch {
            hunk_index: 0,
            level: MatchLevel::Exact,
            match_count: 12,
            first_lines: vec![1, 2, 3, 4, 5, 6, 7, 8],
        })
    );

    // 9. revert_single_hunk rejects empty new_lines and duplicate new_lines.
    let del_hunk = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["l1"]),
        new_lines: Vec::new(),
        anchor_hashes: Vec::new(),
    };
    assert_eq!(
        revert_single_hunk("l2\n", &del_hunk),
        Err(PatchError::RevertConflict { hunk_index: 0 })
    );
    let dup_revert_hunk = PatchHunk {
        old_start_hint: None,
        old_lines: to_owned_lines(&["orig"]),
        new_lines: to_owned_lines(&["same"]),
        anchor_hashes: Vec::new(),
    };
    assert_eq!(
        revert_single_hunk("same\nsame\n", &dup_revert_hunk),
        Err(PatchError::RevertConflict { hunk_index: 0 })
    );

    // 10. PatchError Display smoke check across all variants.
    let errors = [
        PatchError::EmptyPattern,
        PatchError::NoMatch { hunk_index: 0 },
        PatchError::AmbiguousMatch {
            hunk_index: 0,
            level: MatchLevel::Exact,
            match_count: 2,
            first_lines: vec![1, 4],
        },
        PatchError::HashlineMismatch {
            hunk_index: 0,
            line_index: 1,
        },
        PatchError::OverlappingHunks {
            first_index: 0,
            second_index: 1,
        },
        PatchError::RevertConflict { hunk_index: 0 },
    ];
    for err in errors {
        assert!(!err.to_string().is_empty());
    }

    Ok(())
}
