//! Wave 3 Group 6: Registered workspace entries (`ProjectEntry`), external service connectors,
//! read-only Look-Around suggestions, and the unified Needs You decision inbox.
//!
//! Security boundary:
//! - Workspace paths remain encapsulated inside [`WorkspaceScope`]; no raw absolute paths leak.
//! - Connectors expose only redacted account display labels and granted scopes, never OAuth
//!   secrets or bearer material.
//! - Sensitive approvals inside `ResolveNeedsYou` require a host-minted [`ApprovalReceiptId`].

use core::fmt;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::harness_mcp::AutonomyTier;
use crate::primitives::{
    ApprovalReceiptId, BotId, CommandId, ConnectorId, LookAroundSuggestionId, NeedsYouEntryId,
    ProjectId, SafeU64, SessionId, Sha256Hex, ToolApprovalId, TurnId, WorkspaceScopeId,
};
use crate::scm_github::HookApprovalRequestSummary;
use crate::session::WorkspaceScope;
use crate::upgrade_recovery::{RecoveryCheckpointSummary, RecoveryHumanDecision};

/// Distinguishes a Git repository workspace from an ordinary local folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    GitRepo,
    PlainFolder,
}

/// Registered workspace entry built atop [`WorkspaceScope`] with display metadata and rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ProjectEntry {
    pub project_id: ProjectId,
    pub workspace: WorkspaceScope,
    pub kind: ProjectKind,
    pub display_name: String,
    pub default_bot_id: Option<BotId>,
    pub rules_markdown: String,
    pub pinned: bool,
    pub archived: bool,
    pub rev: SafeU64,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
}

/// Supported external SaaS and remote MCP connector families.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorKind {
    #[serde(rename = "github")]
    GitHub,
    Slack,
    Linear,
    Google,
    Notion,
    Figma,
    Lark,
    Composio,
    CustomMcp,
}

/// Connection lifecycle state for a configured external connector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ConnectorStatus {
    Disconnected,
    PendingAuth,
    Connected,
    Expired,
    Error,
}

/// Non-authoritative read model for a configured external service connector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ConnectorView {
    pub id: ConnectorId,
    pub kind: ConnectorKind,
    pub display_name: String,
    pub status: ConnectorStatus,
    pub account_display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_hash: Option<Sha256Hex>,
    pub scopes: Vec<String>,
    pub brand_key: String,
    pub rev: SafeU64,
}

/// Host-prepared authorization handoff plan returned by `PrepareConnectorAuth`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ConnectorAuthPlan {
    pub connector_id: ConnectorId,
    pub kind: ConnectorKind,
    pub challenge_id: String,
    pub requested_scopes: Vec<String>,
    pub auth_url_hint: Option<String>,
    pub uses_local_delegate: bool,
    pub expires_at_ms: SafeU64,
}

/// Lifecycle state of a read-only Look-Around suggestion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LookAroundSuggestionStatus {
    Pending,
    Dispatched,
    Dismissed,
}

/// Read-only proactive suggestion surfaced by a Bot's Look-Around patrol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct LookAroundSuggestion {
    pub suggestion_id: LookAroundSuggestionId,
    pub bot_id: BotId,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub title: String,
    pub evidence_summary: String,
    pub status: LookAroundSuggestionStatus,
    pub created_at_ms: SafeU64,
}

/// Visual priority level for an entry in the unified Needs You inbox.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum NeedsYouSeverity {
    Info,
    Medium,
    High,
}

/// Structured selectable option presented on a Bot multi-choice question card.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NeedsYouOption {
    pub option_id: String,
    pub label: String,
    pub description: String,
    pub recommended: bool,
}

/// Typed payload unifying Hook approvals, D21 recovery checkpoints, Look-Around suggestions,
/// and Bot multi-choice questions inside the Needs You inbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NeedsYouDetail {
    HookApproval {
        summary: HookApprovalRequestSummary,
    },
    RecoveryCheckpoint {
        entry: RecoveryCheckpointSummary,
    },
    LookAroundSuggestion {
        suggestion: LookAroundSuggestion,
    },
    BotQuestion {
        session_id: SessionId,
        turn_id: Option<TurnId>,
        bot_id: BotId,
        question: String,
        options: Vec<NeedsYouOption>,
        allow_multiple: bool,
    },
    /// Read-only projection of a pending inline harness tool approval into the Needs You inbox.
    ///
    /// Security contract: `CommandRequest::ResolveToolApproval` is the SOLE settlement command
    /// for interactive tool approvals. `CommandRequest::ResolveNeedsYou` MUST reject entries
    /// carrying `NeedsYouDetail::ToolApproval`. Any `ApprovedSession` resolution and any
    /// `ApprovedOnce` with `requires_host_approval_receipt == true` MUST supply a host-minted
    /// `host_approval_receipt_id`.
    ToolApproval {
        session_id: SessionId,
        turn_id: Option<TurnId>,
        approval_id: ToolApprovalId,
        tool_name: String,
        target: String,
        tier: AutonomyTier,
        requires_host_approval_receipt: bool,
    },
}

/// Single actionable entry in the global unified Needs You inbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NeedsYouEntry {
    pub item_id: NeedsYouEntryId,
    pub title: String,
    pub summary: String,
    pub severity: NeedsYouSeverity,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub bot_id: Option<BotId>,
    pub detail: NeedsYouDetail,
    pub requires_host_approval_receipt: bool,
    pub rev: SafeU64,
    pub created_at_ms: SafeU64,
}

/// Human decision submitted via `ResolveNeedsYou`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NeedsYouDecision {
    Approve,
    Deny,
    Dismiss,
    SelectOptions {
        option_ids: Vec<String>,
    },
    ConfirmRecovery {
        decision: RecoveryHumanDecision,
        new_command_id: Option<CommandId>,
    },
}

/// Result of resolving a unified Needs You entry (optionally carrying a host approval receipt).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct NeedsYouResolutionReceipt {
    pub item_id: NeedsYouEntryId,
    pub host_approval_receipt_id: Option<ApprovalReceiptId>,
    pub resolved_at_ms: SafeU64,
}

/// Single directory entry returned by `QueryRequest::ListWorkspaceFiles` (D29-8).
///
/// Security & containment contract:
/// - `rel_path` MUST be relative to the bound workspace root; absolute paths, `..` path
///   traversal segments, and escapes outside the bound workspace root are strictly forbidden.
/// - `hex-daemon` enforces `scope_id` authorization and live symlink isolation on every request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceFileEntry {
    pub rel_path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: Option<SafeU64>,
    pub git_status: Option<String>,
}

/// Bounded UTF-8 file payload returned by `QueryRequest::ReadWorkspaceFile` (D29-8).
///
/// Security & containment contract:
/// - `rel_path` MUST be relative to the bound workspace root; absolute paths, `..` path
///   traversal segments, and escapes outside the bound workspace root are strictly forbidden.
/// - `hex-daemon` enforces `scope_id` authorization and live symlink isolation on every read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceFileContent {
    pub rel_path: String,
    pub content_utf8: String,
    pub sha256: Sha256Hex,
    pub size_bytes: SafeU64,
    pub truncated: bool,
}

/// Write receipt returned by `CommandRequest::WriteWorkspaceFile` (D29-8).
///
/// Security & containment contract:
/// - `rel_path` MUST be relative to the bound workspace root; absolute paths, `..` path
///   traversal segments, and escapes outside the bound workspace root are strictly forbidden.
/// - `hex-daemon` enforces `scope_id` authorization, optimistic concurrency via
///   `expected_sha256`, and live symlink isolation on every write.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceFileWriteResult {
    pub rel_path: String,
    pub sha256: Sha256Hex,
    pub bytes_written: SafeU64,
}

/// Maximum raw file size supported by the 2 MiB chunked IDE read/write protocol (`2,097,152 B`, `P0-10`, `INV-ADE-26`).
pub const MAX_CHUNKED_FILE_BYTES: u64 = 2_097_152;

/// Maximum raw byte length transferred per chunked IDE read/write frame (`32,768 B`, `P0-10`, `INV-ADE-26`).
///
/// Base64-encoded (`<= 43,692` ASCII bytes) plus JSON framing stays strictly beneath
/// [`MAX_UDS_FRAME_BYTES`] (`65,536 B`) regardless of file content or split UTF-8 sequences.
pub const MAX_FILE_CHUNK_BYTES: u32 = 32_768;

/// Maximum padded Base64 ASCII byte length representing [`MAX_FILE_CHUNK_BYTES`] (`43,692 B`).
pub const MAX_FILE_CHUNK_BASE64_BYTES: usize = 43_692;

/// Hard serialized JSON wire frame upper bound on the local UDS transport (`65,536 B`, `INV-ADE-26`).
pub const MAX_UDS_FRAME_BYTES: usize = 65_536;

/// Opaque session-bound staged upload identifier for three-phase 2 MiB workspace writes (`P0-10`, `INV-ADE-26`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
#[specta(transparent)]
pub struct WorkspaceUploadId(String);

impl WorkspaceUploadId {
    #[must_use]
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl From<String> for WorkspaceUploadId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for WorkspaceUploadId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for WorkspaceUploadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
