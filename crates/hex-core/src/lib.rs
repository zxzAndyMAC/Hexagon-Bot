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

pub mod auth;
pub mod backend;
pub mod cua;
pub mod fallback;
pub mod group;
pub mod hash;
pub mod id;
pub mod memory;
pub mod session;
pub mod switchover;
pub mod telemetry;
pub mod time;

pub use auth::{
    AuthError, AuthVerifier, AuthVerifyContext, AuthorityIssuer, AuthorityPair, Authorized,
    ConsumedPermit, CredentialRef, FencingToken, PlatformHandleIssuer, PlatformHandlePair,
    PlatformHandleVerifier, RunRef, SecretHandle,
};
pub use backend::{
    AbnormalBadge, AgentBackend, AuthAxis, BackendObservation, BackendTransport, BackendUiStatus,
    CapabilityMask, ExecutionMode, InstallationAxis, ProbeBinding, ProtocolAxis, SessionReadyAxis,
    View3BackendState,
};
pub use cua::{
    ContentTrust, CssBoundingBox, CuaRun, CuaState, CuaTarget, ElementAnnotation,
    ElementAnnotationInput, FocusError, FocusGuard, FocusTicket,
};
pub use fallback::{
    CandidateRequirements, CandidateSelection, ChainConfigState, ChainError, DataEgressScope,
    FailureClassification, FailureGate, FailureKind, FailureSignal, FallbackChain, FallbackSlot,
    ProviderErrorCode, ProviderFamily, RateLimitDimension, SignalOrigin, SlotHealth,
    SlotSkipReason, SpendLimitScope, SwitchoverMode, SwitchoverPolicy, classify_failure,
};
pub use group::{
    AssemblyDraft, BotHandoffDecision, DEFAULT_MAX_BOT_HOPS, DraftBotSpec, DraftConfirmation,
    DraftError, Group, GroupError, GroupPolicy, HandoffRejectReason, RouteDecision, RoutingMode,
    UnroutedReason, UserWave, WaveControl,
};
pub use hash::{ContentDigest, DigestParseError, Sha256, sha256};
pub use id::{
    ActionId, AttemptEpoch, AttemptId, BackendId, BasisPoints, BotId, CapsuleId, CuaRunId,
    DeterministicIdGen, ExecutionEpoch, ExecutionHostId, FallbackChainId, GroupId, IdGen,
    MemberVersion, MemoryId, MonotonicUuidGen, PoolId, RequestId, Revision, SampleId, Seq,
    SessionId, SoulRev, TurnId, UsageRecordId, UuidParseError, UuidV7, WindowId, WorkspaceScopeId,
};
pub use memory::{
    Bot, ContextPriorityLayer, MEMORY_UNDO_WINDOW_MS, MemoryEntry, MemoryError, MemoryKind,
    MemoryLedger, MemoryProvenance, MemoryQuery, MemoryScope, MemorySource, ProvenanceTrust,
    SecretFinding, SecretRedactor, Soul, WorkspaceScope, compare_memory_priority,
};
pub use session::{
    ActiveTurn, BackendBinding, CAPSULE_SCHEMA_VERSION, CanonicalSession, CapsuleBudgetError,
    CapsuleIdentityHeader, CapsuleManifest, CapsulePendingEffect, CapsuleToolReceipt,
    CapsuleVerifyError, EntryAuthor, EntryRole, FinalizedTurn, HandoffCapsule, HandoffCapsuleInput,
    RebuildReason, ResumeDecision, SessionError, SessionSnapshot, SessionTarget, SupersededPartial,
    SupersededPartialPolicy, TimelineEntry, TurnTerminalOutcome, WorkspaceSnapshot, verify_capsule,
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
