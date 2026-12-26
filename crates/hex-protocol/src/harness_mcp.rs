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
    #[serde(default)]
    pub lazy_search_active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exposed_schema_bytes: Option<SafeU64>,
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

/// Origin classification for an external or built-in MCP server slot (P1-3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum McpServerOrigin {
    #[default]
    UserConfigured,
    WorkspaceManifest,
    BuiltinAde,
}
