//! View 3: Agent backend D09 orthogonal state, UI 4-state derivation, guided onboarding,
//! and `token-monitor`-grade usage telemetry & quota contracts.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{
    BackendId, CredentialHandleId, ExecutionHostId, SafeU64, SessionId, Sha256Hex,
    WorkspaceScopeId,
};

/// Unified agent backend transport family (no brand-specific branching above L1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    Acp,
    Cli,
    DirectLlm,
}

/// Explicit capability bitmap for an [`AgentBackendStatus`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[allow(clippy::struct_excessive_bools)]
pub struct CapabilityMask {
    pub streaming: bool,
    pub native_tools: bool,
    pub mcp_injection: bool,
    pub session_resume: bool,
    pub multimodal_vision: bool,
    pub exact_usage_tokens: bool,
    pub quota_probe: bool,
    pub cua_compatible: bool,
    pub cancel_inflight: bool,
}

/// D09 Axis 1: Binary installation probe state (`Z0-ONBOARD`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstallationState {
    Missing,
    Ambiguous {
        candidate_paths: Vec<String>,
        pinned_path: Option<String>,
    },
    Blocked {
        reason: String,
    },
    Available {
        resolved_path: Option<String>,
        version: Option<String>,
        binary_fingerprint: Option<Sha256Hex>,
    },
}

/// D09 Axis 2: Authentication / credential probe state (`Z0-ONBOARD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    Unknown,
    SignedOut,
    Configured,
    Authenticated,
    Expired,
    NotRequired,
}

/// D09 Axis 3: Negotiated execution protocol state (`Z0-ONBOARD`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProtocolState {
    Unknown,
    Cli,
    Acp,
    Incompatible { detail: String },
}

/// Honest macOS execution privilege boundary surfaced in View 3 (`Z0-ONBOARD` §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionPrivilegeBoundary {
    LocalUserPrivilege,
    RestrictedHelper,
}

/// Active onboarding activity in progress on a backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingActivity {
    Installing,
    Authenticating,
}

/// D09 full orthogonal state bound to binary fingerprint, profile, and driver version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BackendOrthogonalState {
    pub installation: InstallationState,
    pub auth: AuthState,
    pub protocol: ProtocolState,
    pub profile_name: Option<String>,
    pub driver_version: String,
    pub privilege_boundary: ExecutionPrivilegeBoundary,
    pub inspected_at_ms: SafeU64,
}

/// View 3 four primary UI card states (color + icon + copy triple).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendUiPrimaryState {
    Ready,
    Unauthenticated,
    NotInstalled,
    QuotaExhausted,
}

/// Secondary diagnostic badges surfaced alongside [`BackendUiPrimaryState`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendUiSubBadge {
    AmbiguousBinary,
    BlockedSignature,
    ProtocolIncompatible,
    AuthUnknown,
    AuthExpired,
    Degraded,
    Installing,
    Authenticating,
}

/// Derived View 3 UI status card state from the D09 three-axis orthogonal kernel state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BackendUiStatus {
    pub primary: BackendUiPrimaryState,
    pub sub_badges: Vec<BackendUiSubBadge>,
    pub cooling_down_until_ms: Option<SafeU64>,
}

/// Pure deterministic mapping from D09 orthogonal state (`installation x auth x protocol`)
/// to View 3's four primary states and diagnostic sub-badges.
///
/// Guarantees: `Blocked`, unpinned `Ambiguous`, `SignedOut`, `Expired`, `AuthState::Unknown`,
/// and `ProtocolState::Incompatible` NEVER falsely map to [`BackendUiPrimaryState::Ready`].
#[must_use]
pub fn derive_backend_ui_status(
    state: &BackendOrthogonalState,
    quota_cooling_until_ms: Option<SafeU64>,
    degraded: bool,
    activity: Option<OnboardingActivity>,
) -> BackendUiStatus {
    let mut sub_badges = Vec::new();
    if degraded {
        sub_badges.push(BackendUiSubBadge::Degraded);
    }
    match activity {
        Some(OnboardingActivity::Installing) => sub_badges.push(BackendUiSubBadge::Installing),
        Some(OnboardingActivity::Authenticating) => {
            sub_badges.push(BackendUiSubBadge::Authenticating);
        }
        None => {}
    }

    match &state.installation {
        InstallationState::Missing => {
            return BackendUiStatus {
                primary: BackendUiPrimaryState::NotInstalled,
                sub_badges,
                cooling_down_until_ms: None,
            };
        }
        InstallationState::Blocked { .. } => {
            sub_badges.push(BackendUiSubBadge::BlockedSignature);
            return BackendUiStatus {
                primary: BackendUiPrimaryState::NotInstalled,
                sub_badges,
                cooling_down_until_ms: None,
            };
        }
        InstallationState::Ambiguous {
            pinned_path: None, ..
        } => {
            sub_badges.push(BackendUiSubBadge::AmbiguousBinary);
            return BackendUiStatus {
                primary: BackendUiPrimaryState::NotInstalled,
                sub_badges,
                cooling_down_until_ms: None,
            };
        }
        InstallationState::Ambiguous {
            pinned_path: Some(_),
            ..
        }
        | InstallationState::Available { .. } => {}
    }

    if matches!(state.protocol, ProtocolState::Incompatible { .. }) {
        sub_badges.push(BackendUiSubBadge::ProtocolIncompatible);
    }
    match state.auth {
        AuthState::Unknown => sub_badges.push(BackendUiSubBadge::AuthUnknown),
        AuthState::Expired => sub_badges.push(BackendUiSubBadge::AuthExpired),
        AuthState::SignedOut
        | AuthState::Configured
        | AuthState::Authenticated
        | AuthState::NotRequired => {}
    }

    if matches!(
        state.auth,
        AuthState::SignedOut | AuthState::Expired | AuthState::Unknown
    ) || matches!(activity, Some(OnboardingActivity::Authenticating))
    {
        return BackendUiStatus {
            primary: BackendUiPrimaryState::Unauthenticated,
            sub_badges,
            cooling_down_until_ms: None,
        };
    }

    if matches!(state.protocol, ProtocolState::Incompatible { .. }) {
        return BackendUiStatus {
            primary: BackendUiPrimaryState::NotInstalled,
            sub_badges,
            cooling_down_until_ms: None,
        };
    }

    if let Some(until_ms) = quota_cooling_until_ms {
        return BackendUiStatus {
            primary: BackendUiPrimaryState::QuotaExhausted,
            sub_badges,
            cooling_down_until_ms: Some(until_ms),
        };
    }

    BackendUiStatus {
        primary: BackendUiPrimaryState::Ready,
        sub_badges,
        cooling_down_until_ms: None,
    }
}

/// Complete View 3 snapshot for a single `AgentBackend`.
///
/// Strictly non-authoritative: carries only an opaque [`CredentialHandleId`] (if enrolled),
/// NEVER plaintext API keys or session tokens.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct AgentBackendStatus {
    pub backend_id: BackendId,
    pub host_id: ExecutionHostId,
    pub display_name: String,
    pub kind: BackendKind,
    pub capabilities: CapabilityMask,
    pub orthogonal: BackendOrthogonalState,
    pub ui_status: BackendUiStatus,
    pub available_models: Vec<String>,
    pub quota: Option<QuotaSnapshot>,
    pub credential_handle_id: Option<CredentialHandleId>,
}

/// User-triggered guided onboarding action (no plaintext credentials over the wire).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuideAction {
    RequestInstallPlan,
    ConfirmInstall { plan_id: String },
    #[serde(rename = "start_oauth_login")]
    StartOAuthLogin,
    StartPtyLogin,
    OpenKeychainPrompt { service_label: String },
    PinBinaryPath { binary_path: String },
}

/// Transparent install plan shown for explicit user confirmation before any install executes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct InstallGuidePlan {
    pub plan_id: String,
    pub backend_id: BackendId,
    pub official_source_url: String,
    pub expected_version: Option<String>,
    pub target_dir: String,
    pub display_command: String,
    pub signature_verification_hint: String,
    pub requires_user_confirmation: bool,
}

/// Outcome of executing a [`GuideAction`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuideResult {
    InstallPlanReady {
        plan: InstallGuidePlan,
    },
    InstallStarted {
        backend_id: BackendId,
        run_ref_id: String,
    },
    #[serde(rename = "oauth_browser_launched")]
    OAuthBrowserLaunched {
        backend_id: BackendId,
        challenge_id: String,
    },
    PtyLoginOpened {
        backend_id: BackendId,
        pty_session_id: String,
    },
    KeychainEnrollmentRequired {
        backend_id: BackendId,
        keychain_service: String,
        account_hint: String,
    },
    BinaryPathPinned {
        backend_id: BackendId,
        resolved_path: String,
    },
}

/// Provenance fidelity for usage and quota metrics (`Estimated` MUST render with `~` in UI).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MeasurementSource {
    Exact,
    ObservedLocal,
    Estimated,
}

/// Cost attribution mode distinguishing metered API billing from subscription-included usage.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BillingMode {
    ApiMeteredUsd { usd: f64 },
    SubscriptionIncluded { estimated_usd: Option<f64> },
}

/// Account/backend quota availability classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuotaStatus {
    Available,
    Low,
    Exhausted { reset_at_ms: Option<SafeU64> },
    Unknown,
}

/// Aggregated quota snapshot driving the sidebar micro-card and `FallbackChain` cooldowns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct QuotaSnapshot {
    pub backend_id: BackendId,
    pub host_id: ExecutionHostId,
    pub status: QuotaStatus,
    pub remaining_percent: Option<f32>,
    pub remaining_units: Option<SafeU64>,
    pub reset_at_ms: Option<SafeU64>,
    pub source: MeasurementSource,
    pub authoritative: bool,
    pub freshness_at_ms: SafeU64,
}

/// Aggregation window selector for View 3 analytics (`1h / 24h / 7d / 30d`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UsageWindow {
    OneHour,
    TwentyFourHours,
    SevenDays,
    ThirtyDays,
}

/// Compact live stream payload feeding the persistent sidebar usage micro-card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct UsageMicroCardTick {
    pub live_tok_per_sec: f64,
    pub primary_backend_id: Option<BackendId>,
    pub primary_backend_name: Option<String>,
    pub primary_remaining_percent: Option<f32>,
    pub measurement_source: MeasurementSource,
    pub timestamp_ms: SafeU64,
}

/// Four KPI card metrics for View 3 (`tok/s` sparkline, total usage + cost, primary quota, cache hit).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct UsageKpiSummary {
    pub live_tok_per_sec: f64,
    pub live_tok_per_sec_sparkline: Vec<f64>,
    pub total_input_tokens: SafeU64,
    pub total_output_tokens: SafeU64,
    pub total_cache_read_tokens: SafeU64,
    pub total_cache_write_tokens: SafeU64,
    pub estimated_cost_usd: f64,
    pub cost_source: MeasurementSource,
    pub primary_quota: Option<QuotaSnapshot>,
    pub cache_hit_ratio: f64,
    pub avg_ttft_ms: SafeU64,
    pub total_active_generation_ms: SafeU64,
}

/// Time-bucketed point for the View 3 stacked usage trend chart.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct UsageSeriesPoint {
    pub bucket_start_ms: SafeU64,
    pub input_tokens: SafeU64,
    pub output_tokens: SafeU64,
    pub cache_read_tokens: SafeU64,
    pub estimated_cost_usd: f64,
}

/// Grouping dimension for the View 3 multi-dimensional attribution table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UsageAttributionDimension {
    BackendModel,
    BotOrGroup,
    SessionWorkspace,
}

/// Single row in the View 3 multi-dimensional attribution table.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct UsageAttributionRow {
    pub dimension: UsageAttributionDimension,
    pub row_key: String,
    pub label: String,
    pub session_id: Option<SessionId>,
    pub backend_id: Option<BackendId>,
    pub model_id: Option<String>,
    pub workspace_display_name: Option<String>,
    pub input_tokens: SafeU64,
    pub output_tokens: SafeU64,
    pub cache_read_tokens: SafeU64,
    pub cache_hit_ratio: f64,
    pub avg_tok_per_sec: f64,
    pub active_generation_ms: SafeU64,
    pub billing: BillingMode,
    pub source: MeasurementSource,
}

/// Full analytics report returned for View 3 (`1h / 24h / 7d / 30d`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct UsageReport {
    pub window: UsageWindow,
    pub generated_at_ms: SafeU64,
    pub kpi: UsageKpiSummary,
    pub series: Vec<UsageSeriesPoint>,
    pub attribution: Vec<UsageAttributionRow>,
}

/// Export format supported by View 3 (`CSV` / `JSON`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UsageExportFormat {
    Csv,
    Json,
}

/// Exported usage dataset returned for download or clipboard copy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UsageExportPayload {
    pub window: UsageWindow,
    pub format: UsageExportFormat,
    pub filename: String,
    pub mime_type: String,
    pub content: String,
    pub row_count: u32,
}

/// Per-workspace debug log disk usage entry (D20).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceDebugLogUsage {
    pub workspace_scope_id: WorkspaceScopeId,
    pub display_name: String,
    pub bytes: SafeU64,
    pub file_count: u32,
}

/// Current status and bounded storage accounting for D20 local debug logs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DebugLogStatus {
    pub enabled: bool,
    pub total_bytes: SafeU64,
    pub max_bytes: SafeU64,
    pub global_bytes: SafeU64,
    pub workspaces: Vec<WorkspaceDebugLogUsage>,
}
