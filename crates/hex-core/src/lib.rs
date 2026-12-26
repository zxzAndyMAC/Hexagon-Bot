#![forbid(unsafe_code)]

//! Sans-I/O pure domain core for Hexagon (`crates/hex-core`).
//!
//! Contains the 6 domain primitives (`AgentBackend`, `FallbackChain`, `Bot`, `Group`,
//! `CanonicalSession`, `UsageTelemetry`), deterministic `UuidV7` & FIPS 180-4 SHA-256,
//! L1 paired-bootstrap capability/handle types, `FocusGuard`, dual-layer `MemoryLedger`,
//! and pure `SwitchoverFsm` + `ActionLedger` + `GroupTurnCoordinator`.
//!
//! # L1 Compile-Time Guard Doctests & Adjacent Positive Controls
//!
//! ## 1. Cross-ID nominal type safety (`E0308`) + positive control
//!
//! Passing a `BotId` where a `GroupId` is expected is rejected at compile time:
//! ```compile_fail,E0308
//! use hex_core::{BotId, DeterministicIdGen, GroupId};
//! fn take_group(_id: GroupId) {}
//! let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
//! let bot = BotId::generate(&mut id_gen);
//! take_group(bot);
//! ```
//!
//! Positive control (exact matching type compiles cleanly):
//! ```
//! use hex_core::{DeterministicIdGen, GroupId};
//! fn take_group(id: GroupId) -> GroupId { id }
//! let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 1);
//! let group = GroupId::generate(&mut id_gen);
//! assert_eq!(take_group(group), group);
//! ```
//!
//! ## 2. `Authorized<Scope, Op>` paired-bootstrap single-use consumption + positive control
//!
//! Positive control (paired issuer + verifier consumption succeeds once):
//! ```
//! use hex_core::{
//!     AuthVerifyContext, AuthorityPair, BotId, DeterministicIdGen, LogicalTime, SeededEntropy,
//! };
//! let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 2);
//! let mut entropy = SeededEntropy::from_seed(2);
//! let (issuer, verifier) = AuthorityPair::bootstrap(&mut entropy);
//! let bot = BotId::generate(&mut id_gen);
//! let permit = issuer.issue(
//!     bot,
//!     "ws-a",
//!     "write",
//!     None,
//!     LogicalTime::new(0),
//!     LogicalTime::new(100),
//! );
//! assert!(permit.is_ok());
//! if let Ok(p) = permit {
//!     let ctx = AuthVerifyContext {
//!         now: LogicalTime::new(50),
//!         expected_subject: bot,
//!         expected_scope: &"ws-a",
//!         expected_fencing: None,
//!         min_revocation_epoch: 1,
//!     };
//!     assert!(verifier.verify_and_consume(p, &ctx).is_ok());
//! }
//! ```
//!
//! ## 3. Secret/runtime handles (`SecretHandle`, `CredentialRef`, `RunRef`) positive controls
//!
//! While `Debug` and `Display` fail to compile (`E0277`, tested on each struct), paired
//! verification and opaque non-secret metadata getters compile cleanly:
//! ```
//! use hex_core::{
//!     BackendId, DeterministicIdGen, ExecutionHostId, IdGen, PlatformHandlePair, SeededEntropy,
//! };
//! let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 3);
//! let mut entropy = SeededEntropy::from_seed(3);
//! let (issuer, verifier) = PlatformHandlePair::bootstrap(&mut entropy);
//! let secret = issuer.mint_secret_handle("keychain:openai-1");
//! let cred = issuer.mint_credential_ref("cred-ref-1", BackendId::generate(&mut id_gen));
//! let run = issuer.mint_run_ref(id_gen.next_uuid_v7(), ExecutionHostId::local_host());
//! assert!(verifier.verify_secret_handle(&secret).is_ok());
//! assert!(verifier.verify_credential_ref(&cred).is_ok());
//! assert!(verifier.verify_run_ref(&run).is_ok());
//! assert_eq!(secret.key_id(), "keychain:openai-1");
//! assert_eq!(cred.ref_id(), "cred-ref-1");
//! assert!(run.host_id().is_local());
//! ```
//!
//! ## 4. Terminal Turn typestate positive control
//!
//! Active turns can advance epoch and finalize; finalized turns expose read-only getters
//! (and attempting to advance `FinalizedTurn` fails with `E0599`, tested on `ActiveTurn`):
//! ```
//! use hex_core::{ActiveTurn, DeterministicIdGen, ExecutionEpoch, TurnId, TurnTerminalOutcome};
//! let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 4);
//! let mut active = ActiveTurn::start(TurnId::generate(&mut id_gen), ExecutionEpoch::initial());
//! assert_eq!(active.advance_epoch(), Some(ExecutionEpoch::new(1)));
//! let finalized = active.finalize(TurnTerminalOutcome::Completed);
//! assert_eq!(finalized.final_epoch(), ExecutionEpoch::new(1));
//! assert_eq!(finalized.outcome(), TurnTerminalOutcome::Completed);
//! ```

pub mod account_health;
pub mod ask_wizard;
pub mod auth;
pub mod autonomy_hooks;
pub mod backend;
pub mod capability_resolver;
pub mod cli_interop;
pub mod condenser;
pub mod connection_supervisor;
pub mod context_budget;
pub mod cua;
pub mod diag_budget;
pub mod doctor;
pub mod ecosystem_import;
pub mod effort_policy;
pub mod epoch_policy;
pub mod fallback;
pub mod fts_query;
pub mod fuzzy_match;
pub mod gitignore_matcher;
pub mod group;
pub mod group_tasks;
pub mod guardian_triage;
pub mod harness_primitives;
pub mod hash;
pub mod hiring_fsm;
pub mod id;
pub mod keep_awake;
pub(crate) mod lite_format;
pub mod lock_hierarchy;
pub mod look_around;
pub mod markdown_export;
pub mod mcp_compaction;
pub mod mcp_oauth_policy;
pub mod memory;
pub mod model_catalog;
pub mod patch_engine;
pub mod persona_gate;
pub mod plan_anchor;
pub mod privacy_shield;
pub mod prompt_engine;
pub mod prompt_trigger;
pub mod repomap;
pub mod scm_worktree;
pub mod secret_ref;
mod semver;
pub mod session;
pub mod shell_env_policy;
pub mod slash_commands;
pub mod speech_chunker;
pub mod spend_guard;
pub mod steer_policy;
pub mod switchover;
pub mod telemetry;
pub mod time;
pub mod upgrade_manifest;
pub mod upgrade_recovery;
pub mod user_hooks;
pub mod voice_policy;
pub mod workspace_set;
pub mod workspace_tree_policy;
pub mod worktree_pool;

pub use account_health::{AccountCandidate, AccountHealth, AccountSwitchDecision, EpochAccount};
pub use ask_wizard::{
    AskWizard, BubbleActor, BubbleKey, DraftAnswer, Question, QuestionBubble, QuestionBubbleKind,
    QuestionOption, Withdrawal, WizardError, WizardState,
};
pub use auth::{
    AuthError, AuthVerifier, AuthVerifyContext, AuthorityIssuer, AuthorityPair, Authorized,
    ConsumedPermit, CredentialRef, FencingToken, PlatformHandleIssuer, PlatformHandlePair,
    PlatformHandleVerifier, RunRef, SecretHandle,
};
pub use autonomy_hooks::{
    AgentPrincipal, ApproveOp, AutonomyError, AutonomyLevel, AutonomyPolicy, ConsumedHumanApproval,
    DISABLED_HOOKS_GIT_ARG, FileIdentity, HookGateDecision, HookGateError, HookInventory, HookKind,
    HookSnapshot, HookVerifyError, HumanApprovalAuthority, HumanApprovalPair, HumanApprovalRequest,
    HumanApprovalVerifier, HumanApprovalVerifyCtx, HumanOnlyPrincipal, HumanPrincipal,
    McpPrincipal, PushHookApproval, PushHookGate, SessionPermissionMode, SessionPermissionPolicy,
    ToolPermissionVerdict, ToolRiskClass, TrustSuggestion,
};
pub use backend::{
    AbnormalBadge, AgentBackend, AuthAxis, BackendObservation, BackendTransport, BackendUiStatus,
    CapabilityMask, ExecutionMode, InstallationAxis, ProbeBinding, ProtocolAxis, SessionReadyAxis,
    View3BackendState,
};
pub use capability_resolver::{
    CachedMcpToolSchema, CapabilityOverride, CapabilityResolver, CapabilityTarget,
    GlobalCapabilityEntry, LazyLoadRecommendation, MCP_LAZY_LOAD_THRESHOLD_TOKENS,
    MCP_TOOL_ENVELOPE_BASE_TOKENS, MCP_TOOL_NESTING_OVERHEAD_TOKENS,
    MCP_TOOL_PARAM_OVERHEAD_TOKENS, McpTokenBudgetReport, ResolutionOrigin, ResolvedCapability,
    ServerTokenContribution, ToolTokenContribution, estimate_mcp_token_budget,
    estimate_tool_tokens,
};
pub use cli_interop::{
    CliLease, CliManifest, CliManifestError, DistillationInput, ExitFacts, ExitPlan, ExitRoute,
    HandoffProof, LeaseState, LeaseTicket, distillation_input, reconcile_exit,
    validate_cli_manifest,
};
pub use condenser::{
    KEEP_RECENT_TOOL_OUTPUTS, MASK_MIN_BYTES, MIN_CACHEABLE_PREFIX_TOKENS, MaskCandidate,
    MaskReport, MaskedEntry, ObservationMasker, SPOOL_HALF_MAX_BYTES, SPOOL_HEAD_LINES,
    SPOOL_SUMMARY_MAX_BYTES, SPOOL_TAIL_LINES, SPOOL_THRESHOLD_BYTES, STAGE1_MASK_THRESHOLD_PCT,
    SpoolDecision, SpoolSummary, compute_cache_hit_rate_bps, evaluate_cache_regression, mask_batch,
    summarize_for_spool,
};
pub use connection_supervisor::{
    ConnectionState, ConnectionSupervisor, ReconnectAction, ReconnectTicket, backoff_ms,
};
pub use context_budget::{
    AutoCompactThresholdPct, CompactionStatus, ContextBudgetCalculator, ContextBudgetError,
    ContextBudgetReport, ContextSegmentSharesBps, ContextSegments,
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT, MAX_AUTO_COMPACT_THRESHOLD_PCT,
    MIN_AUTO_COMPACT_THRESHOLD_PCT, resolve_model_context_window,
};
pub use cua::{
    BrushAnnotationLayer, BrushKind, BrushStroke, ContentTrust, CssBoundingBox, CssDiffEntry,
    CssDiffPatch, CuaRun, CuaState, CuaTarget, CursorKind, CursorSample, ElementAnnotation,
    ElementAnnotationInput, FocusError, FocusGuard, FocusTicket, KeyframeReason,
    MAX_SELECTED_ELEMENTS, MultiElementAnnotationBundle, SelectedElement, SemanticKeyframe,
    SparseCursorTrace,
};
pub use diag_budget::{
    AI_DIAG_CLUSTER_THRESHOLD, CircuitBreakerTripped, DIAG_CACHE_MAX_BYTES, DIAG_DEBOUNCE_MS,
    DiagBudgetPolicy, DiagCacheWarmth, DiagRunBudget, DiagTier, DiagToolchainKind,
    FAST_TIER_BUDGET_MS, INCREMENTAL_COLD_BUDGET_MS, INCREMENTAL_WARM_BUDGET_MS,
    MAX_DIAG_BUDGET_MS, MAX_VERIFY_PULSE_BYTES, MIN_DIAG_BUDGET_MS, NormalizedDiagFingerprint,
    PulseDiagnostic, PulseError, PulseLayer, RootCauseCard, VERIFY_STEADY_WINDOW_MS,
    VerifyPulseCircuitBreaker, VerifyPulseEnvelope, budget_ms, collapse_verify_pulse_causes,
    evict_cache_entries_lru, plan_toolchain_schedule, should_cluster_with_ai, tier_for,
};
pub use doctor::{AllowlistedFixId, DoctorCheck, DoctorDomain, DoctorSeverity};
pub use ecosystem_import::{
    EcosystemCandidate, EcosystemDiffItem, EcosystemDiffStatus, EcosystemImportError,
    EcosystemItemKind, EcosystemSourceKind, ExistingEcosystemItem, MAX_ECOSYSTEM_CONFIG_BYTES,
    SanitizedMcpServer, SecretPlaceholder, compute_ecosystem_diff, normalize_ecosystem_item,
    parse_claude_mcp_json, parse_codex_config_toml, parse_cursor_mcp_json,
};
pub use effort_policy::{
    CapabilityProvenance, CapabilityProvenanceSource, EffortCapability, EffortCapabilityError,
    EffortLevel, EffortPolicy, EffortSelection, EffortValidationError, ModelCapabilitySpec,
    ModelDescriptor, ModelSwitchEffortDecision, ReasoningEffort, ResolvedEffort, TurnEffortView,
};
pub use epoch_policy::{
    CACHE_TTL_IDLE_MS, ControlIntentAction, ControlIntentInput, DEFAULT_THRESHOLD_PCT,
    DIRECT_EXECUTE_CONFIDENCE_BPS, EpochInheritMode, EpochPolicyAction, EpochRotationPolicy,
    EpochTriggerInput, IDLE_MILESTONE_MIN_PCT, IntentDecision, IntentPolarity, IntentTriggerSource,
    MAX_THRESHOLD_PCT, MIN_AUTO_ROTATE_TURN_GAP, MIN_INTENT_CONFIDENCE_BPS, MIN_THRESHOLD_PCT,
    PolicyTargetScope, PolicyTriggerOutcome, PolicyTriggerReason, PreCompactClockInput,
    ProviderCacheProfile, SNOOZE_PCT_CAP, SNOOZE_PCT_STEP, SNOOZE_TURN_STEP, ShadowAnchor,
    ShadowClockDecision, ShadowResume, SnoozeWindow, compute_snooze, decide_control_intent,
    evaluate_policy_trigger, evaluate_shadow_precompact_clock, guard_utterance_polarity,
    resolve_effective_policy, resume_shadow_draft,
};
pub use fallback::{
    CandidateRequirements, CandidateSelection, ChainConfigState, ChainError, DataEgressScope,
    FailureClassification, FailureGate, FailureKind, FailureSignal, FallbackChain, FallbackSlot,
    ProviderErrorCode, ProviderFamily, RateLimitDimension, SignalOrigin, SlotHealth,
    SlotSkipReason, SpendLimitScope, SwitchoverMode, SwitchoverPolicy, classify_failure,
};
pub use fts_query::{
    DEFAULT_SNIPPET_MAX_CHARS, FtsQueryError, MAX_FTS_QUERY_CHARS, MAX_FTS_QUERY_TOKENS,
    SanitizedFtsQuery, TextHighlightRange, build_highlight_snippet, normalize_for_fts_index,
    sanitize_fts5_query,
};
pub use fuzzy_match::{
    FuzzyMatchResult, FuzzyMatcher, FuzzyRankKey, MAX_FUZZY_PATH_CHARS, MAX_FUZZY_QUERY_CHARS,
    RECENT_TURN_BOOST_SCORE, cmp_fuzzy_rank,
};
pub use group::{
    AiRouteDecisionInput, AiRouteValidationError, AssemblyDraft, BotHandoffDecision,
    DEFAULT_MAX_BOT_HOPS, DraftBotSpec, DraftConfirmation, DraftError, Group, GroupError,
    GroupPolicy, HandoffRejectReason, ReplyRouteDecision, ReplyRouteSource, ReplyTarget,
    ReplyUnroutedReason, RouteDecision, RoutingMode, UnroutedReason, UserWave,
    ValidatedAiRouteDecision, WaveControl, validate_ai_route_decision,
};
pub use group_tasks::{
    CloseActor, GroupTaskCloseBlockReason, GroupTaskCloseSnapshot, GroupTaskCommentAuthorKind,
    GroupTaskCounts, GroupTaskError, GroupTaskErrorCategory, GroupTaskPriority, GroupTaskStatus,
    MAX_ACTIVE_TASKS_PER_GROUP, MAX_COMMENTS_PER_TASK, MAX_TASK_COMMENT_BYTES,
    MAX_TASK_DONE_MEANS_BYTES, MAX_TASK_LINKED_REL_PATH_BYTES, MAX_TASK_LINKED_REL_PATHS,
    MAX_TASK_PAGE_BYTES, MAX_TASK_PAGE_LIMIT, MAX_TASK_TITLE_BYTES, MAX_TOTAL_TASKS_PER_GROUP,
    TaskPageBudget, check_comment_quota, check_create_quota, check_optimistic_rev,
    check_transition, evaluate_close_guard, validate_comment_body, validate_done_means,
    validate_linked_rel_paths, validate_task_title,
};
pub use guardian_triage::{
    GuardianPermissionMode, GuardianRiskClass, GuardianTriageDecision, GuardianVerdict,
    MAX_GUARDIAN_SUMMARY_BYTES, triage_tool_action,
};
pub use harness_primitives::{
    DEFAULT_MCP_IDLE_TIMEOUT_MS, EffectiveSkill, HarnessSpecError, HookExitPolicy, HookExitVerdict,
    HookSpec, LifecycleHookEvent, McpEffect, McpEvent, McpMultiplexKey, McpRejectReason,
    McpServerFsm, McpServerSpec, McpServerState, McpToolSummary, McpTripReason, ResolvedSecretSlot,
    SecretRef, SecretRefError, SecretRefIssuer, SecretRefPair, SecretRefResolverGate,
    SecretRefScheme, SkillBinding, SkillBindingTarget, SkillManifest, SkillResolutionContext,
    SkillScope, SlashCommandSpec, SlashCommandTarget, evaluate_hook_exit, resolve_effective_skills,
};
pub use hash::{ContentDigest, DigestParseError, Sha256, sha256};
pub use id::{
    ActionId, AttemptEpoch, AttemptId, BackendId, BasisPoints, BotId, CapsuleId, CuaRunId,
    DeterministicIdGen, ExecutionEpoch, ExecutionHostId, FallbackChainId, GroupId, IdGen,
    MemberVersion, MemoryId, MonotonicUuidGen, PoolId, RequestId, Revision, SampleId, Seq,
    SessionId, SoulRev, TurnId, UsageRecordId, UuidParseError, UuidV7, WindowId, WorkspaceScopeId,
};
pub use keep_awake::{
    DEFAULT_KEEP_AWAKE_MAX_LEASES, DEFAULT_KEEP_AWAKE_MAX_TTL_MS, KeepAwakeConfig, KeepAwakeEffect,
    KeepAwakeError, KeepAwakeLeaseId, KeepAwakeLeaseRecord, KeepAwakeLeaseScope, KeepAwakeMode,
    KeepAwakeTracker,
};
pub use lock_hierarchy::{
    AssertAscending, CheckoutMutex, CommonDirMutex, DeletionMutex, LOCK_LEVEL_CHECKOUT,
    LOCK_LEVEL_COMMON_DIR, LOCK_LEVEL_DELETION, LOCK_LEVEL_TURN_START, LOCK_LEVEL_WORKTREE_LEASE,
    LockOrderError, LockToken, OrderedGuard, OrderedMutex, OrderedMutexGuard, OrderedRwLock,
    OrderedRwLockReadGuard, OrderedRwLockWriteGuard, TurnStartMutex, WorktreeLeaseMutex,
    held_lock_levels,
};
pub use look_around::{
    LOOK_AROUND_REFUSAL_MESSAGE, LookAroundAction, LookAroundBudget, LookAroundCommandRequest,
    LookAroundConfigError, LookAroundDecision, LookAroundDenyReason, LookAroundPolicy,
    LookAroundRunDecision, LookAroundRunRequest, LookAroundScheduleGuard, LookAroundSkipReason,
    LookAroundToolKind, MINUTES_PER_DAY, QuietHours,
};
pub use markdown_export::{
    ExportAttachmentSummary, ExportMessage, ExportMessageSpeaker, ExportToolSummary,
    MAX_EXPORT_CHUNK_BYTES, MAX_SUGGESTED_FILENAME_LEN, MIN_EXPORT_CHUNK_BYTES, MarkdownChunkSlice,
    MarkdownExportError, MarkdownExportInput, RenderedMarkdown, render_sanitized_markdown,
    slice_markdown_chunk, strip_host_home_prefixes, suggested_export_filename,
};
pub use mcp_compaction::{
    CompactedMcpToolSpec, MAX_MCP_TOOL_SPEC_BYTES, MAX_MCP_TOTAL_EXPOSURE_BYTES,
    MAX_SESSION_ANCHORED_MCP_TOOLS, MCP_TOOL_SEARCH_DEFAULT_LIMIT, RawMcpToolSpec,
    compact_mcp_tool_spec, rank_mcp_tools, requires_mcp_lazy_search,
};
pub use mcp_oauth_policy::{
    AuthorizationServerMetadata, BearerChallenge, BearerHeader, RefreshGate, RefreshTicket,
    Registration, authorization_server_metadata_url, bearer_header, canonical_resource,
    parse_bearer_challenge, pkce_s256, protected_resource_metadata_url, valid_callback,
};
pub use memory::{
    Bot, ContextPriorityLayer, MEMORY_UNDO_WINDOW_MS, MemoryEntry, MemoryError, MemoryKind,
    MemoryLedger, MemoryProvenance, MemoryQuery, MemoryScope, MemorySource, ProvenanceTrust,
    SecretFinding, SecretRedactor, Soul, WorkspaceScope, compare_memory_priority,
};
pub use patch_engine::{
    AppliedHunk, MatchLevel, PatchApplyResult, PatchError, PatchHunk, apply_hunks, format_hashline,
    line_hash4, normalize_unicode_ascii, revert_single_hunk, seek_sequence,
};
pub use privacy_shield::{
    HexignoreError, HexignoreState, MAX_GLOBSTAR_PER_RULE, MAX_HEXIGNORE_BYTES,
    MAX_HEXIGNORE_LINE_BYTES, MAX_HEXIGNORE_RULES, MAX_PATH_SEGMENT_BYTES, MAX_REL_PATH_BYTES,
    PrivacyBlockReason, PrivacyDecision, PrivacyShield, is_builtin_high_risk_segment,
    is_index_noise_dir,
};
pub use prompt_engine::{
    CODEX_ADDITIONAL_CONTEXT_MAX_BYTES, CodexContextChunk, CompiledPrompt, MEMORY_FENCE_HEADER,
    PromptCompileAudit, PromptCompileInput, PromptScenario, RoomHistoryMessage, UntrustedFragment,
    chunk_codex_additional_context, compile_prompt, compile_prompt_with_context, estimate_tokens,
    format_completed_receipts, format_fenced_memory, format_quoted_room_history,
    is_placeholder_soul, render_fallback_markdown,
};
pub use prompt_trigger::{
    AppendOnlyEntry, CacheRegressionSignal, CitationError, CompactionAnchor, ComposerCitation,
    DEFAULT_COALESCE_WINDOW_MS, DEFAULT_REPLAY_TTL_MS, L0Frozen, L1VersionedMemory, L2AppendOnly,
    L3Volatile, MAX_ELEMENT_HTML_CHARS, MAX_PREVIEW_ANNOTATIONS, MAX_PROGRAM_STATUS_CHARS,
    MAX_REVIEW_DIFF_CHARS, MAX_TERMINAL_CHARS, MAX_TRIGGER_DEPTH, PayloadTrust,
    ProgramStatusUpdate, PromptCacheKey, PromptEnvelope, PromptEnvelopeError, StartedTrigger,
    Trigger, TriggerDecision, TriggerError, TriggerScheduler, TriggerSource, TriggerTarget,
    detect_cache_regression,
};
pub use repomap::{RepoFile, RepoLanguage, RepoMap};
pub use scm_worktree::{
    AUTO_STASH_MESSAGE, AccountQuotaSnapshot, AccountScope, ActiveTurnGuard, ActiveTurnGuardError,
    ApiResponseDisposition, BRANCH_SWITCH_LOCK_ORDER, BranchSwitchPlan, BranchSwitchRequest,
    CheckRunSample, CheckRunStatus, CheckoutKind, DEFAULT_RESERVE_RATIO_BPS, GitMutationKind,
    LeaseError, LeaseLevel, LeaseTarget, LeaseToken, MAX_GIT_BRANCH_NAME_BYTES, MAX_SYMLINK_HOPS,
    QuotaDenyReason, QuotaGateDecision, QuotaReserveGate, ReclaimBlockedReason, ReclaimGateFailure,
    ReclaimPrecheck, RequestPriority, ScmLockAcquisition, ScmPolicyError, ScmScopeError,
    WorktreeId, WorktreeLeaseManager, WorktreeLeaseSlot, WorktreeLeaseTarget, WorktreeLifecycle,
    WorktreeSpec, WorktreeStateMachine, dedupe_superseded_check_runs, evaluate_branch_switch,
    plan_multi_root_leases, resolve_symlink_chain, validate_cat_file_spec,
    validate_git_branch_name,
};
pub use secret_ref::{
    LeaseInvalidation, SECRET_LEASE_MS, SecretLease, SecretLeaseEpoch, SecretRefUri,
};
pub use session::{
    ActiveTurn, BackendBinding, CAPSULE_SCHEMA_VERSION, CanonicalSession, CapsuleBudgetError,
    CapsuleIdentityHeader, CapsuleManifest, CapsulePendingEffect, CapsuleToolReceipt,
    CapsuleVerifyError, EntryAuthor, EntryRole, FinalizedTurn, HandoffCapsule, HandoffCapsuleInput,
    HandoffSanitizeError, RebuildReason, ResumeDecision, SessionError, SessionSnapshot,
    SessionTarget, StructuredHandoffRequest, StructuredHandoffSummary, SupersededPartial,
    SupersededPartialPolicy, TimelineEntry, TurnTerminalOutcome, WorkspaceSnapshot, verify_capsule,
};
pub use slash_commands::{
    ExpandedSlashPrompt, MAX_EXPANDED_SLASH_PROMPT_BYTES, MAX_SLASH_TEMPLATE_BYTES,
    ParsedSlashCommand, SlashCommandError, SlashCommandFrontmatter, expand_slash_command,
    expand_slash_markdown, parse_slash_command_markdown, tokenize_slash_arguments,
};
pub use spend_guard::{
    CircuitBreakerVerdict, CircuitHaltReason, CircuitWarnReason, DEFAULT_MAX_GROUP_HOPS,
    DEFAULT_MAX_PING_PONG_CYCLES, DEFAULT_MAX_TOOL_STEPS_PER_TURN, ExecutionCircuitBreaker,
    GroupLoopGuard, LoopBreakReason, LoopGuardDecision, MICRO_USD_PER_USD, SpendGuardDecision,
    SpendGuardError, SpendGuardScope, SpendLedgerSnapshot, SpendLimitBand, SpendPolicy,
    ToolStepDecision, ToolStepGuard,
};
pub use steer_policy::{
    ACP_STEER_GRACE_MS, MAX_AUTO_STEER_DEPTH, SteerAction, SteerCapability, SteerEvalInput,
    SteerRejectReason, TurnSteerPhase, UnattendedGuardInput, evaluate_steer,
};
pub use switchover::{
    ActionFingerprint, ActionKey, ActionLedger, ActionLedgerError, ActionOwner,
    ActionProposalOutcome, ActionState, DecisionInput, DomainEffect, EffectReceipt,
    GroupTurnCoordinator, NotAppliedProof, RunState, StagedSwitchTx, SwitchTxError, SwitchoverFsm,
    SwitchoverOutcome, SwitchoverPauseReason, SwitchoverState,
};
pub use telemetry::{
    BillingMode, BillingScope, CounterBasis, CounterScope, IdentityConfidence, LOW_QUOTA_CLEAR_BPS,
    LOW_QUOTA_ENTER_BPS, MeasurementSource, NormalizedTokenBuckets, PauseReason, PoolBudget,
    ProbeGateDecision, ProbeRejectReason, QuotaBudgetError, QuotaEvaluation, QuotaFreshness,
    QuotaSnapshot, QuotaTracker, RateLimitEnforcement, RateLimitWindow, SpeedMeter,
    TimedOutputRateEstimator, TokenCounts, UsageDedupeKey, UsageDelta, UsageEventOrigin,
    UsageIngestOutcome, UsageLedger, UsageRecord, evaluate_probe_request,
};
pub use time::{Clock, Entropy, LogicalTime, SeededEntropy, TimestampMs, VirtualClock};
pub use upgrade_manifest::{
    MANIFEST_SCHEMA_VERSION, ManifestError, ManifestPayload, ManifestSignature, PreReleaseId,
    ReleaseManifest, SIGNING_DOMAIN, SemVer, UpgradeEligibility, UpgradeEligibilityError,
    canonical_signing_bytes, canonical_signing_bytes_from_json, parse_semver,
    validate_upgrade_eligibility,
};
pub use upgrade_recovery::{
    CheckpointPhase, DEFAULT_MAX_RECOVERY_ATTEMPTS, HumanReviewReason, RecoveryAction,
    RecoveryReducer, ResumeCheckpoint, SnapshotObservedFiles, SnapshotPrecheck,
    SnapshotPrecheckError, SnapshotPrecheckProof, SqliteSnapshotManifest, UpgradeError,
    UpgradeEvent, UpgradeFsm, UpgradePhase, UpgradeRollbackReason,
};
pub use user_hooks::{
    HookDecision, HookError, HookEvent, HookExit, HookIndex, HookOutcome, HookScope, HookStdout,
    InputReview, OnFailure, UserToolHookSpec, evaluate_user_hook_exit, hook_feedback,
    merge_pre_tool_verdict,
};
pub use voice_policy::{
    PinnedSttModel, PolishAttempt, PolishFallbackReason, PolishResolution, SttEngineKind,
    VOICE_BITS_PER_SAMPLE, VOICE_BYTES_PER_SECOND, VOICE_CHANNELS, VOICE_MAX_DURATION_MS,
    VOICE_MAX_HOTWORD_BYTES, VOICE_MAX_HOTWORDS, VOICE_MAX_PAYLOAD_BYTES, VOICE_MAX_PCM_DATA_BYTES,
    VOICE_MAX_TRANSCRIPT_BYTES, VOICE_POLISH_TIMEOUT_MS, VOICE_SAMPLE_RATE_HZ,
    VOICE_STT_IDLE_TTL_SECS, ValidatedWav, VoicePolicyError, VoiceTrackKind, encode_pcm16_mono_wav,
    estimate_pcm_duration_ms, is_fallback_allowed, is_valid_sha256_hex, merge_hotword_sources,
    pinned_local_model, pinned_local_models, resolve_polish_outcome, sanitize_hotwords,
    validate_language_hint, validate_track_engine, validate_wav_16k_mono_pcm, verify_model_sha256,
};
pub use workspace_set::{
    CheckedRoot, ResolvedWorkspacePath, RootAccess, RootFingerprint, WorkspaceSetSpec,
};
pub use workspace_tree_policy::{
    DROP_STREAM_COPY_CHUNK_BYTES, DropBatchBudgetInput, MAX_DROP_BATCH_TOTAL_BYTES,
    MAX_DROP_RECURSION_DEPTH, MAX_DROP_SINGLE_FILE_BYTES, MAX_DROP_TOP_LEVEL_ITEMS,
    MAX_DROP_TOTAL_FILES, MAX_TRASH_DESCENDANT_SCAN, TreePolicyError, check_drop_batch_budget,
    has_ancestor_inode_cycle, next_keep_both_name, validate_rename_operation,
    validate_trash_operation, validate_workspace_rel_path,
};
pub use worktree_pool::{
    CowSeedDecision, CowSeedInput, MIN_COW_FREE_BYTES, PoolCleanCheck, PoolReturn, PoolSlot,
    SafeCloneUrlPolicy, WorktreePoolStateMachine, plan_cow_seed,
};
