//! View 3: Agent backend D09 orthogonal state, UI 4-state derivation, guided onboarding,
//! and `token-monitor`-grade usage telemetry & quota contracts.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::p1_collab_resilience::BackendExecutionReadiness;
use crate::primitives::{
    BackendId, BackendUpdatePlanId, BotId, CredentialHandleId, ExecutionHostId, ProtocolError,
    SafeU64, SessionId, Sha256Hex, WorkspaceScopeId,
};
use crate::session::MidTurnSwitchPolicy;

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

/// Model reasoning effort capability specification for cascading UI controls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffortSpec {
    #[default]
    Unknown,
    Unsupported,
    Levels {
        values: Vec<String>,
        default_value: Option<String>,
    },
    Budget {
        min: u32,
        max: u32,
        step: u32,
    },
}

/// Structured model descriptor supporting Bot -> Agent -> Model -> Effort cascading selection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ModelDescriptor {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub supports_tools: bool,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub effort_spec: EffortSpec,
}

/// Honest dispatch readiness under the active [`crate::settings::NativeExecutionMode`]
/// (orthogonal to D09 3-axis UI state).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendDispatchReadiness {
    ReadyDirect,
    ReadyRelay,
    ReadyDemo,
    NeedsDirectOrRelay,
    NeedsLogin,
    NotInstalled,
    QuotaExhausted,
}

/// Honest live-steering capability advertised per backend (`#[serde(default)]` -> `Unsupported`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SteerCapability {
    /// Host-mediated DirectLlm tool loop injects steering cleanly at tool boundaries.
    ActiveToolBoundary,
    /// Native ACP driver supports `_session/steering` / overlapping prompt injection.
    OverlappingPrompt,
    /// Transport has no in-flight steer channel; UI must explicitly offer cancel-and-requeue.
    CancelAndRequeue,
    /// Steering unsupported or capability not yet proven.
    #[default]
    Unsupported,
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
    /// Explicit brand icon key emitted by the backend catalog (never guessed from UUIDs).
    #[serde(default)]
    pub brand_key: Option<String>,
    /// Optional product-level icon key distinguishing CLI products from generic provider brands.
    #[serde(default)]
    pub product_icon_key: Option<String>,
    /// Structured per-model metadata complementing legacy `available_models`.
    #[serde(default)]
    pub model_descriptors: Vec<ModelDescriptor>,
    /// Honest live-steering capability advertised per backend (`#[serde(default)]` -> `Unsupported`).
    #[serde(default)]
    pub steer_capability: SteerCapability,
    /// Honest dispatch readiness under the active [`crate::settings::NativeExecutionMode`] (D58).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_readiness: Option<BackendDispatchReadiness>,
    /// Honest local execution readiness distinguishing ready, auth-required, experimental,
    /// and upstream-unsupported engines such as unisolated Devin daemon (P1-6A).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_readiness: Option<BackendExecutionReadiness>,
}

/// Single selectable backend/model option scoped to a specific Bot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AgentOptionEntry {
    pub backend_id: BackendId,
    pub display_name: String,
    pub brand_key: Option<String>,
    pub product_icon_key: Option<String>,
    pub kind: BackendKind,
    pub selectable: bool,
    pub unavailable_reason: Option<String>,
    pub models: Vec<ModelDescriptor>,
    pub capability_rev: SafeU64,
}

/// Structured cross-engine handoff capsule produced on `AbortAndHandoff` model switchover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HandoffCapsule {
    pub from_backend_id: BackendId,
    pub from_model_id: String,
    pub to_backend_id: BackendId,
    pub to_model_id: String,
    pub to_effort: Option<String>,
    pub goal_summary: String,
    pub modified_files: Vec<String>,
    pub verified_checks: Vec<String>,
    pub open_constraints: Vec<String>,
    pub synced_through_seq: SafeU64,
    pub created_at_ms: SafeU64,
}

/// Resolved saved / next-turn / active-turn model selection for a Bot within a Session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ResolvedModelSelection {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub rev: SafeU64,
    pub saved_backend_id: BackendId,
    pub saved_model_id: String,
    pub saved_effort: Option<String>,
    pub next_turn_backend_id: BackendId,
    pub next_turn_model_id: String,
    pub next_turn_effort: Option<String>,
    pub active_backend_id: Option<BackendId>,
    pub active_model_id: Option<String>,
    pub active_effort: Option<String>,
    pub applied_policy: MidTurnSwitchPolicy,
    pub resolved_at_ms: SafeU64,
}

/// Response snapshot for `ListAgentOptions`, isolated to a single Bot and optional Session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BotAgentOptionsSnapshot {
    pub bot_id: BotId,
    pub session_id: Option<SessionId>,
    pub chain_rev: SafeU64,
    pub options: Vec<AgentOptionEntry>,
    pub active_selection: Option<ResolvedModelSelection>,
}

/// User-triggered guided onboarding action (no plaintext credentials over the wire).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuideAction {
    RequestInstallPlan,
    ConfirmInstall {
        plan_id: String,
    },
    #[serde(rename = "start_oauth_login")]
    StartOAuthLogin,
    StartPtyLogin,
    OpenKeychainPrompt {
        service_label: String,
    },
    PinBinaryPath {
        binary_path: String,
    },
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

/// Three-tier data provenance trust badge for subscription quota windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum QuotaTrustTier {
    Authoritative,
    LocalLedger,
    Estimated,
}

/// Enforcement level of a subscription quota window (only authoritative `HardStop` may block).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum QuotaEnforcement {
    Informational,
    SoftWarn,
    HardStop,
}

/// Multi-window subscription quota sample (e.g. 5-hour rolling window + 7-day weekly cap).
///
/// Complements legacy [`QuotaSnapshot`] without altering existing single-value fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuotaWindow {
    #[serde(default)]
    pub backend_id: Option<BackendId>,
    pub pool_ref: String,
    pub metric: String,
    pub window_id: String,
    pub duration_s: Option<SafeU64>,
    pub remaining_bps: Option<u16>,
    pub reset_at_ms: Option<SafeU64>,
    pub observed_at_ms: SafeU64,
    pub valid_until_ms: Option<SafeU64>,
    pub source: String,
    pub trust_tier: QuotaTrustTier,
    pub enforcement: QuotaEnforcement,
    pub burn_rate_eta_s: Option<SafeU64>,
}

/// Tri-state host power sleep-assertion policy (Keep Awake).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum KeepAwakeMode {
    Off,
    AutoWhileActive,
    AlwaysOn,
}

/// Current host power assertion status for Keep Awake.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct KeepAwakeState {
    pub mode: KeepAwakeMode,
    pub active_assertion: bool,
    pub active_task_count: u32,
    pub expires_at_ms: Option<SafeU64>,
    pub last_error: Option<String>,
}

/// Detected installation ownership channel of a local CLI/ACP binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendInstallPathKind {
    Homebrew,
    Npm,
    AppBundleReadOnly,
    NixOrMiseReadOnly,
    Managed,
    Unknown,
}

/// Version comparison outcome returned by `CheckBackendUpdate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendUpdateStatus {
    UpToDate,
    UpdateAvailable,
    ManualOnly,
    ExternalManaged,
    NotInstalled,
    Unknown,
    CheckFailed,
}

/// CLI / ACP backend update detection metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BackendUpdateInfo {
    pub backend_id: BackendId,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub channel: String,
    pub install_path_kind: BackendInstallPathKind,
    pub status: BackendUpdateStatus,
    pub release_summary_lines: Vec<String>,
    pub checked_at_ms: SafeU64,
    pub reason: Option<String>,
}

/// Staged safe-channel update plan returned by `PrepareBackendUpdate`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BackendUpdatePlan {
    pub plan_id: BackendUpdatePlanId,
    pub backend_id: BackendId,
    pub from_version: Option<String>,
    pub target_version: String,
    pub channel: String,
    pub install_path_kind: BackendInstallPathKind,
    pub expected_pin: Sha256Hex,
    pub display_command: String,
    pub rollback_hint: String,
    pub runnable: bool,
    pub expires_at_ms: SafeU64,
}

/// Streaming execution stage of a confirmed CLI/ACP backend update.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BackendUpdateStage {
    Preflight,
    Draining,
    Downloading,
    Verifying,
    Installing,
    Reprobing,
    Completed,
    RolledBack,
    Failed,
}

/// Streaming log lines and stage progress emitted while a confirmed backend update runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BackendUpdateProgressEvent {
    pub plan_id: BackendUpdatePlanId,
    pub backend_id: BackendId,
    pub seq: SafeU64,
    pub stage: BackendUpdateStage,
    pub log_lines: Vec<String>,
    pub done: bool,
    pub error: Option<ProtocolError>,
    pub timestamp_ms: SafeU64,
}
