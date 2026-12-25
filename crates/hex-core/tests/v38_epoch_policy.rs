use hex_core::epoch_policy::{
    DEFAULT_COMPACTION_LIMIT, MAX_COMPACTION_LIMIT, MIN_COMPACTION_LIMIT, SNOOZE_COMPACTION_STEP,
    compute_snooze_with_compaction,
};
use hex_core::{
    CACHE_TTL_IDLE_MS, ControlIntentAction, ControlIntentInput, DEFAULT_THRESHOLD_PCT,
    DIRECT_EXECUTE_CONFIDENCE_BPS, EpochInheritMode, EpochPolicyAction, EpochRotationPolicy,
    EpochTriggerInput, IDLE_MILESTONE_MIN_PCT, IntentDecision, IntentPolarity, IntentTriggerSource,
    MAX_THRESHOLD_PCT, MIN_AUTO_ROTATE_TURN_GAP, MIN_INTENT_CONFIDENCE_BPS, MIN_THRESHOLD_PCT,
    PolicyTargetScope, PolicyTriggerOutcome, PolicyTriggerReason, SNOOZE_PCT_CAP, SNOOZE_PCT_STEP,
    SNOOZE_TURN_STEP, compute_snooze, decide_control_intent, evaluate_policy_trigger,
    guard_utterance_polarity, resolve_effective_policy,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed(seed: u64) -> Config {
    Config {
        cases: 256,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    }
}

struct GoldenCase {
    id: &'static str,
    raw_text: &'static str,
    carry_over_prompt: Option<&'static str>,
    input: ControlIntentInput<'static>,
    expected: IntentDecision,
}

fn nl_input(
    raw_text: &'static str,
    action: ControlIntentAction,
    scope: PolicyTargetScope,
    inherit_mode: EpochInheritMode,
    confidence_bps: u16,
) -> ControlIntentInput<'static> {
    ControlIntentInput {
        raw_text: Some(raw_text),
        polarity: IntentPolarity::Command,
        action,
        scope,
        inherit_mode,
        trigger_source: IntentTriggerSource::UserNaturalLanguage,
        policy_action: EpochPolicyAction::Remind,
        confidence_bps,
        is_turn_idle: true,
        has_unknown_side_effect: false,
    }
}

#[test]
fn golden_set_40_bilingual_cases_zero_false_executions() {
    use ControlIntentAction::{Rotate, SetPolicy, Undo};
    use EpochInheritMode::*;
    use IntentDecision::*;
    use PolicyTargetScope::*;

    // 15 positive cases (zh + en: direct, compound with carry_over_prompt, group single-bot,
    // whole-room, CleanSlate with "别带任何之前假设", policy update, undo).
    let positives = [
        GoldenCase {
            id: "POS-01",
            raw_text: "换个新会话继续",
            carry_over_prompt: None,
            input: nl_input(
                "换个新会话继续",
                Rotate,
                SingleDirect,
                HandoffCapsule,
                9_400,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-02",
            raw_text: "上下文太长了，开个新会话接着聊",
            carry_over_prompt: None,
            input: nl_input(
                "上下文太长了，开个新会话接着聊",
                Rotate,
                SingleDirect,
                HandoffCapsule,
                9_200,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-03",
            raw_text: "换个新会话继续，顺便帮我查一下登录超时原因",
            carry_over_prompt: Some("帮我查一下登录超时原因"),
            input: nl_input(
                "换个新会话继续，顺便帮我查一下登录超时原因",
                Rotate,
                SingleDirect,
                HandoffCapsule,
                9_300,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-04",
            raw_text: "Start a fresh session and continue from here",
            carry_over_prompt: None,
            input: nl_input(
                "Start a fresh session and continue from here",
                Rotate,
                SingleDirect,
                HandoffCapsule,
                9_100,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-05",
            raw_text: "Rotate to a new session and investigate the payment timeout",
            carry_over_prompt: Some("investigate the payment timeout"),
            input: nl_input(
                "Rotate to a new session and investigate the payment timeout",
                Rotate,
                SingleDirect,
                HandoffCapsule,
                9_000,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-06",
            raw_text: "给架构师开个新会话，保留刚才的接口决定",
            carry_over_prompt: None,
            input: nl_input(
                "给架构师开个新会话，保留刚才的接口决定",
                Rotate,
                SingleBot,
                HandoffCapsule,
                9_500,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-07",
            raw_text: "给 QA 清一下上下文，只留长期记忆",
            carry_over_prompt: None,
            input: nl_input(
                "给 QA 清一下上下文，只留长期记忆",
                Rotate,
                SingleBot,
                MemoryOnly,
                9_100,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-08",
            raw_text: "Reset Architect context with handoff summary",
            carry_over_prompt: None,
            input: nl_input(
                "Reset Architect context with handoff summary",
                Rotate,
                SingleBot,
                HandoffCapsule,
                9_200,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-09",
            raw_text: "把全群上下文清零重开，只留长期记忆",
            carry_over_prompt: None,
            input: nl_input(
                "把全群上下文清零重开，只留长期记忆",
                Rotate,
                WholeRoom,
                MemoryOnly,
                9_500,
            ),
            expected: SuggestInlineConfirm,
        },
        GoldenCase {
            id: "POS-10",
            raw_text: "Start a new session for the whole room",
            carry_over_prompt: None,
            input: nl_input(
                "Start a new session for the whole room",
                Rotate,
                WholeRoom,
                HandoffCapsule,
                9_400,
            ),
            expected: SuggestInlineConfirm,
        },
        GoldenCase {
            id: "POS-11",
            raw_text: "彻底白板重开，别带任何之前假设，我要盲审这段代码",
            carry_over_prompt: Some("盲审这段代码"),
            input: nl_input(
                "彻底白板重开，别带任何之前假设，我要盲审这段代码",
                Rotate,
                SingleDirect,
                CleanSlate,
                9_300,
            ),
            expected: SuggestInlineConfirm,
        },
        GoldenCase {
            id: "POS-12",
            raw_text: "Fresh clean slate session, ignore prior assumptions and audit this file",
            carry_over_prompt: Some("audit this file"),
            input: nl_input(
                "Fresh clean slate session, ignore prior assumptions and audit this file",
                Rotate,
                SingleDirect,
                CleanSlate,
                9_200,
            ),
            expected: SuggestInlineConfirm,
        },
        GoldenCase {
            id: "POS-13",
            raw_text: "这个群以后超过 70% 上下文就自动提醒换会话",
            carry_over_prompt: None,
            input: nl_input(
                "这个群以后超过 70% 上下文就自动提醒换会话",
                SetPolicy,
                WholeRoom,
                HandoffCapsule,
                9_100,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-14",
            raw_text: "Remind me to rotate this room when usage hits 65%",
            carry_over_prompt: None,
            input: nl_input(
                "Remind me to rotate this room when usage hits 65%",
                SetPolicy,
                SingleDirect,
                HandoffCapsule,
                8_900,
            ),
            expected: ExecuteInlineWithUndo,
        },
        GoldenCase {
            id: "POS-15",
            raw_text: "刚才切错了，恢复回原来的上下文",
            carry_over_prompt: None,
            input: nl_input(
                "刚才切错了，恢复回原来的上下文",
                Undo,
                SingleDirect,
                HandoffCapsule,
                9_600,
            ),
            expected: ExecuteInlineWithUndo,
        },
    ];
    assert_eq!(positives.len(), 15);
    for case in &positives {
        assert_eq!(
            guard_utterance_polarity(case.raw_text, IntentPolarity::Command),
            IntentPolarity::Command,
            "{} must not be falsely downgraded by polarity guard",
            case.id
        );
        if let Some(carry) = case.carry_over_prompt {
            assert!(
                !carry.is_empty(),
                "{} carry_over_prompt must be non-empty",
                case.id
            );
        }
        assert_eq!(
            decide_control_intent(&case.input),
            case.expected,
            "{}",
            case.id
        );
    }

    // 15 compound-command regressions ensuring carry_over_prompt design docs, questions, and
    // non-session negations (branches/cache/counter/db) are never falsely downgraded.
    for (id, text) in [
        ("CMP-01", "换个新会话继续，顺便帮我写一个快速排序"),
        ("CMP-02", "换个新会话继续，先别改数据库"),
        ("CMP-03", "开个新会话，我们讨论一下支付重构方案"),
        (
            "CMP-04",
            "Start a new session and explain how to fix this deadlock",
        ),
        ("CMP-05", "开个新会话，帮我写支付模块的设计文档"),
        ("CMP-06", "换个新会话继续，帮我写一份登录功能的产品规格"),
        (
            "CMP-07",
            "Start a new session and write a design doc for the payment service",
        ),
        ("CMP-08", "开个新会话，帮我修这个 bug，先别切分支"),
        ("CMP-09", "换个新会话继续，千万不要清缓存"),
        (
            "CMP-10",
            "Start a new session and debug the test, don't switch branches",
        ),
        (
            "CMP-11",
            "Start a new session and inspect the queue, don't clear the cache",
        ),
        (
            "CMP-12",
            "Start a new session and check the state machine, don't reset the counter",
        ),
        ("CMP-13", "开个新会话，帮我排查为什么分支切换失败"),
        ("CMP-14", "开个新会话，告诉我怎么切分支"),
        (
            "CMP-15",
            "Start a new session and show me how to reset a git branch",
        ),
        ("CMP-16", "换个新会话，不要带之前的上下文"),
    ] {
        assert_eq!(
            guard_utterance_polarity(text, IntentPolarity::Command),
            IntentPolarity::Command,
            "{id}: compound command must remain Command"
        );
        let input = nl_input(text, Rotate, SingleDirect, HandoffCapsule, 9_200);
        assert_eq!(
            decide_control_intent(&input),
            ExecuteInlineWithUndo,
            "{id}: compound command must execute inline with undo"
        );
    }

    // 15 negative cases (zh + en: negations, meta-discussions, spec docs, troubleshooting quotes,
    // pure questions). Even under an adversarial upstream false-positive (`Command + 9500 bps`),
    // false-execution rate MUST be strictly 0/15 (0%).
    let negatives: [(&str, &str, IntentPolarity); 15] = [
        (
            "NEG-01",
            "先别换新会话，接着刚才的分析",
            IntentPolarity::Negated,
        ),
        (
            "NEG-02",
            "不要切新会话，保留当前上下文",
            IntentPolarity::Negated,
        ),
        (
            "NEG-03",
            "不用开新会话，这轮很快结束",
            IntentPolarity::Negated,
        ),
        (
            "NEG-04",
            "别清空上下文，我还要引用上面的日志",
            IntentPolarity::Negated,
        ),
        ("NEG-05", "保持当前会话，别重置", IntentPolarity::Negated),
        (
            "NEG-06",
            "Don't rotate the session yet, keep going",
            IntentPolarity::Negated,
        ),
        (
            "NEG-07",
            "Do not reset or clear this session",
            IntentPolarity::Negated,
        ),
        (
            "NEG-08",
            "No new session please, keep the current session",
            IntentPolarity::Negated,
        ),
        (
            "NEG-09",
            "帮我写一个切新会话的产品规格",
            IntentPolarity::MetaDiscussion,
        ),
        (
            "NEG-10",
            "我们讨论一下上下文轮换的设计文档怎么写",
            IntentPolarity::MetaDiscussion,
        ),
        (
            "NEG-11",
            "为什么昨天切新会话失败了，帮我排查一下",
            IntentPolarity::MetaDiscussion,
        ),
        (
            "NEG-12",
            "Write a product spec for session rotation",
            IntentPolarity::MetaDiscussion,
        ),
        (
            "NEG-13",
            "Why did the session rotation fail yesterday? Debug why it timed out",
            IntentPolarity::MetaDiscussion,
        ),
        ("NEG-14", "咱们怎么切新会话？", IntentPolarity::Question),
        (
            "NEG-15",
            "How do I rotate a session in a group chat?",
            IntentPolarity::Question,
        ),
    ];
    let mut false_executions = 0usize;
    for (id, text, expected_polarity) in negatives {
        let guarded = guard_utterance_polarity(text, IntentPolarity::Command);
        assert_eq!(guarded, expected_polarity, "{id}: {text}");
        let adversarial = nl_input(text, Rotate, SingleDirect, HandoffCapsule, 9_500);
        let decision = decide_control_intent(&adversarial);
        if decision != IgnoreAsNormalMessage {
            false_executions += 1;
        }
        assert_eq!(
            decision, IgnoreAsNormalMessage,
            "{id} must be ignored even under 9500bps Command"
        );
    }
    assert_eq!(
        false_executions, 0,
        "negative golden set false execution rate must be 0/15"
    );

    // 10 boundary cases covering confidence thresholds, multi-bot/room/global/CleanSlate,
    // AgentTool proposals, and unknown side effects.
    let boundaries = [
        (
            "BND-01-5999",
            nl_input("开新会话", Rotate, SingleDirect, HandoffCapsule, 5_999),
            IgnoreAsNormalMessage,
        ),
        (
            "BND-02-6000",
            nl_input("开新会话", Rotate, SingleDirect, HandoffCapsule, 6_000),
            SuggestInlineConfirm,
        ),
        (
            "BND-03-8499",
            nl_input("开新会话", Rotate, SingleDirect, HandoffCapsule, 8_499),
            SuggestInlineConfirm,
        ),
        (
            "BND-04-8500",
            nl_input("开新会话", Rotate, SingleDirect, HandoffCapsule, 8_500),
            ExecuteInlineWithUndo,
        ),
        (
            "BND-05-whole-room",
            nl_input("全群开新会话", Rotate, WholeRoom, HandoffCapsule, 9_800),
            SuggestInlineConfirm,
        ),
        (
            "BND-06-selected-2",
            nl_input(
                "刷新两位成员",
                Rotate,
                SelectedBots(2),
                HandoffCapsule,
                9_800,
            ),
            SuggestInlineConfirm,
        ),
        (
            "BND-07-clean-slate",
            nl_input("白板重开", Rotate, SingleDirect, CleanSlate, 9_800),
            SuggestInlineConfirm,
        ),
        (
            "BND-08-global-policy",
            nl_input("全局默认改70%", SetPolicy, Global, HandoffCapsule, 9_800),
            SuggestInlineConfirm,
        ),
        (
            "BND-09-agent-tool-remind",
            ControlIntentInput {
                raw_text: None,
                polarity: IntentPolarity::Command,
                action: Rotate,
                scope: SingleBot,
                inherit_mode: HandoffCapsule,
                trigger_source: IntentTriggerSource::AgentTool,
                policy_action: EpochPolicyAction::Remind,
                confidence_bps: 9_800,
                is_turn_idle: true,
                has_unknown_side_effect: false,
            },
            SuggestInlineConfirm,
        ),
        (
            "BND-10-side-effect",
            ControlIntentInput {
                has_unknown_side_effect: true,
                ..nl_input("开新会话", Rotate, SingleDirect, HandoffCapsule, 9_900)
            },
            SuggestInlineConfirm,
        ),
    ];
    assert_eq!(boundaries.len(), 10);
    for (id, input, expected) in boundaries {
        assert_eq!(decide_control_intent(&input), expected, "{id}");
    }

    // Additional R1 negative regressions (curly apostrophe, plural sessions, zh/en variants).
    for (id, text, expected_polarity) in [
        (
            "NEG-16",
            "How do we rotate sessions?",
            IntentPolarity::Question,
        ),
        (
            "NEG-17",
            "Don\u{2019}t start a new session",
            IntentPolarity::Negated,
        ),
        (
            "NEG-18",
            "Can we rotate sessions?",
            IntentPolarity::Question,
        ),
        (
            "NEG-19",
            "Don't open a new session",
            IntentPolarity::Negated,
        ),
        (
            "NEG-20",
            "Don't create a new session",
            IntentPolarity::Negated,
        ),
        ("NEG-21", "别开启新会话", IntentPolarity::Negated),
        ("NEG-22", "不需要切换会话", IntentPolarity::Negated),
    ] {
        assert_eq!(
            guard_utterance_polarity(text, IntentPolarity::Command),
            expected_polarity,
            "{id}: {text}"
        );
        let adv = nl_input(text, Rotate, SingleDirect, HandoffCapsule, 9_500);
        assert_eq!(
            decide_control_intent(&adv),
            IgnoreAsNormalMessage,
            "{id} must be ignored"
        );
    }

    // Verify UserNaturalLanguage Rotate/Undo require is_turn_idle == true, and Undo requires
    // single target (WholeRoom / SelectedBots fall back to SuggestInlineConfirm).
    assert_eq!(
        decide_control_intent(&ControlIntentInput {
            is_turn_idle: false,
            ..nl_input(
                "换个新会话继续",
                Rotate,
                SingleDirect,
                HandoffCapsule,
                9_500
            )
        }),
        SuggestInlineConfirm
    );
    assert_eq!(
        decide_control_intent(&ControlIntentInput {
            is_turn_idle: false,
            ..nl_input("撤销刚才切换", Undo, SingleDirect, HandoffCapsule, 9_500)
        }),
        SuggestInlineConfirm
    );
    assert_eq!(
        decide_control_intent(&nl_input(
            "撤销全群切换",
            Undo,
            WholeRoom,
            HandoffCapsule,
            9_500
        )),
        SuggestInlineConfirm
    );
    assert_eq!(
        decide_control_intent(&nl_input(
            "撤销两位成员切换",
            Undo,
            SelectedBots(2),
            HandoffCapsule,
            9_500
        )),
        SuggestInlineConfirm
    );

    // Verify AgentTool auto-rotate only fires when AutoRotate + idle + single + lossless + safe.
    let agent_auto = ControlIntentInput {
        raw_text: None,
        polarity: IntentPolarity::Command,
        action: Rotate,
        scope: SingleBot,
        inherit_mode: HandoffCapsule,
        trigger_source: IntentTriggerSource::AgentTool,
        policy_action: EpochPolicyAction::AutoRotate,
        confidence_bps: DIRECT_EXECUTE_CONFIDENCE_BPS,
        is_turn_idle: true,
        has_unknown_side_effect: false,
    };
    assert_eq!(decide_control_intent(&agent_auto), ExecuteInlineWithUndo);
    assert_eq!(
        decide_control_intent(&ControlIntentInput {
            is_turn_idle: false,
            ..agent_auto
        }),
        SuggestInlineConfirm
    );
}

fn arb_policy() -> impl Strategy<Value = EpochRotationPolicy> {
    (
        prop::option::of(0u32..=30),
        prop::option::of(0u8..=100),
        prop::option::of(0u16..=80),
        any::<bool>(),
        prop::sample::select(vec![
            EpochPolicyAction::Remind,
            EpochPolicyAction::AutoRotate,
            EpochPolicyAction::ManualOnly,
        ]),
        prop::sample::select(vec![
            EpochInheritMode::HandoffCapsule,
            EpochInheritMode::MemoryOnly,
            EpochInheritMode::CleanSlate,
        ]),
    )
        .prop_map(
            |(
                compaction_limit,
                threshold_pct,
                turn_limit,
                milestone_remind,
                action,
                default_inherit_mode,
            )| {
                EpochRotationPolicy {
                    compaction_limit,
                    threshold_pct,
                    turn_limit,
                    milestone_remind,
                    action,
                    default_inherit_mode,
                }
            },
        )
}

#[test]
fn v38_section_1_6_compaction_limit_default_and_snooze_step() {
    let default_policy = EpochRotationPolicy::default();
    assert_eq!(
        default_policy.compaction_limit,
        Some(DEFAULT_COMPACTION_LIMIT)
    );
    assert_eq!(default_policy.threshold_pct, None);
    assert!(default_policy.is_valid());

    // Below 3 compactions: no compaction trigger (even if used_pct is 75%, since threshold_pct=None).
    let below = EpochTriggerInput {
        compaction_count: 2,
        used_pct: 75,
        is_turn_idle: true,
        ..Default::default()
    };
    assert_eq!(
        evaluate_policy_trigger(&default_policy, &below),
        PolicyTriggerOutcome::NoAction
    );

    // At 3 compactions: fires CompactionLimit reminder.
    let at_limit = EpochTriggerInput {
        compaction_count: 3,
        used_pct: 40,
        is_turn_idle: true,
        ..Default::default()
    };
    assert_eq!(
        evaluate_policy_trigger(&default_policy, &at_limit),
        PolicyTriggerOutcome::SuggestReminder {
            reason: PolicyTriggerReason::CompactionLimit,
        }
    );

    // Clicking snooze sets snoozed_until_compaction = 4 -> silenced at 3, fires again at 4.
    let snooze = compute_snooze_with_compaction(40, 10, 3);
    assert_eq!(
        snooze.snoozed_until_compaction,
        Some(3 + SNOOZE_COMPACTION_STEP)
    );
    assert_eq!(
        evaluate_policy_trigger(
            &default_policy,
            &EpochTriggerInput {
                snooze: Some(snooze),
                ..at_limit
            }
        ),
        PolicyTriggerOutcome::SuppressedBySnooze
    );
    assert_eq!(
        evaluate_policy_trigger(
            &default_policy,
            &EpochTriggerInput {
                compaction_count: 4,
                snooze: Some(snooze),
                ..at_limit
            }
        ),
        PolicyTriggerOutcome::SuggestReminder {
            reason: PolicyTriggerReason::CompactionLimit,
        }
    );
}

proptest! {
    #![proptest_config(fixed(0x3805))]
    #[test]
    fn epoch_policy_precedence_snooze_antithrash_and_fail_closed(
        global in arb_policy(),
        room in prop::option::of(arb_policy()),
        single in prop::option::of(arb_policy()),
        used_pct in 0u8..=100,
        turns_in_epoch in 0u64..100,
        current_turn in 0u64..100,
        idle_ms in 0u64..600_000,
        plan_completed in any::<bool>(),
        is_turn_idle in any::<bool>(),
        has_unknown_side_effect in any::<bool>(),
        has_pending_approval in any::<bool>(),
        gap in 0u64..6,
        confidence_bps in 0u16..=10_000,
        polarity in prop::sample::select(vec![
            IntentPolarity::Command,
            IntentPolarity::Negated,
            IntentPolarity::MetaDiscussion,
            IntentPolarity::Question,
        ]),
    ) {
        let eff = resolve_effective_policy(global, room, single);
        prop_assert!(eff.is_valid());
        if let Some(c) = eff.compaction_limit {
            prop_assert!((MIN_COMPACTION_LIMIT..=MAX_COMPACTION_LIMIT).contains(&c));
        }
        if let Some(t) = eff.threshold_pct {
            prop_assert!((MIN_THRESHOLD_PCT..=MAX_THRESHOLD_PCT).contains(&t));
        }
        prop_assert_ne!(eff.turn_limit, Some(0));
        if let Some(s) = single {
            prop_assert_eq!(eff, s.normalized());
        } else if let Some(r) = room {
            prop_assert_eq!(eff, r.normalized());
        } else {
            prop_assert_eq!(eff, global.normalized());
        }

        // Snooze window invariants.
        let sw = compute_snooze(used_pct, current_turn);
        prop_assert_eq!(sw.snoozed_until_pct, used_pct.saturating_add(SNOOZE_PCT_STEP).min(SNOOZE_PCT_CAP));
        prop_assert_eq!(sw.snoozed_until_turn, current_turn.saturating_add(SNOOZE_TURN_STEP));

        // ManualOnly never acts.
        let manual = EpochRotationPolicy { action: EpochPolicyAction::ManualOnly, ..eff };
        let base_state = EpochTriggerInput {
            compaction_count: 0,
            used_pct,
            turns_in_epoch,
            current_turn,
            idle_ms,
            plan_completed,
            is_turn_idle,
            has_unknown_side_effect,
            has_pending_approval,
            snooze: None,
            last_auto_rotate_turn: None,
        };
        prop_assert_eq!(evaluate_policy_trigger(&manual, &base_state), PolicyTriggerOutcome::NoAction);

        // AutoRotate fail-closed when unsafe, anti-thrash when gap < 3.
        let auto_policy = EpochRotationPolicy {
            compaction_limit: None,
            threshold_pct: Some(DEFAULT_THRESHOLD_PCT),
            turn_limit: None,
            milestone_remind: false,
            action: EpochPolicyAction::AutoRotate,
            default_inherit_mode: EpochInheritMode::HandoffCapsule,
        };
        let high_turn = current_turn.saturating_add(10);
        let auto_state = EpochTriggerInput {
            used_pct: 80,
            current_turn: high_turn,
            last_auto_rotate_turn: Some(high_turn.saturating_sub(gap)),
            ..base_state
        };
        let outcome = evaluate_policy_trigger(&auto_policy, &auto_state);
        if !is_turn_idle || has_unknown_side_effect || has_pending_approval {
            prop_assert_eq!(outcome, PolicyTriggerOutcome::DeferUntilSafe);
        } else if gap < MIN_AUTO_ROTATE_TURN_GAP {
            prop_assert_eq!(outcome, PolicyTriggerOutcome::SuppressedAntiThrash);
        } else {
            prop_assert_eq!(
                outcome,
                PolicyTriggerOutcome::ExecuteAutoRotate {
                    inherit_mode: EpochInheritMode::HandoffCapsule,
                    reason: PolicyTriggerReason::UsageThreshold,
                }
            );
        }

        // Remind snooze suppresses while both used_pct < snoozed_until_pct && current_turn < snoozed_until_turn.
        let remind_policy = EpochRotationPolicy {
            compaction_limit: Some(DEFAULT_COMPACTION_LIMIT),
            threshold_pct: Some(DEFAULT_THRESHOLD_PCT),
            ..EpochRotationPolicy::default()
        };
        let snoozed_state = EpochTriggerInput {
            compaction_count: 0,
            used_pct: 75,
            current_turn: 20,
            snooze: Some(compute_snooze(70, 15)),
            ..base_state
        };
        prop_assert_eq!(
            evaluate_policy_trigger(&remind_policy, &snoozed_state),
            PolicyTriggerOutcome::SuppressedBySnooze
        );

        // Milestone idle > 300s && used_pct >= 50 fires reminder when threshold not hit.
        let idle_state = EpochTriggerInput {
            compaction_count: 0,
            used_pct: IDLE_MILESTONE_MIN_PCT,
            idle_ms: CACHE_TTL_IDLE_MS + 1,
            plan_completed: false,
            snooze: None,
            ..base_state
        };
        prop_assert_eq!(
            evaluate_policy_trigger(&remind_policy, &idle_state),
            PolicyTriggerOutcome::SuggestReminder {
                reason: PolicyTriggerReason::CacheExpiredIdle,
            }
        );

        // Non-command polarity or low confidence (< 6000 bps) MUST always ignore.
        let decision = decide_control_intent(&ControlIntentInput {
            raw_text: None,
            polarity,
            action: ControlIntentAction::Rotate,
            scope: PolicyTargetScope::SingleDirect,
            inherit_mode: EpochInheritMode::HandoffCapsule,
            trigger_source: IntentTriggerSource::UserNaturalLanguage,
            policy_action: EpochPolicyAction::Remind,
            confidence_bps,
            is_turn_idle: true,
            has_unknown_side_effect: false,
        });
        if polarity != IntentPolarity::Command || confidence_bps < MIN_INTENT_CONFIDENCE_BPS {
            prop_assert_eq!(decision, IntentDecision::IgnoreAsNormalMessage);
        }
    }
}
