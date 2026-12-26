//! ADE-CORE-P1B (P1-3 External MCP Management / OAuth 2.1 + P1-4 User Hooks) wire contracts.
//!
//! Security boundary:
//! - Zero plaintext OAuth access/refresh tokens or client secrets EVER cross the wire;
//!   credential bindings are represented solely as redacted [`SecretRefDescriptor`] handles.
//! - Untrusted workspace `.mcp.json` and `.hexagon/hooks.json` files default to fail-closed
//!   pending approval pinned by `(dev, ino, sha256)`.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::harness_mcp::SecretRefDescriptor;
use crate::primitives::{
    ApprovalReceiptId, McpServerId, SafeU64, Sha256Hex, WorkspaceScopeId,
};

/// Maximum external MCP server configurations per installation.
pub const MAX_EXTERNAL_MCP_SERVERS: usize = 64;

/// Maximum user-defined tool hooks per scope.
pub const MAX_USER_HOOKS: usize = 64;

/// Maximum arguments permitted on a single external MCP server or user hook command.
pub const MAX_HOOK_ARGS: usize = 32;

/// Minimum allowed execution timeout for a user hook (`100 ms`).
pub const MIN_HOOK_TIMEOUT_MS: u32 = 100;

/// Default execution timeout for a user hook (`5_000 ms`).
pub const DEFAULT_HOOK_TIMEOUT_MS: u32 = 5_000;

/// Maximum allowed execution timeout for a user hook (`30_000 ms`).
pub const MAX_HOOK_TIMEOUT_MS: u32 = 30_000;

/// Maximum UTF-8 byte length permitted for a hook synthesis natural-language prompt (`4 KiB`).
pub const MAX_HOOK_SYNTHESIS_PROMPT_BYTES: usize = 4_096;

/// Maximum OAuth scopes carried in a single start/status DTO.
pub const MAX_OAUTH_SCOPES: usize = 32;

/// Maximum UTF-8 byte length for a workspace relative config path (`.mcp.json`, `.hexagon/hooks.json`).
pub const MAX_CONFIG_REL_PATH_BYTES: usize = 256;

const fn default_hook_timeout_ms() -> u32 {
    DEFAULT_HOOK_TIMEOUT_MS
}

/// Transport family for an external user-managed MCP server (P1-3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum McpTransportKind {
    Stdio,
    StreamableHttp,
}

/// Dual-era Streamable HTTP protocol negotiation mode (`2026-07-28` preferred, `2025-11-25` fallback).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum McpProtocolEra {
    #[default]
    Auto,
    Era20260728,
    Era20251125,
}

/// Non-secret OAuth 2.1 authorization status for a remote external MCP server.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpOAuthStatus {
    #[default]
    NotRequired,
    PendingBrowser,
    Authorized {
        #[serde(default)]
        granted_scopes: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at_ms: Option<SafeU64>,
        #[serde(default)]
        revocation_epoch: SafeU64,
    },
    StepUpRequired {
        #[serde(default)]
        required_scopes: Vec<String>,
        #[serde(default)]
        revocation_epoch: SafeU64,
    },
    Revoked {
        #[serde(default)]
        revocation_epoch: SafeU64,
    },
    Error {
        summary: String,
    },
}

/// Fail-closed approval status for workspace-discovered `.mcp.json` or `.hexagon/hooks.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceConfigApprovalStatus {
    #[default]
    PendingApproval,
    Approved,
    StaleDigest,
    Rejected,
}

/// Persisted non-secret external MCP server configuration (`mcp_servers` table).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpServerConfig {
    pub server_id: McpServerId,
    pub display_name: String,
    pub transport_kind: McpTransportKind,
    pub endpoint_or_cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Non-secret environment variable names forwarded; values are never carried on the wire.
    #[serde(default)]
    pub env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_secret_ref: Option<SecretRefDescriptor>,
    #[serde(default)]
    pub protocol_era: McpProtocolEra,
    #[serde(default)]
    pub oauth_status: McpOAuthStatus,
    #[serde(default)]
    pub revocation_epoch: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

/// Non-secret input payload for creating or updating an external MCP server slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpServerDraftInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<McpServerId>,
    pub display_name: String,
    pub transport_kind: McpTransportKind,
    pub endpoint_or_cmd: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_secret_ref: Option<SecretRefDescriptor>,
    #[serde(default)]
    pub protocol_era: McpProtocolEra,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    #[serde(default)]
    pub enabled: bool,
}

/// Pinned `(dev, ino, sha256)` approval record for a workspace `.mcp.json` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpWorkspaceApproval {
    pub workspace_scope_id: WorkspaceScopeId,
    pub rel_path: String,
    pub dev: SafeU64,
    pub ino: SafeU64,
    pub sha256: Sha256Hex,
    #[serde(default)]
    pub status: WorkspaceConfigApprovalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at_ms: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_receipt_id: Option<ApprovalReceiptId>,
    #[serde(default)]
    pub server_names: Vec<String>,
}

/// Result returned when starting a browser PKCE S256 OAuth 2.1 authorization flow.
///
/// Security boundary: contains ONLY the public authorization URL, opaque anti-CSRF `state`,
/// and expected RFC 9207 `iss`; PKCE `code_verifier` and tokens NEVER leave the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct McpOAuthStartResult {
    pub server_id: McpServerId,
    pub authorize_url: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_issuer: Option<String>,
    #[serde(default)]
    pub requested_scopes: Vec<String>,
    pub expires_at_ms: SafeU64,
}

/// Scope of a user-defined tool hook (`UserGlobal` or bound `Workspace`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UserHookScope {
    UserGlobal,
    Workspace {
        workspace_scope_id: WorkspaceScopeId,
    },
}

/// Execution phase attached to a user-defined tool hook (P1-4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UserHookEvent {
    PreToolUse,
    PostToolUse,
}

/// Explicit failure policy for non-zero (other than exit `2`), timeout, or spawn errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum UserHookFailurePolicy {
    FailClosed,
    FailOpen,
}

/// User-defined `PreToolUse` / `PostToolUse` hook specification (`user_hooks` table).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UserToolHookSpec {
    pub hook_id: String,
    pub scope: UserHookScope,
    pub event: UserHookEvent,
    pub tool_matcher_glob: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_matcher_glob: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_hook_timeout_ms")]
    pub timeout_ms: u32,
    pub on_failure: UserHookFailurePolicy,
    /// Only valid for `PostToolUse`; `PreToolUse` hooks MUST remain synchronous.
    #[serde(default)]
    pub run_async: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_digest: Option<Sha256Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Pinned `(dev, ino, sha256)` approval record for a workspace `.hexagon/hooks.json` file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HookWorkspaceApproval {
    pub workspace_scope_id: WorkspaceScopeId,
    pub rel_path: String,
    pub dev: SafeU64,
    pub ino: SafeU64,
    pub sha256: Sha256Hex,
    #[serde(default)]
    pub status: WorkspaceConfigApprovalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at_ms: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_receipt_id: Option<ApprovalReceiptId>,
    #[serde(default)]
    pub hook_ids: Vec<String>,
}

/// Structured draft returned by `CommandRequest::SynthesizeUserHookDraft`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UserHookDraftSynthesisResult {
    pub draft: UserToolHookSpec,
    pub rationale: String,
    #[serde(default)]
    pub warnings: Vec<String>,
}
