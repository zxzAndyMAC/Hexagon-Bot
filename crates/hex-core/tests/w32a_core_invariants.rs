//! W32A-CORE unit, boundary, and property-based invariant tests for `crates/hex-core`:
//! - D35-4: `ReplyTarget` (`Smart | All | SingleBot`), `Group::validate_ai_route_decision`,
//!   anti-smuggling `handoff_order`, stale `MemberVersion` fail-closed, and deterministic fallback.
//! - D35-5: `SessionPermissionMode` <-> `AutonomyLevel` bijection, exhaustive 4x5
//!   `(SessionPermissionMode x ToolRiskClass)` matrix, Push/Setup hook override, and monotonic
//!   narrowing across arbitrary delegation chains.
//! - D32: 5-segment `ContextSegments` + `McpTokenBudgetReport` integration, `AutoCompactThresholdPct`
//!   boundaries (`50..=90`), real `ModelDescriptor` window resolution (never inventing `128_000`),
//!   and overflow-safe `u128` threshold/reclaim properties.
//! - D41-P0: `SpendPolicy` daily/monthly bands and `u64::MAX` overflow fail-closed, `ToolStepGuard`
//!   32-step ceiling, `GroupLoopGuard` self-trigger/hop/ping-pong detector, and atomic
//!   `ExecutionCircuitBreaker` facade.

use std::collections::{BTreeMap, BTreeSet};

use hex_core::{
    AiRouteDecisionInput, AiRouteValidationError, AutoCompactThresholdPct, AutonomyLevel, BotId,
    CachedMcpToolSchema, CapabilityOverride, CapabilityProvenance, CapabilityProvenanceSource,
    CapabilityResolver, CapabilityTarget, CircuitBreakerVerdict, CircuitHaltReason,
    CircuitWarnReason, CompactionStatus, ContextBudgetCalculator, ContextBudgetError,
    ContextSegments, DEFAULT_AUTO_COMPACT_THRESHOLD_PCT, DEFAULT_MAX_BOT_HOPS,
    DEFAULT_MAX_GROUP_HOPS, DEFAULT_MAX_PING_PONG_CYCLES, DeterministicIdGen, EffortCapability,
    ExecutionCircuitBreaker, GlobalCapabilityEntry, Group, GroupId, GroupLoopGuard, GroupPolicy,
    LoopBreakReason, LoopGuardDecision, MAX_AUTO_COMPACT_THRESHOLD_PCT, MICRO_USD_PER_USD,
    MIN_AUTO_COMPACT_THRESHOLD_PCT, MemberVersion, ModelDescriptor, ReplyRouteDecision,
    ReplyRouteSource, ReplyTarget, ReplyUnroutedReason, Revision, RoutingMode,
    SessionPermissionMode, SessionPermissionPolicy, SpendGuardDecision, SpendGuardError,
    SpendGuardScope, SpendLedgerSnapshot, SpendLimitBand, SpendPolicy, TimestampMs,
    ToolPermissionVerdict, ToolRiskClass, ToolStepDecision, ToolStepGuard, UserWave,
    estimate_mcp_token_budget, resolve_model_context_window, validate_ai_route_decision,
};
use hex_core::spend_guard::SpendLimitScope;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed_config(offset: u64) -> Config {
    let seed = 320_000u64.wrapping_add(offset);
    Config {
        cases: 128,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    }
}

fn make_bots(seed: u64, count: usize) -> (DeterministicIdGen, Vec<BotId>) {
    let mut id_gen = DeterministicIdGen::new(1_740_000_000_000, seed);
    let mut bots = Vec::with_capacity(count);
    for _ in 0..count {
        bots.push(BotId::generate(&mut id_gen));
    }
    (id_gen, bots)
}

fn sample_model_descriptor(context_window: Option<u64>) -> ModelDescriptor {
    ModelDescriptor {
        model_id: "claude-sonnet-4-5".to_owned(),
        context_window,
        max_output_tokens: Some(8_192),
        supports_tools: Some(true),
        supports_vision: Some(true),
        effort: EffortCapability::Unknown,
        provenance: CapabilityProvenance {
            source: CapabilityProvenanceSource::ProviderCatalog,
            observed_at: TimestampMs::new(1_740_000_000_000),
            capability_rev: Revision::initial(),
        },
        capability_rev: Revision::initial(),
    }
}

// ============================================================================
// Module 1: D35-4 Group Routing & AI Route Validator
// ============================================================================

#[test]
fn d35_4_reply_target_all_dispatches_all_five_active_members_without_truncation() {
    let (mut id_gen, bots) = make_bots(1, 5);
    let group = Group::new(
        GroupId::generate(&mut id_gen),
        "Five-Bot Squad",
        bots.clone(),
        GroupPolicy::default(),
    );
    let wave = UserWave::start(&group, &mut id_gen);

    let decision = wave.route_with_reply_target(&group, ReplyTarget::All, &[], None, 2);
    assert_eq!(
        decision,
        ReplyRouteDecision::Dispatch {
            recipients: bots,
            member_version: group.member_version,
            source: ReplyRouteSource::BroadcastAll,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: None,
        }
    );
}

#[test]
fn d35_4_reply_target_single_bot_is_fail_closed_for_departed_or_non_member()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut id_gen, bots) = make_bots(2, 3);
    let outsider = BotId::generate(&mut id_gen);
    let mut group = Group::new(
        GroupId::generate(&mut id_gen),
        "Core Squad",
        bots.clone(),
        GroupPolicy::default(),
    );
    let wave = UserWave::start(&group, &mut id_gen);

    // Active member succeeds.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::SingleBot(bots[1]), &[], None, 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[1]],
            member_version: group.member_version,
            source: ReplyRouteSource::SingleTarget,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: None,
        }
    );

    // Non-member fails closed (never falls back to primary).
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::SingleBot(outsider), &[], None, 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::TargetBotNotMember(outsider))
    );

    // Departed member fails closed after membership bump.
    let _new_ver = group.remove_member(bots[1])?;
    let wave_after = UserWave::start(&group, &mut id_gen);
    assert_eq!(
        wave_after.route_with_reply_target(&group, ReplyTarget::SingleBot(bots[1]), &[], None, 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::TargetBotNotMember(bots[1]))
    );
    Ok(())
}

#[test]
fn d35_4_ai_validator_enforces_version_whitelist_dedupe_truncation_and_handoff_subset()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut id_gen, bots) = make_bots(3, 4);
    let ghost_a = BotId::generate(&mut id_gen);
    let ghost_b = BotId::generate(&mut id_gen);
    let group = Group::new(
        GroupId::generate(&mut id_gen),
        "Design Review",
        bots.clone(),
        GroupPolicy::default(),
    );

    // Stale MemberVersion rejected fail-closed.
    let stale_version = group
        .member_version
        .next()
        .ok_or("member version overflow")?;
    let stale_input = AiRouteDecisionInput {
        member_version: stale_version,
        selected_bot_ids: vec![bots[0]],
        rationale: "stale".to_owned(),
        handoff_order: vec![bots[0]],
    };
    assert_eq!(
        validate_ai_route_decision(&group, &stale_input, 2),
        Err(AiRouteValidationError::MemberVersionMismatch {
            expected: group.member_version,
            claimed: stale_version,
        })
    );

    // Zero cap rejected fail-closed.
    let valid_ver_input = AiRouteDecisionInput {
        member_version: group.member_version,
        selected_bot_ids: vec![bots[0]],
        rationale: "ok".to_owned(),
        handoff_order: vec![],
    };
    assert_eq!(
        group.validate_ai_route_decision(&valid_ver_input, 0),
        Err(AiRouteValidationError::ZeroMaxActiveBots)
    );

    // Only unknown bots -> NoValidCandidates.
    let unknown_only = AiRouteDecisionInput {
        member_version: group.member_version,
        selected_bot_ids: vec![ghost_a, ghost_b],
        rationale: "hallucinated".to_owned(),
        handoff_order: vec![ghost_a],
    };
    assert_eq!(
        group.validate_ai_route_decision(&unknown_only, 2),
        Err(AiRouteValidationError::NoValidCandidates)
    );

    // Mixed duplicates, unknowns, over-cap truncation, and handoff_order anti-smuggling:
    // bots[2] is an active member dropped by truncation to 2, bots[3] was unselected,
    // ghost_b is not even a member — NONE of them may be smuggled via handoff_order!
    let messy = AiRouteDecisionInput {
        member_version: group.member_version,
        selected_bot_ids: vec![ghost_a, bots[1], bots[1], bots[0], bots[2], ghost_a],
        rationale: "  Rust + Security pair  ".to_owned(),
        handoff_order: vec![bots[3], ghost_b, bots[0], bots[2], bots[1], bots[0]],
    };
    let validated = group.validate_ai_route_decision(&messy, 2)?;
    assert_eq!(validated.member_version(), group.member_version);
    assert_eq!(validated.selected_bot_ids(), &[bots[1], bots[0]]);
    assert_eq!(validated.rationale(), "Rust + Security pair");
    assert_eq!(validated.handoff_order(), &[bots[0], bots[1]]);
    assert_eq!(validated.truncated_count(), 1);
    assert_eq!(validated.rejected_unknown_ids(), &[ghost_a, ghost_b]);
    Ok(())
}

#[test]
fn d35_4_smart_routing_priority_and_deterministic_fallback() -> Result<(), Box<dyn std::error::Error>>
{
    let (mut id_gen, bots) = make_bots(4, 3);
    let ghost = BotId::generate(&mut id_gen);
    let mut group = Group::new(
        GroupId::generate(&mut id_gen),
        "Smart Squad",
        bots.clone(),
        GroupPolicy {
            routing_mode: RoutingMode::LeadBot(bots[2]),
            max_bot_hops: 3,
        },
    );
    let wave = UserWave::start(&group, &mut id_gen);

    let ai_good = AiRouteDecisionInput {
        member_version: group.member_version,
        selected_bot_ids: vec![bots[1], bots[0]],
        rationale: "  best match  ".to_owned(),
        handoff_order: vec![bots[0], bots[1]],
    };

    // 1. Explicit active @mentions beat AI suggestion.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::Smart, &[bots[0], ghost], Some(&ai_good), 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[0]],
            member_version: group.member_version,
            source: ReplyRouteSource::ExplicitMention,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: None,
        }
    );

    // 2. All-unknown explicit mentions fail closed (P06).
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::Smart, &[ghost], Some(&ai_good), 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::MentionedBotsNotMembers)
    );

    // 3. Valid AI decision dispatches selected bots preserving rationale and handoff_order.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::Smart, &[], Some(&ai_good), 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[1], bots[0]],
            member_version: group.member_version,
            source: ReplyRouteSource::AiSmartRoute,
            rationale: Some("best match".to_owned()),
            handoff_order: vec![bots[0], bots[1]],
            ai_fallback_reason: None,
        }
    );

    // 4. Absent AI -> graceful deterministic fallback to active LeadBot.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::Smart, &[], None, 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[2]],
            member_version: group.member_version,
            source: ReplyRouteSource::DeterministicFallback,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: None,
        }
    );

    // 5. Departed LeadBot: fallback (stale/absent AI) fails closed with LeadBotNotMember,
    // whereas a valid current-member_version AI decision selecting an active member still dispatches.
    let _ = group.remove_member(bots[2])?;
    let wave_v2 = UserWave::start(&group, &mut id_gen);
    assert_eq!(
        wave_v2.route_with_reply_target(&group, ReplyTarget::Smart, &[], Some(&ai_good), 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::LeadBotNotMember)
    );
    assert_eq!(
        wave_v2.route_with_reply_target(&group, ReplyTarget::Smart, &[], None, 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::LeadBotNotMember)
    );
    let ai_v2_active = AiRouteDecisionInput {
        member_version: group.member_version,
        selected_bot_ids: vec![bots[1]],
        rationale: "active specialist after lead departure".to_owned(),
        handoff_order: vec![bots[1]],
    };
    assert_eq!(
        wave_v2.route_with_reply_target(&group, ReplyTarget::Smart, &[], Some(&ai_v2_active), 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[1]],
            member_version: group.member_version,
            source: ReplyRouteSource::AiSmartRoute,
            rationale: Some("active specialist after lead departure".to_owned()),
            handoff_order: vec![bots[1]],
            ai_fallback_reason: None,
        }
    );

    // 6. SmartRoute with stale AI gracefully falls back to primary active member (never dropped!).
    let mut smart_group = Group::new(
        GroupId::generate(&mut id_gen),
        "SmartRoute Squad",
        bots.clone(),
        GroupPolicy::default(),
    );
    let stale_ai = AiRouteDecisionInput {
        member_version: smart_group.member_version,
        selected_bot_ids: vec![bots[1]],
        rationale: "stale".to_owned(),
        handoff_order: vec![bots[1]],
    };
    let _ = smart_group.remove_member(bots[2])?;
    let smart_wave = UserWave::start(&smart_group, &mut id_gen);
    assert_eq!(
        smart_wave.route_with_reply_target(&smart_group, ReplyTarget::Smart, &[], Some(&stale_ai), 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[0]],
            member_version: smart_group.member_version,
            source: ReplyRouteSource::DeterministicFallback,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: Some(AiRouteValidationError::MemberVersionMismatch {
                expected: smart_group.member_version,
                claimed: stale_ai.member_version,
            }),
        }
    );
    Ok(())
}

#[test]
fn d35_4_mention_only_enforced_under_smart_while_all_and_single_bot_override() {
    let (mut id_gen, bots) = make_bots(44, 3);
    let outsider = BotId::generate(&mut id_gen);
    let group = Group::new(
        GroupId::generate(&mut id_gen),
        "MentionOnly Squad",
        bots.clone(),
        GroupPolicy {
            routing_mode: RoutingMode::MentionOnly,
            max_bot_hops: 3,
        },
    );
    let wave = UserWave::start(&group, &mut id_gen);
    let valid_ai = AiRouteDecisionInput {
        member_version: group.member_version,
        selected_bot_ids: vec![bots[0], bots[1]],
        rationale: "AI suggests two bots".to_owned(),
        handoff_order: vec![bots[0], bots[1]],
    };

    // MentionOnly + ReplyTarget::Smart + empty mentions => Unrouted(NoMention) BOTH with & without AI.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::Smart, &[], Some(&valid_ai), 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::NoMention)
    );
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::Smart, &[], None, 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::NoMention)
    );

    // Explicit @mention under MentionOnly + Smart still dispatches.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::Smart, &[bots[1]], None, 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[1]],
            member_version: group.member_version,
            source: ReplyRouteSource::ExplicitMention,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: None,
        }
    );

    // Explicit user overrides: ReplyTarget::All and ReplyTarget::SingleBot(active_id) override MentionOnly.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::All, &[], None, 2),
        ReplyRouteDecision::Dispatch {
            recipients: bots.clone(),
            member_version: group.member_version,
            source: ReplyRouteSource::BroadcastAll,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: None,
        }
    );
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::SingleBot(bots[2]), &[], None, 2),
        ReplyRouteDecision::Dispatch {
            recipients: vec![bots[2]],
            member_version: group.member_version,
            source: ReplyRouteSource::SingleTarget,
            rationale: None,
            handoff_order: Vec::new(),
            ai_fallback_reason: None,
        }
    );
    // SingleBot(outsider) still fails closed.
    assert_eq!(
        wave.route_with_reply_target(&group, ReplyTarget::SingleBot(outsider), &[], None, 2),
        ReplyRouteDecision::Unrouted(ReplyUnroutedReason::TargetBotNotMember(outsider))
    );
}

proptest! {
    #![proptest_config(fixed_config(1))]

    #[test]
    fn prop_d35_4_validated_ai_route_never_smuggles_or_exceeds_cap(
        member_indices in prop::collection::vec(0usize..8, 1..=6),
        selected_indices in prop::collection::vec(0usize..12, 0..=10),
        handoff_indices in prop::collection::vec(0usize..12, 0..=10),
        max_active_bots in 0usize..=6,
        stale_offset in 0u64..=1,
    ) {
        let (mut id_gen, pool) = make_bots(101, 12);
        let initial_members: Vec<BotId> = member_indices.iter().map(|&i| pool[i]).collect();
        let group = Group::new(
            GroupId::generate(&mut id_gen),
            "Prop Squad",
            initial_members,
            GroupPolicy::default(),
        );
        let claimed_version = MemberVersion::new(group.member_version.get() + stale_offset);
        let input = AiRouteDecisionInput {
            member_version: claimed_version,
            selected_bot_ids: selected_indices.iter().map(|&i| pool[i]).collect(),
            rationale: "  auto  ".to_owned(),
            handoff_order: handoff_indices.iter().map(|&i| pool[i]).collect(),
        };

        match group.validate_ai_route_decision(&input, max_active_bots) {
            Ok(valid) => {
                prop_assert_eq!(stale_offset, 0);
                prop_assert!(max_active_bots >= 1);
                prop_assert!(!valid.selected_bot_ids().is_empty());
                prop_assert!(valid.selected_bot_ids().len() <= max_active_bots);

                let selected_set: BTreeSet<BotId> = valid.selected_bot_ids().iter().copied().collect();
                prop_assert_eq!(selected_set.len(), valid.selected_bot_ids().len());
                for &bot in valid.selected_bot_ids() {
                    prop_assert!(group.is_member(bot));
                }

                let handoff_set: BTreeSet<BotId> = valid.handoff_order().iter().copied().collect();
                prop_assert_eq!(handoff_set.len(), valid.handoff_order().len());
                for &bot in valid.handoff_order() {
                    prop_assert!(selected_set.contains(&bot));
                }
                for &rejected in valid.rejected_unknown_ids() {
                    prop_assert!(!group.is_member(rejected));
                }
            }
            Err(AiRouteValidationError::MemberVersionMismatch { .. }) => {
                prop_assert_ne!(stale_offset, 0);
            }
            Err(AiRouteValidationError::ZeroMaxActiveBots) => {
                prop_assert_eq!(stale_offset, 0);
                prop_assert_eq!(max_active_bots, 0);
            }
            Err(AiRouteValidationError::NoValidCandidates) => {
                prop_assert_eq!(stale_offset, 0);
                prop_assert!(max_active_bots >= 1);
                prop_assert!(input.selected_bot_ids.iter().all(|&b| !group.is_member(b)));
            }
        }
    }
}

// ============================================================================
// Module 2: D35-5 Four-Tier Permission Strategy Matrix & Monotonic Narrowing
// ============================================================================

#[test]
fn d35_5_bijection_and_complete_4x5_permission_matrix_plus_hook_override() {
    assert_eq!(
        SessionPermissionMode::default(),
        SessionPermissionMode::ControlledApproval
    );

    let pairs = [
        (SessionPermissionMode::ReadOnlyPlan, AutonomyLevel::L0),
        (SessionPermissionMode::ControlledApproval, AutonomyLevel::L1),
        (SessionPermissionMode::WorkspaceAuto, AutonomyLevel::L2),
        (SessionPermissionMode::FullAutonomy, AutonomyLevel::L3),
    ];
    for (mode, level) in pairs {
        assert_eq!(mode.to_autonomy_level(), level);
        assert_eq!(SessionPermissionMode::from_autonomy_level(level), mode);
        assert_eq!(AutonomyLevel::from(mode), level);
        assert_eq!(SessionPermissionMode::from(level), mode);
    }

    let expected_matrix: [(SessionPermissionMode, ToolRiskClass, ToolPermissionVerdict); 20] = [
        // ReadOnlyPlan (L0)
        (SessionPermissionMode::ReadOnlyPlan, ToolRiskClass::ReadOnlyProbe, ToolPermissionVerdict::AutoAllow),
        (SessionPermissionMode::ReadOnlyPlan, ToolRiskClass::WorkspaceWrite, ToolPermissionVerdict::DenyReadOnlyPlan),
        (SessionPermissionMode::ReadOnlyPlan, ToolRiskClass::CommandExec, ToolPermissionVerdict::DenyReadOnlyPlan),
        (SessionPermissionMode::ReadOnlyPlan, ToolRiskClass::ExternalSideEffect, ToolPermissionVerdict::DenyReadOnlyPlan),
        (SessionPermissionMode::ReadOnlyPlan, ToolRiskClass::DestructiveMutation, ToolPermissionVerdict::DenyReadOnlyPlan),
        // ControlledApproval (L1)
        (SessionPermissionMode::ControlledApproval, ToolRiskClass::ReadOnlyProbe, ToolPermissionVerdict::AutoAllow),
        (SessionPermissionMode::ControlledApproval, ToolRiskClass::WorkspaceWrite, ToolPermissionVerdict::RequireScopedApproval),
        (SessionPermissionMode::ControlledApproval, ToolRiskClass::CommandExec, ToolPermissionVerdict::RequireScopedApproval),
        (SessionPermissionMode::ControlledApproval, ToolRiskClass::ExternalSideEffect, ToolPermissionVerdict::RequireHumanApproval),
        (SessionPermissionMode::ControlledApproval, ToolRiskClass::DestructiveMutation, ToolPermissionVerdict::RequireHumanApproval),
        // WorkspaceAuto (L2)
        (SessionPermissionMode::WorkspaceAuto, ToolRiskClass::ReadOnlyProbe, ToolPermissionVerdict::AutoAllow),
        (SessionPermissionMode::WorkspaceAuto, ToolRiskClass::WorkspaceWrite, ToolPermissionVerdict::AutoAllow),
        (SessionPermissionMode::WorkspaceAuto, ToolRiskClass::CommandExec, ToolPermissionVerdict::RequireScopedApproval),
        (SessionPermissionMode::WorkspaceAuto, ToolRiskClass::ExternalSideEffect, ToolPermissionVerdict::RequireScopedApproval),
        (SessionPermissionMode::WorkspaceAuto, ToolRiskClass::DestructiveMutation, ToolPermissionVerdict::RequireHumanApproval),
        // FullAutonomy (L3)
        (SessionPermissionMode::FullAutonomy, ToolRiskClass::ReadOnlyProbe, ToolPermissionVerdict::AutoAllow),
        (SessionPermissionMode::FullAutonomy, ToolRiskClass::WorkspaceWrite, ToolPermissionVerdict::AutoAllow),
        (SessionPermissionMode::FullAutonomy, ToolRiskClass::CommandExec, ToolPermissionVerdict::AutoAllow),
        (SessionPermissionMode::FullAutonomy, ToolRiskClass::ExternalSideEffect, ToolPermissionVerdict::RequireScopedApproval),
        (SessionPermissionMode::FullAutonomy, ToolRiskClass::DestructiveMutation, ToolPermissionVerdict::RequireHumanApproval),
    ];

    let unrestricted_policy = SessionPermissionPolicy::new(AutonomyLevel::L3, None);
    for (mode, risk, expected) in expected_matrix {
        assert_eq!(mode.evaluate_tool_risk(risk, false), expected);
        assert_eq!(unrestricted_policy.evaluate(mode, risk, false), expected);

        // Push/Setup hook ALWAYS requires human approval, even under FullAutonomy!
        assert_eq!(
            mode.evaluate_tool_risk(risk, true),
            ToolPermissionVerdict::RequireHumanApproval
        );
        assert_eq!(
            unrestricted_policy.evaluate(mode, risk, true),
            ToolPermissionVerdict::RequireHumanApproval
        );
    }
}

fn permission_mode_strategy() -> impl Strategy<Value = SessionPermissionMode> {
    prop_oneof![
        Just(SessionPermissionMode::ReadOnlyPlan),
        Just(SessionPermissionMode::ControlledApproval),
        Just(SessionPermissionMode::WorkspaceAuto),
        Just(SessionPermissionMode::FullAutonomy),
    ]
}

fn autonomy_level_strategy() -> impl Strategy<Value = AutonomyLevel> {
    prop_oneof![
        Just(AutonomyLevel::L0),
        Just(AutonomyLevel::L1),
        Just(AutonomyLevel::L2),
        Just(AutonomyLevel::L3),
    ]
}

proptest! {
    #![proptest_config(fixed_config(2))]

    #[test]
    fn prop_d35_5_effective_mode_monotonically_bounded_across_delegation_chains(
        global_ceiling in autonomy_level_strategy(),
        chain in prop::collection::vec(permission_mode_strategy(), 1..=12),
    ) {
        let mut policy = SessionPermissionPolicy::new(global_ceiling, None);
        let mut parent: Option<AutonomyLevel> = None;
        for requested in chain {
            let effective = requested.resolve_effective(global_ceiling, parent);
            let effective_level = effective.to_autonomy_level();
            prop_assert_eq!(effective, policy.effective_mode(requested));
            prop_assert!(effective_level <= requested.to_autonomy_level());
            prop_assert!(effective_level <= global_ceiling);
            if let Some(parent_level) = parent {
                prop_assert!(effective_level <= parent_level);
            }
            policy = policy.child_policy(requested);
            prop_assert_eq!(policy.global_d2_ceiling(), global_ceiling);
            prop_assert_eq!(policy.parent_effective(), Some(effective_level));
            parent = Some(effective_level);
        }
    }
}

// ============================================================================
// Module 3: D32 Five-Segment Context Budget & Auto-Compaction Calculator
// ============================================================================

#[test]
fn d32_threshold_bounds_real_window_resolution_and_mcp_budget_integration()
-> Result<(), Box<dyn std::error::Error>> {
    // Threshold strict boundaries & clamping.
    assert_eq!(
        AutoCompactThresholdPct::new(49),
        Err(ContextBudgetError::ThresholdOutOfRange {
            requested_pct: 49,
            min_pct: MIN_AUTO_COMPACT_THRESHOLD_PCT,
            max_pct: MAX_AUTO_COMPACT_THRESHOLD_PCT,
        })
    );
    assert_eq!(AutoCompactThresholdPct::new(50)?.get(), 50);
    assert_eq!(
        AutoCompactThresholdPct::default().get(),
        DEFAULT_AUTO_COMPACT_THRESHOLD_PCT
    );
    assert_eq!(AutoCompactThresholdPct::new(90)?.get(), 90);
    assert_eq!(
        AutoCompactThresholdPct::new(91),
        Err(ContextBudgetError::ThresholdOutOfRange {
            requested_pct: 91,
            min_pct: MIN_AUTO_COMPACT_THRESHOLD_PCT,
            max_pct: MAX_AUTO_COMPACT_THRESHOLD_PCT,
        })
    );
    assert_eq!(AutoCompactThresholdPct::clamped(0).get(), 50);
    assert_eq!(AutoCompactThresholdPct::clamped(255).get(), 90);

    // Real ModelDescriptor window resolution (never invents 128_000!).
    let model_200k = sample_model_descriptor(Some(200_000));
    let model_none = sample_model_descriptor(None);
    let model_zero = sample_model_descriptor(Some(0));

    assert_eq!(resolve_model_context_window(Some(&model_200k), Some(64_000))?, 200_000);
    assert_eq!(resolve_model_context_window(Some(&model_none), Some(64_000))?, 64_000);
    assert_eq!(resolve_model_context_window(Some(&model_zero), Some(32_000))?, 32_000);
    assert_eq!(
        resolve_model_context_window(Some(&model_none), None),
        Err(ContextBudgetError::MissingContextWindow)
    );
    assert_eq!(
        resolve_model_context_window(None, Some(0)),
        Err(ContextBudgetError::MissingContextWindow)
    );
    assert_eq!(
        ContextBudgetCalculator::evaluate(0, ContextSegments::default(), AutoCompactThresholdPct::default()),
        Err(ContextBudgetError::InvalidContextWindow)
    );

    // Direct integration with capability_resolver::estimate_mcp_token_budget.
    let globals = vec![
        GlobalCapabilityEntry {
            target: CapabilityTarget::McpServer {
                server_name: "github".to_owned(),
            },
            enabled: true,
            available: true,
        },
        GlobalCapabilityEntry {
            target: CapabilityTarget::McpTool {
                server_name: "github".to_owned(),
                tool_name: "list_prs".to_owned(),
            },
            enabled: true,
            available: true,
        },
    ];
    let resolved = CapabilityResolver::resolve(&globals, &BTreeMap::<CapabilityTarget, CapabilityOverride>::new());
    let schemas = vec![CachedMcpToolSchema::from_cached_strings(
        "github",
        "list_prs",
        "Lists pull requests in a repository",
        r#"{"type":"object","properties":{"owner":{"type":"string"},"repo":{"type":"string"}}}"#,
    )];
    let mcp_report = estimate_mcp_token_budget(&resolved, &schemas);
    assert!(mcp_report.total_estimated_tokens > 0);

    let segments = ContextSegments {
        system_rules: 4_000,
        mcp_schemas: 0,
        memory: 2_000,
        conversation: 140_000,
        output_reserve: 16_000,
    }
    .with_mcp_budget(&mcp_report);

    let window = resolve_model_context_window(Some(&model_200k), None)?;
    let report = ContextBudgetCalculator::evaluate(window, segments, AutoCompactThresholdPct::new(80)?)?;
    assert_eq!(report.segments().mcp_schemas, mcp_report.total_estimated_tokens);
    assert_eq!(
        report.total_used_tokens(),
        4_000 + mcp_report.total_estimated_tokens + 2_000 + 140_000 + 16_000
    );
    assert_eq!(report.available_input_budget(), 184_000);
    assert!(matches!(
        report.compaction_status(),
        CompactionStatus::AutoCompactRecommended { threshold_pct: 80, .. }
    ));

    // output_reserve >= window triggers HardOverflow even when input segments are zero.
    let reserve_overflow = ContextBudgetCalculator::evaluate(
        10_000,
        ContextSegments {
            output_reserve: 10_000,
            ..ContextSegments::default()
        },
        AutoCompactThresholdPct::default(),
    )?;
    assert_eq!(
        reserve_overflow.compaction_status(),
        CompactionStatus::HardOverflow { overflow_tokens: 0 }
    );
    Ok(())
}

proptest! {
    #![proptest_config(fixed_config(3))]

    #[test]
    fn prop_d32_context_budget_exact_arithmetic_and_reclaim_restores_healthy(
        window in 1u64..=2_000_000,
        system_rules in 0u64..=600_000,
        mcp_schemas in 0u64..=600_000,
        memory in 0u64..=600_000,
        conversation in 0u64..=600_000,
        output_reserve in 0u64..=600_000,
        threshold_pct in 50u8..=90,
    ) {
        let threshold = AutoCompactThresholdPct::new(threshold_pct).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let segments = ContextSegments {
            system_rules,
            mcp_schemas,
            memory,
            conversation,
            output_reserve,
        };
        let report = ContextBudgetCalculator::evaluate(window, segments, threshold)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;

        let total_u128 = u128::from(system_rules)
            + u128::from(mcp_schemas)
            + u128::from(memory)
            + u128::from(conversation)
            + u128::from(output_reserve);
        let window_u128 = u128::from(window);

        prop_assert_eq!(u128::from(report.total_used_tokens()), total_u128);
        prop_assert!(report.utilization_bps() <= 10_000);

        if total_u128 <= window_u128 {
            prop_assert_eq!(u128::from(report.remaining_tokens()), window_u128 - total_u128);
            prop_assert_eq!(report.overflow_tokens(), 0);
        } else {
            prop_assert_eq!(report.remaining_tokens(), 0);
            prop_assert_eq!(u128::from(report.overflow_tokens()), total_u128 - window_u128);
        }

        match report.compaction_status() {
            CompactionStatus::HardOverflow { overflow_tokens } => {
                prop_assert!(total_u128 > window_u128 || output_reserve >= window);
                prop_assert_eq!(overflow_tokens, report.overflow_tokens());
            }
            CompactionStatus::AutoCompactRecommended {
                threshold_pct: t,
                utilization_bps,
                target_reclaim_tokens,
            } => {
                prop_assert_eq!(t, threshold_pct);
                prop_assert_eq!(utilization_bps, report.utilization_bps());
                prop_assert!(total_u128 <= window_u128);
                prop_assert!(output_reserve < window);
                prop_assert!(total_u128 * 100 >= window_u128 * u128::from(threshold_pct));
                prop_assert!(target_reclaim_tokens >= 1);
                let after_reclaim = total_u128 - u128::from(target_reclaim_tokens);
                prop_assert!(after_reclaim * 100 < window_u128 * u128::from(threshold_pct));
            }
            CompactionStatus::Healthy => {
                prop_assert!(total_u128 <= window_u128);
                prop_assert!(output_reserve < window);
                prop_assert!(total_u128 * 100 < window_u128 * u128::from(threshold_pct));
            }
        }
    }
}

// ============================================================================
// Module 4: D41-P0 Spend Circuit Breaker & Multi-Bot Loop Guard FSM
// ============================================================================

#[test]
fn d41_spend_policy_exact_boundaries_and_overflow_fail_closed()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(
        SpendLimitBand::new(0, 0),
        Err(SpendGuardError::ZeroHardStopLimit)
    );
    assert_eq!(
        SpendLimitBand::new(101, 100),
        Err(SpendGuardError::SoftWarnExceedsHardStop {
            soft_warn_micro_usd: 101,
            hard_stop_micro_usd: 100,
        })
    );

    let daily = SpendLimitBand::new(8 * MICRO_USD_PER_USD, 10 * MICRO_USD_PER_USD)?;
    let monthly = SpendLimitBand::new(80 * MICRO_USD_PER_USD, 100 * MICRO_USD_PER_USD)?;
    let policy = SpendPolicy::new(Some(daily), Some(monthly));

    // soft_warn - 1 -> Allow.
    assert_eq!(
        policy.evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: 8 * MICRO_USD_PER_USD - 1,
            monthly_spent_micro_usd: 80 * MICRO_USD_PER_USD - 1,
            pending_estimated_micro_usd: 0,
        }),
        SpendGuardDecision::Allow
    );

    // Exact soft_warn -> SoftWarn.
    assert_eq!(
        policy.evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: 8 * MICRO_USD_PER_USD - 5,
            monthly_spent_micro_usd: 10 * MICRO_USD_PER_USD,
            pending_estimated_micro_usd: 5,
        }),
        SpendGuardDecision::SoftWarn {
            scopes: vec![SpendGuardScope::Daily],
            daily_ratio_bps: Some(8_000),
            monthly_ratio_bps: Some(1_000),
        }
    );

    // hard_stop - 1 -> SoftWarn.
    assert!(matches!(
        policy.evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: 10 * MICRO_USD_PER_USD - 1,
            monthly_spent_micro_usd: 50 * MICRO_USD_PER_USD,
            pending_estimated_micro_usd: 0,
        }),
        SpendGuardDecision::SoftWarn { .. }
    ));

    // Exact hard_stop on BOTH daily and monthly -> HardStopNeedsHuman listing both scopes.
    assert_eq!(
        policy.evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: 9 * MICRO_USD_PER_USD,
            monthly_spent_micro_usd: 99 * MICRO_USD_PER_USD,
            pending_estimated_micro_usd: MICRO_USD_PER_USD,
        }),
        SpendGuardDecision::HardStopNeedsHuman {
            scopes: vec![SpendGuardScope::Daily, SpendGuardScope::Monthly],
            next_daily_micro_usd: 10 * MICRO_USD_PER_USD,
            next_monthly_micro_usd: 100 * MICRO_USD_PER_USD,
        }
    );

    // u64::MAX arithmetic overflow fails closed even under SpendPolicy::unlimited().
    assert_eq!(
        SpendPolicy::unlimited().evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: u64::MAX,
            monthly_spent_micro_usd: 10,
            pending_estimated_micro_usd: 1,
        }),
        SpendGuardDecision::HardStopNeedsHuman {
            scopes: vec![SpendGuardScope::Daily],
            next_daily_micro_usd: u64::MAX,
            next_monthly_micro_usd: 11,
        }
    );

    // Monthly-only SoftWarn asserts exact scopes == [SpendLimitScope::Monthly].
    assert_eq!(
        policy.evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: 2 * MICRO_USD_PER_USD,
            monthly_spent_micro_usd: 80 * MICRO_USD_PER_USD,
            pending_estimated_micro_usd: MICRO_USD_PER_USD,
        }),
        SpendGuardDecision::SoftWarn {
            scopes: vec![SpendLimitScope::Monthly],
            daily_ratio_bps: Some(3_000),
            monthly_ratio_bps: Some(8_100),
        }
    );

    // Unlimited-daily + monthly-only cap hit, plus independent SpendPolicy::unlimited() monthly u64::MAX overflow.
    let monthly_only_policy = SpendPolicy::unlimited().with_monthly(monthly);
    assert_eq!(
        monthly_only_policy.evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: 500 * MICRO_USD_PER_USD,
            monthly_spent_micro_usd: 100 * MICRO_USD_PER_USD,
            pending_estimated_micro_usd: 0,
        }),
        SpendGuardDecision::HardStopNeedsHuman {
            scopes: vec![SpendLimitScope::Monthly],
            next_daily_micro_usd: 500 * MICRO_USD_PER_USD,
            next_monthly_micro_usd: 100 * MICRO_USD_PER_USD,
        }
    );
    assert_eq!(
        SpendPolicy::unlimited().evaluate(SpendLedgerSnapshot {
            daily_spent_micro_usd: 50,
            monthly_spent_micro_usd: u64::MAX,
            pending_estimated_micro_usd: 1,
        }),
        SpendGuardDecision::HardStopNeedsHuman {
            scopes: vec![SpendLimitScope::Monthly],
            next_daily_micro_usd: 51,
            next_monthly_micro_usd: u64::MAX,
        }
    );
    Ok(())
}

#[test]
fn d41_tool_step_guard_enforces_32_step_ceiling_without_overincrement()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(ToolStepGuard::new(0), Err(SpendGuardError::ZeroMaxToolSteps));
    assert_eq!(
        ToolStepGuard::with_warn_at(10, 0),
        Err(SpendGuardError::InvalidWarnStep {
            warn_at_step: 0,
            max_steps: 10,
        })
    );
    assert_eq!(
        ToolStepGuard::with_warn_at(10, 11),
        Err(SpendGuardError::InvalidWarnStep {
            warn_at_step: 11,
            max_steps: 10,
        })
    );

    let mut guard = ToolStepGuard::default();
    assert_eq!(guard.max_steps(), 32);
    let mut saw_soft_warn = false;
    for step in 1..=32u32 {
        match guard.try_advance_step() {
            ToolStepDecision::Allow { steps_executed, .. } => {
                assert_eq!(steps_executed, step);
            }
            ToolStepDecision::SoftWarnNearLimit { steps_executed, .. } => {
                assert_eq!(steps_executed, step);
                saw_soft_warn = true;
            }
            ToolStepDecision::HardStopNeedsHuman { .. } => {
                return Err(format!("unexpected hard stop at step {step}").into());
            }
        }
    }
    assert!(saw_soft_warn);
    assert_eq!(guard.steps_executed(), 32);

    // 33rd step hard-stops and does NOT increment steps_executed further.
    assert_eq!(
        guard.try_advance_step(),
        ToolStepDecision::HardStopNeedsHuman {
            steps_executed: 32,
            max_steps: 32,
        }
    );
    assert_eq!(guard.steps_executed(), 32);
    Ok(())
}

#[test]
fn d41_group_loop_guard_detects_self_trigger_consecutive_ping_pong_and_hop_limit()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(DEFAULT_MAX_GROUP_HOPS, DEFAULT_MAX_BOT_HOPS);
    assert_eq!(
        GroupLoopGuard::new(0, 1),
        Err(SpendGuardError::ZeroMaxGroupHops)
    );
    assert_eq!(
        GroupLoopGuard::new(3, 0),
        Err(SpendGuardError::ZeroMaxPingPongCycles)
    );

    let (_, bots) = make_bots(5, 5);
    let (a, b, c, d, e) = (bots[0], bots[1], bots[2], bots[3], bots[4]);

    // Default: max_hops = 3, max_ping_pong_cycles = 1.
    let mut default_guard = GroupLoopGuard::default();
    assert_eq!(default_guard.max_hops(), 3);
    assert_eq!(
        default_guard.max_ping_pong_cycles(),
        DEFAULT_MAX_PING_PONG_CYCLES
    );

    // Self-trigger breaks immediately without mutating hops_used.
    assert_eq!(
        default_guard.record_handoff(a, a),
        LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::SelfTrigger { bot_id: a })
    );
    assert_eq!(default_guard.hops_used(), 0);

    // Non-consecutive A -> B -> C -> D -> B -> A MUST be allowed under GroupLoopGuard::new(5, 1)!
    let mut non_consec = GroupLoopGuard::new(5, 1)?;
    let non_consec_edges = [(a, b), (b, c), (c, d), (d, b), (b, a)];
    for (idx, (src, dst)) in non_consec_edges.into_iter().enumerate() {
        let expected_used = u8::try_from(idx + 1)?;
        assert_eq!(
            non_consec.record_handoff(src, dst),
            LoopGuardDecision::Allow {
                hops_used: expected_used,
                hops_remaining: 5 - expected_used,
            }
        );
    }
    assert_eq!(non_consec.hops_used(), 5);

    // Consecutive A -> B -> A under GroupLoopGuard::new(5, 1) breaks with PingPongDetected
    // and leaves hops_used at 1 (rejected hop does NOT increment counter).
    let mut ping_pong_guard = GroupLoopGuard::new(5, 1)?;
    assert_eq!(
        ping_pong_guard.record_handoff(a, b),
        LoopGuardDecision::Allow {
            hops_used: 1,
            hops_remaining: 4,
        }
    );
    assert_eq!(
        ping_pong_guard.record_handoff(b, a),
        LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::PingPongDetected {
            bot_a: b,
            bot_b: a,
            cycles: 1,
        })
    );
    assert_eq!(ping_pong_guard.hops_used(), 1);
    assert_eq!(ping_pong_guard.recent_edges(), &[(a, b)]);

    // Acyclic chain hits HopLimitExceeded on the 4th hop.
    let mut chain_guard = GroupLoopGuard::default();
    assert_eq!(
        chain_guard.record_handoff(a, b),
        LoopGuardDecision::Allow {
            hops_used: 1,
            hops_remaining: 2,
        }
    );
    assert_eq!(
        chain_guard.record_handoff(b, c),
        LoopGuardDecision::Allow {
            hops_used: 2,
            hops_remaining: 1,
        }
    );
    assert_eq!(
        chain_guard.record_handoff(c, d),
        LoopGuardDecision::Allow {
            hops_used: 3,
            hops_remaining: 0,
        }
    );
    assert_eq!(
        chain_guard.record_handoff(d, e),
        LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::HopLimitExceeded {
            hops_used: 3,
            max_hops: 3,
        })
    );

    // GroupLoopGuard::new(6, 2) allows A -> B -> A -> B (3 hops) and breaks on the 2nd full
    // back-and-forth (A -> B -> A -> B -> A) without incrementing hops_used.
    let mut two_cycle_guard = GroupLoopGuard::new(6, 2)?;
    assert_eq!(
        two_cycle_guard.record_handoff(a, b),
        LoopGuardDecision::Allow {
            hops_used: 1,
            hops_remaining: 5,
        }
    );
    assert_eq!(
        two_cycle_guard.record_handoff(b, a),
        LoopGuardDecision::Allow {
            hops_used: 2,
            hops_remaining: 4,
        }
    );
    assert_eq!(
        two_cycle_guard.record_handoff(a, b),
        LoopGuardDecision::Allow {
            hops_used: 3,
            hops_remaining: 3,
        }
    );
    assert_eq!(
        two_cycle_guard.record_handoff(b, a),
        LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::PingPongDetected {
            bot_a: b,
            bot_b: a,
            cycles: 2,
        })
    );
    assert_eq!(two_cycle_guard.hops_used(), 3);
    Ok(())
}

#[test]
fn d41_execution_circuit_breaker_facade_is_atomic_on_halt_and_aggregates_soft_warns()
-> Result<(), Box<dyn std::error::Error>> {
    let (_, bots) = make_bots(6, 2);
    let (a, b) = (bots[0], bots[1]);
    let policy = SpendPolicy::new(Some(SpendLimitBand::new(800, 1_000)?), None);
    let mut tool_guard = ToolStepGuard::with_warn_at(2, 2)?;
    let mut loop_guard = GroupLoopGuard::default();

    // Step 1: Allow + records handoff A -> B.
    let v1 = ExecutionCircuitBreaker::evaluate_turn_step(
        &policy,
        SpendLedgerSnapshot {
            daily_spent_micro_usd: 100,
            monthly_spent_micro_usd: 100,
            pending_estimated_micro_usd: 50,
        },
        &mut tool_guard,
        Some((&mut loop_guard, a, b)),
    );
    assert_eq!(v1, CircuitBreakerVerdict::Allow);
    assert_eq!(tool_guard.steps_executed(), 1);
    assert_eq!(loop_guard.hops_used(), 1);

    // Ping-pong B -> A halts atomically WITHOUT incrementing tool_guard!
    let v_halt = ExecutionCircuitBreaker::evaluate_turn_step(
        &policy,
        SpendLedgerSnapshot {
            daily_spent_micro_usd: 850,
            monthly_spent_micro_usd: 850,
            pending_estimated_micro_usd: 0,
        },
        &mut tool_guard,
        Some((&mut loop_guard, b, a)),
    );
    assert!(matches!(
        v_halt,
        CircuitBreakerVerdict::HaltNeedsYou(CircuitHaltReason::GroupLoopDetected(
            LoopBreakReason::PingPongDetected { cycles: 1, .. }
        ))
    ));
    assert_eq!(tool_guard.steps_executed(), 1);

    // Step 2 without handoff triggers BOTH SpendNearLimit and ToolStepNearLimit warnings.
    let v2 = ExecutionCircuitBreaker::evaluate_turn_step(
        &policy,
        SpendLedgerSnapshot {
            daily_spent_micro_usd: 850,
            monthly_spent_micro_usd: 850,
            pending_estimated_micro_usd: 50,
        },
        &mut tool_guard,
        None,
    );
    assert_eq!(
        v2,
        CircuitBreakerVerdict::SoftWarn(vec![
            CircuitWarnReason::SpendNearLimit {
                scopes: vec![SpendGuardScope::Daily],
                daily_ratio_bps: Some(9_000),
                monthly_ratio_bps: None,
            },
            CircuitWarnReason::ToolStepNearLimit {
                steps_executed: 2,
                max_steps: 2,
                remaining_steps: 0,
            },
        ])
    );

    // Step 3 hits ToolStepLimitReached.
    let v3 = ExecutionCircuitBreaker::evaluate_turn_step(
        &policy,
        SpendLedgerSnapshot {
            daily_spent_micro_usd: 100,
            monthly_spent_micro_usd: 100,
            pending_estimated_micro_usd: 0,
        },
        &mut tool_guard,
        None,
    );
    assert_eq!(
        v3,
        CircuitBreakerVerdict::HaltNeedsYou(CircuitHaltReason::ToolStepLimitReached {
            steps_executed: 2,
            max_steps: 2,
        })
    );
    Ok(())
}

fn spend_decision_rank(decision: &SpendGuardDecision) -> u8 {
    match decision {
        SpendGuardDecision::Allow => 0,
        SpendGuardDecision::SoftWarn { .. } => 1,
        SpendGuardDecision::HardStopNeedsHuman { .. } => 2,
    }
}

fn spend_regime_strategy() -> impl Strategy<Value = (u64, u64, u64, u64, u64, u64, u64)> {
    // Stratify across all 4 base regimes PLUS explicit pending-cost threshold crossings:
    // Allow, SoftWarn, HardStopNeedsHuman, u64::MAX overflow,
    // Allow -> SoftWarn, Allow -> HardStopNeedsHuman, and SoftWarn -> HardStopNeedsHuman.
    prop_oneof![
        // Regime 0: Allow -> Allow (strictly below soft_warn before & after pending)
        (
            100u64..=5_000_000,
            100u64..=5_000_000,
            100u64..=50_000_000,
            100u64..=50_000_000,
            0u64..=40,
            0u64..=40,
            0u64..=40,
        ),
        // Regime 1: SoftWarn -> SoftWarn (at/above soft_warn, strictly below hard_stop)
        (
            100u64..=5_000_000,
            100u64..=5_000_000,
            100u64..=50_000_000,
            100u64..=50_000_000,
            0u64..=50,
            0u64..=40,
        )
            .prop_map(|(ds, de, ms, me, d_off, pend)| {
                let daily_spent = ds.saturating_add(d_off % de.saturating_sub(1).max(1));
                let capped_pend = pend.min(ds.saturating_add(de).saturating_sub(1).saturating_sub(daily_spent));
                (ds, de, ms, me, daily_spent, ms / 2, capped_pend)
            }),
        // Regime 2: HardStopNeedsHuman -> HardStopNeedsHuman (at/above hard_stop without overflow)
        (
            100u64..=5_000_000,
            1u64..=5_000_000,
            100u64..=50_000_000,
            1u64..=50_000_000,
            0u64..=5_000_000,
            0u64..=5_000_000,
        )
            .prop_map(|(ds, de, ms, me, over, pend)| {
                (ds, de, ms, me, ds.saturating_add(de).saturating_add(over), ms, pend)
            }),
        // Regime 3: u64::MAX overflow boundary
        (
            100u64..=5_000_000,
            1u64..=5_000_000,
            100u64..=50_000_000,
            1u64..=50_000_000,
            0u64..=100,
            1u64..=200,
        )
            .prop_map(|(ds, de, ms, me, slack, pend)| {
                (ds, de, ms, me, u64::MAX - slack, u64::MAX - slack / 2, pend.saturating_add(slack))
            }),
        // Regime 4: Allow -> SoftWarn cross-threshold via pending
        (
            200u64..=5_000_000,
            200u64..=5_000_000,
            200u64..=50_000_000,
            200u64..=50_000_000,
            1u64..=100,
            0u64..=50,
        )
            .prop_map(|(ds, de, ms, me, below, extra)| {
                let daily_spent = ds - below;
                let pend = below + (extra % (de - 1));
                (ds, de, ms, me, daily_spent, ms / 4, pend)
            }),
        // Regime 5: Allow -> HardStopNeedsHuman cross-threshold via pending
        (
            200u64..=5_000_000,
            200u64..=5_000_000,
            200u64..=50_000_000,
            200u64..=50_000_000,
            1u64..=100,
            0u64..=500,
        )
            .prop_map(|(ds, de, ms, me, below, over)| {
                let daily_spent = ds - below;
                let pend = below.saturating_add(de).saturating_add(over);
                (ds, de, ms, me, daily_spent, ms / 4, pend)
            }),
        // Regime 6: SoftWarn -> HardStopNeedsHuman cross-threshold via pending
        (
            200u64..=5_000_000,
            200u64..=5_000_000,
            200u64..=50_000_000,
            200u64..=50_000_000,
            0u64..=100,
            0u64..=500,
        )
            .prop_map(|(ds, de, ms, me, into_band, over)| {
                let daily_spent = ds + (into_band % (de - 1));
                let remaining_to_hard = (ds + de) - daily_spent;
                let pend = remaining_to_hard.saturating_add(over);
                (ds, de, ms, me, daily_spent, ms / 4, pend)
            }),
    ]
}

proptest! {
    #![proptest_config(fixed_config(4))]

    #[test]
    fn prop_d41_spend_policy_monotonic_hard_stop_and_overflow_safety(
        (daily_soft, daily_extra, monthly_soft, monthly_extra, daily_spent, monthly_spent, pending)
            in spend_regime_strategy(),
    ) {
        let daily_hard = daily_soft.saturating_add(daily_extra);
        let monthly_hard = monthly_soft.saturating_add(monthly_extra);
        let policy = SpendPolicy::new(
            Some(SpendLimitBand::new(daily_soft, daily_hard).map_err(|e| TestCaseError::fail(e.to_string()))?),
            Some(SpendLimitBand::new(monthly_soft, monthly_hard).map_err(|e| TestCaseError::fail(e.to_string()))?),
        );
        let base_snapshot = SpendLedgerSnapshot {
            daily_spent_micro_usd: daily_spent,
            monthly_spent_micro_usd: monthly_spent,
            pending_estimated_micro_usd: 0,
        };
        let snapshot = SpendLedgerSnapshot {
            daily_spent_micro_usd: daily_spent,
            monthly_spent_micro_usd: monthly_spent,
            pending_estimated_micro_usd: pending,
        };
        let base_decision = policy.evaluate(base_snapshot);
        let decision = policy.evaluate(snapshot);

        // Monotonicity: adding pending cost never weakens the verdict.
        prop_assert!(spend_decision_rank(&base_decision) <= spend_decision_rank(&decision));

        let next_daily = u128::from(daily_spent) + u128::from(pending);
        let next_monthly = u128::from(monthly_spent) + u128::from(pending);

        let must_hard_stop = next_daily > u128::from(u64::MAX)
            || next_monthly > u128::from(u64::MAX)
            || next_daily >= u128::from(daily_hard)
            || next_monthly >= u128::from(monthly_hard);

        if must_hard_stop {
            let is_hard_stop = matches!(decision, SpendGuardDecision::HardStopNeedsHuman { .. });
            prop_assert!(is_hard_stop);
        } else if next_daily >= u128::from(daily_soft) || next_monthly >= u128::from(monthly_soft) {
            let is_soft_warn = matches!(decision, SpendGuardDecision::SoftWarn { .. });
            prop_assert!(is_soft_warn);
        } else {
            prop_assert_eq!(decision, SpendGuardDecision::Allow);
        }
    }

    #[test]
    fn prop_d41_group_loop_guard_matches_forward_alternating_state_oracle(
        max_hops in 1u8..=8,
        max_cycles in 1u8..=3,
        edges in prop::collection::vec((0usize..5, 0usize..5), 1..=24),
    ) {
        let (_, bots) = make_bots(202, 5);
        let mut guard = GroupLoopGuard::new(max_hops, max_cycles)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        // Independent forward automaton oracle (no reverse-scan duplication): tracks the last
        // accepted edge and the forward alternating edge streak length ending at that edge.
        let mut oracle_edges: Vec<(BotId, BotId)> = Vec::new();
        let mut oracle_hops: u8 = 0;
        let mut last_accepted: Option<(BotId, BotId)> = None;
        let mut alt_streak: usize = 0;

        for (from_idx, to_idx) in edges {
            let from_bot = bots[from_idx];
            let to_bot = bots[to_idx];
            let decision = guard.record_handoff(from_bot, to_bot);

            if from_bot == to_bot {
                prop_assert_eq!(
                    decision,
                    LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::SelfTrigger {
                        bot_id: from_bot,
                    })
                );
            } else if oracle_hops >= max_hops {
                prop_assert_eq!(
                    decision,
                    LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::HopLimitExceeded {
                        hops_used: oracle_hops,
                        max_hops,
                    })
                );
            } else {
                let candidate_streak = match last_accepted {
                    Some((prev_from, prev_to)) if from_bot == prev_to && to_bot == prev_from => {
                        alt_streak + 1
                    }
                    _ => 1,
                };
                let cycles = u8::try_from(candidate_streak / 2).unwrap_or(u8::MAX);
                if cycles >= max_cycles {
                    prop_assert_eq!(
                        decision,
                        LoopGuardDecision::BreakToNeedsYou(LoopBreakReason::PingPongDetected {
                            bot_a: from_bot,
                            bot_b: to_bot,
                            cycles,
                        })
                    );
                } else {
                    oracle_edges.push((from_bot, to_bot));
                    oracle_hops += 1;
                    last_accepted = Some((from_bot, to_bot));
                    alt_streak = candidate_streak;
                    prop_assert_eq!(
                        decision,
                        LoopGuardDecision::Allow {
                            hops_used: oracle_hops,
                            hops_remaining: max_hops - oracle_hops,
                        }
                    );
                }
            }
            prop_assert_eq!(guard.hops_used(), oracle_hops);
            prop_assert_eq!(guard.recent_edges(), oracle_edges.as_slice());
        }
    }
}
