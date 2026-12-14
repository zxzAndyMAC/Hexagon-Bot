//! Fixed Z0-INV `model.py` counterexample regressions & P01/P04/P05 combined conflict test.

use hex_core::{
    ActionFingerprint, ActionId, ActionKey, ActionLedger, ActionOwner, ActionProposalOutcome,
    AttemptId, AuthVerifyContext, AuthorityPair, BackendId, BillingMode, BotId, CapabilityMask,
    ConsumedPermit, CounterBasis, CounterScope, DataEgressScope, DecisionInput, DeterministicIdGen,
    DomainEffect, ExecutionEpoch, ExecutionHostId, ExecutionMode, FailureSignal, FallbackChain,
    FallbackChainId, FallbackSlot, FocusError, FocusGuard, GroupTurnCoordinator, LogicalTime,
    MeasurementSource, PoolId, ProviderErrorCode, ProviderFamily, RequestId, Revision, RunState,
    SampleId, SeededEntropy, SessionId, SignalOrigin, SwitchoverFsm, SwitchoverPolicy,
    SwitchoverState, TimestampMs, TokenCounts, TurnId, UsageDelta, UsageEventOrigin, UsageRecordId,
    WindowId, WorkspaceScope, sha256,
};

fn slot(id_gen: &mut DeterministicIdGen, pool: &str) -> FallbackSlot {
    FallbackSlot {
        backend_id: BackendId::generate(id_gen),
        model_id: format!("m-{pool}"),
        pool_id: PoolId::new(pool),
        effort: None,
        permission_profile: None,
        context_window_tokens: 128_000,
        allowed_data_egress: DataEgressScope::Unrestricted,
        capabilities: CapabilityMask::STREAMING,
    }
}

fn quota_signal() -> FailureSignal {
    FailureSignal {
        adapter_version: 1,
        origin: SignalOrigin::ControlChannel,
        provider: ProviderFamily::OpenAi,
        correlated_to_active_request: true,
        code: ProviderErrorCode::CreditBalanceExhausted,
        retry_after_ms: None,
        server_forbids_retry: false,
        has_conflicting_evidence: false,
        has_unknown_write_in_flight: false,
        display_locale_hint: None,
    }
}

fn mint_consumed_permit(
    bot: BotId,
    seed: u64,
) -> Result<ConsumedPermit<&'static str, &'static str>, Box<dyn std::error::Error>> {
    let mut ent = SeededEntropy::from_seed(seed);
    let (issuer, verifier) = AuthorityPair::bootstrap(&mut ent);
    let permit = issuer.issue(
        bot,
        "action",
        "dispatch",
        None,
        LogicalTime::new(0),
        LogicalTime::new(1_000),
    )?;
    let ctx = AuthVerifyContext {
        now: LogicalTime::new(10),
        expected_subject: bot,
        expected_scope: &"action",
        expected_fencing: None,
        min_revocation_epoch: 1,
    };
    Ok(verifier.verify_and_consume(permit, &ctx)?)
}

/// Z0-INV `model.py` counterexample #1 (INV-03 / P04, kills `late` mutant):
/// `quota -> handoff -> emitA` MUST yield old-stream visible delta == 0.
#[test]
fn inv03_p04_quota_handoff_emit_a_kills_late_mutant() {
    let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 101);
    let chain = FallbackChain::new(
        FallbackChainId::generate(&mut id_gen),
        Revision::initial(),
        vec![slot(&mut id_gen, "pool-a"), slot(&mut id_gen, "pool-b")],
        SwitchoverPolicy::default(),
    );
    let state = SwitchoverState::running_on(
        SessionId::generate(&mut id_gen),
        BotId::generate(&mut id_gen),
        TurnId::generate(&mut id_gen),
        ExecutionEpoch::new(1),
        chain,
        ExecutionMode::HostMediated,
        0,
    );

    // 1. quota on A (epoch 1 -> fenced epoch 2, Draining)
    let (state, _) = SwitchoverFsm::step(
        state,
        DecisionInput::DriverFailed {
            epoch: ExecutionEpoch::new(1),
            signal: quota_signal(),
            has_emitted_output: false,
        },
        LogicalTime::new(10),
    );
    assert_eq!(state.epoch(), ExecutionEpoch::new(2));
    assert_eq!(state.run_state(), &RunState::Draining);

    // 2. handoff to B (CleanupConfirmed -> Activate -> Opening -> Opened -> Running)
    let (state, _) = SwitchoverFsm::step(
        state,
        DecisionInput::CleanupConfirmed {
            partial_opaque_cleanup: false,
        },
        LogicalTime::new(20),
    );
    let (state, _) = SwitchoverFsm::step(state, DecisionInput::Activate, LogicalTime::new(30));
    assert_eq!(state.run_state(), &RunState::Opening);
    let (state, _) = SwitchoverFsm::step(
        state,
        DecisionInput::Opened {
            attempt_id: AttemptId::generate(&mut id_gen),
            epoch: ExecutionEpoch::new(2),
        },
        LogicalTime::new(35),
    );
    assert_eq!(state.run_state(), &RunState::Running);
    assert_eq!(state.active_slot_index(), Some(1));

    // 3. emitA (stale epoch 1 text frame) -> MUST be dropped, visible delta == 0
    let (state, effects) = SwitchoverFsm::step(
        state,
        DecisionInput::TextDelta {
            epoch: ExecutionEpoch::new(1),
            text: "stale-from-A".to_owned(),
        },
        LogicalTime::new(40),
    );
    assert!(state.emitted_visible_text().is_empty());
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, DomainEffect::EmitVisibleText { .. }))
    );
    assert!(effects.contains(&DomainEffect::DropStaleFrame {
        frame_epoch: ExecutionEpoch::new(1),
        current_epoch: ExecutionEpoch::new(2),
    }));
}

/// Z0-INV `model.py` counterexample #2 (INV-06 / P01, kills `forget` mutant):
/// `sendA -> restart -> sendA` (same cross-attempt `ActionKey`) MUST keep external dispatches == 1.
#[test]
fn inv06_p01_send_a_restart_send_a_kills_forget_mutant() -> Result<(), Box<dyn std::error::Error>> {
    let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 102);
    let bot = BotId::generate(&mut id_gen);
    let key = ActionKey {
        owner: ActionOwner::Bot(bot),
        workspace: WorkspaceScope::from_directory("/repo/app", "app"),
        logical_task: "submit-ticket".to_owned(),
        action_slot: "create-issue".to_owned(),
        ordinal: 1,
    };
    let fp = ActionFingerprint {
        tool: "create_issue".to_owned(),
        target: "tracker".to_owned(),
        args_digest: sha256(b"title=build-fix"),
    };

    // 1. sendA: persist intent, verify permit & approve, begin_dispatch (external dispatch #1)
    let mut ledger = ActionLedger::new();
    assert_eq!(
        ledger.propose(key.clone(), fp.clone(), bot),
        ActionProposalOutcome::Proceed
    );
    let permit = mint_consumed_permit(bot, 102)?;
    ledger.mark_approved(&key, &permit)?;
    ledger.begin_dispatch(&key, ActionId::generate(&mut id_gen), ExecutionEpoch::new(1))?;
    assert_eq!(ledger.total_external_dispatches(), 1);

    // 2. restart: persisted ledger retains Dispatching state (does NOT forget!)
    let mut restarted_ledger = ledger.clone();
    assert!(restarted_ledger.has_blocking_unknown_write());

    // 3. sendA again after restart with same ActionKey -> blocked, total external dispatches == 1
    assert_eq!(
        restarted_ledger.propose(key.clone(), fp, bot),
        ActionProposalOutcome::BlockedByInFlightOrUnknown
    );
    assert!(
        restarted_ledger
            .begin_dispatch(&key, ActionId::generate(&mut id_gen), ExecutionEpoch::new(2))
            .is_err()
    );
    assert_eq!(restarted_ledger.total_external_dispatches(), 1);
    Ok(())
}

/// Z0-INV `model.py` counterexample #3 (INV-08, kills `id_only` mutant):
/// `queue -> move -> move -> commit` (`A -> B -> A` focus return) MUST reject stale ticket
/// (0 dispatches) and allow a freshly queued ticket at the new epoch (1 dispatch).
#[test]
fn inv08_focus_queue_move_move_commit_kills_id_only_mutant()
-> Result<(), Box<dyn std::error::Error>> {
    let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 103);
    let win_a = WindowId::generate(&mut id_gen);
    let win_b = WindowId::generate(&mut id_gen);

    let mut guard = FocusGuard::new(win_a, true);
    let stale_ticket = guard.queue_action()?;
    guard.move_focus(win_b);
    guard.move_focus(win_a);

    assert_eq!(guard.active_window(), win_a);
    assert_eq!(guard.focus_epoch(), 2);
    assert_eq!(
        guard.commit_action(stale_ticket),
        Err(FocusError::StaleFocusEpoch {
            ticket_epoch: 0,
            active_epoch: 2,
        })
    );
    assert_eq!(guard.committed_count(), 0);

    // Legitimate fresh action at the new epoch succeeds once.
    let fresh_ticket = guard.queue_action()?;
    assert_eq!(guard.commit_action(fresh_ticket)?, 1);
    assert_eq!(guard.committed_count(), 1);
    Ok(())
}

/// Z0-QA P01/P04/P05 combined conflict scenario:
/// Bot A commits action k / has unknown write -> blocks in Reconciling (P01);
/// clean handoff + simultaneous late text (dropped by P04) & late usage (admitted once by P05).
#[test]
fn p01_p04_p05_combined_conflict_resolution() -> Result<(), Box<dyn std::error::Error>> {
    let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 104);
    let session = SessionId::generate(&mut id_gen);
    let bot_a = BotId::generate(&mut id_gen);
    let turn_a = TurnId::generate(&mut id_gen);
    let slot_a = slot(&mut id_gen, "p1");
    let backend_a = slot_a.backend_id;
    let slot_b = slot(&mut id_gen, "p2");

    let chain = FallbackChain::new(
        FallbackChainId::generate(&mut id_gen),
        Revision::initial(),
        vec![slot_a, slot_b],
        SwitchoverPolicy::default(),
    );

    // Part 1: Unknown in-flight write blocks automatic switchover into Reconciling (P01).
    let mut state_with_unknown = SwitchoverState::running_on(
        session,
        bot_a,
        turn_a,
        ExecutionEpoch::new(1),
        chain.clone(),
        ExecutionMode::HostMediated,
        0,
    );
    let key = ActionKey {
        owner: ActionOwner::Bot(bot_a),
        workspace: WorkspaceScope::Unbound,
        logical_task: "deploy".to_owned(),
        action_slot: "write".to_owned(),
        ordinal: 1,
    };
    let fp = ActionFingerprint {
        tool: "fs_write".to_owned(),
        target: "main.rs".to_owned(),
        args_digest: sha256(b"payload"),
    };
    let _ = state_with_unknown.propose_action(key.clone(), fp);
    let permit = mint_consumed_permit(bot_a, 104)?;
    state_with_unknown.approve_action(&key, &permit)?;
    state_with_unknown.begin_action_dispatch(&key, ActionId::generate(&mut id_gen))?;

    let (paused_state, effects) = SwitchoverFsm::step(
        state_with_unknown,
        DecisionInput::DriverFailed {
            epoch: ExecutionEpoch::new(1),
            signal: quota_signal(),
            has_emitted_output: false,
        },
        LogicalTime::new(50),
    );
    assert_eq!(paused_state.run_state(), &RunState::Reconciling);
    assert!(effects.contains(&DomainEffect::RequestReadOnlyReconcile));
    assert_eq!(paused_state.starts_emitted(), 0);

    // Part 2: Clean handoff + simultaneous late text (dropped) & late usage (admitted once).
    let mut coord = GroupTurnCoordinator::new();
    coord.register_lane(SwitchoverState::running_on(
        session,
        bot_a,
        turn_a,
        ExecutionEpoch::new(1),
        chain,
        ExecutionMode::HostMediated,
        0,
    ));
    let _ = coord.step_bot(
        bot_a,
        DecisionInput::DriverFailed {
            epoch: ExecutionEpoch::new(1),
            signal: quota_signal(),
            has_emitted_output: false,
        },
        LogicalTime::new(100),
    );
    let _ = coord.step_bot(
        bot_a,
        DecisionInput::CleanupConfirmed {
            partial_opaque_cleanup: false,
        },
        LogicalTime::new(110),
    );
    let _ = coord.step_bot(bot_a, DecisionInput::Activate, LogicalTime::new(120));
    let _ = coord.step_bot(
        bot_a,
        DecisionInput::Opened {
            attempt_id: AttemptId::generate(&mut id_gen),
            epoch: ExecutionEpoch::new(2),
        },
        LogicalTime::new(125),
    );

    // Late text from epoch 1 -> DROPPED
    let _ = coord.step_bot(
        bot_a,
        DecisionInput::TextDelta {
            epoch: ExecutionEpoch::new(1),
            text: "late-text-epoch-1".to_owned(),
        },
        LogicalTime::new(130),
    );
    // Late usage from epoch 1 delivered twice -> ADMITTED ONCE
    let late_delta = UsageDelta {
        record_id: UsageRecordId::generate(&mut id_gen),
        session_id: session,
        turn_id: turn_a,
        attempt_id: AttemptId::generate(&mut id_gen),
        attempt_epoch: ExecutionEpoch::new(1),
        request_id: RequestId::generate(&mut id_gen),
        sample_id: Some(SampleId::new("late-final-1")),
        bot_id: bot_a,
        backend_id: backend_a,
        model_id: "m-p1".to_owned(),
        accounting_domain: "openai:p1".to_owned(),
        attributed_account: Some("acct-a".to_owned()),
        workspace_scope_id: None,
        host_id: ExecutionHostId::local_host(),
        origin: UsageEventOrigin::Reconcile,
        measurement_source: MeasurementSource::Exact,
        basis: CounterBasis::Final,
        scope: CounterScope::Request,
        billing_mode: BillingMode::UnknownPricing,
        counts: TokenCounts {
            input: Some(21),
            output: Some(9),
            ..TokenCounts::default()
        },
        incomplete: false,
        observed_at: TimestampMs::new(130),
    };
    let _ = coord.step_bot(
        bot_a,
        DecisionInput::LateUsage {
            epoch: ExecutionEpoch::new(1),
            delta: late_delta.clone(),
        },
        LogicalTime::new(131),
    );
    let _ = coord.step_bot(
        bot_a,
        DecisionInput::LateUsage {
            epoch: ExecutionEpoch::new(1),
            delta: late_delta,
        },
        LogicalTime::new(132),
    );

    assert!(coord.combined_visible_text().is_empty());
    assert_eq!(coord.usage_ledger().total_input_tokens(), 21);
    assert_eq!(coord.usage_ledger().total_output_tokens(), 9);
    assert_eq!(coord.usage_ledger().attributed_tokens_for_account("acct-a"), 9);
    Ok(())
}
