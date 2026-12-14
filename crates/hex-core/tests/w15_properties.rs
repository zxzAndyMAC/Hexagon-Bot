//! Property-based tests (`proptest`) covering all 9 W1.5 property groups across
//! the 5 additive pure core modules in `crates/hex-core`.
//!
//! Deterministic fixed-seed discipline (`base = 915_000`), calibrated at 128 cases
//! per property to keep full `cargo test -p hex-core --locked` well under 2 seconds.

use std::collections::{BTreeMap, BTreeSet};

use hex_core::{
    AccountScope, ActiveTurnGuard, ActiveTurnGuardError, ApiResponseDisposition, AppendOnlyEntry,
    AuthError, AutonomyError, AutonomyLevel, AutonomyPolicy, BotId, CacheRegressionSignal,
    CheckRunSample, CheckRunStatus, CheckoutKind, CheckpointPhase, CitationError, ComposerCitation,
    DEFAULT_COALESCE_WINDOW_MS, DEFAULT_MCP_IDLE_TIMEOUT_MS, DEFAULT_REPLAY_TTL_MS,
    DEFAULT_RESERVE_RATIO_BPS, DeterministicIdGen, ExecutionHostId, FileIdentity, GitMutationKind,
    HookExitPolicy, HookExitVerdict, HookGateDecision, HookInventory, HookKind, HookSnapshot,
    HookVerifyError, HumanApprovalPair, HumanApprovalRequest, HumanApprovalVerifyCtx,
    HumanReviewReason, IdGen, L0Frozen, L1VersionedMemory, L2AppendOnly, L3Volatile, LeaseError,
    LeaseLevel, LeaseTarget, LeaseToken, LogicalTime, MAX_ELEMENT_HTML_CHARS,
    MAX_PREVIEW_ANNOTATIONS, MAX_PROGRAM_STATUS_CHARS, MAX_REVIEW_DIFF_CHARS, MAX_TERMINAL_CHARS,
    MAX_TRIGGER_DEPTH, McpEffect, McpEvent, McpMultiplexKey, McpRejectReason, McpServerFsm,
    McpServerSpec, McpServerState, McpToolSummary, McpTripReason, MemoryId, PayloadTrust,
    ProgramStatusUpdate, PromptEnvelope, PromptEnvelopeError, PushHookGate, QuotaDenyReason,
    QuotaGateDecision, QuotaReserveGate, ReclaimBlockedReason, ReclaimGateFailure, ReclaimPrecheck,
    RecoveryAction, RecoveryReducer, RequestPriority, ResumeCheckpoint, Revision, SecretRefError,
    SecretRefPair, SecretRefScheme, SeededEntropy, Seq, SessionId, SkillBinding,
    SkillBindingTarget, SkillManifest, SkillResolutionContext, SkillScope, SnapshotObservedFiles,
    SnapshotPrecheck, SnapshotPrecheckError, SoulRev, SqliteSnapshotManifest, TimestampMs, Trigger,
    TriggerDecision, TriggerScheduler, TriggerSource, TriggerTarget, TrustSuggestion, TurnId,
    UpgradeError, UpgradeEvent, UpgradeFsm, UpgradePhase, UpgradeRollbackReason, WorkspaceScopeId,
    WorktreeId, WorktreeLeaseManager, WorktreeLeaseSlot, WorktreeLifecycle, WorktreeSpec,
    WorktreeStateMachine, dedupe_superseded_check_runs, detect_cache_regression,
    evaluate_hook_exit, resolve_effective_skills, sha256,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed_config(offset: u64) -> Config {
    let seed = 915_000u64.wrapping_add(offset);
    Config {
        cases: 128,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    }
}

fn autonomy_strategy() -> impl Strategy<Value = AutonomyLevel> {
    prop_oneof![
        Just(AutonomyLevel::L0),
        Just(AutonomyLevel::L1),
        Just(AutonomyLevel::L2),
        Just(AutonomyLevel::L3),
    ]
}

fn hook_kind_strategy() -> impl Strategy<Value = HookKind> {
    prop_oneof![
        Just(HookKind::PrePush),
        Just(HookKind::ReferenceTransaction),
        Just(HookKind::PostCheckout),
        Just(HookKind::WorktreeSetup),
        Just(HookKind::CustomConfigHook),
    ]
}

fn git_mutation_strategy() -> impl Strategy<Value = GitMutationKind> {
    prop_oneof![
        Just(GitMutationKind::StatusRead),
        Just(GitMutationKind::CheckoutBranch),
        Just(GitMutationKind::Rebase),
        Just(GitMutationKind::Reset),
        Just(GitMutationKind::Rollback),
        Just(GitMutationKind::Reclaim),
    ]
}

#[derive(Clone, Copy, Debug)]
enum LeaseOp {
    AcquireCommon(u8),
    AcquireWorktree {
        wt_idx: u8,
        slot: WorktreeLeaseSlot,
        level: LeaseLevel,
    },
    Release(usize),
    ReleaseForeign,
    CheckSharedMutation(GitMutationKind),
    ToggleTurn,
}

fn lease_slot_strategy() -> impl Strategy<Value = WorktreeLeaseSlot> {
    prop_oneof![
        Just(WorktreeLeaseSlot::WorkspaceDelete),
        Just(WorktreeLeaseSlot::GitMutate),
        Just(WorktreeLeaseSlot::Terminal),
        Just(WorktreeLeaseSlot::TurnStart),
    ]
}

fn lease_level_strategy() -> impl Strategy<Value = LeaseLevel> {
    prop_oneof![
        Just(LeaseLevel::CheckoutRead),
        Just(LeaseLevel::ExclusiveWrite),
    ]
}

fn lease_op_strategy() -> impl Strategy<Value = LeaseOp> {
    prop_oneof![
        (0u8..2).prop_map(LeaseOp::AcquireCommon),
        (0u8..2, lease_slot_strategy(), lease_level_strategy()).prop_map(
            |(wt_idx, slot, level)| LeaseOp::AcquireWorktree {
                wt_idx,
                slot,
                level,
            }
        ),
        (0usize..8).prop_map(LeaseOp::Release),
        Just(LeaseOp::ReleaseForeign),
        git_mutation_strategy().prop_map(LeaseOp::CheckSharedMutation),
        Just(LeaseOp::ToggleTurn),
    ]
}

#[derive(Clone, Copy, Debug)]
enum McpOp {
    ListTools,
    Call,
    Ready,
    Complete,
    Tick(u64),
    Rss(u64),
    Exit,
}

fn mcp_op_strategy() -> impl Strategy<Value = McpOp> {
    prop_oneof![
        Just(McpOp::ListTools),
        Just(McpOp::Call),
        Just(McpOp::Ready),
        Just(McpOp::Complete),
        (1u64..400_000).prop_map(McpOp::Tick),
        (100u64..1_000_000).prop_map(McpOp::Rss),
        Just(McpOp::Exit),
    ]
}

#[derive(Clone, Copy, Debug)]
enum CheckpointPhaseChoice {
    InFlight,
    Completed,
    Cancelled,
}

fn checkpoint_phase_strategy() -> impl Strategy<Value = CheckpointPhaseChoice> {
    prop_oneof![
        Just(CheckpointPhaseChoice::InFlight),
        Just(CheckpointPhaseChoice::Completed),
        Just(CheckpointPhaseChoice::Cancelled),
    ]
}

proptest! {
    #![proptest_config(fixed_config(1))]
    /// W15-P01: Worktree lifecycle reliably exercises BOTH blocked reclaim AND clean
    /// reclaim (`TombstonedInTrash` -> `MonotonicTimeRegression` -> `complete_reap` ->
    /// `is_terminal`), plus `SharedCheckoutCannotBeReclaimed`.
    #[test]
    fn w15_p01_worktree_reclaim_gates_and_terminal_lifecycle(
        force_clean in any::<bool>(),
        active_turns in 0u32..3,
        pending_writes in 0u32..3,
        lock_procs in 0u32..3,
        unsaved_approvals in 0u32..3,
        is_symlink in any::<bool>(),
        guard_busy in any::<bool>(),
        lease_held in any::<bool>(),
        tombstone_ts in 10u64..10_000,
        reap_delta in 0u64..5_000,
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 101);
        let wt_id = WorktreeId::generate(&mut id_gen);
        let scope = WorkspaceScopeId::from_digest(sha256(b"common-dir-p01"));
        let spec_res = WorktreeSpec::new(
            wt_id,
            scope,
            CheckoutKind::ManagedWorktree,
            "hex/p01",
            None,
        );
        prop_assert!(spec_res.is_ok());
        let Ok(spec) = spec_res else {
            return Ok(());
        };
        let mut fsm = WorktreeStateMachine::new(spec);
        let mut guard = ActiveTurnGuard::new();
        let mut leases = WorktreeLeaseManager::from_id_gen(&mut id_gen);

        let effective_active = if force_clean { 0 } else { active_turns };
        let effective_writes = if force_clean { 0 } else { pending_writes };
        let effective_locks = if force_clean { 0 } else { lock_procs };
        let effective_approvals = if force_clean { 0 } else { unsaved_approvals };
        let effective_symlink = !force_clean && is_symlink;
        let effective_guard_busy = !force_clean && guard_busy;
        let effective_lease_held = !force_clean && lease_held;

        let turn_id = TurnId::generate(&mut id_gen);
        if effective_guard_busy {
            prop_assert!(guard.register_turn(wt_id, CheckoutKind::ManagedWorktree, turn_id).is_ok());
        }
        let mut held_token: Option<LeaseToken> = None;
        if effective_lease_held {
            let tok = leases.acquire(LeaseTarget::Worktree {
                worktree_id: wt_id,
                slot: WorktreeLeaseSlot::Terminal,
                level: LeaseLevel::CheckoutRead,
            });
            prop_assert!(tok.is_ok());
            held_token = tok.ok();
        }

        let precheck = ReclaimPrecheck {
            active_turns: effective_active,
            pending_write_effects: effective_writes,
            lock_holding_subprocesses: effective_locks,
            unsaved_approvals: effective_approvals,
            is_symlink_target: effective_symlink,
        };

        // Must never tombstone from Active
        let active_err = fsm.tombstone_to_trash(&precheck, &guard, &leases, LogicalTime::new(tombstone_ts));
        let rejected_active = matches!(
            active_err,
            Err(ReclaimBlockedReason::InvalidLifecycleTransition {
                current: WorktreeLifecycle::Active,
            })
        );
        prop_assert!(rejected_active, "must reject tombstone from Active");

        prop_assert!(fsm.begin_quiesce().is_ok());

        let expected_failure_count = usize::from(effective_active > 0)
            + usize::from(effective_writes > 0)
            + usize::from(effective_locks > 0)
            + usize::from(effective_approvals > 0)
            + usize::from(effective_symlink)
            + usize::from(effective_guard_busy)
            + usize::from(effective_lease_held);

        let res = fsm.tombstone_to_trash(&precheck, &guard, &leases, LogicalTime::new(tombstone_ts));
        if expected_failure_count > 0 {
            match res {
                Err(ReclaimBlockedReason::GatesFailed { failures }) => {
                    prop_assert_eq!(failures.len(), expected_failure_count);
                    if effective_symlink {
                        prop_assert!(failures.contains(&ReclaimGateFailure::SymlinkTargetRejected));
                    }
                    if effective_guard_busy {
                        let expected_busy = ReclaimGateFailure::ActiveTurnGuardBusy { active_turns: 1 };
                        prop_assert!(failures.contains(&expected_busy));
                    }
                    if effective_lease_held {
                        let expected_lease = ReclaimGateFailure::ConflictingWorktreeLeases { active_leases: 1 };
                        prop_assert!(failures.contains(&expected_lease));
                    }
                }
                other => prop_assert!(false, "expected GatesFailed, got {other:?}"),
            }
            prop_assert_eq!(fsm.lifecycle(), WorktreeLifecycle::Quiescing);
            prop_assert!(fsm.abort_quiesce().is_ok());
            prop_assert_eq!(fsm.lifecycle(), WorktreeLifecycle::Active);

            // Clear all blockers and transition cleanly all the way to terminal Reaped
            if effective_guard_busy {
                prop_assert!(guard.release_turn(wt_id, turn_id).is_ok());
            }
            if let Some(tok) = held_token.take() {
                prop_assert!(leases.release(tok).is_ok());
            }
            prop_assert!(fsm.begin_quiesce().is_ok());
            let clean_res = fsm.tombstone_to_trash(
                &ReclaimPrecheck::default(),
                &guard,
                &leases,
                LogicalTime::new(tombstone_ts),
            );
            prop_assert_eq!(
                clean_res,
                Ok(WorktreeLifecycle::TombstonedInTrash {
                    tombstoned_at: LogicalTime::new(tombstone_ts),
                })
            );
        } else {
            prop_assert_eq!(
                res,
                Ok(WorktreeLifecycle::TombstonedInTrash {
                    tombstoned_at: LogicalTime::new(tombstone_ts),
                })
            );
        }

        // Verify monotonic regression guard + terminal Reaped state on every case
        let reg_res = fsm.complete_reap(LogicalTime::new(tombstone_ts - 1));
        let reg_rejected = matches!(
            reg_res,
            Err(ReclaimBlockedReason::MonotonicTimeRegression { .. })
        );
        prop_assert!(reg_rejected, "reap before tombstone must fail");

        let reap_at = LogicalTime::new(tombstone_ts.saturating_add(reap_delta));
        prop_assert_eq!(
            fsm.complete_reap(reap_at),
            Ok(WorktreeLifecycle::Reaped { reaped_at: reap_at })
        );
        prop_assert!(fsm.is_terminal());
        prop_assert!(fsm.begin_quiesce().is_err());
        prop_assert!(fsm.complete_reap(reap_at).is_err());

        // Primary SharedCheckout can NEVER be tombstoned to trash even when clean
        let shared_wt = WorktreeId::generate(&mut id_gen);
        if let Ok(shared_spec) = WorktreeSpec::new(
            shared_wt,
            scope,
            CheckoutKind::SharedCheckout,
            "main",
            None,
        ) {
            let mut shared_fsm = WorktreeStateMachine::new(shared_spec);
            prop_assert!(shared_fsm.begin_quiesce().is_ok());
            prop_assert_eq!(
                shared_fsm.tombstone_to_trash(
                    &ReclaimPrecheck::default(),
                    &guard,
                    &leases,
                    LogicalTime::new(tombstone_ts),
                ),
                Err(ReclaimBlockedReason::SharedCheckoutCannotBeReclaimed)
            );
        }

        if let Some(tok) = held_token {
            prop_assert!(leases.release(tok).is_ok());
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(2))]
    /// W15-P02: Two-layer lease exclusivity, foreign-token rejection, and SharedCheckout ActiveTurnGuard.
    #[test]
    fn w15_p02_two_layer_leases_and_shared_checkout_turn_guard(
        ops in prop::collection::vec(lease_op_strategy(), 1..40),
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 102);
        let scopes = [
            WorkspaceScopeId::from_digest(sha256(b"scope-0")),
            WorkspaceScopeId::from_digest(sha256(b"scope-1")),
        ];
        let worktrees = [
            WorktreeId::generate(&mut id_gen),
            WorktreeId::generate(&mut id_gen),
        ];

        let mut mgr = WorktreeLeaseManager::from_id_gen(&mut id_gen);
        let mut foreign_mgr = WorktreeLeaseManager::from_id_gen(&mut id_gen);
        prop_assert_ne!(mgr.manager_id(), foreign_mgr.manager_id());
        let mut guard = ActiveTurnGuard::new();
        let mut held_tokens: Vec<LeaseToken> = Vec::new();
        let mut active_turn: Option<TurnId> = None;

        let mut ref_common: BTreeSet<WorkspaceScopeId> = BTreeSet::new();
        let mut ref_wt: BTreeMap<WorktreeId, Vec<(WorktreeLeaseSlot, LeaseLevel)>> = BTreeMap::new();

        for op in ops {
            match op {
                LeaseOp::AcquireCommon(idx) => {
                    let scope = scopes[usize::from(idx)];
                    let res = mgr.acquire(LeaseTarget::CommonDirWrite(scope));
                    if ref_common.contains(&scope) {
                        prop_assert_eq!(res, Err(LeaseError::CommonDirWriteHeld { scope_id: scope }));
                    } else {
                        prop_assert!(res.is_ok());
                        if let Ok(tok) = res {
                            ref_common.insert(scope);
                            held_tokens.push(tok);
                        }
                    }
                }
                LeaseOp::AcquireWorktree { wt_idx, slot, level } => {
                    let wt = worktrees[usize::from(wt_idx)];
                    let target = LeaseTarget::Worktree {
                        worktree_id: wt,
                        slot,
                        level,
                    };
                    let res = mgr.acquire(target);
                    if slot == WorktreeLeaseSlot::WorkspaceDelete && level != LeaseLevel::ExclusiveWrite {
                        prop_assert_eq!(res, Err(LeaseError::InvalidDeleteLeaseLevel));
                        continue;
                    }
                    let existing = ref_wt.get(&wt).map_or(&[][..], Vec::as_slice);
                    let delete_conflict = existing.iter().any(|(s, _)| {
                        *s == WorktreeLeaseSlot::WorkspaceDelete || slot == WorktreeLeaseSlot::WorkspaceDelete
                    });
                    let slot_conflict = existing.iter().any(|(s, l)| {
                        *s == slot && (*l == LeaseLevel::ExclusiveWrite || level == LeaseLevel::ExclusiveWrite)
                    });
                    if delete_conflict {
                        prop_assert_eq!(res, Err(LeaseError::WorkspaceDeleteConflict { worktree_id: wt }));
                    } else if slot_conflict {
                        prop_assert_eq!(res, Err(LeaseError::SlotConflict { worktree_id: wt, slot }));
                    } else {
                        prop_assert!(res.is_ok());
                        if let Ok(tok) = res {
                            ref_wt.entry(wt).or_default().push((slot, level));
                            held_tokens.push(tok);
                        }
                    }
                }
                LeaseOp::Release(idx) => {
                    if !held_tokens.is_empty() {
                        let pos = idx % held_tokens.len();
                        let tok = held_tokens.swap_remove(pos);
                        let target = tok.target();
                        prop_assert!(mgr.release(tok).is_ok());
                        match target {
                            LeaseTarget::CommonDirWrite(s) => {
                                ref_common.remove(&s);
                            }
                            LeaseTarget::Worktree { worktree_id, slot, level } => {
                                if let Some(list) = ref_wt.get_mut(&worktree_id)
                                    && let Some(p) = list.iter().position(|e| *e == (slot, level))
                                {
                                    list.swap_remove(p);
                                }
                            }
                        }
                    }
                }
                LeaseOp::ReleaseForeign => {
                    if let Ok(foreign_tok) = foreign_mgr.acquire(LeaseTarget::CommonDirWrite(scopes[0])) {
                        let rel_res = mgr.release(foreign_tok);
                        let is_unknown = matches!(rel_res, Err(LeaseError::UnknownLeaseToken { .. }));
                        prop_assert!(is_unknown, "foreign token must be rejected");
                    }
                }
                LeaseOp::ToggleTurn => {
                    if let Some(tid) = active_turn.take() {
                        prop_assert!(guard.release_turn(worktrees[0], tid).is_ok());
                    } else {
                        let tid = TurnId::generate(&mut id_gen);
                        prop_assert!(guard.register_turn(worktrees[0], CheckoutKind::SharedCheckout, tid).is_ok());
                        active_turn = Some(tid);
                    }
                }
                LeaseOp::CheckSharedMutation(mutation) => {
                    let res = guard.check_git_mutation(worktrees[0], CheckoutKind::SharedCheckout, mutation);
                    if active_turn.is_some() && mutation.is_destructive() {
                        prop_assert_eq!(res, Err(ActiveTurnGuardError::SharedCheckoutBusy { active_turns: 1 }));
                    } else {
                        prop_assert!(res.is_ok());
                    }
                }
            }
            prop_assert_eq!(mgr.active_lease_count(), held_tokens.len());
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(3))]
    /// W15-P03: QuotaReserveGate isolates accounts, never debits on HTTP 304, enforces
    /// exact 10% integer reserve threshold, and deduplicates superseded check runs.
    #[test]
    fn w15_p03_quota_reserve_isolation_304_and_check_run_dedupe(
        limit in 0u32..50_000,
        rem_a in 0u32..50_000,
        rem_b in 0u32..50_000,
        not_mod_count in 0u8..8,
        attempts in prop::collection::vec((0u8..3, 1u32..8, 1u64..500), 1..20),
    ) {
        let scope_a = AccountScope::new("GitHub.COM", "acct-a");
        let scope_b = AccountScope::new("ghe.internal", "acct-a");
        prop_assert!(scope_a.is_ok() && scope_b.is_ok());
        if let (Ok(scope_a), Ok(scope_b)) = (scope_a, scope_b) {
            prop_assert_ne!(&scope_a, &scope_b);
            let mut gate = QuotaReserveGate::new(DEFAULT_RESERVE_RATIO_BPS);
            let now = LogicalTime::new(100);
            let reset_at = LogicalTime::new(500);
            gate.record_server_quota(scope_a.clone(), limit, rem_a, reset_at, now);
            gate.record_server_quota(scope_b.clone(), limit, rem_b, reset_at, now);

            for _ in 0..not_mod_count {
                gate.record_response(&scope_a, ApiResponseDisposition::NotModified304);
            }
            prop_assert_eq!(gate.snapshot(&scope_a).map(|s| s.remaining), Some(rem_a));
            prop_assert_eq!(gate.snapshot(&scope_b).map(|s| s.remaining), Some(rem_b));

            let bg_a = gate.evaluate_request(&scope_a, RequestPriority::BackgroundPoll, now);
            let expected_below = limit == 0
                || u128::from(rem_a) * 10_000 < u128::from(limit) * u128::from(DEFAULT_RESERVE_RATIO_BPS.as_u16());
            if expected_below {
                let denied_reserve = matches!(
                    bg_a,
                    QuotaGateDecision::Denied(QuotaDenyReason::ReserveThresholdReached { .. })
                );
                prop_assert!(denied_reserve, "expected ReserveThresholdReached");
            } else if rem_a == 0 {
                let denied_exhausted = matches!(
                    bg_a,
                    QuotaGateDecision::Denied(QuotaDenyReason::QuotaExhausted { .. })
                );
                prop_assert!(denied_exhausted, "expected QuotaExhausted");
            } else {
                prop_assert_eq!(bg_a, QuotaGateDecision::Allowed);
            }

            let user_a = gate.evaluate_request(&scope_a, RequestPriority::UserInitiated, now);
            if rem_a == 0 {
                let denied_user = matches!(
                    user_a,
                    QuotaGateDecision::Denied(QuotaDenyReason::QuotaExhausted { .. })
                );
                prop_assert!(denied_user, "expected QuotaExhausted for UserInitiated");
            } else {
                prop_assert_eq!(user_a, QuotaGateDecision::Allowed);
            }

            prop_assert_eq!(
                gate.evaluate_request(&scope_a, RequestPriority::BackgroundPoll, reset_at),
                QuotaGateDecision::Allowed
            );
        }

        let mut samples = Vec::new();
        for (i, (group_idx, attempt, started_ms)) in attempts.into_iter().enumerate() {
            samples.push(CheckRunSample {
                run_id: i as u64 + 1,
                pipeline_id: format!("pipe-{group_idx}"),
                trigger_event: "pull_request".to_owned(),
                check_name: format!("chk-{group_idx}"),
                attempt,
                started_at: LogicalTime::new(started_ms),
                status: if attempt == 1 {
                    CheckRunStatus::Cancelled
                } else {
                    CheckRunStatus::Completed
                },
            });
        }
        let deduped = dedupe_superseded_check_runs(&samples);
        let mut seen = BTreeSet::new();
        for item in &deduped {
            let key = (
                item.pipeline_id.as_str(),
                item.trigger_event.as_str(),
                item.check_name.as_str(),
            );
            prop_assert!(seen.insert(key));
            let max_attempt = samples
                .iter()
                .filter(|s| {
                    s.pipeline_id == item.pipeline_id
                        && s.trigger_event == item.trigger_event
                        && s.check_name == item.check_name
                })
                .map(|s| s.attempt)
                .max();
            prop_assert_eq!(Some(item.attempt), max_attempt);
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(4))]
    /// W15-P04: AutonomyPolicy monotonic narrowing, strict escalation refusal, and
    /// unforgeable paired HumanApproval verification for TrustSuggestion.
    #[test]
    fn w15_p04_autonomy_narrowing_and_paired_human_approval(
        max_tier in autonomy_strategy(),
        session_tier in autonomy_strategy(),
        requested_tier in autonomy_strategy(),
        suggested_tier in autonomy_strategy(),
        clean_streak in 1u32..500,
        use_foreign_issuer in any::<bool>(),
        wrong_digest in any::<bool>(),
        now_ms in 0u64..250,
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 104);
        let mut ent_a = SeededEntropy::from_seed(401);
        let mut ent_b = SeededEntropy::from_seed(402);
        let (auth_a, verifier_a) = HumanApprovalPair::bootstrap(&mut ent_a);
        let (auth_b, _) = HumanApprovalPair::bootstrap(&mut ent_b);
        let bot = BotId::generate(&mut id_gen);

        let mut policy = AutonomyPolicy::new(max_tier, session_tier);
        prop_assert!(policy.effective_level() <= max_tier);
        prop_assert!(policy.effective_level() <= session_tier);

        let narrowed = AutonomyPolicy::delegate_narrowed(policy.effective_level(), requested_tier);
        prop_assert!(narrowed <= policy.effective_level());
        prop_assert!(narrowed <= requested_tier);

        let strict = AutonomyPolicy::try_delegate_strict(policy.effective_level(), requested_tier);
        if requested_tier > policy.effective_level() {
            prop_assert_eq!(
                strict,
                Err(AutonomyError::EscalationDenied {
                    parent: policy.effective_level(),
                    requested: requested_tier,
                })
            );
        } else {
            prop_assert_eq!(strict, Ok(requested_tier));
        }

        let suggestion = TrustSuggestion::new(suggested_tier, clean_streak);
        let issued_digest = if wrong_digest {
            sha256(b"unrelated-action")
        } else {
            suggestion.action_digest()
        };
        let issuer = if use_foreign_issuer { &auth_b } else { &auth_a };
        let permit = issuer.issue_approval(HumanApprovalRequest {
            subject: bot,
            action_digest: issued_digest,
            fencing: None,
            issued_at: LogicalTime::new(50),
            expires_at: LogicalTime::new(150),
        });
        prop_assert!(permit.is_ok());

        if let Ok(permit) = permit {
            let ctx = HumanApprovalVerifyCtx {
                now: LogicalTime::new(now_ms),
                expected_subject: bot,
                expected_action_digest: suggestion.action_digest(),
                expected_fencing: None,
                min_revocation_epoch: 1,
            };
            let before = policy.effective_level();
            let res = policy.apply_trust_suggestion(&suggestion, permit, &verifier_a, &ctx);
            if use_foreign_issuer {
                prop_assert_eq!(res, Err(AutonomyError::ApprovalAuth(AuthError::UntrustedIssuer)));
                prop_assert_eq!(policy.effective_level(), before);
            } else if now_ms < 50 {
                let not_yet = matches!(
                    res,
                    Err(AutonomyError::ApprovalAuth(AuthError::NotYetValid { .. }))
                );
                prop_assert!(not_yet, "expected NotYetValid");
                prop_assert_eq!(policy.effective_level(), before);
            } else if now_ms > 150 {
                let expired = matches!(
                    res,
                    Err(AutonomyError::ApprovalAuth(AuthError::Expired { .. }))
                );
                prop_assert!(expired, "expected Expired");
                prop_assert_eq!(policy.effective_level(), before);
            } else if wrong_digest {
                prop_assert_eq!(res, Err(AutonomyError::ApprovalAuth(AuthError::ScopeMismatch)));
                prop_assert_eq!(policy.effective_level(), before);
            } else {
                prop_assert_eq!(res, Ok(suggested_tier.min(max_tier)));
                prop_assert!(policy.effective_level() <= max_tier);
            }
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(5))]
    /// W15-P05: Push/Setup Hook inventory digest is permutation-invariant, disabled hooks
    /// force `-c core.hooksPath=/dev/null`, and every TOCTOU & temporal boundary fails closed.
    #[test]
    fn w15_p05_push_hook_toctou_fail_closed(
        hooks_enabled in any::<bool>(),
        kind_a in hook_kind_strategy(),
        dev_a in 1u64..1000,
        ino_a in 1u64..100_000,
        body_a in prop::collection::vec(any::<u8>(), 1..32),
        body_b in prop::collection::vec(any::<u8>(), 1..32),
        mutate_mode in 0u8..7,
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 105);
        let mut ent = SeededEntropy::from_seed(501);
        let (authority, verifier) = HumanApprovalPair::bootstrap(&mut ent);
        let bot = BotId::generate(&mut id_gen);

        let h1 = HookSnapshot {
            kind: kind_a,
            relative_label: ".git/hooks/a".to_owned(),
            preview_summary: "hook a".to_owned(),
            identity: FileIdentity {
                device_id: dev_a,
                inode: ino_a,
                sha256: sha256(&body_a),
            },
        };
        let h2 = HookSnapshot {
            kind: HookKind::WorktreeSetup,
            relative_label: ".hex/setup.sh".to_owned(),
            preview_summary: "setup".to_owned(),
            identity: FileIdentity {
                device_id: dev_a.wrapping_add(1),
                inode: ino_a.wrapping_add(1),
                sha256: sha256(&body_b),
            },
        };

        let inv_ab_res = HookInventory::new(vec![h1.clone(), h2.clone()]);
        let inv_ba_res = HookInventory::new(vec![h2.clone(), h1.clone()]);
        prop_assert!(inv_ab_res.is_ok() && inv_ba_res.is_ok());
        let (Ok(inv_ab), Ok(inv_ba)) = (inv_ab_res, inv_ba_res) else {
            return Ok(());
        };
        prop_assert_eq!(inv_ab.combined_digest(), inv_ba.combined_digest());

        let decision = PushHookGate::evaluate_inventory(&inv_ab, hooks_enabled);
        if !hooks_enabled {
            prop_assert_eq!(
                decision,
                HookGateDecision::RunWithHooksDisabled {
                    git_config_arg: "-c core.hooksPath=/dev/null",
                }
            );
        } else {
            let digest = inv_ab.combined_digest();
            prop_assert_eq!(
                decision,
                HookGateDecision::PendingHumanApproval { combined_digest: digest }
            );
            let permit = authority.issue_approval(HumanApprovalRequest {
                subject: bot,
                action_digest: digest,
                fencing: None,
                issued_at: LogicalTime::new(0),
                expires_at: LogicalTime::new(100),
            });
            prop_assert!(permit.is_ok());
            if let Ok(permit) = permit {
                let ctx = HumanApprovalVerifyCtx {
                    now: LogicalTime::new(10),
                    expected_subject: bot,
                    expected_action_digest: digest,
                    expected_fencing: None,
                    min_revocation_epoch: 1,
                };
                let approval = PushHookGate::approve_hooks(&inv_ab, permit, &verifier, &ctx, 50);
                prop_assert!(approval.is_ok());
                if let Ok(approval) = approval {
                    match mutate_mode {
                        0 => {
                            let ok = PushHookGate::verify_before_exec(
                                &approval,
                                &[h2, h1],
                                LogicalTime::new(60),
                            )
                            .is_ok();
                            prop_assert!(ok, "unmodified reversed order must succeed");
                        }
                        1 => {
                            let mut swapped = h1;
                            swapped.identity.device_id = swapped.identity.device_id.wrapping_add(7);
                            let res = PushHookGate::verify_before_exec(&approval, &[swapped, h2], LogicalTime::new(20));
                            let is_dev = matches!(res, Err(HookVerifyError::DeviceMismatch { .. }));
                            prop_assert!(is_dev, "device swap must fail closed");
                        }
                        2 => {
                            let mut swapped = h1;
                            swapped.identity.inode = swapped.identity.inode.wrapping_add(9);
                            let res = PushHookGate::verify_before_exec(&approval, &[swapped, h2], LogicalTime::new(20));
                            let is_ino = matches!(res, Err(HookVerifyError::InodeMismatch { .. }));
                            prop_assert!(is_ino, "inode swap must fail closed");
                        }
                        3 => {
                            let mut swapped = h1;
                            let mut altered = body_a;
                            altered.push(0xFF);
                            swapped.identity.sha256 = sha256(&altered);
                            let res = PushHookGate::verify_before_exec(&approval, &[swapped, h2], LogicalTime::new(20));
                            let is_dig = matches!(res, Err(HookVerifyError::DigestMismatch { .. }));
                            prop_assert!(is_dig, "digest swap must fail closed");
                        }
                        4 => {
                            let res = PushHookGate::verify_before_exec(&approval, &[h1], LogicalTime::new(20));
                            let is_inv = matches!(res, Err(HookVerifyError::InventoryMismatch { .. }));
                            prop_assert!(is_inv, "missing hook must fail closed");
                        }
                        5 => {
                            let res = PushHookGate::verify_before_exec(&approval, &[h1, h2], LogicalTime::new(61));
                            let is_exp = matches!(res, Err(HookVerifyError::ApprovalExpired { .. }));
                            prop_assert!(is_exp, "expired approval must fail closed");
                        }
                        _ => {
                            // Presented before approved_at (10) -> ApprovalNotYetValid
                            let res = PushHookGate::verify_before_exec(&approval, &[h1, h2], LogicalTime::new(9));
                            let is_early = matches!(res, Err(HookVerifyError::ApprovalNotYetValid { .. }));
                            prop_assert!(is_early, "pre-approval timestamp must fail closed");
                        }
                    }
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(6))]
    /// W15-P06: Exact shadow oracle for TriggerScheduler depth ceiling, target-scoped
    /// coalescing (`Coalesced` vs `Enqueued`), duplicate pending `trigger_id` rejection,
    /// and 7-day `replay_ttl_ms` boundary.
    #[test]
    fn w15_p06_trigger_scheduler_depth_replay_and_coalesce(
        events in prop::collection::vec(
            (0u8..6, 0u8..8, 0u8..2, prop::option::of(0u8..2), 0u64..20_000, any::<bool>(), any::<bool>()),
            1..30,
        ),
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 106);
        let sessions = [
            SessionId::generate(&mut id_gen),
            SessionId::generate(&mut id_gen),
        ];
        let root = id_gen.next_uuid_v7();
        let mut scheduler = TriggerScheduler::default();
        let mut now_ms = 1_000u64;

        // Exact shadow oracle state
        let mut ref_replay: BTreeMap<hex_core::ContentDigest, u64> = BTreeMap::new();
        let mut ref_pending_ids: Vec<hex_core::UuidV7> = Vec::new();
        let mut ref_pending_meta: BTreeMap<hex_core::UuidV7, (TriggerTarget, Option<String>, u32)> = BTreeMap::new();
        let mut ref_coalesce: BTreeMap<(TriggerTarget, String), (hex_core::UuidV7, u64)> = BTreeMap::new();

        for (depth, replay_bucket, sess_idx, coalesce_bucket, dt_ms, do_start, reuse_pending_id) in events {
            now_ms = now_ms.saturating_add(dt_ms);
            let now = LogicalTime::new(now_ms);

            if do_start && !ref_pending_ids.is_empty() {
                let id = ref_pending_ids.remove(0);
                let started = scheduler.start_pending(id);
                prop_assert!(started.is_ok());
                if let Some((target, ck, expected_merged)) = ref_pending_meta.remove(&id) {
                    if let Ok(st) = started {
                        prop_assert_eq!(st.merged_count, expected_merged);
                    }
                    if let Some(k) = ck
                        && ref_coalesce.get(&(target, k.clone())).map(|(pid, _)| *pid) == Some(id)
                    {
                        ref_coalesce.remove(&(target, k));
                    }
                }
            }

            let target = TriggerTarget::ExistingSession(sessions[usize::from(sess_idx)]);
            let replay_key = sha256(&[replay_bucket]);
            let trigger_id = if reuse_pending_id && !ref_pending_ids.is_empty() {
                ref_pending_ids[0]
            } else {
                id_gen.next_uuid_v7()
            };
            let coalesce_key = coalesce_bucket.map(|c| format!("ck-{c}"));
            let trigger = Trigger {
                trigger_id,
                root_trigger_id: root,
                source: TriggerSource::Webhook,
                target,
                replay_key,
                coalesce_key: coalesce_key.clone(),
                depth,
                received_at: now,
            };

            let prev_cache_len = scheduler.replay_cache_len();
            let prev_pending = scheduler.pending_count();
            let decision = scheduler.submit(trigger, now);

            if depth > MAX_TRIGGER_DEPTH {
                prop_assert_eq!(
                    decision,
                    TriggerDecision::RejectedDepthExceeded {
                        depth,
                        max_depth: MAX_TRIGGER_DEPTH,
                    }
                );
                prop_assert_eq!(scheduler.replay_cache_len(), prev_cache_len);
                prop_assert_eq!(scheduler.pending_count(), prev_pending);
                continue;
            }

            ref_replay.retain(|_, exp| now_ms < *exp);
            if ref_replay.contains_key(&replay_key) {
                prop_assert_eq!(decision, TriggerDecision::DeduplicatedReplay { replay_key });
                continue;
            }

            if ref_pending_meta.contains_key(&trigger_id) {
                prop_assert_eq!(
                    decision,
                    TriggerDecision::RejectedDuplicateTriggerId { trigger_id }
                );
                prop_assert_eq!(scheduler.replay_cache_len(), ref_replay.len());
                prop_assert_eq!(scheduler.pending_count(), ref_pending_ids.len());
                continue;
            }

            ref_replay.insert(replay_key, now_ms.saturating_add(DEFAULT_REPLAY_TTL_MS));

            let expected_coalesce = coalesce_key.as_ref().and_then(|k| {
                ref_coalesce.get(&(target, k.clone())).and_then(|&(pid, first_ms)| {
                    if now_ms >= first_ms && now_ms.saturating_sub(first_ms) <= DEFAULT_COALESCE_WINDOW_MS {
                        Some(pid)
                    } else {
                        None
                    }
                })
            });

            if let Some(expected_pid) = expected_coalesce {
                if let Some(meta) = ref_pending_meta.get_mut(&expected_pid) {
                    meta.2 = meta.2.saturating_add(1);
                    prop_assert_eq!(
                        decision,
                        TriggerDecision::Coalesced {
                            pending_trigger_id: expected_pid,
                            merged_count: meta.2,
                        }
                    );
                }
            } else {
                prop_assert_eq!(decision, TriggerDecision::Enqueued { trigger_id });
                if let Some(k) = coalesce_key.clone() {
                    ref_coalesce.insert((target, k), (trigger_id, now_ms));
                }
                ref_pending_ids.push(trigger_id);
                ref_pending_meta.insert(trigger_id, (target, coalesce_key, 1));
            }
            prop_assert_eq!(scheduler.pending_count(), ref_pending_ids.len());
        }

        // Explicit 7-day replay_ttl_ms boundary check: TTL-1 deduplicates, exact TTL re-enqueues
        let boundary_key = sha256(b"ttl-boundary-probe");
        let base_ts = now_ms.saturating_add(100_000);
        let first_id = id_gen.next_uuid_v7();
        let make_probe = |tid, ts| Trigger {
            trigger_id: tid,
            root_trigger_id: root,
            source: TriggerSource::Schedule,
            target: TriggerTarget::ExistingSession(sessions[0]),
            replay_key: boundary_key,
            coalesce_key: None,
            depth: 0,
            received_at: LogicalTime::new(ts),
        };
        prop_assert_eq!(
            scheduler.submit(make_probe(first_id, base_ts), LogicalTime::new(base_ts)),
            TriggerDecision::Enqueued { trigger_id: first_id }
        );
        let just_before_expiry = base_ts.saturating_add(DEFAULT_REPLAY_TTL_MS - 1);
        prop_assert_eq!(
            scheduler.submit(
                make_probe(id_gen.next_uuid_v7(), just_before_expiry),
                LogicalTime::new(just_before_expiry),
            ),
            TriggerDecision::DeduplicatedReplay {
                replay_key: boundary_key,
            }
        );
        let at_expiry = base_ts.saturating_add(DEFAULT_REPLAY_TTL_MS);
        let second_id = id_gen.next_uuid_v7();
        prop_assert_eq!(
            scheduler.submit(make_probe(second_id, at_expiry), LogicalTime::new(at_expiry)),
            TriggerDecision::Enqueued {
                trigger_id: second_id,
            }
        );
    }
}

proptest! {
    #![proptest_config(fixed_config(7))]
    /// W15-P07: PromptEnvelope keeps L0/L1/L2 digests invariant under tool shuffling and
    /// L3 volatile mutations, rejects non-monotonic L2 seq, and enforces citation/OSC caps.
    #[test]
    fn w15_p07_prompt_envelope_prefix_stability_and_citation_caps(
        l2_seqs in prop::collection::vec(0u64..12, 1..15),
        volatile_ts in 1u64..100_000,
        term_extra in 0usize..5,
        elem_extra in 0usize..5,
        ann_count in 0usize..55,
        review_extra in 0usize..5,
        raw_osc in ".*",
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 107);
        let tools_fwd = vec![
            ("alpha".to_owned(), sha256(b"t1")),
            ("beta".to_owned(), sha256(b"t2")),
            ("gamma".to_owned(), sha256(b"t3")),
        ];
        let tools_rev = vec![
            ("gamma".to_owned(), sha256(b"t3")),
            ("alpha".to_owned(), sha256(b"t1")),
            ("beta".to_owned(), sha256(b"t2")),
        ];
        let l0_a = L0Frozen::new(SoulRev::new(3), "frozen", tools_fwd);
        let l0_b = L0Frozen::new(SoulRev::new(3), "frozen", tools_rev);
        prop_assert_eq!(l0_a.digest(), l0_b.digest());

        let l1 = L1VersionedMemory::new(
            None,
            vec![(MemoryId::generate(&mut id_gen), Revision::initial(), sha256(b"m"))],
            "mem",
        );
        let mut l2 = L2AppendOnly::new(None);
        let mut hw = 0u64;
        for s in l2_seqs {
            let res = l2.append_entry(AppendOnlyEntry {
                seq: Seq::new(s),
                content_digest: sha256(&s.to_be_bytes()),
                rendered_text: format!("e-{s}"),
            });
            if s > hw {
                prop_assert!(res.is_ok());
                hw = s;
            } else {
                prop_assert_eq!(
                    res,
                    Err(PromptEnvelopeError::NonMonotonicSeq {
                        attempted: Seq::new(s),
                        high_watermark: Seq::new(hw),
                    })
                );
            }
        }

        let env = PromptEnvelope::new(
            l0_a,
            l1,
            l2,
            L3Volatile {
                observed_at: TimestampMs::new(10),
                git_dirty_summary: None,
                quota_warning: None,
                current_user_input: "initial".to_owned(),
                citations: vec![ComposerCitation::Environment {
                    host_id: ExecutionHostId::local_host(),
                    workspace_scope_id: None,
                    trust: PayloadTrust::SystemMetadata,
                }],
            },
        );
        prop_assert!(env.is_ok());
        if let Ok(mut env) = env {
            let before = env.cache_key();
            let replaced = env.replace_volatile(L3Volatile {
                observed_at: TimestampMs::new(volatile_ts),
                git_dirty_summary: Some("dirty".to_owned()),
                quota_warning: Some("warn".to_owned()),
                current_user_input: format!("input-{volatile_ts}"),
                citations: vec![],
            });
            prop_assert!(replaced.is_ok());
            let after = env.cache_key();
            prop_assert_eq!(before, after);
            let reg = detect_cache_regression(&before, &after, 0);
            let is_miss = matches!(reg, CacheRegressionSignal::UnexpectedPrefixCacheMiss { .. });
            prop_assert!(is_miss, "expected UnexpectedPrefixCacheMiss");
        }

        let term = ComposerCitation::Terminal {
            excerpt: "a".repeat(MAX_TERMINAL_CHARS + term_extra),
            truncated: false,
            trust: PayloadTrust::UntrustedOutput,
        };
        prop_assert_eq!(term.validate().is_ok(), term_extra == 0);

        let elem = ComposerCitation::Element {
            selector: "div".to_owned(),
            html_excerpt: "b".repeat(MAX_ELEMENT_HTML_CHARS + elem_extra),
            trust: PayloadTrust::UntrustedWebContent,
        };
        prop_assert_eq!(elem.validate().is_ok(), elem_extra == 0);

        let bad_elem = ComposerCitation::Element {
            selector: "div".to_owned(),
            html_excerpt: "ok".to_owned(),
            trust: PayloadTrust::WorkspaceVerified,
        };
        prop_assert_eq!(
            bad_elem.validate(),
            Err(CitationError::UntrustedWebContentRequired {
                actual: PayloadTrust::WorkspaceVerified,
            })
        );

        let anns = ComposerCitation::PreviewAnnotation {
            annotation_ids: (0..ann_count).map(|i| format!("a{i}")).collect(),
            trust: PayloadTrust::UntrustedWebContent,
        };
        prop_assert_eq!(
            anns.validate().is_ok(),
            (1..=MAX_PREVIEW_ANNOTATIONS).contains(&ann_count)
        );

        let rev = ComposerCitation::ReviewComment {
            comment_id: "c1".to_owned(),
            file_ref: "a.rs".to_owned(),
            diff_excerpt: "c".repeat(MAX_REVIEW_DIFF_CHARS + review_extra),
            trust: PayloadTrust::UntrustedOutput,
        };
        prop_assert_eq!(rev.validate().is_ok(), review_extra == 0);

        let status = ProgramStatusUpdate::from_osc_7501(&raw_osc, LogicalTime::new(10));
        prop_assert!(status.status_text().chars().count() <= MAX_PROGRAM_STATUS_CHARS);
        prop_assert!(!status.status_text().chars().any(char::is_control));
        prop_assert_eq!(status.trust(), PayloadTrust::UntrustedOutput);
        prop_assert!(!status.grants_capabilities());
    }
}

proptest! {
    #![proptest_config(fixed_config(8))]
    /// W15-P08: McpServerFsm preserves lazy Dormant listing, active-call non-reap,
    /// stray completion non-spoofing, idle scale-to-zero, RSS hard trip, paired SecretRef
    /// isolation, and bot/workspace-scoped skill resolution.
    #[test]
    fn w15_p08_mcp_fsm_secret_ref_and_harness_specs(
        ops in prop::collection::vec(mcp_op_strategy(), 1..35),
        exit_code in -2i32..5,
        timed_out in any::<bool>(),
        bot_suppress in any::<bool>(),
    ) {
        let max_rss = 500_000u64;
        let key = McpMultiplexKey {
            server_fingerprint: sha256(b"mcp-p08"),
            workspace_scope_id: None,
        };
        let spec = McpServerSpec {
            name: "p08".to_owned(),
            multiplex_key: key,
            idle_timeout_ms: DEFAULT_MCP_IDLE_TIMEOUT_MS,
            max_rss_bytes: max_rss,
            trip_cooldown_ms: 10_000,
            cached_tool_index: vec![McpToolSummary {
                name: "ping".to_owned(),
                description: "ping".to_owned(),
                schema_digest: sha256(b"ping"),
            }],
        };
        let mut fsm = McpServerFsm::new(spec);
        let mut now_ms = 1_000u64;

        for op in ops {
            match op {
                McpOp::ListTools => {
                    let prev_state = fsm.state();
                    let prev_spawns = fsm.spawn_count();
                    prop_assert_eq!(fsm.list_cached_tools().len(), 1);
                    prop_assert_eq!(fsm.state(), prev_state);
                    prop_assert_eq!(fsm.spawn_count(), prev_spawns);
                }
                McpOp::Call => {
                    let prev = fsm.state();
                    let effects = fsm.step(McpEvent::ToolCallRequested, LogicalTime::new(now_ms));
                    match prev {
                        McpServerState::Dormant => {
                            prop_assert_eq!(effects, vec![McpEffect::SpawnServer { multiplex_key: key }]);
                        }
                        McpServerState::Draining { .. } => {
                            prop_assert_eq!(effects, vec![McpEffect::RejectCall(McpRejectReason::ServerDraining)]);
                        }
                        McpServerState::Tripped { cooldown_until, .. } if LogicalTime::new(now_ms) < cooldown_until => {
                            prop_assert_eq!(
                                effects,
                                vec![McpEffect::RejectCall(McpRejectReason::ServerTripped { cooldown_until })]
                            );
                        }
                        _ => {}
                    }
                }
                McpOp::Ready => {
                    let _ = fsm.step(McpEvent::ServerReady, LogicalTime::new(now_ms));
                }
                McpOp::Complete => {
                    let prev = fsm.state();
                    let _ = fsm.step(McpEvent::ToolCallCompleted, LogicalTime::new(now_ms));
                    // Stray completion when active_calls == 0 must not alter Warm state or last_active_at
                    if let McpServerState::Warm { active_calls: 0, .. } = prev {
                        prop_assert_eq!(fsm.state(), prev);
                    }
                }
                McpOp::Tick(dt) => {
                    now_ms = now_ms.saturating_add(dt);
                    let prev = fsm.state();
                    let effects = fsm.step(McpEvent::Tick, LogicalTime::new(now_ms));
                    if let McpServerState::Warm { active_calls, last_active_at, .. } = prev {
                        if active_calls > 0 {
                            prop_assert!(effects.is_empty());
                            let still_warm = matches!(fsm.state(), McpServerState::Warm { .. });
                            prop_assert!(still_warm, "active_calls > 0 must stay Warm");
                        } else if now_ms.saturating_sub(last_active_at.as_u64()) >= DEFAULT_MCP_IDLE_TIMEOUT_MS {
                            prop_assert_eq!(effects, vec![McpEffect::GracefulShutdown { multiplex_key: key }]);
                            let now_draining = matches!(fsm.state(), McpServerState::Draining { .. });
                            prop_assert!(now_draining, "idle server must enter Draining");
                        }
                    }
                }
                McpOp::Rss(rss) => {
                    let prev = fsm.state();
                    let effects = fsm.step(McpEvent::RssObserved { rss_bytes: rss }, LogicalTime::new(now_ms));
                    let running = matches!(
                        prev,
                        McpServerState::Starting { .. }
                            | McpServerState::Warm { .. }
                            | McpServerState::Draining { .. }
                    );
                    if running && rss > max_rss {
                        prop_assert_eq!(
                            effects,
                            vec![McpEffect::ForceIsolateAndTerminate {
                                multiplex_key: key,
                                reason: McpTripReason::RssLimitExceeded {
                                    observed_bytes: rss,
                                    max_bytes: max_rss,
                                },
                            }]
                        );
                        let now_tripped = matches!(fsm.state(), McpServerState::Tripped { .. });
                        prop_assert!(now_tripped, "RSS overflow must trip server");
                    }
                }
                McpOp::Exit => {
                    let prev = fsm.state();
                    let _ = fsm.step(McpEvent::ProcessExited, LogicalTime::new(now_ms));
                    if matches!(prev, McpServerState::Draining { .. }) {
                        prop_assert_eq!(fsm.state(), McpServerState::Dormant);
                    }
                }
            }
        }

        let mut e1 = SeededEntropy::from_seed(801);
        let mut e2 = SeededEntropy::from_seed(802);
        let (i1, g1) = SecretRefPair::bootstrap(&mut e1);
        let (i2, _) = SecretRefPair::bootstrap(&mut e2);
        if let (Ok(s1), Ok(s2)) = (
            i1.mint(SecretRefScheme::Keychain, "keychain:a"),
            i2.mint(SecretRefScheme::Keychain, "keychain:a"),
        ) {
            prop_assert!(g1.verify_for_last_hop(&s1).is_ok());
            prop_assert_eq!(
                g1.verify_for_last_hop(&s2).err(),
                Some(SecretRefError::UntrustedSecretIssuer)
            );
        }

        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 108);
        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);
        let ws_a = WorkspaceScopeId::from_digest(sha256(b"ws-a"));
        let ws_b = WorkspaceScopeId::from_digest(sha256(b"ws-b"));
        let dig = sha256(b"skill");
        let dig_ws = sha256(b"skill-ws");
        if let (Ok(m_global), Ok(m_ws)) = (
            SkillManifest::new("lint", "run lint", SkillScope::Global, dig, Revision::initial()),
            SkillManifest::new("ws_lint", "ws lint", SkillScope::Workspace(ws_a), dig_ws, Revision::initial()),
        ) {
            let ctx_a = SkillResolutionContext {
                target_bot: Some(bot_a),
                workspace_scope_id: Some(ws_a),
            };
            let ctx_b = SkillResolutionContext {
                target_bot: Some(bot_b),
                workspace_scope_id: Some(ws_b),
            };
            let globals = [
                SkillBinding {
                    target: SkillBindingTarget::Global,
                    skill_name: "lint".to_owned(),
                    content_digest: dig,
                    enabled: true,
                },
                SkillBinding {
                    target: SkillBindingTarget::Global,
                    skill_name: "ws_lint".to_owned(),
                    content_digest: dig_ws,
                    enabled: true,
                },
            ];
            let bot_bindings = [SkillBinding {
                target: SkillBindingTarget::Bot(bot_a),
                skill_name: "lint".to_owned(),
                content_digest: dig,
                enabled: !bot_suppress,
            }];
            let manifests = [m_global, m_ws];
            let eff_a = resolve_effective_skills(&ctx_a, &globals, &bot_bindings, &manifests);
            prop_assert_eq!(eff_a.iter().any(|e| e.skill_name == "lint"), !bot_suppress);
            prop_assert!(eff_a.iter().any(|e| e.skill_name == "ws_lint"));

            // Bot(A) suppression NEVER affects Bot(B), and ws_a manifest NEVER leaks to ws_b
            let eff_b = resolve_effective_skills(&ctx_b, &globals, &bot_bindings, &manifests);
            prop_assert!(eff_b.iter().any(|e| e.skill_name == "lint"));
            prop_assert!(!eff_b.iter().any(|e| e.skill_name == "ws_lint"));
        }

        let verdict = evaluate_hook_exit(exit_code, timed_out, HookExitPolicy::FailClosed);
        if timed_out {
            prop_assert_eq!(verdict, HookExitVerdict::FailClosedTimeout);
        } else if exit_code == 0 {
            prop_assert_eq!(verdict, HookExitVerdict::Allow);
        } else if exit_code == 2 {
            prop_assert_eq!(verdict, HookExitVerdict::BlockWithFeedback { exit_code: 2 });
        } else {
            prop_assert_eq!(verdict, HookExitVerdict::FailClosed { exit_code });
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(9))]
    /// W15-P09: Exact 2.5x SQLite snapshot precheck, signature- and timeout-gated
    /// UpgradeFsm, and strict fail-closed RecoveryReducer precedence.
    #[test]
    fn w15_p09_snapshot_precheck_upgrade_fsm_and_recovery_precedence(
        main_db_bytes in 0u64..10_000_000,
        available_disk_bytes in 0u64..30_000_000,
        old_stopped in any::<bool>(),
        sig_valid in any::<bool>(),
        digest_valid in any::<bool>(),
        gate_ready in any::<bool>(),
        commit_delay_ms in 10u64..2_000,
        phase_choice in checkpoint_phase_strategy(),
        attempt_count in 0u8..5,
        max_attempts in 0u8..5,
        unknown_write in any::<bool>(),
        pending_approval in any::<bool>(),
        user_cancelled in any::<bool>(),
        idempotent_safe in any::<bool>(),
    ) {
        let main_h = sha256(b"main-p09");
        let manifest = SqliteSnapshotManifest {
            main_db_bytes,
            main_sha256: main_h,
            wal_sha256: None,
            shm_sha256: None,
        };
        let observed = SnapshotObservedFiles {
            old_daemon_stopped: old_stopped,
            available_disk_bytes,
            main_sha256: main_h,
            wal_sha256: None,
            shm_sha256: None,
        };
        let precheck = SnapshotPrecheck::verify(&manifest, &observed);
        if !old_stopped {
            prop_assert_eq!(
                precheck.as_ref().err(),
                Some(&SnapshotPrecheckError::OldDaemonStillRunning)
            );
        } else if main_db_bytes == 0 {
            prop_assert_eq!(
                precheck.as_ref().err(),
                Some(&SnapshotPrecheckError::EmptyMainDatabase)
            );
        } else if u128::from(available_disk_bytes) * 2 < u128::from(main_db_bytes) * 5 {
            let insufficient = matches!(
                precheck.as_ref(),
                Err(SnapshotPrecheckError::InsufficientDiskSpace { .. })
            );
            prop_assert!(insufficient, "expected InsufficientDiskSpace");
        } else {
            prop_assert!(precheck.is_ok());
        }

        if let Ok(mut fsm) = UpgradeFsm::new("1.0.0", 1_000) {
            let began = fsm.step(
                UpgradeEvent::BeginDownload { target_version: "2.0.0".to_owned() },
                LogicalTime::new(10),
            );
            prop_assert!(began.is_ok());
            let after_verify = fsm.step(
                UpgradeEvent::DownloadVerified {
                    binary_digest: sha256(b"bin-2.0.0"),
                    ed25519_signature_valid: sig_valid,
                    digest_matches: digest_valid,
                },
                LogicalTime::new(20),
            );
            prop_assert!(after_verify.is_ok());
            if !sig_valid {
                let rolled = matches!(
                    fsm.phase(),
                    UpgradePhase::RolledBack { reason: UpgradeRollbackReason::SignatureInvalid, .. }
                );
                prop_assert!(rolled, "invalid signature must roll back");
                prop_assert_eq!(fsm.current_version(), "1.0.0");
            } else if !digest_valid {
                let rolled = matches!(
                    fsm.phase(),
                    UpgradePhase::RolledBack { reason: UpgradeRollbackReason::DigestMismatch, .. }
                );
                prop_assert!(rolled, "digest mismatch must roll back");
                prop_assert_eq!(fsm.current_version(), "1.0.0");
            } else if let Ok(proof) = precheck {
                let started = fsm.step(
                    UpgradeEvent::StartTrial { precheck_proof: proof },
                    LogicalTime::new(30),
                );
                prop_assert!(started.is_ok());
                if gate_ready {
                    prop_assert!(fsm.step(UpgradeEvent::ActivationGateReady, LogicalTime::new(40)).is_ok());
                }
                let commit_ts = 30u64.saturating_add(commit_delay_ms);
                let commit_res = fsm.step(UpgradeEvent::Commit, LogicalTime::new(commit_ts));
                if commit_delay_ms >= 1_000 {
                    // Timeout enforced on Commit even without preceding Tick
                    prop_assert!(commit_res.is_ok());
                    let timed_out = matches!(
                        fsm.phase(),
                        UpgradePhase::RolledBack { reason: UpgradeRollbackReason::TrialTimedOut { .. }, .. }
                    );
                    prop_assert!(timed_out, "commit past trial timeout must roll back");
                    prop_assert_eq!(fsm.current_version(), "1.0.0");
                } else if gate_ready {
                    prop_assert!(commit_res.is_ok());
                    prop_assert_eq!(fsm.current_version(), "2.0.0");
                } else {
                    prop_assert_eq!(commit_res, Err(UpgradeError::ActivationGateNotReady));
                    prop_assert_eq!(fsm.current_version(), "1.0.0");
                }
            }
        }

        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 109);
        let cp = ResumeCheckpoint {
            session_id: SessionId::generate(&mut id_gen),
            turn_id: TurnId::generate(&mut id_gen),
            command_id: id_gen.next_uuid_v7(),
            attempt_count,
            max_recovery_attempts: max_attempts,
            phase: match phase_choice {
                CheckpointPhaseChoice::InFlight => CheckpointPhase::InFlight,
                CheckpointPhaseChoice::Completed => CheckpointPhase::Completed,
                CheckpointPhaseChoice::Cancelled => CheckpointPhase::Cancelled,
            },
            has_unknown_external_write: unknown_write,
            has_pending_human_approval: pending_approval,
            user_cancelled,
            idempotent_safe,
        };
        let mut reducer = RecoveryReducer::new();
        let action = reducer.evaluate(&cp);
        if user_cancelled || cp.phase != CheckpointPhase::InFlight {
            prop_assert_eq!(action, RecoveryAction::NoOpAlreadyTerminal);
        } else if unknown_write || pending_approval || !idempotent_safe {
            let mut expected_reasons = Vec::new();
            if unknown_write {
                expected_reasons.push(HumanReviewReason::UnknownExternalWrite);
            }
            if pending_approval {
                expected_reasons.push(HumanReviewReason::PendingHumanApproval);
            }
            if !idempotent_safe {
                expected_reasons.push(HumanReviewReason::NonIdempotentOperation);
            }
            prop_assert_eq!(action, RecoveryAction::RequireHumanReview { reasons: expected_reasons });
        } else if max_attempts == 0 || attempt_count >= max_attempts {
            prop_assert_eq!(
                action,
                RecoveryAction::HaltMaxAttempts {
                    attempts: attempt_count,
                    max_attempts,
                }
            );
        } else {
            prop_assert_eq!(
                action,
                RecoveryAction::AutoResume {
                    next_attempt: attempt_count + 1,
                }
            );
        }
        prop_assert_eq!(reducer.evaluate(&cp), RecoveryAction::DeduplicatedCommand);
    }
}
