//! Primitive 2: `FallbackChain` and deterministic versioned failure classification.
//!
//! Cost model (fail-closed):
//! - False negative on auto-switch (pausing when a switch might have been safe):
//!   costs one user confirmation click.
//! - False positive on auto-switch (bypassing a spend cap, user denial, policy refusal,
//!   or unknown in-flight write side effect): causes unreviewed spend or duplicate mutations.
//!
//! Therefore every ambiguous, unverified, budget-blocked, denied, cancelled, or
//! unknown-side-effect failure returns `auto_switch = false`.

use core::fmt;
use std::collections::BTreeSet;

use crate::backend::CapabilityMask;
use crate::id::{BackendId, FallbackChainId, PoolId, Revision};
use crate::time::LogicalTime;

/// Data egress classification permitted for a candidate slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DataEgressScope {
    LocalOnly,
    ApprovedRegion,
    Unrestricted,
}

impl DataEgressScope {
    #[must_use]
    pub const fn satisfies(self, required: Self) -> bool {
        matches!(
            (self, required),
            (Self::LocalOnly, _)
                | (
                    Self::ApprovedRegion,
                    Self::ApprovedRegion | Self::Unrestricted
                )
                | (Self::Unrestricted, Self::Unrestricted)
        )
    }
}

/// Ordered candidate execution slot inside a [`FallbackChain`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackSlot {
    pub backend_id: BackendId,
    pub model_id: String,
    pub pool_id: PoolId,
    pub effort: Option<String>,
    pub permission_profile: Option<String>,
    pub context_window_tokens: u32,
    pub allowed_data_egress: DataEgressScope,
    pub capabilities: CapabilityMask,
}

/// Runtime health status of an individual [`FallbackSlot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotHealth {
    Ready,
    CoolingDown {
        until: Option<LogicalTime>,
        reason: String,
    },
    AuthExpired,
    Disabled,
}

impl SlotHealth {
    #[must_use]
    pub fn is_available(&self, now: LogicalTime) -> bool {
        match self {
            Self::Ready => true,
            Self::CoolingDown {
                until: Some(deadline),
                ..
            } => now >= *deadline,
            Self::CoolingDown { until: None, .. } | Self::AuthExpired | Self::Disabled => false,
        }
    }
}

/// Chain configuration readiness state. Empty chains are `Unconfigured` and forbidden to start a Turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainConfigState {
    Unconfigured,
    Configured,
}

/// Automatic switchover participation mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchoverMode {
    Automatic,
    ManualOnly,
    Disabled,
}

/// Bounded retry and switchover policy attached to a [`FallbackChain`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwitchoverPolicy {
    pub mode: SwitchoverMode,
    /// Extra transport retries allowed on the same slot before advancing (default: 2 => max 3 requests/slot).
    pub max_transport_retries_per_slot: u8,
    pub retry_base_backoff_ms: u64,
    pub retry_max_backoff_ms: u64,
    pub max_total_retry_wait_ms: u64,
    pub allow_out_of_chain_manual_target: bool,
}

impl Default for SwitchoverPolicy {
    fn default() -> Self {
        Self {
            mode: SwitchoverMode::Automatic,
            max_transport_retries_per_slot: 2,
            retry_base_backoff_ms: 250,
            retry_max_backoff_ms: 4_000,
            max_total_retry_wait_ms: 15_000,
            allow_out_of_chain_manual_target: false,
        }
    }
}

impl SwitchoverPolicy {
    /// Computes deterministic exponential backoff clamped to `[base, max]` and honoring
    /// any server-supplied `retry_after_ms` lower bound (`E03`).
    #[must_use]
    pub fn compute_backoff_ms(
        &self,
        retry_index: u8,
        retry_after_ms: Option<u64>,
        jitter_ms: u64,
    ) -> u64 {
        let shift = u32::from(retry_index.min(16));
        let factor = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
        let exp = self
            .retry_base_backoff_ms
            .saturating_mul(factor)
            .min(self.retry_max_backoff_ms);
        let with_jitter = exp.saturating_add(jitter_ms).min(self.retry_max_backoff_ms);
        match retry_after_ms {
            Some(min_wait) => with_jitter.max(min_wait),
            None => with_jitter,
        }
    }
}

/// Errors returned when validating or querying a [`FallbackChain`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChainError {
    UnconfiguredEmptyChain,
    SlotIndexOutOfBounds { index: usize, len: usize },
}

impl fmt::Display for ChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnconfiguredEmptyChain => {
                f.write_str("fallback chain is unconfigured (0 slots); cannot start turn")
            }
            Self::SlotIndexOutOfBounds { index, len } => {
                write!(f, "slot index {index} out of bounds for chain len {len}")
            }
        }
    }
}

impl std::error::Error for ChainError {}

/// Reason why a specific slot was skipped during candidate selection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotSkipReason {
    AlreadyAttempted,
    SharedPoolExhausted(PoolId),
    CoolingDown,
    AuthExpired,
    Disabled,
    InsufficientContextWindow { required: u32, available: u32 },
    ContextNotStrictlyLarger { previous: u32, candidate: u32 },
    MissingCapabilities(CapabilityMask),
    DataEgressNotPermitted,
    PermissionProfileMismatch,
}

/// Requirements evaluated against candidate slots when choosing the next backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateRequirements {
    pub required_capabilities: CapabilityMask,
    pub required_input_tokens: u32,
    pub min_strictly_larger_window_than: Option<u32>,
    pub required_data_egress: DataEgressScope,
    pub required_permission_profile: Option<String>,
}

impl Default for CandidateRequirements {
    fn default() -> Self {
        Self {
            required_capabilities: CapabilityMask::empty(),
            required_input_tokens: 0,
            min_strictly_larger_window_than: None,
            required_data_egress: DataEgressScope::Unrestricted,
            required_permission_profile: None,
        }
    }
}

/// Outcome of scanning a [`FallbackChain`] for the next eligible slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateSelection {
    pub selected_index: Option<usize>,
    pub skip_reasons: Vec<(usize, SlotSkipReason)>,
}

/// Primitive 2: ordered `FallbackChain` aggregate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FallbackChain {
    pub id: FallbackChainId,
    pub revision: Revision,
    slots: Vec<FallbackSlot>,
    health: Vec<SlotHealth>,
    pub policy: SwitchoverPolicy,
}

impl FallbackChain {
    #[must_use]
    pub fn new(
        id: FallbackChainId,
        revision: Revision,
        slots: Vec<FallbackSlot>,
        policy: SwitchoverPolicy,
    ) -> Self {
        let health = vec![SlotHealth::Ready; slots.len()];
        Self {
            id,
            revision,
            slots,
            health,
            policy,
        }
    }

    #[must_use]
    pub fn config_state(&self) -> ChainConfigState {
        if self.slots.is_empty() {
            ChainConfigState::Unconfigured
        } else {
            ChainConfigState::Configured
        }
    }

    pub fn can_start_turn(&self) -> Result<(), ChainError> {
        if self.slots.is_empty() {
            Err(ChainError::UnconfiguredEmptyChain)
        } else {
            Ok(())
        }
    }

    #[must_use]
    pub fn slots(&self) -> &[FallbackSlot] {
        &self.slots
    }

    #[must_use]
    pub fn slot(&self, index: usize) -> Option<&FallbackSlot> {
        self.slots.get(index)
    }

    #[must_use]
    pub fn health(&self, index: usize) -> Option<&SlotHealth> {
        self.health.get(index)
    }

    pub fn set_slot_health(&mut self, index: usize, health: SlotHealth) -> Result<(), ChainError> {
        let len = self.health.len();
        let slot = self
            .health
            .get_mut(index)
            .ok_or(ChainError::SlotIndexOutOfBounds { index, len })?;
        *slot = health;
        Ok(())
    }

    /// Marks every slot sharing `pool_id` as `CoolingDown` (`F01`).
    pub fn mark_pool_cooling_down(
        &mut self,
        pool_id: &PoolId,
        until: Option<LogicalTime>,
        reason: &str,
    ) {
        for (idx, slot) in self.slots.iter().enumerate() {
            if &slot.pool_id == pool_id
                && let Some(h) = self.health.get_mut(idx)
            {
                *h = SlotHealth::CoolingDown {
                    until,
                    reason: reason.to_owned(),
                };
            }
        }
    }

    /// Validates whether a specific candidate slot `idx` satisfies acyclic single-visit,
    /// pool health, capabilities, context window, data egress, and permission profile rules.
    pub fn check_slot_eligible(
        &self,
        idx: usize,
        attempted_indices: &BTreeSet<usize>,
        exhausted_pools: &BTreeSet<PoolId>,
        reqs: &CandidateRequirements,
        now: LogicalTime,
    ) -> Result<(), SlotSkipReason> {
        let Some(slot) = self.slots.get(idx) else {
            return Err(SlotSkipReason::Disabled);
        };
        if attempted_indices.contains(&idx) {
            return Err(SlotSkipReason::AlreadyAttempted);
        }
        if exhausted_pools.contains(&slot.pool_id) {
            return Err(SlotSkipReason::SharedPoolExhausted(slot.pool_id.clone()));
        }
        if let Some(h) = self.health.get(idx)
            && !h.is_available(now)
        {
            let reason = match h {
                SlotHealth::CoolingDown { .. } => SlotSkipReason::CoolingDown,
                SlotHealth::AuthExpired => SlotSkipReason::AuthExpired,
                SlotHealth::Disabled => SlotSkipReason::Disabled,
                SlotHealth::Ready => SlotSkipReason::CoolingDown,
            };
            return Err(reason);
        }
        if !slot.capabilities.contains(reqs.required_capabilities) {
            return Err(SlotSkipReason::MissingCapabilities(
                reqs.required_capabilities,
            ));
        }
        if slot.context_window_tokens < reqs.required_input_tokens {
            return Err(SlotSkipReason::InsufficientContextWindow {
                required: reqs.required_input_tokens,
                available: slot.context_window_tokens,
            });
        }
        if let Some(prev_window) = reqs.min_strictly_larger_window_than
            && slot.context_window_tokens <= prev_window
        {
            return Err(SlotSkipReason::ContextNotStrictlyLarger {
                previous: prev_window,
                candidate: slot.context_window_tokens,
            });
        }
        if !slot.allowed_data_egress.satisfies(reqs.required_data_egress) {
            return Err(SlotSkipReason::DataEgressNotPermitted);
        }
        if let Some(required_prof) = &reqs.required_permission_profile
            && slot.permission_profile.as_deref() != Some(required_prof.as_str())
        {
            return Err(SlotSkipReason::PermissionProfileMismatch);
        }
        Ok(())
    }

    /// Selects the first eligible slot in user-defined order starting from `start_index`,
    /// enforcing acyclic single-visit per Turn, pool isolation, health, context window,
    /// capabilities, data egress, and permission profile.
    #[must_use]
    pub fn select_next_candidate(
        &self,
        start_index: usize,
        attempted_indices: &BTreeSet<usize>,
        exhausted_pools: &BTreeSet<PoolId>,
        reqs: &CandidateRequirements,
        now: LogicalTime,
    ) -> CandidateSelection {
        let mut skip_reasons = Vec::new();
        for idx in start_index..self.slots.len() {
            match self.check_slot_eligible(idx, attempted_indices, exhausted_pools, reqs, now) {
                Ok(()) => {
                    return CandidateSelection {
                        selected_index: Some(idx),
                        skip_reasons,
                    };
                }
                Err(reason) => skip_reasons.push((idx, reason)),
            }
        }
        CandidateSelection {
            selected_index: None,
            skip_reasons,
        }
    }
}

/// Trust origin of a failure signal (`A03`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalOrigin {
    /// Structured protocol control channel (ACP JSON-RPC, API HTTP/SSE, CLI structured JSONL).
    ControlChannel,
    /// Platform runtime/process/auth state reported by `hex-daemon::platform`.
    PlatformState,
    /// Unstructured terminal/PTY display output — NEVER allowed to trigger auto-switch (`A03`).
    DisplayOutput,
}

/// Provider family for versioned structured error rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderFamily {
    OpenAi,
    Claude,
    Gemini,
    GenericApi,
    Platform,
    Acp,
    Cli,
}

/// Scope of an administrative spend cap (`E02`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpendLimitScope {
    Account,
    Organization,
    Workspace,
    ApiKey,
    User,
}

/// Explicit rate-limit dimension (`E03` vs `E04`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateLimitDimension {
    RequestsPerMinute,
    TokensPerMinute,
    Concurrency,
}

/// Structured provider/protocol error code (locale-independent; P03).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderErrorCode {
    CreditBalanceExhausted,
    OrganizationUsageLimitExceeded,
    InsufficientQuota,
    SubscriptionPoolHardStop,
    SpendLimitExceeded { scope: SpendLimitScope },
    RateLimit { dimension: Option<RateLimitDimension> },
    ResourceExhausted { detailed_quota: bool },
    AuthTokenExpired,
    AuthUnknown401,
    InvalidCredential,
    PermissionDenied403,
    Overloaded529,
    ServiceUnavailable503,
    BadGateway502,
    GatewayTimeout504,
    ConnectionTimeout,
    StreamInterrupted,
    ContextLengthExceeded,
    PolicyHardRefusal,
    UserCancelled,
    PermissionDeniedByUser,
    UnknownSideEffectInFlight,
    Bare429,
    Unmapped { http_status: Option<u16> },
}

/// Input to the deterministic versioned failure classifier.
///
/// Notice `display_locale_hint` is strictly informational and NEVER consulted by the
/// classifier (Z0-QA P03: localization/text variation must not change failure semantics).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailureSignal {
    pub adapter_version: u32,
    pub origin: SignalOrigin,
    pub provider: ProviderFamily,
    pub correlated_to_active_request: bool,
    pub code: ProviderErrorCode,
    pub retry_after_ms: Option<u64>,
    pub server_forbids_retry: bool,
    pub has_conflicting_evidence: bool,
    pub has_unknown_write_in_flight: bool,
    pub display_locale_hint: Option<String>,
}

/// Canonical domain failure taxonomy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FailureKind {
    QuotaExhausted,
    RateLimited,
    AuthExpired,
    AuthRequired,
    InvalidCredential,
    Denied,
    TransientError,
    BackendUnavailable,
    ContextOverflow,
    PolicyHardRefusal,
    UserCancelled,
    PermissionDeniedByUser,
    UnknownSideEffectInFlight,
    Ambiguous,
    Unverified,
}

/// Actionable gate directive emitted alongside [`FailureKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureGate {
    /// Advance to next pre-authorized candidate on an independent pool (`E01`).
    NextAuthorizedPool,
    /// Administrative spend cap hit — fail closed, never bypass via switchover (`E02`).
    BudgetBlocked,
    /// Respect cooldown lower bound (`retry_after_ms`) before retry or independent switch (`E03`).
    Cooldown { min_ms: u64 },
    /// Do not auto-login; advance only if a pre-authorized independent slot exists (`E05`, `E06`).
    NoAutoLogin,
    /// Hard stop, fail closed (`E07`, user cancel, permission denied, policy refusal).
    Stop,
    /// Bounded transport retry on current slot, then escalate to `BackendUnavailable` (`E09`).
    BoundedRetry,
    /// Read-only status probe only; never ban pool or auto-switch (`E04`, `E08`, `E10`).
    ProbeOnly,
    /// Advance only to a candidate with a strictly larger context window.
    LargerContextWindowOnly,
}

/// Deterministic output of [`classify_failure`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureClassification {
    pub kind: FailureKind,
    pub gate: FailureGate,
    pub auto_switch: bool,
    pub allow_same_slot_retry: bool,
    pub auto_login: bool,
    pub mark_pool_exhausted: bool,
}

/// Deterministic versioned failure classifier (`Z0-AGENT` §1, `E01–E10`, `A03`, `P03`).
///
/// Precedence order:
/// 1. Origin & active-request correlation check (`DisplayOutput` / uncorrelated => `Unverified`).
/// 2. User cancellation, user permission denial, or unknown write side effect in flight (fail-closed).
/// 3. Conflicting structured evidence => `Ambiguous (ProbeOnly)`.
/// 4. Provider-specific structured rules (`E01–E09`).
/// 5. Generic status fallback => `Ambiguous (ProbeOnly)` (`E10`).
#[must_use]
pub fn classify_failure(signal: &FailureSignal) -> FailureClassification {
    // 1. Source & correlation check (A03): display/PTY output never drives control decisions.
    if signal.origin == SignalOrigin::DisplayOutput || !signal.correlated_to_active_request {
        return FailureClassification {
            kind: FailureKind::Unverified,
            gate: FailureGate::Stop,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        };
    }

    // 2. User stop / user permission deny / unknown write side effect always win fail-closed.
    if matches!(signal.code, ProviderErrorCode::UserCancelled) {
        return FailureClassification {
            kind: FailureKind::UserCancelled,
            gate: FailureGate::Stop,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        };
    }
    if matches!(signal.code, ProviderErrorCode::PermissionDeniedByUser) {
        return FailureClassification {
            kind: FailureKind::PermissionDeniedByUser,
            gate: FailureGate::Stop,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        };
    }
    if signal.has_unknown_write_in_flight
        || matches!(signal.code, ProviderErrorCode::UnknownSideEffectInFlight)
    {
        return FailureClassification {
            kind: FailureKind::UnknownSideEffectInFlight,
            gate: FailureGate::Stop,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        };
    }

    // 3. Conflicting evidence cannot be guessed away (fail-closed to ProbeOnly).
    if signal.has_conflicting_evidence {
        return FailureClassification {
            kind: FailureKind::Ambiguous,
            gate: FailureGate::ProbeOnly,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        };
    }

    // 4. Structured provider & protocol rules (locale text is never inspected).
    match &signal.code {
        // E01: Hard quota/credit exhaustion on a pool -> mark pool exhausted & advance to independent pool.
        ProviderErrorCode::CreditBalanceExhausted
        | ProviderErrorCode::OrganizationUsageLimitExceeded
        | ProviderErrorCode::InsufficientQuota
        | ProviderErrorCode::SubscriptionPoolHardStop => FailureClassification {
            kind: FailureKind::QuotaExhausted,
            gate: FailureGate::NextAuthorizedPool,
            auto_switch: true,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: true,
        },

        // E02: Spend cap -> classified as QuotaExhausted with BudgetBlocked gate; NEVER auto-switch.
        ProviderErrorCode::SpendLimitExceeded { .. } => FailureClassification {
            kind: FailureKind::QuotaExhausted,
            gate: FailureGate::BudgetBlocked,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // E03 vs E04: Rate limit requires explicit dimension (RPM/TPM/Concurrency);
        // unspecified Claude/generic rate_limit_error is Ambiguous (ProbeOnly).
        ProviderErrorCode::RateLimit { dimension: Some(_) } => FailureClassification {
            kind: FailureKind::RateLimited,
            gate: FailureGate::Cooldown {
                min_ms: signal.retry_after_ms.unwrap_or(0),
            },
            auto_switch: true,
            allow_same_slot_retry: !signal.server_forbids_retry,
            auto_login: false,
            mark_pool_exhausted: false,
        },
        ProviderErrorCode::RateLimit { dimension: None } => FailureClassification {
            kind: FailureKind::Ambiguous,
            gate: FailureGate::ProbeOnly,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // E08: Gemini RESOURCE_EXHAUSTED without detailed quota proof is Ambiguous (ProbeOnly).
        ProviderErrorCode::ResourceExhausted {
            detailed_quota: true,
        } => FailureClassification {
            kind: FailureKind::QuotaExhausted,
            gate: FailureGate::NextAuthorizedPool,
            auto_switch: true,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: true,
        },
        ProviderErrorCode::ResourceExhausted {
            detailed_quota: false,
        } => FailureClassification {
            kind: FailureKind::Ambiguous,
            gate: FailureGate::ProbeOnly,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // E05: Confirmed expired token -> no auto-login, may advance to pre-authorized independent slot.
        ProviderErrorCode::AuthTokenExpired => FailureClassification {
            kind: FailureKind::AuthExpired,
            gate: FailureGate::NoAutoLogin,
            auto_switch: true,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // E06: Bare 401 or invalid credential -> fail closed, no auto-login.
        ProviderErrorCode::AuthUnknown401 => FailureClassification {
            kind: FailureKind::AuthRequired,
            gate: FailureGate::NoAutoLogin,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },
        ProviderErrorCode::InvalidCredential => FailureClassification {
            kind: FailureKind::InvalidCredential,
            gate: FailureGate::NoAutoLogin,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // E07: 403 / permission denied -> fail closed stop.
        ProviderErrorCode::PermissionDenied403 => FailureClassification {
            kind: FailureKind::Denied,
            gate: FailureGate::Stop,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // E09 / A05: Transient server / transport errors -> bounded retry then BackendUnavailable switch.
        ProviderErrorCode::Overloaded529
        | ProviderErrorCode::ServiceUnavailable503
        | ProviderErrorCode::BadGateway502
        | ProviderErrorCode::GatewayTimeout504
        | ProviderErrorCode::ConnectionTimeout
        | ProviderErrorCode::StreamInterrupted => FailureClassification {
            kind: FailureKind::TransientError,
            gate: FailureGate::BoundedRetry,
            auto_switch: true,
            allow_same_slot_retry: !signal.server_forbids_retry,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // Context overflow -> advance only to strictly larger context window slot.
        ProviderErrorCode::ContextLengthExceeded => FailureClassification {
            kind: FailureKind::ContextOverflow,
            gate: FailureGate::LargerContextWindowOnly,
            auto_switch: true,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // Policy hard refusal -> fail closed; user must explicitly decide next step.
        ProviderErrorCode::PolicyHardRefusal => FailureClassification {
            kind: FailureKind::PolicyHardRefusal,
            gate: FailureGate::Stop,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // E10 & unmapped statuses -> Ambiguous (ProbeOnly), never trigger quota switchover.
        ProviderErrorCode::Bare429 | ProviderErrorCode::Unmapped { .. } => FailureClassification {
            kind: FailureKind::Ambiguous,
            gate: FailureGate::ProbeOnly,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },

        // Already handled in step 2 above.
        ProviderErrorCode::UserCancelled
        | ProviderErrorCode::PermissionDeniedByUser
        | ProviderErrorCode::UnknownSideEffectInFlight => FailureClassification {
            kind: FailureKind::Ambiguous,
            gate: FailureGate::Stop,
            auto_switch: false,
            allow_same_slot_retry: false,
            auto_login: false,
            mark_pool_exhausted: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control_signal(provider: ProviderFamily, code: ProviderErrorCode) -> FailureSignal {
        FailureSignal {
            adapter_version: 1,
            origin: SignalOrigin::ControlChannel,
            provider,
            correlated_to_active_request: true,
            code,
            retry_after_ms: None,
            server_forbids_retry: false,
            has_conflicting_evidence: false,
            has_unknown_write_in_flight: false,
            display_locale_hint: None,
        }
    }

    #[test]
    fn spend_cap_is_budget_blocked_and_never_auto_switches() {
        let sig = control_signal(
            ProviderFamily::OpenAi,
            ProviderErrorCode::SpendLimitExceeded {
                scope: SpendLimitScope::Workspace,
            },
        );
        let res = classify_failure(&sig);
        assert_eq!(res.kind, FailureKind::QuotaExhausted);
        assert_eq!(res.gate, FailureGate::BudgetBlocked);
        assert!(!res.auto_switch);
    }

    #[test]
    fn display_output_is_always_unverified() {
        let mut sig = control_signal(
            ProviderFamily::OpenAi,
            ProviderErrorCode::CreditBalanceExhausted,
        );
        sig.origin = SignalOrigin::DisplayOutput;
        let res = classify_failure(&sig);
        assert_eq!(res.kind, FailureKind::Unverified);
        assert!(!res.auto_switch);
    }
}
