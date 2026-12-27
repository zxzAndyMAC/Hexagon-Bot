//! Global daemon-persisted application settings contracts.
//!
//! Security boundary:
//! - `AppSettings::image_generation_route` is a read-only projection; mutating the dedicated AI
//!   image generation slot MUST go exclusively through `CommandRequest::SetImageGenerationRoute`.
//! - Security-sensitive mutations in `CommandRequest::UpdateAppSettings` — raising
//!   `default_autonomy_tier >= L2`, disabling `require_hook_sha256_verification` /
//!   `anti_poisoning_guard_enabled`, raising or removing [`SpendGuardrails`]
//!   hard limits (`daily_hard_cap_micro_usd`, `monthly_hard_cap_micro_usd`,
//!   `max_tool_steps_per_turn`), or disabling `group_loop_breaker_enabled` — require a trusted
//!   desktop host-minted `host_approval_receipt_id` (fail-closed rejection when omitted).

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::harness_mcp::AutonomyTier;
use crate::model_services::{ModelRoute, ServiceKeyState};
use crate::primitives::SafeU64;
use crate::v38_session_rotation::EpochRotationPolicy;
use crate::w34b_ops::VoiceSettings;
use crate::w35_hiring_voice::{DoubaoTtsResourceId, SpeechCredentialProvider, TtsEngineId};

/// Non-secret configuration for Volcengine OpenSpeech V3 ASR/TTS routes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct DoubaoSpeechConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asr_resource_id: Option<String>,
    pub tts_resource_id: DoubaoTtsResourceId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_speaker_id: Option<String>,
    pub use_sse_fallback: bool,
}

/// Keychain enrollment status entry for a single speech provider (zero plaintext).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SpeechProviderKeyEntry {
    pub provider: SpeechCredentialProvider,
    pub key_state: ServiceKeyState,
}

/// Read-only global speech configuration snapshot returned by `QueryRequest::GetSpeechConfig`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SpeechConfigView {
    #[serde(default)]
    pub stt_provider_key_states: Vec<SpeechProviderKeyEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tts_engine: Option<TtsEngineId>,
    #[serde(default)]
    pub doubao_config: DoubaoSpeechConfig,
    #[serde(default = "default_true")]
    pub allow_local_tts_fallback: bool,
}

/// Incremental non-secret speech configuration patch submitted to `CommandRequest::SaveSpeechConfig`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct SpeechConfigPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_engine: Option<TtsEngineId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doubao_config: Option<DoubaoSpeechConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_local_tts_fallback: Option<bool>,
}

/// Non-secret speech output projection embedded additively in [`AppSettings`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct SpeechOutputSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tts_engine: Option<TtsEngineId>,
    pub doubao: DoubaoSpeechConfig,
    pub allow_local_tts_fallback: bool,
    pub default_speech_rate: i16,
}

impl Default for SpeechOutputSettings {
    fn default() -> Self {
        Self {
            tts_engine: None,
            doubao: DoubaoSpeechConfig::default(),
            allow_local_tts_fallback: true,
            default_speech_rate: 0,
        }
    }
}

/// Update check frequency policy stored in global [`AppSettings`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UpdateCheckCadence {
    Manual,
    #[default]
    Daily,
    Weekly,
}

/// Composer submit shortcut preference stored in global [`AppSettings`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SendShortcutMode {
    #[default]
    Enter,
    CmdEnter,
}

// Specta exports the original D58 comments verbatim into the frozen v1 bindings.
// Rustdoc describes the current behavior without changing that public artifact.
/// Native CLI/ACP execution security boundary persisted in global [`AppSettings`] (D58).
#[cfg_attr(
    not(doc),
    doc = " `Tier1ZeroNetRelay` (default) enforces zero-network `sandbox-exec` + host HTTPS relay;"
)]
#[cfg_attr(
    not(doc),
    doc = " `Tier2LocalLoginDirect` (explicit human authorization required) lets verified native CLIs"
)]
#[cfg_attr(
    not(doc),
    doc = " reuse local OAuth login directly while keeping session permission mode boundaries intact."
)]
#[cfg_attr(
    doc,
    doc = " Verified native CLIs run in place with their local login and vendor sandbox."
)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum NativeExecutionMode {
    // Legacy wire alias normalized to direct login when settings load.
    Tier1ZeroNetRelay,
    #[default]
    Tier2LocalLoginDirect,
}

/// Default auto-compaction threshold percentage for global [`AppSettings`] (contract `50..=90`).
pub const DEFAULT_AUTO_COMPACT_THRESHOLD_PCT: u8 = 80;

/// Minimum permitted value for [`SpendGuardrails::max_tool_steps_per_turn`].
pub const MIN_TOOL_STEPS_PER_TURN: u16 = 1;

/// Default value for [`SpendGuardrails::max_tool_steps_per_turn`] (contract `1..=200`).
pub const DEFAULT_MAX_TOOL_STEPS_PER_TURN: u16 = 32;

/// Maximum permitted value for [`SpendGuardrails::max_tool_steps_per_turn`].
pub const MAX_TOOL_STEPS_PER_TURN: u16 = 200;

/// Spend and execution loop guardrails persisted in global [`AppSettings`].
///
/// Monetary thresholds use exact integer [`SafeU64`] micro-USD (`1 USD = 1_000_000`) to avoid
/// floating-point rounding drift across Rust and TypeScript wire encoding.
///
/// Security boundary (fail-closed): raising or removing hard limits
/// (`daily_hard_cap_micro_usd`, `monthly_hard_cap_micro_usd`, `max_tool_steps_per_turn`) or
/// disabling `group_loop_breaker_enabled` is a security-sensitive mutation and MUST carry a
/// trusted desktop host-minted `host_approval_receipt_id` on `CommandRequest::UpdateAppSettings`
/// (fail-closed rejection if omitted).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct SpendGuardrails {
    /// Optional daily spend soft warning threshold in micro-USD (`1 USD = 1_000_000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_warn_micro_usd: Option<SafeU64>,
    /// Optional daily spend hard cap in micro-USD (`1 USD = 1_000_000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_hard_cap_micro_usd: Option<SafeU64>,
    /// Optional monthly spend hard cap in micro-USD (`1 USD = 1_000_000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_hard_cap_micro_usd: Option<SafeU64>,
    /// Maximum tool execution steps permitted per turn (default `32`, contract range `1..=200`).
    #[serde(default = "default_max_tool_steps_per_turn")]
    pub max_tool_steps_per_turn: u16,
    /// Whether the bot-group loop breaker stays enabled (default `true`).
    #[serde(default = "default_true")]
    pub group_loop_breaker_enabled: bool,
}

impl Default for SpendGuardrails {
    fn default() -> Self {
        Self {
            daily_warn_micro_usd: None,
            daily_hard_cap_micro_usd: None,
            monthly_hard_cap_micro_usd: None,
            max_tool_steps_per_turn: DEFAULT_MAX_TOOL_STEPS_PER_TURN,
            group_loop_breaker_enabled: true,
        }
    }
}

/// Explicit tri-state patch for optional string settings fields.
///
/// Avoids `Option<Option<String>>` wire ambiguity between omitted (`None`) and explicitly cleared
/// (`null`) across Rust/TypeScript re-encoding.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OptionalStringPatch {
    Set { value: String },
    Clear,
}

/// Global daemon-persisted application settings snapshot.
///
/// Security boundary: `image_generation_route` is a read-only projection here and MUST be
/// mutated exclusively via `CommandRequest::SetImageGenerationRoute` (fail-closed; never falls
/// back to chat models).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[allow(clippy::struct_excessive_bools)]
pub struct AppSettings {
    #[serde(default)]
    pub default_autonomy_tier: AutonomyTier,
    #[serde(default)]
    pub apfs_external_cache_enabled: bool,
    #[serde(default = "default_true")]
    pub require_hook_sha256_verification: bool,
    #[serde(default = "default_true")]
    pub anti_poisoning_guard_enabled: bool,
    #[serde(default)]
    pub update_check_cadence: UpdateCheckCadence,
    #[serde(default = "default_true")]
    pub low_battery_guard_enabled: bool,
    #[serde(default = "default_true")]
    pub completion_sound_enabled: bool,
    /// Default auto-compaction trigger threshold percentage (contract range: `50..=90`).
    #[serde(default = "default_auto_compact_threshold_pct")]
    pub default_auto_compact_threshold_pct: u8,
    /// Read-only projection of the dedicated AI image generation slot.
    /// Updated exclusively via `CommandRequest::SetImageGenerationRoute`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_generation_route: Option<ModelRoute>,
    #[serde(default)]
    pub send_shortcut_mode: SendShortcutMode,
    #[serde(default)]
    pub spend_guardrails: SpendGuardrails,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default)]
    pub launch_at_login: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_editor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_terminal: Option<String>,
    /// Global dual-track voice STT preferences (Wave 3.4B, additive default).
    #[serde(default)]
    pub voice: VoiceSettings,
    /// Read-only projection of global speech synthesis preferences (Wave 3.5, additive default).
    /// Updated exclusively via `CommandRequest::SaveSpeechConfig`.
    #[serde(default)]
    pub speech_output: SpeechOutputSettings,
    #[cfg_attr(
        not(doc),
        doc = " Native CLI/ACP execution security boundary (D58, additive fail-closed default)."
    )]
    #[cfg_attr(
        doc,
        doc = " Native CLI/ACP execution security boundary (D58, direct by default)."
    )]
    #[serde(default)]
    pub native_execution_mode: NativeExecutionMode,
    /// Global default context-epoch rotation policy (Demo v3.8 Wave 1B, additive default).
    #[serde(default)]
    pub default_epoch_policy: EpochRotationPolicy,
}

const fn default_true() -> bool {
    true
}

const fn default_auto_compact_threshold_pct() -> u8 {
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT
}

const fn default_max_tool_steps_per_turn() -> u16 {
    DEFAULT_MAX_TOOL_STEPS_PER_TURN
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            default_autonomy_tier: AutonomyTier::L1,
            apfs_external_cache_enabled: false,
            require_hook_sha256_verification: true,
            anti_poisoning_guard_enabled: true,
            update_check_cadence: UpdateCheckCadence::Daily,
            low_battery_guard_enabled: true,
            completion_sound_enabled: true,
            default_auto_compact_threshold_pct: DEFAULT_AUTO_COMPACT_THRESHOLD_PCT,
            image_generation_route: None,
            send_shortcut_mode: SendShortcutMode::Enter,
            spend_guardrails: SpendGuardrails::default(),
            close_to_tray: true,
            launch_at_login: false,
            preferred_editor: None,
            preferred_terminal: None,
            voice: VoiceSettings::default(),
            speech_output: SpeechOutputSettings::default(),
            native_execution_mode: NativeExecutionMode::Tier2LocalLoginDirect,
            default_epoch_policy: EpochRotationPolicy::default(),
        }
    }
}

/// Incremental patch submitted to `CommandRequest::UpdateAppSettings`.
///
/// Omits `image_generation_route`, which is updated solely via `SetImageGenerationRoute`.
///
/// Security boundary (fail-closed): raising `default_autonomy_tier >= L2`, disabling
#[cfg_attr(
    not(doc),
    doc = " `require_hook_sha256_verification` / `anti_poisoning_guard_enabled`, raising"
)]
#[cfg_attr(
    not(doc),
    doc = " `native_execution_mode` from `Tier1ZeroNetRelay` to `Tier2LocalLoginDirect`, raising or"
)]
#[cfg_attr(
    doc,
    doc = " `require_hook_sha256_verification` / `anti_poisoning_guard_enabled`, raising or"
)]
/// removing [`SpendGuardrails`] hard caps (`daily_hard_cap_micro_usd`,
/// `monthly_hard_cap_micro_usd`, `max_tool_steps_per_turn`), or disabling
/// `group_loop_breaker_enabled` MUST carry a trusted desktop host-minted
/// `host_approval_receipt_id` (fail-closed rejection when omitted).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct AppSettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_autonomy_tier: Option<AutonomyTier>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apfs_external_cache_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_hook_sha256_verification: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anti_poisoning_guard_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_check_cadence: Option<UpdateCheckCadence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_battery_guard_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_sound_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_auto_compact_threshold_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_shortcut_mode: Option<SendShortcutMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spend_guardrails: Option<SpendGuardrails>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_to_tray: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_at_login: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_editor: Option<OptionalStringPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_terminal: Option<OptionalStringPatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_execution_mode: Option<NativeExecutionMode>,
}
