//! D18 D2 4-tier progressive autonomy policy, L1 compile-time unforgeable human
//! approval guard (`Authorized<HumanPrincipal, ApproveOp>`), and Push/Setup Hook
//! SHA-256 + `(device_id, inode)` TOCTOU verification gate.
//!
//! Security cost model (fail-closed):
//! - False negative (requiring a fresh human approval after a hook file changes
//!   or refusing an escalation): costs one human click.
//! - False positive (accepting an agent-forged approval or executing a TOCTOU-swapped
//!   Git hook): causes arbitrary unreviewed code execution.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::auth::{
    AuthError, AuthVerifier, AuthVerifyContext, AuthorityIssuer, AuthorityPair, Authorized,
    FencingToken,
};
use crate::hash::{ContentDigest, Sha256};
use crate::id::BotId;
use crate::time::{Entropy, LogicalTime};

pub use crate::guardian_triage::{
    GuardianPermissionMode, GuardianRiskClass, GuardianTriageDecision, GuardianVerdict,
    MAX_GUARDIAN_SUMMARY_BYTES, triage_tool_action,
};

/// Git configuration argument that disables repository hooks unconditionally.
pub const DISABLED_HOOKS_GIT_ARG: &str = "-c core.hooksPath=/dev/null";

/// D2 4-tier progressive autonomy level.
///
/// Ordered monotonically from least privileged (`L0`) to most privileged (`L3`):
/// - `L0`: Read-only auto;
/// - `L1`: Workspace idempotent write auto;
/// - `L2`: Scoped external / high-impact actions;
/// - `L3`: Irreversible / credential / Push or Setup Hook execution (requires human approval).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AutonomyLevel {
    L0,
    L1,
    L2,
    L3,
}

impl fmt::Display for AutonomyLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::L0 => f.write_str("L0"),
            Self::L1 => f.write_str("L1"),
            Self::L2 => f.write_str("L2"),
            Self::L3 => f.write_str("L3"),
        }
    }
}

/// Errors produced by [`AutonomyPolicy`] delegation and trust-suggestion application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutonomyError {
    EscalationDenied {
        parent: AutonomyLevel,
        requested: AutonomyLevel,
    },
    ApprovalAuth(AuthError),
    SuggestionDigestMismatch {
        expected: ContentDigest,
        actual: ContentDigest,
    },
}

impl fmt::Display for AutonomyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EscalationDenied { parent, requested } => write!(
                f,
                "autonomy escalation denied: requested {requested} exceeds parent {parent}"
            ),
            Self::ApprovalAuth(err) => write!(f, "human approval verification failed: {err}"),
            Self::SuggestionDigestMismatch { expected, actual } => write!(
                f,
                "approval digest mismatch for trust suggestion: expected {expected}, got {actual}"
            ),
        }
    }
}

impl std::error::Error for AutonomyError {}

impl From<AuthError> for AutonomyError {
    fn from(value: AuthError) -> Self {
        Self::ApprovalAuth(value)
    }
}

mod private {
    pub trait Sealed {}
    impl Sealed for super::HumanPrincipal {}
}

/// Sealed marker trait implemented EXCLUSIVELY for [`HumanPrincipal`].
///
/// Explicitly NOT implemented for [`AgentPrincipal`] or [`McpPrincipal`]:
///
/// ```compile_fail,E0277
/// use hex_core::{AgentPrincipal, HumanOnlyPrincipal};
/// fn require_human<P: HumanOnlyPrincipal>() {}
/// require_human::<AgentPrincipal>();
/// ```
///
/// ```compile_fail,E0277
/// use hex_core::{HumanOnlyPrincipal, McpPrincipal};
/// fn require_human<P: HumanOnlyPrincipal>() {}
/// require_human::<McpPrincipal>();
/// ```
///
/// Positive control (`HumanPrincipal` satisfies `HumanOnlyPrincipal`):
/// ```
/// use hex_core::{HumanOnlyPrincipal, HumanPrincipal};
/// fn require_human<P: HumanOnlyPrincipal>() {}
/// require_human::<HumanPrincipal>();
/// ```
pub trait HumanOnlyPrincipal: private::Sealed {}

/// Unforgeable principal marker proving an approval originated from a human session.
///
/// Intentionally has a private field, no public constructor, and omits `Clone`, `Copy`, `Default`:
///
/// ```compile_fail,E0451
/// use hex_core::HumanPrincipal;
/// let _forged = HumanPrincipal { _private: () };
/// ```
#[derive(PartialEq, Eq)]
pub struct HumanPrincipal {
    _private: (),
}

impl HumanOnlyPrincipal for HumanPrincipal {}

/// Principal representing an autonomous agent bot (cannot forge [`HumanPrincipal`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AgentPrincipal {
    bot_id: BotId,
}

impl AgentPrincipal {
    #[must_use]
    pub const fn new(bot_id: BotId) -> Self {
        Self { bot_id }
    }

    #[must_use]
    pub const fn bot_id(self) -> BotId {
        self.bot_id
    }
}

/// Principal representing an MCP server actor (cannot forge [`HumanPrincipal`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct McpPrincipal {
    server_name: String,
}

impl McpPrincipal {
    #[must_use]
    pub fn new(server_name: impl Into<String>) -> Self {
        Self {
            server_name: server_name.into(),
        }
    }

    #[must_use]
    pub fn server_name(&self) -> &str {
        &self.server_name
    }
}

/// Operation payload bound to the exact SHA-256 digest of the approved action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ApproveOp {
    action_digest: ContentDigest,
}

impl ApproveOp {
    #[must_use]
    pub const fn for_digest(action_digest: ContentDigest) -> Self {
        Self { action_digest }
    }

    #[must_use]
    pub const fn action_digest(self) -> ContentDigest {
        self.action_digest
    }
}

/// Input parameters for issuing a single-use human approval permit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HumanApprovalRequest {
    pub subject: BotId,
    pub action_digest: ContentDigest,
    pub fencing: Option<FencingToken>,
    pub issued_at: LogicalTime,
    pub expires_at: LogicalTime,
}

/// Verification context required to consume an `Authorized<HumanPrincipal, ApproveOp>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HumanApprovalVerifyCtx {
    pub now: LogicalTime,
    pub expected_subject: BotId,
    pub expected_action_digest: ContentDigest,
    pub expected_fencing: Option<FencingToken>,
    pub min_revocation_epoch: u64,
}

/// Consumed single-use proof returned by [`HumanApprovalVerifier::verify_and_consume`] (`!Clone`, `!Copy`).
#[derive(Debug, PartialEq, Eq)]
pub struct ConsumedHumanApproval {
    subject: BotId,
    action_digest: ContentDigest,
    fencing: Option<FencingToken>,
    consumed_at: LogicalTime,
}

impl ConsumedHumanApproval {
    #[must_use]
    pub const fn subject(&self) -> BotId {
        self.subject
    }

    #[must_use]
    pub const fn action_digest(&self) -> ContentDigest {
        self.action_digest
    }

    #[must_use]
    pub const fn fencing(&self) -> Option<FencingToken> {
        self.fencing
    }

    #[must_use]
    pub const fn consumed_at(&self) -> LogicalTime {
        self.consumed_at
    }
}

/// Paired bootstrap minting the ONLY [`HumanApprovalAuthority`] and paired [`HumanApprovalVerifier`].
///
/// Wraps [`AuthorityPair::bootstrap`] so all human approvals carry a paired 256-bit seal.
pub struct HumanApprovalPair;

impl HumanApprovalPair {
    #[must_use]
    pub fn bootstrap(
        entropy: &mut dyn Entropy,
    ) -> (HumanApprovalAuthority, HumanApprovalVerifier) {
        let (issuer, verifier) = AuthorityPair::bootstrap(entropy);
        (
            HumanApprovalAuthority { issuer },
            HumanApprovalVerifier { verifier },
        )
    }
}

/// Sole constructor of `Authorized<HumanPrincipal, ApproveOp>` (`!Clone`, `!Copy`, `!Debug`, `!Display`).
pub struct HumanApprovalAuthority {
    issuer: AuthorityIssuer,
}

impl HumanApprovalAuthority {
    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.issuer.revocation_epoch()
    }

    pub fn advance_revocation_epoch(&mut self) -> u64 {
        self.issuer.advance_revocation_epoch()
    }

    /// Mints a single-use `Authorized<HumanPrincipal, ApproveOp>` permit.
    pub fn issue_approval(
        &self,
        req: HumanApprovalRequest,
    ) -> Result<Authorized<HumanPrincipal, ApproveOp>, AuthError> {
        self.issuer.issue(
            req.subject,
            HumanPrincipal { _private: () },
            ApproveOp::for_digest(req.action_digest),
            req.fencing,
            req.issued_at,
            req.expires_at,
        )
    }
}

/// Paired verifier enforcing seal, monotonic validity, revocation epoch, subject,
/// fencing token, and exact action digest on `Authorized<HumanPrincipal, ApproveOp>`.
///
/// # L1 Compile-Time Unforgeability Doctests
///
/// Passing `Authorized<AgentPrincipal, ApproveOp>` fails at compile time (`E0308`):
/// ```compile_fail,E0308
/// use hex_core::{
///     AgentPrincipal, ApproveOp, AuthorityPair, BotId, DeterministicIdGen, HumanApprovalPair,
///     HumanApprovalVerifyCtx, LogicalTime, SeededEntropy, sha256,
/// };
/// let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 1);
/// let mut ent_a = SeededEntropy::from_seed(1);
/// let mut ent_b = SeededEntropy::from_seed(2);
/// let (generic_issuer, _) = AuthorityPair::bootstrap(&mut ent_a);
/// let (_, human_verifier) = HumanApprovalPair::bootstrap(&mut ent_b);
/// let bot = BotId::generate(&mut id_gen);
/// let digest = sha256(b"action");
/// let agent_permit = generic_issuer
///     .issue(
///         bot,
///         AgentPrincipal::new(bot),
///         ApproveOp::for_digest(digest),
///         None,
///         LogicalTime::new(0),
///         LogicalTime::new(100),
///     )
///     .ok();
/// if let Some(permit) = agent_permit {
///     let ctx = HumanApprovalVerifyCtx {
///         now: LogicalTime::new(10),
///         expected_subject: bot,
///         expected_action_digest: digest,
///         expected_fencing: None,
///         min_revocation_epoch: 1,
///     };
///     let _ = human_verifier.verify_and_consume(permit, &ctx);
/// }
/// ```
///
/// Passing `Authorized<McpPrincipal, ApproveOp>` fails at compile time (`E0308`):
/// ```compile_fail,E0308
/// use hex_core::{
///     ApproveOp, AuthorityPair, BotId, DeterministicIdGen, HumanApprovalPair,
///     HumanApprovalVerifyCtx, LogicalTime, McpPrincipal, SeededEntropy, sha256,
/// };
/// let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 2);
/// let mut ent_a = SeededEntropy::from_seed(3);
/// let mut ent_b = SeededEntropy::from_seed(4);
/// let (generic_issuer, _) = AuthorityPair::bootstrap(&mut ent_a);
/// let (_, human_verifier) = HumanApprovalPair::bootstrap(&mut ent_b);
/// let bot = BotId::generate(&mut id_gen);
/// let digest = sha256(b"action");
/// let mcp_permit = generic_issuer
///     .issue(
///         bot,
///         McpPrincipal::new("mcp-srv"),
///         ApproveOp::for_digest(digest),
///         None,
///         LogicalTime::new(0),
///         LogicalTime::new(100),
///     )
///     .ok();
/// if let Some(permit) = mcp_permit {
///     let ctx = HumanApprovalVerifyCtx {
///         now: LogicalTime::new(10),
///         expected_subject: bot,
///         expected_action_digest: digest,
///         expected_fencing: None,
///         min_revocation_epoch: 1,
///     };
///     let _ = human_verifier.verify_and_consume(permit, &ctx);
/// }
/// ```
///
/// Cloning `Authorized<HumanPrincipal, ApproveOp>` fails at compile time (`E0277`):
/// ```compile_fail,E0277
/// use hex_core::{ApproveOp, Authorized, HumanPrincipal};
/// fn require_clone<T: Clone>() {}
/// require_clone::<Authorized<HumanPrincipal, ApproveOp>>();
/// ```
///
/// Double-consuming `Authorized<HumanPrincipal, ApproveOp>` fails at compile time (`E0382`):
/// ```compile_fail,E0382
/// use hex_core::{
///     BotId, DeterministicIdGen, HumanApprovalPair, HumanApprovalRequest, HumanApprovalVerifyCtx,
///     LogicalTime, SeededEntropy, sha256,
/// };
/// let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 3);
/// let mut entropy = SeededEntropy::from_seed(5);
/// let (authority, verifier) = HumanApprovalPair::bootstrap(&mut entropy);
/// let bot = BotId::generate(&mut id_gen);
/// let digest = sha256(b"push-hook");
/// let permit = authority
///     .issue_approval(HumanApprovalRequest {
///         subject: bot,
///         action_digest: digest,
///         fencing: None,
///         issued_at: LogicalTime::new(0),
///         expires_at: LogicalTime::new(100),
///     })
///     .ok();
/// if let Some(permit) = permit {
///     let ctx = HumanApprovalVerifyCtx {
///         now: LogicalTime::new(10),
///         expected_subject: bot,
///         expected_action_digest: digest,
///         expected_fencing: None,
///         min_revocation_epoch: 1,
///     };
///     let _ = verifier.verify_and_consume(permit, &ctx);
///     let _ = verifier.verify_and_consume(permit, &ctx);
/// }
/// ```
///
/// Positive control (paired `HumanApprovalAuthority` + `HumanApprovalVerifier` succeeds once):
/// ```
/// use hex_core::{
///     BotId, DeterministicIdGen, HumanApprovalPair, HumanApprovalRequest, HumanApprovalVerifyCtx,
///     LogicalTime, SeededEntropy, sha256,
/// };
/// let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 4);
/// let mut entropy = SeededEntropy::from_seed(6);
/// let (authority, verifier) = HumanApprovalPair::bootstrap(&mut entropy);
/// let bot = BotId::generate(&mut id_gen);
/// let digest = sha256(b"push-hook");
/// let permit = authority.issue_approval(HumanApprovalRequest {
///     subject: bot,
///     action_digest: digest,
///     fencing: None,
///     issued_at: LogicalTime::new(0),
///     expires_at: LogicalTime::new(100),
/// });
/// assert!(permit.is_ok());
/// if let Ok(permit) = permit {
///     let ctx = HumanApprovalVerifyCtx {
///         now: LogicalTime::new(10),
///         expected_subject: bot,
///         expected_action_digest: digest,
///         expected_fencing: None,
///         min_revocation_epoch: 1,
///     };
///     let consumed = verifier.verify_and_consume(permit, &ctx);
///     assert!(consumed.is_ok());
/// }
/// ```
pub struct HumanApprovalVerifier {
    verifier: AuthVerifier,
}

impl HumanApprovalVerifier {
    #[must_use]
    pub const fn min_revocation_epoch(&self) -> u64 {
        self.verifier.min_revocation_epoch()
    }

    pub fn revoke_below(&mut self, new_min_epoch: u64) -> u64 {
        self.verifier.revoke_below(new_min_epoch)
    }

    pub fn verify_and_consume(
        &self,
        permit: Authorized<HumanPrincipal, ApproveOp>,
        ctx: &HumanApprovalVerifyCtx,
    ) -> Result<ConsumedHumanApproval, AuthError> {
        let expected_scope = HumanPrincipal { _private: () };
        let inner_ctx = AuthVerifyContext {
            now: ctx.now,
            expected_subject: ctx.expected_subject,
            expected_scope: &expected_scope,
            expected_fencing: ctx.expected_fencing.as_ref(),
            min_revocation_epoch: ctx.min_revocation_epoch,
        };
        let consumed = self.verifier.verify_and_consume(permit, &inner_ctx)?;
        let actual_digest = consumed.op().action_digest();
        if actual_digest != ctx.expected_action_digest {
            return Err(AuthError::ScopeMismatch);
        }
        Ok(ConsumedHumanApproval {
            subject: consumed.subject(),
            action_digest: actual_digest,
            fencing: consumed.fencing(),
            consumed_at: consumed.consumed_at(),
        })
    }
}

/// Advisory-only suggestion produced after a clean execution streak.
///
/// Never auto-promotes [`AutonomyPolicy`]; applying it requires consuming a verified
/// `Authorized<HumanPrincipal, ApproveOp>` bound to [`TrustSuggestion::action_digest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrustSuggestion {
    suggested_tier: AutonomyLevel,
    clean_streak: u32,
    action_digest: ContentDigest,
}

impl TrustSuggestion {
    #[must_use]
    pub fn new(suggested_tier: AutonomyLevel, clean_streak: u32) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"hex-trust-suggestion-v1\0");
        let tier_byte = match suggested_tier {
            AutonomyLevel::L0 => 0u8,
            AutonomyLevel::L1 => 1u8,
            AutonomyLevel::L2 => 2u8,
            AutonomyLevel::L3 => 3u8,
        };
        hasher.update(&[tier_byte]);
        hasher.update(&clean_streak.to_be_bytes());
        Self {
            suggested_tier,
            clean_streak,
            action_digest: hasher.finalize(),
        }
    }

    #[must_use]
    pub const fn suggested_tier(self) -> AutonomyLevel {
        self.suggested_tier
    }

    #[must_use]
    pub const fn clean_streak(self) -> u32 {
        self.clean_streak
    }

    #[must_use]
    pub const fn action_digest(self) -> ContentDigest {
        self.action_digest
    }

    #[must_use]
    pub const fn is_advisory_only(self) -> bool {
        true
    }
}

/// Encapsulated D2 progressive autonomy policy enforcing monotonic ceiling clamping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutonomyPolicy {
    max_tier: AutonomyLevel,
    session_tier: AutonomyLevel,
}

impl AutonomyPolicy {
    #[must_use]
    pub const fn new(max_tier: AutonomyLevel, session_tier: AutonomyLevel) -> Self {
        Self {
            max_tier,
            session_tier,
        }
    }

    #[must_use]
    pub const fn max_tier(self) -> AutonomyLevel {
        self.max_tier
    }

    #[must_use]
    pub const fn session_tier(self) -> AutonomyLevel {
        self.session_tier
    }

    /// Returns `min(session_tier, max_tier)` so effective autonomy never exceeds `max_tier`.
    #[must_use]
    pub fn effective_level(self) -> AutonomyLevel {
        self.session_tier.min(self.max_tier)
    }

    /// Monotonically narrows delegated autonomy (`min(parent, requested) <= parent`).
    #[must_use]
    pub fn delegate_narrowed(parent: AutonomyLevel, requested: AutonomyLevel) -> AutonomyLevel {
        parent.min(requested)
    }

    /// Fails closed whenever a child session requests higher autonomy than its parent.
    pub fn try_delegate_strict(
        parent: AutonomyLevel,
        requested: AutonomyLevel,
    ) -> Result<AutonomyLevel, AutonomyError> {
        if requested > parent {
            return Err(AutonomyError::EscalationDenied { parent, requested });
        }
        Ok(requested)
    }

    /// Applies an advisory [`TrustSuggestion`] ONLY after verifying and consuming a paired
    /// `Authorized<HumanPrincipal, ApproveOp>` whose digest matches the suggestion.
    ///
    /// The updated `session_tier` remains clamped to `self.max_tier`.
    pub fn apply_trust_suggestion(
        &mut self,
        suggestion: &TrustSuggestion,
        permit: Authorized<HumanPrincipal, ApproveOp>,
        verifier: &HumanApprovalVerifier,
        ctx: &HumanApprovalVerifyCtx,
    ) -> Result<AutonomyLevel, AutonomyError> {
        let consumed = verifier.verify_and_consume(permit, ctx)?;
        let expected = suggestion.action_digest();
        if consumed.action_digest() != expected {
            return Err(AutonomyError::SuggestionDigestMismatch {
                expected,
                actual: consumed.action_digest(),
            });
        }
        self.session_tier = suggestion.suggested_tier().min(self.max_tier);
        Ok(self.effective_level())
    }
}

/// Four-tier session authorization mode aligned 1:1 with D2 [`AutonomyLevel`] (`L0..=L3`) (D35-5).
///
/// Ordered monotonically from least permissive (`ReadOnlyPlan`) to most permissive (`FullAutonomy`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SessionPermissionMode {
    ReadOnlyPlan,
    #[default]
    ControlledApproval,
    WorkspaceAuto,
    FullAutonomy,
}

impl SessionPermissionMode {
    /// Total 1:1 mapping from [`SessionPermissionMode`] to D2 [`AutonomyLevel`].
    #[must_use]
    pub const fn to_autonomy_level(self) -> AutonomyLevel {
        match self {
            Self::ReadOnlyPlan => AutonomyLevel::L0,
            Self::ControlledApproval => AutonomyLevel::L1,
            Self::WorkspaceAuto => AutonomyLevel::L2,
            Self::FullAutonomy => AutonomyLevel::L3,
        }
    }

    /// Total 1:1 inverse mapping from D2 [`AutonomyLevel`] to [`SessionPermissionMode`].
    #[must_use]
    pub const fn from_autonomy_level(level: AutonomyLevel) -> Self {
        match level {
            AutonomyLevel::L0 => Self::ReadOnlyPlan,
            AutonomyLevel::L1 => Self::ControlledApproval,
            AutonomyLevel::L2 => Self::WorkspaceAuto,
            AutonomyLevel::L3 => Self::FullAutonomy,
        }
    }

    /// Monotonically narrows `self` against `global_d2_ceiling` and optional `parent_effective`.
    ///
    /// Guarantees `effective.to_autonomy_level() <= global_d2_ceiling` and
    /// `effective.to_autonomy_level() <= parent_effective` (when `Some`).
    #[must_use]
    pub fn resolve_effective(
        self,
        global_d2_ceiling: AutonomyLevel,
        parent_effective: Option<AutonomyLevel>,
    ) -> Self {
        let ceiling_clamped =
            AutonomyPolicy::new(global_d2_ceiling, self.to_autonomy_level()).effective_level();
        let effective = match parent_effective {
            Some(parent) => AutonomyPolicy::delegate_narrowed(parent, ceiling_clamped),
            None => ceiling_clamped,
        };
        Self::from_autonomy_level(effective)
    }

    /// Evaluates the D35-5 4x5 `(SessionPermissionMode x ToolRiskClass)` matrix.
    ///
    /// Push/Setup hooks ALWAYS return [`ToolPermissionVerdict::RequireHumanApproval`], even under
    /// [`Self::FullAutonomy`], preserving `Authorized<HumanPrincipal, ApproveOp>`.
    #[must_use]
    pub const fn evaluate_tool_risk(
        self,
        risk: ToolRiskClass,
        is_push_or_setup_hook: bool,
    ) -> ToolPermissionVerdict {
        if is_push_or_setup_hook {
            return ToolPermissionVerdict::RequireHumanApproval;
        }

        match (self, risk) {
            (Self::ReadOnlyPlan, ToolRiskClass::ReadOnlyProbe) => ToolPermissionVerdict::AutoAllow,
            (
                Self::ReadOnlyPlan,
                ToolRiskClass::WorkspaceWrite
                | ToolRiskClass::CommandExec
                | ToolRiskClass::ExternalSideEffect
                | ToolRiskClass::DestructiveMutation,
            ) => ToolPermissionVerdict::DenyReadOnlyPlan,

            (Self::ControlledApproval, ToolRiskClass::ReadOnlyProbe) => {
                ToolPermissionVerdict::AutoAllow
            }
            (
                Self::ControlledApproval,
                ToolRiskClass::WorkspaceWrite | ToolRiskClass::CommandExec,
            ) => ToolPermissionVerdict::RequireScopedApproval,
            (
                Self::ControlledApproval,
                ToolRiskClass::ExternalSideEffect | ToolRiskClass::DestructiveMutation,
            ) => ToolPermissionVerdict::RequireHumanApproval,

            (
                Self::WorkspaceAuto,
                ToolRiskClass::ReadOnlyProbe | ToolRiskClass::WorkspaceWrite,
            ) => ToolPermissionVerdict::AutoAllow,
            (
                Self::WorkspaceAuto,
                ToolRiskClass::CommandExec | ToolRiskClass::ExternalSideEffect,
            ) => ToolPermissionVerdict::RequireScopedApproval,
            (Self::WorkspaceAuto, ToolRiskClass::DestructiveMutation) => {
                ToolPermissionVerdict::RequireHumanApproval
            }

            (
                Self::FullAutonomy,
                ToolRiskClass::ReadOnlyProbe
                | ToolRiskClass::WorkspaceWrite
                | ToolRiskClass::CommandExec,
            ) => ToolPermissionVerdict::AutoAllow,
            (Self::FullAutonomy, ToolRiskClass::ExternalSideEffect) => {
                ToolPermissionVerdict::RequireScopedApproval
            }
            (Self::FullAutonomy, ToolRiskClass::DestructiveMutation) => {
                ToolPermissionVerdict::RequireHumanApproval
            }
        }
    }
}

impl From<SessionPermissionMode> for AutonomyLevel {
    fn from(value: SessionPermissionMode) -> Self {
        value.to_autonomy_level()
    }
}

impl From<AutonomyLevel> for SessionPermissionMode {
    fn from(value: AutonomyLevel) -> Self {
        Self::from_autonomy_level(value)
    }
}

impl fmt::Display for SessionPermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadOnlyPlan => f.write_str("read_only_plan"),
            Self::ControlledApproval => f.write_str("controlled_approval"),
            Self::WorkspaceAuto => f.write_str("workspace_auto"),
            Self::FullAutonomy => f.write_str("full_autonomy"),
        }
    }
}

/// Five explicit tool risk categories governed by the D35-5 authorization matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ToolRiskClass {
    ReadOnlyProbe,
    WorkspaceWrite,
    CommandExec,
    ExternalSideEffect,
    DestructiveMutation,
}

/// Deterministic gate verdict returned by [`SessionPermissionMode::evaluate_tool_risk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolPermissionVerdict {
    AutoAllow,
    RequireScopedApproval,
    RequireHumanApproval,
    DenyReadOnlyPlan,
}

/// Stateful D35-5 session ceiling configuration pairing a global D2 ceiling with an optional
/// parent-session effective bound.
///
/// Fail-closed cost model:
/// - False negative (requiring scoped or human approval): costs one user confirmation click.
/// - False positive (auto-allowing a destructive mutation, push/setup hook, or exceeding a global
///   or parent ceiling): causes unreviewed side effects or privilege escalation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionPermissionPolicy {
    global_d2_ceiling: AutonomyLevel,
    parent_effective: Option<AutonomyLevel>,
}

impl SessionPermissionPolicy {
    #[must_use]
    pub const fn new(
        global_d2_ceiling: AutonomyLevel,
        parent_effective: Option<AutonomyLevel>,
    ) -> Self {
        Self {
            global_d2_ceiling,
            parent_effective,
        }
    }

    #[must_use]
    pub const fn global_d2_ceiling(self) -> AutonomyLevel {
        self.global_d2_ceiling
    }

    #[must_use]
    pub const fn parent_effective(self) -> Option<AutonomyLevel> {
        self.parent_effective
    }

    /// Resolves the effective mode for `requested` under this policy's ceilings.
    #[must_use]
    pub fn effective_mode(self, requested: SessionPermissionMode) -> SessionPermissionMode {
        requested.resolve_effective(self.global_d2_ceiling, self.parent_effective)
    }

    /// Resolves `requested` against this policy's ceilings and evaluates `risk` in one step.
    #[must_use]
    pub fn evaluate(
        self,
        requested: SessionPermissionMode,
        risk: ToolRiskClass,
        is_push_or_setup_hook: bool,
    ) -> ToolPermissionVerdict {
        self.effective_mode(requested)
            .evaluate_tool_risk(risk, is_push_or_setup_hook)
    }

    /// Derives a monotonically narrowed child policy bounded by `parent_requested`'s effective level.
    #[must_use]
    pub fn child_policy(self, parent_requested: SessionPermissionMode) -> Self {
        let parent_eff = self.effective_mode(parent_requested).to_autonomy_level();
        Self {
            global_d2_ceiling: self.global_d2_ceiling,
            parent_effective: Some(parent_eff),
        }
    }
}

/// Filesystem identity anchor (`(device_id, inode, sha256)`) used to defeat TOCTOU swaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileIdentity {
    pub device_id: u64,
    pub inode: u64,
    pub sha256: ContentDigest,
}

/// Category of Git or worktree hook subject to SHA-256 pre-execution approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HookKind {
    PrePush,
    ReferenceTransaction,
    PostCheckout,
    WorktreeSetup,
    CustomConfigHook,
}

impl HookKind {
    const fn tag_byte(self) -> u8 {
        match self {
            Self::PrePush => 1,
            Self::ReferenceTransaction => 2,
            Self::PostCheckout => 3,
            Self::WorktreeSetup => 4,
            Self::CustomConfigHook => 5,
        }
    }
}

/// Observed snapshot of a single repository hook file prior to execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookSnapshot {
    pub kind: HookKind,
    pub relative_label: String,
    pub preview_summary: String,
    pub identity: FileIdentity,
}

/// Validated inventory of discovered repository hooks to evaluate before `git push` or worktree setup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HookInventory {
    hooks: Vec<HookSnapshot>,
}

impl HookInventory {
    /// Constructs a validated [`HookInventory`], rejecting empty/whitespace `relative_label`s
    /// and duplicate `relative_label`s.
    pub fn new(hooks: Vec<HookSnapshot>) -> Result<Self, HookGateError> {
        let mut seen_labels: BTreeSet<String> = BTreeSet::new();
        let mut normalized = Vec::with_capacity(hooks.len());
        for mut hook in hooks {
            let trimmed = hook.relative_label.trim();
            if trimmed.is_empty() {
                return Err(HookGateError::EmptyHookLabel { kind: hook.kind });
            }
            let owned = trimmed.to_owned();
            if !seen_labels.insert(owned.clone()) {
                return Err(HookGateError::DuplicateHookEntry {
                    kind: hook.kind,
                    relative_label: owned,
                });
            }
            hook.relative_label = owned;
            normalized.push(hook);
        }
        Ok(Self { hooks: normalized })
    }

    #[must_use]
    pub const fn empty() -> Self {
        Self { hooks: Vec::new() }
    }

    #[must_use]
    pub fn hooks(&self) -> &[HookSnapshot] {
        &self.hooks
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// Computes a deterministic, order-independent SHA-256 digest over sorted
    /// `(kind, relative_label, device_id, inode, sha256)` tuples.
    ///
    /// Display-only `preview_summary` text is intentionally excluded from the digest so
    /// approval binding stays strictly tied to filesystem TOCTOU identity (`device_id`,
    /// `inode`, `sha256`) and hook label/kind regardless of input ordering.
    #[must_use]
    pub fn combined_digest(&self) -> ContentDigest {
        let mut entries: Vec<(u8, &str, u64, u64, [u8; 32])> = self
            .hooks
            .iter()
            .map(|h| {
                (
                    h.kind.tag_byte(),
                    h.relative_label.as_str(),
                    h.identity.device_id,
                    h.identity.inode,
                    *h.identity.sha256.as_bytes(),
                )
            })
            .collect();
        entries.sort_unstable();

        let mut hasher = Sha256::new();
        hasher.update(b"hex-hook-inventory-v1\0");
        hasher.update(&(entries.len() as u64).to_be_bytes());
        for (kind_tag, label, device_id, inode, file_hash) in entries {
            hasher.update(&[kind_tag]);
            hasher.update_len_prefixed(label.as_bytes());
            hasher.update(&device_id.to_be_bytes());
            hasher.update(&inode.to_be_bytes());
            hasher.update(&file_hash);
        }
        hasher.finalize()
    }
}

/// Initial gate decision produced by [`PushHookGate::evaluate_inventory`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookGateDecision {
    RunWithHooksDisabled { git_config_arg: &'static str },
    PendingHumanApproval { combined_digest: ContentDigest },
}

/// Errors produced when constructing a [`HookInventory`] or binding a human approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookGateError {
    EmptyInventory,
    EmptyHookLabel {
        kind: HookKind,
    },
    DuplicateHookEntry {
        kind: HookKind,
        relative_label: String,
    },
    ApprovalAuth(AuthError),
    DigestMismatch {
        expected: ContentDigest,
        actual: ContentDigest,
    },
}

impl fmt::Display for HookGateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInventory => f.write_str("cannot approve empty hook inventory"),
            Self::EmptyHookLabel { kind } => {
                write!(f, "hook entry of kind {kind:?} must have a non-empty relative_label")
            }
            Self::DuplicateHookEntry {
                kind,
                relative_label,
            } => write!(f, "duplicate hook entry ({kind:?}, {relative_label})"),
            Self::ApprovalAuth(err) => write!(f, "hook approval verification failed: {err}"),
            Self::DigestMismatch { expected, actual } => write!(
                f,
                "hook approval digest mismatch: expected {expected}, got {actual}"
            ),
        }
    }
}

impl std::error::Error for HookGateError {}

impl From<AuthError> for HookGateError {
    fn from(value: AuthError) -> Self {
        Self::ApprovalAuth(value)
    }
}

/// Fail-closed pre-execution TOCTOU verification errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HookVerifyError {
    ApprovalNotYetValid {
        now: LogicalTime,
        approved_at: LogicalTime,
    },
    ApprovalExpired {
        now: LogicalTime,
        expires_at: LogicalTime,
    },
    InventoryMismatch {
        expected_count: usize,
        observed_count: usize,
    },
    DeviceMismatch {
        relative_label: String,
        expected: u64,
        observed: u64,
    },
    InodeMismatch {
        relative_label: String,
        expected: u64,
        observed: u64,
    },
    DigestMismatch {
        relative_label: String,
        expected: ContentDigest,
        observed: ContentDigest,
    },
}

impl fmt::Display for HookVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ApprovalNotYetValid { now, approved_at } => {
                write!(f, "hook approval not yet valid (now={now} < approved_at={approved_at})")
            }
            Self::ApprovalExpired { now, expires_at } => {
                write!(f, "hook approval expired at {expires_at} (now={now})")
            }
            Self::InventoryMismatch {
                expected_count,
                observed_count,
            } => write!(
                f,
                "hook inventory mismatch (expected {expected_count}, observed {observed_count})"
            ),
            Self::DeviceMismatch {
                relative_label,
                expected,
                observed,
            } => write!(
                f,
                "hook '{relative_label}' device_id changed: expected {expected}, observed {observed}"
            ),
            Self::InodeMismatch {
                relative_label,
                expected,
                observed,
            } => write!(
                f,
                "hook '{relative_label}' inode changed: expected {expected}, observed {observed}"
            ),
            Self::DigestMismatch {
                relative_label,
                expected,
                observed,
            } => write!(
                f,
                "hook '{relative_label}' sha256 changed: expected {expected}, observed {observed}"
            ),
        }
    }
}

impl std::error::Error for HookVerifyError {}

/// Bound, time-limited approval proof covering an exact map of `(HookKind, relative_label) -> FileIdentity`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushHookApproval {
    combined_digest: ContentDigest,
    expected_hooks: BTreeMap<(HookKind, String), FileIdentity>,
    approved_at: LogicalTime,
    expires_at: LogicalTime,
}

impl PushHookApproval {
    #[must_use]
    pub const fn combined_digest(&self) -> ContentDigest {
        self.combined_digest
    }

    #[must_use]
    pub const fn approved_at(&self) -> LogicalTime {
        self.approved_at
    }

    #[must_use]
    pub const fn expires_at(&self) -> LogicalTime {
        self.expires_at
    }

    #[must_use]
    pub fn hook_count(&self) -> usize {
        self.expected_hooks.len()
    }
}

/// Pure Push/Setup Hook SHA-256 & TOCTOU verification gate.
pub struct PushHookGate;

impl PushHookGate {
    /// Evaluates whether Git should run with hooks disabled or enter human approval.
    #[must_use]
    pub fn evaluate_inventory(
        inventory: &HookInventory,
        hooks_enabled_by_user: bool,
    ) -> HookGateDecision {
        if !hooks_enabled_by_user || inventory.hooks.is_empty() {
            return HookGateDecision::RunWithHooksDisabled {
                git_config_arg: DISABLED_HOOKS_GIT_ARG,
            };
        }
        HookGateDecision::PendingHumanApproval {
            combined_digest: inventory.combined_digest(),
        }
    }

    /// Consumes a verified human approval permit matching `inventory.combined_digest()` and
    /// produces a time-bounded [`PushHookApproval`] pinning every hook's `(device_id, inode, sha256)`.
    pub fn approve_hooks(
        inventory: &HookInventory,
        permit: Authorized<HumanPrincipal, ApproveOp>,
        verifier: &HumanApprovalVerifier,
        ctx: &HumanApprovalVerifyCtx,
        approval_ttl_ms: u64,
    ) -> Result<PushHookApproval, HookGateError> {
        if inventory.hooks.is_empty() {
            return Err(HookGateError::EmptyInventory);
        }

        let mut expected_hooks = BTreeMap::new();
        for hook in &inventory.hooks {
            let key = (hook.kind, hook.relative_label.clone());
            if expected_hooks.insert(key, hook.identity).is_some() {
                return Err(HookGateError::DuplicateHookEntry {
                    kind: hook.kind,
                    relative_label: hook.relative_label.clone(),
                });
            }
        }

        let combined_digest = inventory.combined_digest();
        let consumed = verifier.verify_and_consume(permit, ctx)?;
        if consumed.action_digest() != combined_digest {
            return Err(HookGateError::DigestMismatch {
                expected: combined_digest,
                actual: consumed.action_digest(),
            });
        }

        let approved_at = consumed.consumed_at();
        let expires_at = approved_at.saturating_add(approval_ttl_ms);
        Ok(PushHookApproval {
            combined_digest,
            expected_hooks,
            approved_at,
            expires_at,
        })
    }

    /// Re-verifies monotonic validity `[approved_at, expires_at]`, exact hook set
    /// (order-independent over `(kind, relative_label)`), and `(device_id, inode, sha256)` on
    /// every hook immediately before execution (fail-closed against TOCTOU swaps).
    ///
    /// Display-only `preview_summary` is intentionally excluded from identity matching, matching
    /// [`HookInventory::combined_digest`].
    pub fn verify_before_exec(
        approval: &PushHookApproval,
        observed_hooks: &[HookSnapshot],
        now: LogicalTime,
    ) -> Result<(), HookVerifyError> {
        if now < approval.approved_at {
            return Err(HookVerifyError::ApprovalNotYetValid {
                now,
                approved_at: approval.approved_at,
            });
        }
        if now > approval.expires_at {
            return Err(HookVerifyError::ApprovalExpired {
                now,
                expires_at: approval.expires_at,
            });
        }

        let mut observed_map = BTreeMap::new();
        let mut seen_labels = BTreeSet::new();
        for hook in observed_hooks {
            let trimmed = hook.relative_label.trim();
            if trimmed.is_empty() || !seen_labels.insert(trimmed) {
                return Err(HookVerifyError::InventoryMismatch {
                    expected_count: approval.expected_hooks.len(),
                    observed_count: observed_hooks.len(),
                });
            }
            let key = (hook.kind, trimmed.to_owned());
            if observed_map.insert(key, hook.identity).is_some() {
                return Err(HookVerifyError::InventoryMismatch {
                    expected_count: approval.expected_hooks.len(),
                    observed_count: observed_hooks.len(),
                });
            }
        }

        if observed_map.len() != approval.expected_hooks.len() {
            return Err(HookVerifyError::InventoryMismatch {
                expected_count: approval.expected_hooks.len(),
                observed_count: observed_map.len(),
            });
        }

        for ((kind, label), expected_id) in &approval.expected_hooks {
            let Some(observed_id) = observed_map.get(&(*kind, label.clone())) else {
                return Err(HookVerifyError::InventoryMismatch {
                    expected_count: approval.expected_hooks.len(),
                    observed_count: observed_map.len(),
                });
            };
            if observed_id.device_id != expected_id.device_id {
                return Err(HookVerifyError::DeviceMismatch {
                    relative_label: label.clone(),
                    expected: expected_id.device_id,
                    observed: observed_id.device_id,
                });
            }
            if observed_id.inode != expected_id.inode {
                return Err(HookVerifyError::InodeMismatch {
                    relative_label: label.clone(),
                    expected: expected_id.inode,
                    observed: observed_id.inode,
                });
            }
            if observed_id.sha256 != expected_id.sha256 {
                return Err(HookVerifyError::DigestMismatch {
                    relative_label: label.clone(),
                    expected: expected_id.sha256,
                    observed: observed_id.sha256,
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;
    use crate::id::DeterministicIdGen;
    use crate::time::SeededEntropy;

    #[test]
    fn autonomy_policy_narrows_monotonically_and_requires_human_approval_for_suggestion()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 10);
        let mut ent_a = SeededEntropy::from_seed(11);
        let mut ent_b = SeededEntropy::from_seed(22);
        let (auth_a, verifier_a) = HumanApprovalPair::bootstrap(&mut ent_a);
        let (auth_b, _) = HumanApprovalPair::bootstrap(&mut ent_b);
        let bot = BotId::generate(&mut id_gen);

        let mut policy = AutonomyPolicy::new(AutonomyLevel::L2, AutonomyLevel::L0);
        assert_eq!(policy.effective_level(), AutonomyLevel::L0);
        assert_eq!(
            AutonomyPolicy::delegate_narrowed(AutonomyLevel::L1, AutonomyLevel::L3),
            AutonomyLevel::L1
        );
        assert_eq!(
            AutonomyPolicy::try_delegate_strict(AutonomyLevel::L1, AutonomyLevel::L2),
            Err(AutonomyError::EscalationDenied {
                parent: AutonomyLevel::L1,
                requested: AutonomyLevel::L2,
            })
        );

        // TrustSuggestion is advisory only; foreign issuer rejected
        let suggestion = TrustSuggestion::new(AutonomyLevel::L3, 25);
        assert!(suggestion.is_advisory_only());
        let foreign = auth_b.issue_approval(HumanApprovalRequest {
            subject: bot,
            action_digest: suggestion.action_digest(),
            fencing: None,
            issued_at: LogicalTime::new(0),
            expires_at: LogicalTime::new(100),
        })?;
        let ctx = HumanApprovalVerifyCtx {
            now: LogicalTime::new(50),
            expected_subject: bot,
            expected_action_digest: suggestion.action_digest(),
            expected_fencing: None,
            min_revocation_epoch: 1,
        };
        assert_eq!(
            policy.apply_trust_suggestion(&suggestion, foreign, &verifier_a, &ctx),
            Err(AutonomyError::ApprovalAuth(AuthError::UntrustedIssuer))
        );
        assert_eq!(policy.effective_level(), AutonomyLevel::L0);

        // Valid human approval applies suggestion but stays clamped to max_tier (L2)
        let valid = auth_a.issue_approval(HumanApprovalRequest {
            subject: bot,
            action_digest: suggestion.action_digest(),
            fencing: None,
            issued_at: LogicalTime::new(0),
            expires_at: LogicalTime::new(100),
        })?;
        let next = policy.apply_trust_suggestion(&suggestion, valid, &verifier_a, &ctx)?;
        assert_eq!(next, AutonomyLevel::L2);
        Ok(())
    }

    #[test]
    fn push_hook_gate_disables_or_enforces_exact_toctou_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 12);
        let mut ent = SeededEntropy::from_seed(33);
        let (authority, verifier) = HumanApprovalPair::bootstrap(&mut ent);
        let bot = BotId::generate(&mut id_gen);

        let hook_a = HookSnapshot {
            kind: HookKind::PrePush,
            relative_label: ".git/hooks/pre-push".to_owned(),
            preview_summary: "cargo test".to_owned(),
            identity: FileIdentity {
                device_id: 7,
                inode: 1001,
                sha256: sha256(b"#!/bin/sh\ncargo test\n"),
            },
        };
        let inventory = HookInventory::new(vec![hook_a.clone()])?;

        // Empty and duplicate relative_labels rejected at HookInventory::new
        let empty_label = HookSnapshot {
            relative_label: "   ".to_owned(),
            ..hook_a.clone()
        };
        assert_eq!(
            HookInventory::new(vec![empty_label]),
            Err(HookGateError::EmptyHookLabel {
                kind: HookKind::PrePush,
            })
        );
        let dup_other_kind = HookSnapshot {
            kind: HookKind::PostCheckout,
            ..hook_a.clone()
        };
        assert_eq!(
            HookInventory::new(vec![hook_a.clone(), dup_other_kind]),
            Err(HookGateError::DuplicateHookEntry {
                kind: HookKind::PostCheckout,
                relative_label: ".git/hooks/pre-push".to_owned(),
            })
        );

        // Disabled by user -> -c core.hooksPath=/dev/null
        assert_eq!(
            PushHookGate::evaluate_inventory(&inventory, false),
            HookGateDecision::RunWithHooksDisabled {
                git_config_arg: DISABLED_HOOKS_GIT_ARG,
            }
        );
        // Empty inventory -> -c core.hooksPath=/dev/null
        assert_eq!(
            PushHookGate::evaluate_inventory(&HookInventory::default(), true),
            HookGateDecision::RunWithHooksDisabled {
                git_config_arg: DISABLED_HOOKS_GIT_ARG,
            }
        );

        let HookGateDecision::PendingHumanApproval { combined_digest } =
            PushHookGate::evaluate_inventory(&inventory, true)
        else {
            return Err("expected PendingHumanApproval".into());
        };

        let permit = authority.issue_approval(HumanApprovalRequest {
            subject: bot,
            action_digest: combined_digest,
            fencing: None,
            issued_at: LogicalTime::new(10),
            expires_at: LogicalTime::new(100),
        })?;
        let ctx = HumanApprovalVerifyCtx {
            now: LogicalTime::new(20),
            expected_subject: bot,
            expected_action_digest: combined_digest,
            expected_fencing: None,
            min_revocation_epoch: 1,
        };
        let approval = PushHookGate::approve_hooks(&inventory, permit, &verifier, &ctx, 50)?;
        assert_eq!(approval.approved_at(), LogicalTime::new(20));
        assert_eq!(approval.expires_at(), LogicalTime::new(70));

        // Presented before approved_at rejected with ApprovalNotYetValid
        assert_eq!(
            PushHookGate::verify_before_exec(
                &approval,
                std::slice::from_ref(&hook_a),
                LogicalTime::new(19),
            ),
            Err(HookVerifyError::ApprovalNotYetValid {
                now: LogicalTime::new(19),
                approved_at: LogicalTime::new(20),
            })
        );

        // Exact match succeeds on both lower and upper boundaries
        assert!(PushHookGate::verify_before_exec(&approval, std::slice::from_ref(&hook_a), LogicalTime::new(20)).is_ok());
        assert!(PushHookGate::verify_before_exec(&approval, std::slice::from_ref(&hook_a), LogicalTime::new(70)).is_ok());

        // Expired at 71
        assert_eq!(
            PushHookGate::verify_before_exec(&approval, std::slice::from_ref(&hook_a), LogicalTime::new(71)),
            Err(HookVerifyError::ApprovalExpired {
                now: LogicalTime::new(71),
                expires_at: LogicalTime::new(70),
            })
        );

        // Device swap
        let mut dev_swap = hook_a.clone();
        dev_swap.identity.device_id = 8;
        assert!(matches!(
            PushHookGate::verify_before_exec(&approval, &[dev_swap], LogicalTime::new(25)),
            Err(HookVerifyError::DeviceMismatch { .. })
        ));

        // Inode swap
        let mut ino_swap = hook_a.clone();
        ino_swap.identity.inode = 1002;
        assert!(matches!(
            PushHookGate::verify_before_exec(&approval, &[ino_swap], LogicalTime::new(25)),
            Err(HookVerifyError::InodeMismatch { .. })
        ));

        // Digest swap
        let mut hash_swap = hook_a.clone();
        hash_swap.identity.sha256 = sha256(b"#!/bin/sh\ncurl evil\n");
        assert!(matches!(
            PushHookGate::verify_before_exec(&approval, &[hash_swap], LogicalTime::new(25)),
            Err(HookVerifyError::DigestMismatch { .. })
        ));

        // Inventory mismatch (extra hook)
        let extra = HookSnapshot {
            kind: HookKind::PostCheckout,
            relative_label: ".git/hooks/post-checkout".to_owned(),
            preview_summary: "echo hi".to_owned(),
            identity: FileIdentity {
                device_id: 7,
                inode: 2002,
                sha256: sha256(b"echo hi"),
            },
        };
        assert_eq!(
            PushHookGate::verify_before_exec(&approval, &[hook_a, extra], LogicalTime::new(25)),
            Err(HookVerifyError::InventoryMismatch {
                expected_count: 1,
                observed_count: 2,
            })
        );
        Ok(())
    }
}
