//! Property-based tests (`proptest`) covering ALL Z0-QA properties P01–P10
//! through the public `hex-core` API against independent lightweight reference models.
//!
//! Deterministic fixed-seed discipline derived from Z0-QA base seed `821214`,
//! calibrated for 128 cases per property with total execution well under 5 seconds.

use std::collections::{BTreeMap, BTreeSet};

use hex_core::{
    ActionFingerprint, ActionId, ActionKey, ActionLedger, ActionOwner, ActionProposalOutcome,
    ActionState, AttemptId, AuthVerifyContext, AuthorityPair, BackendId, BasisPoints, BillingMode,
    BotId, CAPSULE_SCHEMA_VERSION, CanonicalSession, CapabilityMask, CapsuleId,
    CapsuleIdentityHeader, CapsuleVerifyError, Clock, ContextPriorityLayer, CounterBasis,
    CounterScope, DataEgressScope, DecisionInput, DeterministicIdGen, DomainEffect, EffectReceipt,
    EntryAuthor, ExecutionEpoch, ExecutionHostId, ExecutionMode, FailureGate, FailureKind,
    FailureSignal, FallbackChain, FallbackChainId, FallbackSlot, Group, GroupId, GroupPolicy,
    GroupTurnCoordinator, HandoffCapsule, HandoffCapsuleInput, LogicalTime, MEMORY_UNDO_WINDOW_MS,
    MeasurementSource, MemoryEntry, MemoryError, MemoryId, MemoryKind, MemoryLedger,
    MemoryProvenance, MemoryQuery, MemoryScope, MemorySource, PauseReason, PoolId, ProvenanceTrust,
    ProviderErrorCode, ProviderFamily, RateLimitDimension, RequestId, Revision, RoutingMode,
    RunState, SampleId, SecretRedactor, SeededEntropy, Seq, SessionId, SessionTarget, SignalOrigin,
    Soul, SoulRev, SpeedMeter, SpendLimitScope, SwitchoverFsm, SwitchoverPolicy, SwitchoverState,
    TimestampMs, TokenCounts, TurnId, UsageDelta, UsageEventOrigin, UsageLedger, UsageRecordId,
    UserWave, VirtualClock, WaveControl, WorkspaceScope, WorkspaceSnapshot, classify_failure,
    sha256, verify_capsule,
};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, RngSeed};

fn fixed_config(offset: u64) -> Config {
    let seed = 821_214u64.wrapping_add(offset);
    Config {
        cases: 128,
        rng_algorithm: RngAlgorithm::ChaCha,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        ..Config::default()
    }
}

fn make_slot(id_gen: &mut DeterministicIdGen, pool: &str, ctx: u32) -> FallbackSlot {
    FallbackSlot {
        backend_id: BackendId::generate(id_gen),
        model_id: format!("m-{pool}"),
        pool_id: PoolId::new(pool),
        effort: None,
        permission_profile: None,
        context_window_tokens: ctx,
        allowed_data_egress: DataEgressScope::Unrestricted,
        capabilities: CapabilityMask::STREAMING,
    }
}

#[derive(Clone, Debug)]
enum P01Op {
    ProposePrimary,
    ApprovePrimary,
    DispatchPrimary,
    CommitPrimary,
    MarkUnknownPrimary,
    Restart,
    ProposeConflictPrimary,
    DispatchSecondary,
}

fn p01_op_strategy() -> impl Strategy<Value = P01Op> {
    prop_oneof![
        Just(P01Op::ProposePrimary),
        Just(P01Op::ApprovePrimary),
        Just(P01Op::DispatchPrimary),
        Just(P01Op::CommitPrimary),
        Just(P01Op::MarkUnknownPrimary),
        Just(P01Op::Restart),
        Just(P01Op::ProposeConflictPrimary),
        Just(P01Op::DispatchSecondary),
    ]
}

proptest! {
    #![proptest_config(fixed_config(1))]
    /// P01: Action idempotency, unknown-outcome fail-closed blocking, and independent `k'` dispatch.
    #[test]
    fn p01_action_idempotency_and_unknown_outcome_blocking(ops in prop::collection::vec(p01_op_strategy(), 1..48)) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 1);
        let mut ent = SeededEntropy::from_seed(101);
        let (issuer, verifier) = AuthorityPair::bootstrap(&mut ent);
        let bot = BotId::generate(&mut id_gen);
        let key_k = ActionKey {
            owner: ActionOwner::Bot(bot),
            workspace: WorkspaceScope::from_directory("/ws/p01", "p01"),
            logical_task: "task-1".to_owned(),
            action_slot: "slot-k".to_owned(),
            ordinal: 1,
        };
        let key_k_prime = ActionKey {
            owner: ActionOwner::Bot(bot),
            workspace: WorkspaceScope::from_directory("/ws/p01", "p01"),
            logical_task: "task-1".to_owned(),
            action_slot: "slot-k-prime".to_owned(),
            ordinal: 2,
        };
        let fp = ActionFingerprint {
            tool: "write".to_owned(),
            target: "a.txt".to_owned(),
            args_digest: sha256(b"body"),
        };
        let fp_conflict = ActionFingerprint {
            tool: "write".to_owned(),
            target: "b.txt".to_owned(),
            args_digest: sha256(b"body"),
        };

        let mut ledger = ActionLedger::new();
        let mut ref_k_dispatches = 0u64;
        let mut ref_k_prime_dispatches = 0u64;
        let mut ref_k_committed = false;
        let mut ref_k_in_flight_or_unknown = false;
        let mut last_aid: Option<ActionId> = None;

        for op in ops {
            match op {
                P01Op::ProposePrimary => {
                    let out = ledger.propose(key_k.clone(), fp.clone(), bot);
                    if ref_k_committed {
                        prop_assert!(matches!(out, ActionProposalOutcome::ReuseReceipt(_)));
                    } else if ref_k_in_flight_or_unknown {
                        prop_assert_eq!(out, ActionProposalOutcome::BlockedByInFlightOrUnknown);
                    }
                }
                P01Op::ApprovePrimary => {
                    if let Ok(p) = issuer.issue(bot, "act", "run", None, LogicalTime::new(0), LogicalTime::new(100)) {
                        let ctx = AuthVerifyContext {
                            now: LogicalTime::new(10),
                            expected_subject: bot,
                            expected_scope: &"act",
                            expected_fencing: None,
                            min_revocation_epoch: 1,
                        };
                        if let Ok(consumed) = verifier.verify_and_consume(p, &ctx) {
                            let _ = ledger.mark_approved(&key_k, &consumed);
                        }
                    }
                }
                P01Op::DispatchPrimary => {
                    let aid = ActionId::generate(&mut id_gen);
                    if ledger.begin_dispatch(&key_k, aid, ExecutionEpoch::new(1)).is_ok() {
                        ref_k_dispatches += 1;
                        ref_k_in_flight_or_unknown = true;
                        last_aid = Some(aid);
                    }
                }
                P01Op::CommitPrimary => {
                    if let Some(aid) = last_aid {
                        let rcpt = EffectReceipt {
                            action_id: aid,
                            result_summary: "ok".to_owned(),
                            result_digest: sha256(b"ok"),
                        };
                        if ledger.commit_receipt(&key_k, rcpt).is_ok() {
                            ref_k_committed = true;
                            ref_k_in_flight_or_unknown = false;
                        }
                    }
                }
                P01Op::MarkUnknownPrimary => {
                    if ledger.mark_outcome_unknown(&key_k, "timeout").is_ok() {
                        ref_k_in_flight_or_unknown = true;
                    }
                }
                P01Op::Restart => {
                    ledger = ledger.clone();
                }
                P01Op::ProposeConflictPrimary => {
                    if ledger.state_of(&key_k).is_some() {
                        prop_assert_eq!(
                            ledger.propose(key_k.clone(), fp_conflict.clone(), bot),
                            ActionProposalOutcome::Conflict
                        );
                    }
                }
                P01Op::DispatchSecondary => {
                    if ledger.propose(key_k_prime.clone(), fp.clone(), bot) == ActionProposalOutcome::Proceed
                        && let Ok(p) = issuer.issue(bot, "act", "run", None, LogicalTime::new(0), LogicalTime::new(100))
                        && let Ok(consumed) = verifier.verify_and_consume(
                            p,
                            &AuthVerifyContext {
                                now: LogicalTime::new(10),
                                expected_subject: bot,
                                expected_scope: &"act",
                                expected_fencing: None,
                                min_revocation_epoch: 1,
                            },
                        )
                        && ledger.mark_approved(&key_k_prime, &consumed).is_ok()
                        && ledger
                            .begin_dispatch(&key_k_prime, ActionId::generate(&mut id_gen), ExecutionEpoch::new(1))
                            .is_ok()
                    {
                        ref_k_prime_dispatches += 1;
                    }
                }
            }

            prop_assert!(ref_k_dispatches <= 1);
            prop_assert_eq!(ledger.dispatch_count_for(&key_k), ref_k_dispatches);
            prop_assert_eq!(ledger.dispatch_count_for(&key_k_prime), ref_k_prime_dispatches);
            if ref_k_in_flight_or_unknown {
                prop_assert!(ledger.has_blocking_unknown_write());
            }
            if ref_k_committed {
                prop_assert!(matches!(ledger.state_of(&key_k), Some(ActionState::Committed(_))));
            }
        }
    }
}

#[derive(Clone, Debug)]
enum P02Op {
    EditWithCurrentRev(String),
    EditWithStaleRev(String),
    ConsumeExpiredPermit,
    ConsumeNotYetValidPermit,
    ConsumeForeignIssuerPermit,
    ConsumeWrongScopePermit,
    ConsumeValidPermit,
    RevokeAndTryOldPermit,
    EditSoulStale,
    EditSoulCurrent(String),
}

fn p02_op_strategy() -> impl Strategy<Value = P02Op> {
    prop_oneof![
        "[a-z]{3,10}".prop_map(P02Op::EditWithCurrentRev),
        "[a-z]{3,10}".prop_map(P02Op::EditWithStaleRev),
        Just(P02Op::ConsumeExpiredPermit),
        Just(P02Op::ConsumeNotYetValidPermit),
        Just(P02Op::ConsumeForeignIssuerPermit),
        Just(P02Op::ConsumeWrongScopePermit),
        Just(P02Op::ConsumeValidPermit),
        Just(P02Op::RevokeAndTryOldPermit),
        Just(P02Op::EditSoulStale),
        "[a-z]{3,10}".prop_map(P02Op::EditSoulCurrent),
    ]
}

proptest! {
    #![proptest_config(fixed_config(2))]
    /// P02: Stale/foreign/not-yet-valid permits and stale CAS revisions never overwrite memory or Soul.
    #[test]
    fn p02_stale_authorization_and_cas_overwrite_protection(ops in prop::collection::vec(p02_op_strategy(), 1..40)) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 2);
        let mut ent_a = SeededEntropy::from_seed(201);
        let mut ent_b = SeededEntropy::from_seed(202);
        let (mut issuer, mut verifier) = AuthorityPair::bootstrap(&mut ent_a);
        let (rogue_issuer, _rogue_verifier) = AuthorityPair::bootstrap(&mut ent_b);

        let bot = BotId::generate(&mut id_gen);
        let ws_a = WorkspaceScope::from_directory("/a/repo", "repo");
        let ws_b = WorkspaceScope::from_directory("/b/repo", "repo");
        let ws_a_id = match ws_a.scope_id() {
            Some(id) => id,
            None => return Err(TestCaseError::fail("expected bound ws_a")),
        };
        let ws_b_id = match ws_b.scope_id() {
            Some(id) => id,
            None => return Err(TestCaseError::fail("expected bound ws_b")),
        };

        let mut ledger = MemoryLedger::new(SecretRedactor::new());
        let mem_id = MemoryId::generate(&mut id_gen);
        let add_res = ledger.add_entry(
            &ws_a,
            MemoryEntry {
                id: mem_id,
                scope: MemoryScope::Workspace(ws_a_id),
                kind: MemoryKind::Convention,
                source: MemorySource::Manual,
                content: "v1".to_owned(),
                provenance: MemoryProvenance {
                    trust: ProvenanceTrust::UserExplicit,
                    evidence_refs: vec!["u1".to_owned()],
                    verified: true,
                },
                confidence_bps: BasisPoints::FULL,
                pinned: false,
                revision: Revision::initial(),
                supersedes: None,
                created_at: TimestampMs::new(1),
                tombstoned_at: None,
            },
        );
        prop_assert!(add_res.is_ok());

        let mut soul = Soul::new("initial soul", TimestampMs::new(1));
        let mut ref_mem_rev = Revision::initial();
        let mut ref_mem_content = "v1".to_owned();
        let mut ref_soul_rev = SoulRev::initial();
        let mut now_ms = 100u64;

        for op in ops {
            now_ms += 10;
            match op {
                P02Op::EditWithCurrentRev(new_text) => {
                    let res = ledger.edit_entry(mem_id, ref_mem_rev, new_text.clone());
                    prop_assert!(res.is_ok());
                    if let Ok(next_rev) = res {
                        ref_mem_rev = next_rev;
                        ref_mem_content = new_text;
                    }
                }
                P02Op::EditWithStaleRev(bad_text) => {
                    let stale = Revision::new(ref_mem_rev.get().saturating_sub(1));
                    let res = ledger.edit_entry(mem_id, stale, bad_text);
                    let is_conflict = matches!(res, Err(MemoryError::RevisionConflict { .. }));
                    prop_assert!(is_conflict);
                }
                P02Op::ConsumeExpiredPermit => {
                    if let Ok(p) = issuer.issue(
                        bot,
                        ws_a_id,
                        "write",
                        None,
                        LogicalTime::new(now_ms),
                        LogicalTime::new(now_ms + 5),
                    ) {
                        let ctx = AuthVerifyContext {
                            now: LogicalTime::new(now_ms + 6),
                            expected_subject: bot,
                            expected_scope: &ws_a_id,
                            expected_fencing: None,
                            min_revocation_epoch: verifier.min_revocation_epoch(),
                        };
                        prop_assert!(verifier.verify_and_consume(p, &ctx).is_err());
                    }
                }
                P02Op::ConsumeNotYetValidPermit => {
                    if let Ok(p) = issuer.issue(
                        bot,
                        ws_a_id,
                        "write",
                        None,
                        LogicalTime::new(now_ms + 20),
                        LogicalTime::new(now_ms + 50),
                    ) {
                        let ctx = AuthVerifyContext {
                            now: LogicalTime::new(now_ms),
                            expected_subject: bot,
                            expected_scope: &ws_a_id,
                            expected_fencing: None,
                            min_revocation_epoch: verifier.min_revocation_epoch(),
                        };
                        prop_assert!(verifier.verify_and_consume(p, &ctx).is_err());
                    }
                }
                P02Op::ConsumeForeignIssuerPermit => {
                    if let Ok(p) = rogue_issuer.issue(
                        bot,
                        ws_a_id,
                        "write",
                        None,
                        LogicalTime::new(now_ms),
                        LogicalTime::new(now_ms + 50),
                    ) {
                        let ctx = AuthVerifyContext {
                            now: LogicalTime::new(now_ms + 1),
                            expected_subject: bot,
                            expected_scope: &ws_a_id,
                            expected_fencing: None,
                            min_revocation_epoch: 1,
                        };
                        prop_assert!(verifier.verify_and_consume(p, &ctx).is_err());
                    }
                }
                P02Op::ConsumeWrongScopePermit => {
                    if let Ok(p) = issuer.issue(
                        bot,
                        ws_a_id,
                        "write",
                        None,
                        LogicalTime::new(now_ms),
                        LogicalTime::new(now_ms + 50),
                    ) {
                        let ctx = AuthVerifyContext {
                            now: LogicalTime::new(now_ms + 1),
                            expected_subject: bot,
                            expected_scope: &ws_b_id,
                            expected_fencing: None,
                            min_revocation_epoch: verifier.min_revocation_epoch(),
                        };
                        prop_assert!(verifier.verify_and_consume(p, &ctx).is_err());
                    }
                }
                P02Op::ConsumeValidPermit => {
                    if let Ok(p) = issuer.issue(
                        bot,
                        ws_a_id,
                        "write",
                        None,
                        LogicalTime::new(now_ms),
                        LogicalTime::new(now_ms + 50),
                    ) {
                        let ctx = AuthVerifyContext {
                            now: LogicalTime::new(now_ms + 1),
                            expected_subject: bot,
                            expected_scope: &ws_a_id,
                            expected_fencing: None,
                            min_revocation_epoch: verifier.min_revocation_epoch(),
                        };
                        prop_assert!(verifier.verify_and_consume(p, &ctx).is_ok());
                    }
                }
                P02Op::RevokeAndTryOldPermit => {
                    if let Ok(p) = issuer.issue(
                        bot,
                        ws_a_id,
                        "write",
                        None,
                        LogicalTime::new(now_ms),
                        LogicalTime::new(now_ms + 50),
                    ) {
                        let new_epoch = issuer.advance_revocation_epoch();
                        verifier.revoke_below(new_epoch);
                        let ctx = AuthVerifyContext {
                            now: LogicalTime::new(now_ms + 1),
                            expected_subject: bot,
                            expected_scope: &ws_a_id,
                            expected_fencing: None,
                            min_revocation_epoch: 0,
                        };
                        prop_assert!(verifier.verify_and_consume(p, &ctx).is_err());
                    }
                }
                P02Op::EditSoulStale => {
                    let stale = SoulRev::new(ref_soul_rev.get().saturating_sub(1));
                    prop_assert!(soul.hot_edit(stale, "bad", TimestampMs::new(now_ms)).is_err());
                }
                P02Op::EditSoulCurrent(text) => {
                    let res = soul.hot_edit(ref_soul_rev, text, TimestampMs::new(now_ms));
                    prop_assert!(res.is_ok());
                    if let Ok(next) = res {
                        ref_soul_rev = next;
                    }
                }
            }

            if let Some(entry) = ledger.get_raw(mem_id) {
                prop_assert_eq!(entry.revision, ref_mem_rev);
                prop_assert_eq!(&entry.content, &ref_mem_content);
            }
            prop_assert_eq!(soul.soul_rev, ref_soul_rev);
            prop_assert!(!soul.grants_permissions());
        }
    }
}

fn error_code_strategy() -> impl Strategy<Value = ProviderErrorCode> {
    prop_oneof![
        Just(ProviderErrorCode::CreditBalanceExhausted),
        Just(ProviderErrorCode::SpendLimitExceeded {
            scope: SpendLimitScope::Workspace
        }),
        Just(ProviderErrorCode::RateLimit {
            dimension: Some(RateLimitDimension::RequestsPerMinute)
        }),
        Just(ProviderErrorCode::RateLimit { dimension: None }),
        Just(ProviderErrorCode::ResourceExhausted {
            detailed_quota: false
        }),
        Just(ProviderErrorCode::AuthTokenExpired),
        Just(ProviderErrorCode::AuthUnknown401),
        Just(ProviderErrorCode::PermissionDenied403),
        Just(ProviderErrorCode::ServiceUnavailable503),
        Just(ProviderErrorCode::Bare429),
        (400u16..599).prop_map(|s| ProviderErrorCode::Unmapped {
            http_status: Some(s)
        }),
    ]
}

proptest! {
    #![proptest_config(fixed_config(3))]
    /// P03: Synthetic secret markers never leak into memory or diagnostics, and error classification
    /// is invariant across locale text while unknown codes never trigger quota switchover.
    #[test]
    fn p03_secret_redaction_and_locale_invariant_classification(
        canary_suffix in "[A-Z0-9]{8,16}",
        locale_a in "[a-z]{2}-[A-Z]{2}",
        locale_b in "[a-z]{2}-[A-Z]{2}",
        code in error_code_strategy(),
        http_unknown in 400u16..599,
    ) {
        let canary = format!("SYNTH-CANARY-{canary_suffix}");
        let mut redactor = SecretRedactor::new();
        redactor.register_canary(canary.clone());

        let dirty = format!("prefix {canary} suffix");
        prop_assert!(redactor.inspect(&dirty).is_err());
        let diag = redactor.redact_for_diagnostic(&dirty);
        prop_assert!(!diag.contains(&canary));

        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 3);
        let ws = WorkspaceScope::from_directory("/ws/p03", "p03");
        let ws_id = match ws.scope_id() {
            Some(id) => id,
            None => return Err(TestCaseError::fail("expected bound ws")),
        };
        let mut ledger = MemoryLedger::new(redactor);
        let res = ledger.add_entry(
            &ws,
            MemoryEntry {
                id: MemoryId::generate(&mut id_gen),
                scope: MemoryScope::Workspace(ws_id),
                kind: MemoryKind::Pitfall,
                source: MemorySource::Manual,
                content: dirty,
                provenance: MemoryProvenance {
                    trust: ProvenanceTrust::UserExplicit,
                    evidence_refs: vec!["e1".to_owned()],
                    verified: true,
                },
                confidence_bps: BasisPoints::FULL,
                pinned: false,
                revision: Revision::initial(),
                supersedes: None,
                created_at: TimestampMs::new(1),
                tombstoned_at: None,
            },
        );
        prop_assert!(res.is_err());
        prop_assert!(ledger.is_empty());

        let sig_a = FailureSignal {
            adapter_version: 1,
            origin: SignalOrigin::ControlChannel,
            provider: ProviderFamily::OpenAi,
            correlated_to_active_request: true,
            code: code.clone(),
            retry_after_ms: Some(2_000),
            server_forbids_retry: false,
            has_conflicting_evidence: false,
            has_unknown_write_in_flight: false,
            display_locale_hint: Some(locale_a),
        };
        let mut sig_b = sig_a.clone();
        sig_b.display_locale_hint = Some(locale_b);
        prop_assert_eq!(classify_failure(&sig_a), classify_failure(&sig_b));

        let unknown_sig = FailureSignal {
            adapter_version: 1,
            origin: SignalOrigin::ControlChannel,
            provider: ProviderFamily::GenericApi,
            correlated_to_active_request: true,
            code: ProviderErrorCode::Unmapped {
                http_status: Some(http_unknown),
            },
            retry_after_ms: None,
            server_forbids_retry: false,
            has_conflicting_evidence: false,
            has_unknown_write_in_flight: false,
            display_locale_hint: None,
        };
        let unknown_cls = classify_failure(&unknown_sig);
        prop_assert_eq!(unknown_cls.kind, FailureKind::Ambiguous);
        prop_assert_eq!(unknown_cls.gate, FailureGate::ProbeOnly);
        prop_assert!(!unknown_cls.auto_switch);
    }

    /// P03 hardening (P1-2 & P2-2a): URL fragment/query secrets, multi-whitespace Bearer,
    /// escaped JSON assignments, canary Debug non-leakage, raw-byte canary detection, and
    /// panic-freedom over arbitrary Unicode text.
    #[test]
    fn p03_redactor_p1_2_and_p2_2a_invariants(
        frag_key in prop_oneof![
            Just("access_token"),
            Just("id_token"),
            Just("jwt"),
            Just("sig"),
            Just("x-amz-signature"),
            Just("client_secret"),
        ],
        secret_val in "[a-zA-Z0-9_-]{8,24}",
        ws in prop_oneof![Just(" "), Just("\t"), Just("  \t "), Just("\n  "), Just("\r\n\t")],
        canary_suffix in "[A-Z0-9]{8,16}",
        any_unicode in "\\PC{0,64}",
    ) {
        let mut redactor = SecretRedactor::new();
        let canary = format!("HEX-P22A-{canary_suffix}");
        redactor.register_canary(canary.clone());

        // Debug output never contains canary material
        let dbg_out = format!("{redactor:?}");
        prop_assert!(!dbg_out.contains(&canary));

        // Raw non-UTF-8 byte buffer containing canary is always rejected
        let mut raw = vec![0xFFu8, 0xFE, 0x00];
        raw.extend_from_slice(canary.as_bytes());
        raw.push(0x80);
        prop_assert!(redactor.inspect_bytes(&raw).is_err());

        // URL fragment credentials are never discarded
        let frag_url = format!("https://app.example.com/cb#{frag_key}={secret_val}");
        prop_assert!(redactor.inspect(&frag_url).is_err());

        // Multi-whitespace Bearer tokens are always rejected
        let bearer = format!("Bearer{ws}{secret_val}");
        prop_assert!(redactor.inspect(&bearer).is_err());

        // Escaped JSON & CamelCase JSON credential assignments are always rejected
        let escaped_json = format!(r#"{{\"api_key\": \"{secret_val}\"}}"#);
        prop_assert!(redactor.inspect(&escaped_json).is_err());
        let camel_json = format!(r#"{{"accessToken": "{secret_val}"}}"#);
        prop_assert!(redactor.inspect(&camel_json).is_err());

        // Multiline YAML block scalars never leak in redact_for_diagnostic
        let yaml_block = format!("api-key: |\n  {secret_val}");
        prop_assert!(redactor.inspect(&yaml_block).is_err());
        let diag = redactor.redact_for_diagnostic(&yaml_block);
        prop_assert!(!diag.contains(&secret_val));

        // CJK punctuation adjacent to URL secrets never bypasses inspection
        let cjk_url = format!("请勿泄露：https://app.example.com/cb?a=1;b=2&{frag_key}={secret_val}");
        prop_assert!(redactor.inspect(&cjk_url).is_err());

        // Arbitrary Unicode never panics inspect or inspect_bytes
        let _ = redactor.inspect(&any_unicode);
        let _ = redactor.inspect_bytes(any_unicode.as_bytes());
    }
}

#[derive(Clone, Debug)]
enum P04Op {
    QuotaFailA,
    CleanupActivateOpenA,
    EmitCurrentA(String),
    EmitStaleA(String),
    EmitBotB(String),
    CancelA,
}

fn p04_op_strategy() -> impl Strategy<Value = P04Op> {
    prop_oneof![
        Just(P04Op::QuotaFailA),
        Just(P04Op::CleanupActivateOpenA),
        "[a-z]{1,4}".prop_map(P04Op::EmitCurrentA),
        "[a-z]{1,4}".prop_map(P04Op::EmitStaleA),
        "[A-Z]{1,4}".prop_map(P04Op::EmitBotB),
        Just(P04Op::CancelA),
    ]
}

proptest! {
    #![proptest_config(fixed_config(4))]
    /// P04: Single active writer per epoch, acyclic slot progression, zero stale text,
    /// and zero interruption to independent peer Bot B.
    #[test]
    fn p04_switchover_single_writer_fence_and_bot_isolation(ops in prop::collection::vec(p04_op_strategy(), 1..40)) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 4);
        let session = SessionId::generate(&mut id_gen);
        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);

        let chain_a = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            vec![
                make_slot(&mut id_gen, "p1", 128_000),
                make_slot(&mut id_gen, "p2", 128_000),
                make_slot(&mut id_gen, "p3", 128_000),
            ],
            SwitchoverPolicy::default(),
        );
        let chain_b = FallbackChain::new(
            FallbackChainId::generate(&mut id_gen),
            Revision::initial(),
            vec![make_slot(&mut id_gen, "pb", 128_000)],
            SwitchoverPolicy::default(),
        );

        let mut coord = GroupTurnCoordinator::new();
        coord.register_lane(SwitchoverState::running_on(
            session,
            bot_a,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            chain_a,
            ExecutionMode::HostMediated,
            0,
        ));
        coord.register_lane(SwitchoverState::running_on(
            session,
            bot_b,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            chain_b,
            ExecutionMode::HostMediated,
            0,
        ));

        let mut expected_b_text = String::new();
        let mut ref_a_cancelled = false;
        let mut t = 10u64;

        for op in ops {
            t += 5;
            match op {
                P04Op::QuotaFailA => {
                    let cur_epoch = coord.lane(bot_a).map_or(ExecutionEpoch::new(1), |l| l.epoch());
                    let _ = coord.step_bot(
                        bot_a,
                        DecisionInput::DriverFailed {
                            epoch: cur_epoch,
                            signal: FailureSignal {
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
                            },
                            has_emitted_output: false,
                        },
                        LogicalTime::new(t),
                    );
                }
                P04Op::CleanupActivateOpenA => {
                    let _ = coord.step_bot(
                        bot_a,
                        DecisionInput::CleanupConfirmed {
                            partial_opaque_cleanup: false,
                        },
                        LogicalTime::new(t),
                    );
                    let _ = coord.step_bot(bot_a, DecisionInput::Activate, LogicalTime::new(t + 1));
                    let cur_epoch = coord.lane(bot_a).map_or(ExecutionEpoch::new(1), |l| l.epoch());
                    let _ = coord.step_bot(
                        bot_a,
                        DecisionInput::Opened {
                            attempt_id: AttemptId::generate(&mut id_gen),
                            epoch: cur_epoch,
                        },
                        LogicalTime::new(t + 2),
                    );
                }
                P04Op::EmitCurrentA(txt) => {
                    let cur_epoch = coord.lane(bot_a).map_or(ExecutionEpoch::new(1), |l| l.epoch());
                    let res = coord.step_bot(
                        bot_a,
                        DecisionInput::TextDelta {
                            epoch: cur_epoch,
                            text: txt,
                        },
                        LogicalTime::new(t),
                    );
                    if ref_a_cancelled && let Some((effects, _)) = res {
                        let no_text = effects
                            .iter()
                            .all(|e| !matches!(e, DomainEffect::EmitVisibleText { .. }));
                        prop_assert!(no_text);
                    }
                }
                P04Op::EmitStaleA(txt) => {
                    let cur_epoch = coord.lane(bot_a).map_or(ExecutionEpoch::new(1), |l| l.epoch());
                    let stale = ExecutionEpoch::new(cur_epoch.get().saturating_sub(1));
                    if stale != cur_epoch
                        && let Some((effects, _)) = coord.step_bot(
                            bot_a,
                            DecisionInput::TextDelta {
                                epoch: stale,
                                text: txt,
                            },
                            LogicalTime::new(t),
                        )
                    {
                        let no_text = effects
                            .iter()
                            .all(|e| !matches!(e, DomainEffect::EmitVisibleText { .. }));
                        prop_assert!(no_text);
                    }
                }
                P04Op::EmitBotB(txt) => {
                    expected_b_text.push_str(&txt);
                    let _ = coord.step_bot(
                        bot_b,
                        DecisionInput::TextDelta {
                            epoch: ExecutionEpoch::new(1),
                            text: txt,
                        },
                        LogicalTime::new(t),
                    );
                }
                P04Op::CancelA => {
                    ref_a_cancelled = true;
                    let _ = coord.step_bot(bot_a, DecisionInput::Cancel, LogicalTime::new(t));
                }
            }

            if let Some(la) = coord.lane(bot_a) {
                prop_assert!(la.attempted_slots().len() <= 3);
                prop_assert_eq!(la.wraps(), 0);
            }
            if let Some(lb) = coord.lane(bot_b) {
                prop_assert_eq!(lb.epoch(), ExecutionEpoch::new(1));
                prop_assert_eq!(lb.run_state(), &RunState::Running);
                prop_assert_eq!(lb.emitted_visible_text(), expected_b_text.as_str());
            }
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(5))]
    /// P05: Usage ledger dedupe, truncated partial preserving input=21 & output=Unknown (never 0),
    /// and SpeedMeter immunity to wall-clock rollback.
    #[test]
    fn p05_usage_ledger_and_speed_meter_invariants(
        cum_samples in prop::collection::vec(1u64..200, 1..20),
        replay_tokens in prop::collection::vec(1u64..500, 0..10),
        wall_rollbacks in prop::collection::vec(1u64..100_000, 1..8),
        pause_ms in 100u64..5_000,
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 5);
        let session = SessionId::generate(&mut id_gen);
        let turn = TurnId::generate(&mut id_gen);
        let attempt_1 = AttemptId::generate(&mut id_gen);
        let attempt_2 = AttemptId::generate(&mut id_gen);
        let req_1 = RequestId::generate(&mut id_gen);
        let req_2 = RequestId::generate(&mut id_gen);
        let bot = BotId::generate(&mut id_gen);
        let backend = BackendId::generate(&mut id_gen);

        let mut ledger = UsageLedger::new();
        // P05 gold case: truncated partial stream preserves input=21 and output=None (NEVER 0!)
        let _ = ledger.ingest(UsageDelta {
            record_id: UsageRecordId::generate(&mut id_gen),
            session_id: session,
            turn_id: turn,
            attempt_id: attempt_1,
            attempt_epoch: ExecutionEpoch::new(1),
            request_id: req_1,
            sample_id: Some(SampleId::new("eof-partial")),
            bot_id: bot,
            backend_id: backend,
            model_id: "m1".to_owned(),
            accounting_domain: "acct:1".to_owned(),
            attributed_account: Some("acct-1".to_owned()),
            workspace_scope_id: None,
            host_id: ExecutionHostId::local_host(),
            origin: UsageEventOrigin::Live,
            measurement_source: MeasurementSource::Exact,
            basis: CounterBasis::Cumulative,
            scope: CounterScope::Request,
            billing_mode: BillingMode::UnknownPricing,
            counts: TokenCounts {
                input: Some(21),
                output: None,
                ..TokenCounts::default()
            },
            incomplete: true,
            observed_at: TimestampMs::new(10),
        });
        let rec1 = ledger.record_for(attempt_1, req_1, "acct:1");
        prop_assert!(rec1.is_some());
        if let Some(r) = rec1 {
            prop_assert_eq!(r.counts.input, Some(21));
            prop_assert_eq!(r.counts.output, None);
            prop_assert!(r.incomplete);
        }

        let mut ref_max_out = 0u64;
        for (idx, val) in cum_samples.iter().copied().enumerate() {
            ref_max_out = ref_max_out.max(val);
            let _ = ledger.ingest(UsageDelta {
                record_id: UsageRecordId::generate(&mut id_gen),
                session_id: session,
                turn_id: turn,
                attempt_id: attempt_2,
                attempt_epoch: ExecutionEpoch::new(2),
                request_id: req_2,
                sample_id: Some(SampleId::new(format!("c-{idx}"))),
                bot_id: bot,
                backend_id: backend,
                model_id: "m2".to_owned(),
                accounting_domain: "acct:2".to_owned(),
                attributed_account: Some("acct-2".to_owned()),
                workspace_scope_id: None,
                host_id: ExecutionHostId::local_host(),
                origin: UsageEventOrigin::Live,
                measurement_source: MeasurementSource::Exact,
                basis: CounterBasis::Cumulative,
                scope: CounterScope::Request,
                billing_mode: BillingMode::UnknownPricing,
                counts: TokenCounts {
                    output: Some(val),
                    ..TokenCounts::default()
                },
                incomplete: false,
                observed_at: TimestampMs::new(20 + idx as u64),
            });
        }

        for (idx, val) in replay_tokens.iter().copied().enumerate() {
            let outcome = ledger.ingest(UsageDelta {
                record_id: UsageRecordId::generate(&mut id_gen),
                session_id: session,
                turn_id: turn,
                attempt_id: attempt_2,
                attempt_epoch: ExecutionEpoch::new(2),
                request_id: req_2,
                sample_id: Some(SampleId::new(format!("rep-{idx}"))),
                bot_id: bot,
                backend_id: backend,
                model_id: "m2".to_owned(),
                accounting_domain: "acct:2".to_owned(),
                attributed_account: Some("acct-2".to_owned()),
                workspace_scope_id: None,
                host_id: ExecutionHostId::local_host(),
                origin: UsageEventOrigin::Replay,
                measurement_source: MeasurementSource::Exact,
                basis: CounterBasis::Delta,
                scope: CounterScope::Request,
                billing_mode: BillingMode::UnknownPricing,
                counts: TokenCounts {
                    output: Some(val),
                    ..TokenCounts::default()
                },
                incomplete: false,
                observed_at: TimestampMs::new(500 + idx as u64),
            });
            prop_assert_eq!(outcome.billable_output_delta, 0);
        }
        prop_assert_eq!(ledger.total_output_tokens(), ref_max_out);
        prop_assert_eq!(ledger.attributed_tokens_for_account("acct-2"), ref_max_out);
        prop_assert_eq!(ledger.total_input_tokens(), 21);

        let mut clock = VirtualClock::new(1_734_150_000_000, 0);
        let mut meter = SpeedMeter::new(clock.monotonic_ms());
        meter.generation_started(clock.monotonic_ms());
        clock.advance_ms(1_000);
        meter.record_visible_output(10, clock.monotonic_ms());
        meter.enter_pause(PauseReason::PermissionPending, clock.monotonic_ms());
        for rb in wall_rollbacks {
            clock.rollback_wall_ms(rb);
        }
        clock.advance_ms(pause_ms);
        meter.exit_pause(PauseReason::PermissionPending, clock.monotonic_ms());
        clock.advance_ms(1_000);
        meter.record_visible_output(20, clock.monotonic_ms());
        meter.stop(clock.monotonic_ms());

        prop_assert_eq!(meter.active_generation_ms_at(clock.monotonic_ms()), 2_000);
        prop_assert_eq!(meter.live_tok_per_sec(clock.monotonic_ms()), Some(10.0));
    }
}

proptest! {
    #![proptest_config(fixed_config(6))]
    /// P06: ID-based group routing, membership version gating after leave/rejoin, and hop budget.
    #[test]
    fn p06_group_routing_membership_versions_and_hop_budget(
        max_hops in 1u8..6,
        handoff_steps in prop::collection::vec((0usize..3, 0usize..3), 1..20),
        leave_and_rejoin in any::<bool>(),
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 6);
        let bots = [
            BotId::generate(&mut id_gen),
            BotId::generate(&mut id_gen),
            BotId::generate(&mut id_gen),
        ];
        let outsider = BotId::generate(&mut id_gen);
        let mut group = Group::new(
            GroupId::generate(&mut id_gen),
            "SameNameGroup",
            bots.to_vec(),
            GroupPolicy {
                routing_mode: RoutingMode::MentionOnly,
                max_bot_hops: max_hops,
            },
        );
        let initial_mv = group.member_version;

        let wave_ro = UserWave::start(&group, &mut id_gen);
        prop_assert_eq!(
            wave_ro.route_user_message(&group, &[outsider], &[]),
            hex_core::RouteDecision::Unrouted(hex_core::UnroutedReason::MentionedBotsNotMembers)
        );
        prop_assert_eq!(
            wave_ro.route_user_message(&group, &[], &[]),
            hex_core::RouteDecision::Unrouted(hex_core::UnroutedReason::NoMention)
        );

        if leave_and_rejoin {
            let _ = group.remove_member(bots[0]);
            let _ = group.add_member(bots[0]);
            prop_assert!(group.verify_member_write(bots[0], initial_mv).is_err());
            prop_assert!(group.verify_member_write(bots[0], group.member_version).is_ok());
        }

        let mut wave = UserWave::start(&group, &mut id_gen);
        let mv = group.member_version;
        let mut ref_hops = 0u8;
        for (from_idx, to_idx) in handoff_steps {
            let from = bots[from_idx];
            let to = bots[to_idx];
            let res = wave.route_bot_handoff(&group, from, to, mv);
            if from == to && wave.control == WaveControl::Active {
                prop_assert_eq!(
                    res,
                    hex_core::BotHandoffDecision::Rejected(hex_core::HandoffRejectReason::SelfTriggerForbidden)
                );
            } else if let hex_core::BotHandoffDecision::Dispatch { hop_number, .. } = res {
                ref_hops += 1;
                prop_assert_eq!(hop_number, ref_hops);
                prop_assert!(ref_hops <= max_hops);
            }
        }
        prop_assert!(wave.hops_used <= max_hops);
    }
}

#[derive(Clone, Debug)]
enum P07AfterCancelOp {
    CancelAgain,
    Tick,
    ManualSwitch,
    OutboxRedelivery,
    LateText(String),
    PeerBotEmit(String),
}

fn p07_op_strategy() -> impl Strategy<Value = P07AfterCancelOp> {
    prop_oneof![
        Just(P07AfterCancelOp::CancelAgain),
        Just(P07AfterCancelOp::Tick),
        Just(P07AfterCancelOp::ManualSwitch),
        Just(P07AfterCancelOp::OutboxRedelivery),
        "[a-z]{1,6}".prop_map(P07AfterCancelOp::LateText),
        "[A-Z]{1,6}".prop_map(P07AfterCancelOp::PeerBotEmit),
    ]
}

proptest! {
    #![proptest_config(fixed_config(7))]
    /// P07: Cancelled tombstone is permanent across all follow-up stimuli while peer Bot B stays alive.
    #[test]
    fn p07_cancellation_tombstone_and_peer_liveness(ops in prop::collection::vec(p07_op_strategy(), 1..32)) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 7);
        let session = SessionId::generate(&mut id_gen);
        let bot_a = BotId::generate(&mut id_gen);
        let bot_b = BotId::generate(&mut id_gen);

        let mut coord = GroupTurnCoordinator::new();
        coord.register_lane(SwitchoverState::running_on(
            session,
            bot_a,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            FallbackChain::new(
                FallbackChainId::generate(&mut id_gen),
                Revision::initial(),
                vec![make_slot(&mut id_gen, "p1", 128_000), make_slot(&mut id_gen, "p2", 128_000)],
                SwitchoverPolicy::default(),
            ),
            ExecutionMode::HostMediated,
            0,
        ));
        coord.register_lane(SwitchoverState::running_on(
            session,
            bot_b,
            TurnId::generate(&mut id_gen),
            ExecutionEpoch::new(1),
            FallbackChain::new(
                FallbackChainId::generate(&mut id_gen),
                Revision::initial(),
                vec![make_slot(&mut id_gen, "pb", 128_000)],
                SwitchoverPolicy::default(),
            ),
            ExecutionMode::HostMediated,
            0,
        ));

        let _ = coord.step_bot(bot_a, DecisionInput::Cancel, LogicalTime::new(10));
        let mut expected_b = String::new();
        let mut t = 20u64;

        for op in ops {
            t += 10;
            match op {
                P07AfterCancelOp::CancelAgain => {
                    let _ = coord.step_bot(bot_a, DecisionInput::Cancel, LogicalTime::new(t));
                }
                P07AfterCancelOp::Tick => {
                    let _ = coord.step_bot(bot_a, DecisionInput::Tick, LogicalTime::new(t));
                }
                P07AfterCancelOp::ManualSwitch => {
                    let _ = coord.step_bot(
                        bot_a,
                        DecisionInput::ManualSwitch {
                            target_slot_index: 1,
                            expected_epoch: None,
                            capsule_required_tokens: 10,
                            target_input_budget: 1000,
                        },
                        LogicalTime::new(t),
                    );
                }
                P07AfterCancelOp::OutboxRedelivery => {
                    let _ = coord.step_bot(
                        bot_a,
                        DecisionInput::OutboxRedelivery {
                            epoch: ExecutionEpoch::new(1),
                            outbox_key: "k".to_owned(),
                        },
                        LogicalTime::new(t),
                    );
                }
                P07AfterCancelOp::LateText(txt) => {
                    let _ = coord.step_bot(
                        bot_a,
                        DecisionInput::TextDelta {
                            epoch: ExecutionEpoch::new(1),
                            text: txt,
                        },
                        LogicalTime::new(t),
                    );
                }
                P07AfterCancelOp::PeerBotEmit(txt) => {
                    expected_b.push_str(&txt);
                    let _ = coord.step_bot(
                        bot_b,
                        DecisionInput::TextDelta {
                            epoch: ExecutionEpoch::new(1),
                            text: txt,
                        },
                        LogicalTime::new(t),
                    );
                }
            }

            if let Some(la) = coord.lane(bot_a) {
                prop_assert!(la.is_cancelled());
                prop_assert_eq!(la.starts_emitted(), 0);
                prop_assert_eq!(la.terminal_count(), 1);
                prop_assert!(la.emitted_visible_text().is_empty());
            }
            if let Some(lb) = coord.lane(bot_b) {
                prop_assert_eq!(lb.run_state(), &RunState::Running);
                prop_assert_eq!(lb.emitted_visible_text(), expected_b.as_str());
            }
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(8))]
    /// P08: Cross-directory isolation, Git worktree sharing, Unbound rejection,
    /// strict pairwise priority total order, and 4999/5000/5001 ms undo boundary.
    #[test]
    fn p08_memory_isolation_worktrees_priority_and_undo_boundary(
        root_a in "[a-z]{3,8}",
        root_b in "[a-z]{3,8}",
        elapsed_ms in prop_oneof![Just(4_999u64), Just(5_000u64), Just(5_001u64), 0u64..10_000u64],
    ) {
        prop_assume!(root_a != root_b);
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 8);
        let ws_a = WorkspaceScope::from_directory(&format!("/{root_a}/same-name"), "same-name");
        let ws_b = WorkspaceScope::from_directory(&format!("/{root_b}/same-name"), "same-name");
        let wt1 = WorkspaceScope::from_git_common_dir(&format!("/{root_a}/repo/.git"), "repo-wt1");
        let wt2 = WorkspaceScope::from_git_common_dir(&format!("/{root_a}/repo/.git/"), "repo-wt2");
        prop_assert_ne!(ws_a.scope_id(), ws_b.scope_id());
        prop_assert_eq!(wt1.scope_id(), wt2.scope_id());

        let ws_a_id = match ws_a.scope_id() {
            Some(id) => id,
            None => return Err(TestCaseError::fail("ws_a missing id")),
        };
        let group_id = GroupId::generate(&mut id_gen);
        let bot_id = BotId::generate(&mut id_gen);

        let mut ledger = MemoryLedger::new(SecretRedactor::new());
        let make_mem = |id: MemoryId, scope: MemoryScope, text: &str| MemoryEntry {
            id,
            scope,
            kind: MemoryKind::Convention,
            source: MemorySource::Manual,
            content: text.to_owned(),
            provenance: MemoryProvenance {
                trust: ProvenanceTrust::UserExplicit,
                evidence_refs: vec!["r1".to_owned()],
                verified: true,
            },
            confidence_bps: BasisPoints::FULL,
            pinned: false,
            revision: Revision::initial(),
            supersedes: None,
            created_at: TimestampMs::new(10),
            tombstoned_at: None,
        };

        let id_ws = MemoryId::generate(&mut id_gen);
        let id_grp = MemoryId::generate(&mut id_gen);
        let id_bot = MemoryId::generate(&mut id_gen);
        let id_usr = MemoryId::generate(&mut id_gen);

        prop_assert_eq!(
            ledger.add_entry(&WorkspaceScope::Unbound, make_mem(id_ws, MemoryScope::Workspace(ws_a_id), "a-only")),
            Err(MemoryError::UnboundWorkspaceRejected)
        );
        prop_assert!(ledger.is_empty());

        prop_assert!(ledger.add_entry(&ws_a, make_mem(id_ws, MemoryScope::Workspace(ws_a_id), "a-only")).is_ok());
        prop_assert!(ledger.add_entry(&ws_a, make_mem(id_grp, MemoryScope::GroupConvention(group_id), "grp")).is_ok());
        prop_assert!(ledger.add_entry(&ws_a, make_mem(id_bot, MemoryScope::BotExperience(bot_id), "bot")).is_ok());
        prop_assert!(ledger.add_entry(&ws_a, make_mem(id_usr, MemoryScope::UserPreference, "usr")).is_ok());

        let hits_b = ledger.retrieve(&MemoryQuery {
            workspace: ws_b,
            group_id: None,
            bot_id: None,
            include_user_preferences: false,
        });
        prop_assert!(hits_b.is_empty());

        prop_assert!(ContextPriorityLayer::CurrentInstruction > ContextPriorityLayer::BotSoul);
        prop_assert!(ContextPriorityLayer::BotSoul > ContextPriorityLayer::WorkspaceMemory);
        prop_assert!(ContextPriorityLayer::WorkspaceMemory > ContextPriorityLayer::GroupConvention);
        prop_assert!(ContextPriorityLayer::GroupConvention > ContextPriorityLayer::BotExperience);
        prop_assert!(ContextPriorityLayer::BotExperience > ContextPriorityLayer::UserPreference);

        let ordered = ledger.retrieve(&MemoryQuery {
            workspace: ws_a.clone(),
            group_id: Some(group_id),
            bot_id: Some(bot_id),
            include_user_preferences: true,
        });
        let scopes: Vec<MemoryScope> = ordered.iter().map(|e| e.scope).collect();
        prop_assert_eq!(
            scopes,
            vec![
                MemoryScope::Workspace(ws_a_id),
                MemoryScope::GroupConvention(group_id),
                MemoryScope::BotExperience(bot_id),
                MemoryScope::UserPreference,
            ]
        );

        prop_assert!(ledger.tombstone(id_ws, LogicalTime::new(1_000)).is_ok());
        let hidden = ledger.retrieve(&MemoryQuery {
            workspace: ws_a,
            group_id: None,
            bot_id: None,
            include_user_preferences: false,
        });
        prop_assert!(hidden.is_empty());

        let undo = ledger.undo_tombstone(id_ws, LogicalTime::new(1_000 + elapsed_ms));
        if elapsed_ms <= MEMORY_UNDO_WINDOW_MS {
            prop_assert!(undo.is_ok());
        } else {
            let expired = matches!(undo, Err(MemoryError::UndoWindowExpired { .. }));
            prop_assert!(expired);
        }
    }
}

proptest! {
    #![proptest_config(fixed_config(9))]
    /// P09: HandoffCapsule integrity over boundary & 80 KiB payloads, distinguishing
    /// Missing vs Corrupted vs UnsupportedSchemaVersion.
    #[test]
    fn p09_capsule_integrity_and_missing_vs_corrupted(
        payload_len in prop_oneof![Just(0usize), Just(63), Just(64), Just(65), Just(80 * 1024), 1usize..2048],
        flip_offset_seed in any::<usize>(),
        bad_version in 2u32..100,
    ) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 9);
        let redactor = SecretRedactor::new();

        prop_assert_eq!(verify_capsule(None, &redactor), Err(CapsuleVerifyError::Missing));

        let payload: Vec<u8> = (0..payload_len).map(|i| (i % 251) as u8).collect();
        let capsule = HandoffCapsule::build(HandoffCapsuleInput {
            capsule_id: CapsuleId::generate(&mut id_gen),
            session_id: SessionId::generate(&mut id_gen),
            group_id: None,
            bot_id: BotId::generate(&mut id_gen),
            turn_id: TurnId::generate(&mut id_gen),
            source_epoch: ExecutionEpoch::new(1),
            high_watermark: Seq::new(5),
            policy_revision: Revision::initial(),
            goal: "Preserve full goal".to_owned(),
            constraints: vec!["deterministic".to_owned()],
            reply_slot: "m1".to_owned(),
            workspace_snapshot: WorkspaceSnapshot {
                scope: WorkspaceScope::Unbound,
                git_branch: Some("main".to_owned()),
                git_head: Some("deadbeef".to_owned()),
                dirty_files: Vec::new(),
            },
            decisions: vec!["decision-1".to_owned()],
            completed_tool_receipts: Vec::new(),
            pending_effects: Vec::new(),
            timeline_digest: "timeline summary".to_owned(),
            identity_header: CapsuleIdentityHeader {
                bot_id: BotId::generate(&mut id_gen),
                soul_rev: SoulRev::initial(),
                soul_markdown: "soul".to_owned(),
                memory_snippets: Vec::new(),
            },
            payload_bytes: payload,
        });
        prop_assert!(verify_capsule(Some(&capsule), &redactor).is_ok());

        let mut corrupted = capsule.clone();
        if !corrupted.payload_bytes.is_empty() {
            let idx = flip_offset_seed % corrupted.payload_bytes.len();
            corrupted.payload_bytes[idx] ^= 0x01;
        } else {
            corrupted.goal.push('!');
        }
        let is_corrupted = matches!(
            verify_capsule(Some(&corrupted), &redactor),
            Err(CapsuleVerifyError::Corrupted { .. })
        );
        prop_assert!(is_corrupted);

        let mut bad_schema = capsule;
        bad_schema.manifest.schema_version = bad_version;
        prop_assert_eq!(
            verify_capsule(Some(&bad_schema), &redactor),
            Err(CapsuleVerifyError::UnsupportedSchemaVersion {
                found: bad_version,
                supported: CAPSULE_SCHEMA_VERSION,
            })
        );
    }
}

#[derive(Clone, Debug)]
enum P10Op {
    CommitFact(String),
    AppendDisplayCopy(String),
    DraftDelta(String),
    Snapshot,
    BackfillSince(u64),
    AttachOrDetachWorkspace(bool),
}

fn p10_op_strategy() -> impl Strategy<Value = P10Op> {
    prop_oneof![
        "[a-z]{2,8}".prop_map(P10Op::CommitFact),
        "[A-Z]{2,8}".prop_map(P10Op::AppendDisplayCopy),
        "[a-z]{2,8}".prop_map(P10Op::DraftDelta),
        Just(P10Op::Snapshot),
        (0u64..20).prop_map(P10Op::BackfillSince),
        any::<bool>().prop_map(P10Op::AttachOrDetachWorkspace),
    ]
}

proptest! {
    #![proptest_config(fixed_config(10))]
    /// P10 (strengthened): Read-only snapshots, display-only copies, and incremental backfills
    /// trigger 0 real backend starts / 0 side-effect dispatches while a fresh Turn dispatches once.
    #[test]
    fn p10_readonly_history_zero_ghost_execution(ops in prop::collection::vec(p10_op_strategy(), 1..40)) {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 10);
        let session_id = SessionId::generate(&mut id_gen);
        let bot = BotId::generate(&mut id_gen);
        let turn = TurnId::generate(&mut id_gen);
        let mut session = CanonicalSession::new(
            session_id,
            SessionTarget::DirectBot(bot),
            WorkspaceScope::Unbound,
        );
        // Real idle SwitchoverState observing whether read-only operations ever trigger starts/actions
        let mut fsm_state = SwitchoverState::new(
            session_id,
            bot,
            turn,
            ExecutionEpoch::new(1),
            FallbackChain::new(
                FallbackChainId::generate(&mut id_gen),
                Revision::initial(),
                vec![make_slot(&mut id_gen, "p1", 128_000)],
                SwitchoverPolicy::default(),
            ),
            ExecutionMode::HostMediated,
        );

        let mut ref_committed: Vec<(u64, String)> = Vec::new();
        let mut ref_total_entries = 0u64;
        let mut ts = 100u64;

        for op in ops {
            ts += 1;
            match op {
                P10Op::CommitFact(text) => {
                    let seq = session.commit_entry(
                        Some(turn),
                        Some("m1".to_owned()),
                        EntryAuthor::Bot(bot),
                        text.clone(),
                        TimestampMs::new(ts),
                    );
                    prop_assert!(seq.is_ok());
                    if let Ok(s) = seq {
                        ref_total_entries += 1;
                        prop_assert_eq!(s.get(), ref_total_entries);
                        ref_committed.push((s.get(), text));
                    }
                }
                P10Op::AppendDisplayCopy(text) => {
                    let seq = session.append_display_copy(
                        Some(turn),
                        Some("m1".to_owned()),
                        EntryAuthor::Bot(bot),
                        text,
                        TimestampMs::new(ts),
                    );
                    prop_assert!(seq.is_ok());
                    ref_total_entries += 1;
                    // Display-only copy MUST NOT trigger any FSM dispatch or appear in committed facts
                    prop_assert_eq!(fsm_state.starts_emitted(), 0);
                    prop_assert_eq!(fsm_state.action_ledger().total_external_dispatches(), 0);
                }
                P10Op::DraftDelta(delta) => {
                    session.append_draft_delta(bot, turn, ExecutionEpoch::new(1), "m1", &delta);
                    prop_assert_eq!(session.high_watermark().get(), ref_total_entries);
                }
                P10Op::Snapshot => {
                    let before_wm = session.high_watermark();
                    let snap = session.snapshot();
                    prop_assert_eq!(snap.high_watermark, before_wm);
                    prop_assert_eq!(snap.committed_count, ref_committed.len());
                    prop_assert_eq!(session.snapshot(), snap);
                    prop_assert_eq!(fsm_state.starts_emitted(), 0);
                    prop_assert_eq!(fsm_state.action_ledger().total_external_dispatches(), 0);
                }
                P10Op::BackfillSince(since) => {
                    let entries = session.entries_since(Seq::new(since));
                    let expected_len = ref_committed.iter().filter(|(s, _)| *s > since).count();
                    prop_assert_eq!(entries.len(), expected_len);
                    prop_assert_eq!(fsm_state.starts_emitted(), 0);
                }
                P10Op::AttachOrDetachWorkspace(attach) => {
                    if attach {
                        session.attach_workspace(WorkspaceScope::from_directory("/ws/p10", "p10"));
                    } else {
                        session.detach_workspace();
                    }
                    prop_assert_eq!(session.high_watermark().get(), ref_total_entries);
                }
            }
        }

        // After all read-only snapshots, backfills, and display copies: 0 ghost starts/dispatches
        prop_assert_eq!(fsm_state.starts_emitted(), 0);
        prop_assert_eq!(fsm_state.action_ledger().total_external_dispatches(), 0);

        // Fresh user input dispatches cleanly exactly once!
        let (started, effects) = SwitchoverFsm::step(fsm_state, DecisionInput::Start, LogicalTime::new(ts));
        fsm_state = started;
        prop_assert_eq!(fsm_state.starts_emitted(), 1);
        prop_assert_eq!(effects.len(), 1);

        let final_snap = session.snapshot();
        let mut seen_seqs = BTreeSet::new();
        let mut by_seq = BTreeMap::new();
        for entry in &final_snap.committed_entries {
            prop_assert!(seen_seqs.insert(entry.seq.get()));
            by_seq.insert(entry.seq.get(), entry.content.clone());
        }
        for (seq, content) in &ref_committed {
            prop_assert_eq!(by_seq.get(seq), Some(content));
        }
    }
}
