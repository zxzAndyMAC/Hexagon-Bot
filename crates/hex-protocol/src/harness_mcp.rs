//! D18/D19 first-class Harness DTOs: centralized MCP Multiplexer lifecycle & scale-to-zero
//! observability, redacted `SecretRef` descriptors, and layered `Global / Workspace / Bot`
//! `SkillManifest` discovery & binding contracts.
//!
//! Security boundary:
//! - Credentials are represented solely as redacted [`SecretRefDescriptor`] metadata
//!   (`scheme` + `redacted_label` + optional [`CredentialHandleId`]); plaintext secrets and
//!   cryptographic issuer seals NEVER cross the wire.
//! - Discovered skill manifests are untrusted declarative summaries and never carry executable
//!   authority or permits.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::model_services::ModelRoute;
use crate::primitives::{
    BotId, CredentialHandleId, McpServerId, SafeU64, Sha256Hex, WorkspaceScopeId,
};

/// D2 four-tier progressive autonomy level aligned with `hex_core::AutonomyLevel`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type,
)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyTier {
    L0,
    #[default]
    L1,
    L2,
    L3,
}

/// Vault backend scheme backing a last-hop redacted secret reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SecretRefScheme {
    Keychain,
    OnePassword,
    EnvVar,
}

/// Non-authoritative redacted secret reference descriptor (zero plaintext secret material).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct SecretRefDescriptor {
    pub scheme: SecretRefScheme,
    /// Safe human-readable alias (e.g. `"keychain:github-main"`), never secret plaintext.
    pub redacted_label: String,
    pub credential_handle_id: Option<CredentialHandleId>,
}

/// Cause recorded when a centrally multiplexed MCP server enters [`McpServerState::Tripped`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpTripReason {
    RssLimitExceeded {
        observed_bytes: SafeU64,
        max_bytes: SafeU64,
    },
    UnexpectedExit,
}

/// Five-state lifecycle of a centrally multiplexed MCP server (`hex_core::McpServerState`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpServerState {
    Dormant,
    Starting {
        started_at_ms: SafeU64,
    },
    Warm {
        last_active_at_ms: SafeU64,
        active_calls: u32,
        observed_rss_bytes: SafeU64,
    },
    Draining {
        drain_started_at_ms: SafeU64,
    },
    Tripped {
        reason: McpTripReason,
        tripped_at_ms: SafeU64,
        cooldown_until_ms: SafeU64,
    },
}

/// Cached lightweight MCP tool metadata served while the backing process stays `Dormant`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpToolSummary {
    pub name: String,
    pub description: String,
    pub schema_digest: Sha256Hex,
    pub minimum_autonomy: AutonomyTier,
}

/// Summary of a centrally multiplexed MCP server slot with RSS and Scale-to-Zero countdown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpServerSummary {
    pub server_id: McpServerId,
    pub name: String,
    pub server_fingerprint: Sha256Hex,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub enabled: bool,
    pub shared_across_sessions: bool,
    pub state: McpServerState,
    pub cached_tool_count: u32,
    pub cached_tools: Vec<McpToolSummary>,
    /// Idle timeout before graceful scale-to-zero drain (default `300_000` ms).
    pub idle_timeout_ms: SafeU64,
    /// Remaining milliseconds until idle scale-to-zero triggers (`None` unless `Warm` & idle).
    pub scale_to_zero_remaining_ms: Option<SafeU64>,
    pub observed_rss_bytes: SafeU64,
    pub max_rss_bytes: SafeU64,
    pub spawn_count: SafeU64,
    pub secret_refs: Vec<SecretRefDescriptor>,
}

/// Host lifecycle control command for a centrally multiplexed MCP server slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpServerControlAction {
    Enable {
        secret_ref: Option<SecretRefDescriptor>,
    },
    Disable,
    Wake,
    Reclaim,
}

/// Layered discovery scope of a declarative skill manifest (`Global / Workspace / Bot`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillScope {
    Global,
    Workspace {
        workspace_scope_id: WorkspaceScopeId,
    },
    Bot {
        bot_id: BotId,
    },
}

/// Target scope of a declarative skill enable/suppress binding.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillBindingTarget {
    Global,
    Bot { bot_id: BotId },
}

/// Execution target referenced by a [`SlashCommandSummary`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SlashCommandTarget {
    Builtin { name: String },
    Skill { skill_name: String },
    TriggerAlias { alias: String },
}

/// Declarative slash command metadata surfaced alongside a discovered skill manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SlashCommandSummary {
    pub command: String,
    pub description: String,
    pub target: SlashCommandTarget,
    pub min_autonomy: AutonomyTier,
}

/// Lifecycle hook event attachment point aligned with `hex_core::LifecycleHookEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleHookEvent {
    PreTool,
    PostTool,
    TurnStart,
    TurnEnd,
    WorktreeSetup,
}

/// Policy applied to non-zero lifecycle hook exit codes other than `0` (allow) and `2` (feedback).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HookExitPolicy {
    BlockWithFeedback,
    LogOnly,
    FailClosed,
}

/// Declarative lifecycle hook metadata surfaced alongside a discovered skill manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LifecycleHookSpecSummary {
    pub hook_id: String,
    pub event: LifecycleHookEvent,
    pub timeout_ms: SafeU64,
    pub on_nonzero_exit: HookExitPolicy,
}

/// Untrusted summary of a layered `Global / Workspace / Bot` `SkillManifest` with content hash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SkillManifestSummary {
    pub name: String,
    pub trigger_description: String,
    pub scope: SkillScope,
    pub content_digest: Sha256Hex,
    pub revision: SafeU64,
    pub slash_command: Option<SlashCommandSummary>,
    pub lifecycle_hook: Option<LifecycleHookSpecSummary>,
}

/// Explicit enable/suppress skill binding aligned with `hex_core::SkillBinding`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SkillBindingSummary {
    pub target: SkillBindingTarget,
    pub skill_name: String,
    pub content_digest: Sha256Hex,
    pub enabled: bool,
    pub credential_ref: Option<SecretRefDescriptor>,
}

/// Non-secret transport specification submitted when registering a new MCP server slot.
///
/// Security boundary: NEVER carries plaintext environment secret values or credentials;
/// sensitive bindings MUST be declared via [`SecretRefDescriptor`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpServerTransportSpec {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        /// Non-secret environment variable keys forwarded or declared alongside `secret_refs`.
        #[serde(default)]
        env_keys: Vec<String>,
    },
    StreamableHttp {
        endpoint_url: String,
    },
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

/// Default auto-compaction threshold percentage for global [`AppSettings`] (contract `50..=90`).
pub const DEFAULT_AUTO_COMPACT_THRESHOLD_PCT: u8 = 80;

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
}

const fn default_true() -> bool {
    true
}

const fn default_auto_compact_threshold_pct() -> u8 {
    DEFAULT_AUTO_COMPACT_THRESHOLD_PCT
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
        }
    }
}

/// Incremental patch submitted to `CommandRequest::UpdateAppSettings`.
///
/// Omits `image_generation_route`, which is updated solely via `SetImageGenerationRoute`.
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
}
