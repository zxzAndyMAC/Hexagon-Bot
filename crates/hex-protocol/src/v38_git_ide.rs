//! Demo v3.8 / ADE-CORE-P1A additive wire DTOs (`PROTOCOL_VERSION = 1`).
//! Strictly additive, `#[serde(default)]`, D15 `SafeU64`, single response `<= 48 KiB`.
//! `TrashProof` is private daemon<->desktop UDS only and never exported to renderer TS.

use core::fmt;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{ApprovalReceiptId, SafeU64, SessionId, Sha256Hex, WorkspaceScopeId};
use crate::search_policy::TextHighlightRange;

pub const MAX_V38_RESPONSE_PAYLOAD_BYTES: usize = 49_152;
pub const MAX_GIT_STATUS_ENTRIES: usize = 2_000;
pub const MAX_GIT_COMMIT_LOG_LIMIT: u32 = 50;
pub const MAX_GIT_BRANCH_LIST_LIMIT: u32 = 200;
pub const MAX_GIT_BATCH_PATHS: usize = 256;
pub const MAX_QUICK_OPEN_QUERY_CHARS: usize = 128;
pub const MAX_QUICK_OPEN_LIMIT: u32 = 100;
pub const MAX_CODE_SEARCH_MATCHES: u32 = 500;
pub const MAX_CODE_SEARCH_LINE_CHARS: usize = 240;
pub const MAX_TRASH_DESCENDANT_SCAN: u32 = 1_000;
pub const MAX_DROP_IMPORT_TOP_LEVEL: usize = 128;
pub const MAX_DROP_IMPORT_DEPTH: u32 = 16;
pub const MAX_DROP_IMPORT_FILES: u32 = 500;
pub const MAX_DROP_IMPORT_SINGLE_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const MAX_DROP_IMPORT_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GitRepoState {
    #[default]
    Clean,
    Merging,
    Rebasing,
    CherryPicking,
    Detached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GitFileStatusKind {
    Modified,
    Added,
    Deleted,
    Renamed,
    Copied,
    Unmerged,
    Untracked,
    TypeChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitStatusEntry {
    pub rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig_rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<GitFileStatusKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unstaged: Option<GitFileStatusKind>,
    #[serde(default)]
    pub untracked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitWorkingStatus {
    pub workspace_scope_id: WorkspaceScopeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    #[serde(default)]
    pub repo_state: GitRepoState,
    #[serde(default)]
    pub entries: Vec<GitStatusEntry>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub observed_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitBranchEntry {
    pub name: String,
    #[serde(default)]
    pub is_current: bool,
    #[serde(default)]
    pub is_remote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitCommitEntry {
    pub oid: String,
    pub short_oid: String,
    pub subject: String,
    pub author_name: String,
    pub committed_at_ms: SafeU64,
    #[serde(default)]
    pub parent_oids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitStashEntry {
    pub index: u32,
    pub stash_ref: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub created_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitStashOp {
    Push {
        #[serde(default)]
        message: Option<String>,
        #[serde(default)]
        include_untracked: bool,
    },
    Pop {
        index: u32,
    },
    Apply {
        index: u32,
    },
    Drop {
        index: u32,
        #[serde(default)]
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitSyncOp {
    Fetch,
    Pull {
        #[serde(default)]
        rebase: bool,
    },
    Push {
        #[serde(default)]
        force_with_lease: bool,
        #[serde(default)]
        set_upstream: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitCommitHunkCluster {
    pub label: String,
    #[serde(default)]
    pub rel_paths: Vec<String>,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitCommitDraft {
    pub workspace_scope_id: WorkspaceScopeId,
    pub subject: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub clusters: Vec<GitCommitHunkCluster>,
    #[serde(default)]
    pub diagnostics_passed: bool,
    #[serde(default)]
    pub generated_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitBranchSwitchResult {
    pub workspace_scope_id: WorkspaceScopeId,
    pub branch_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stash_ref: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct QuickOpenFileHit {
    pub rel_path: String,
    pub score: i32,
    #[serde(default)]
    pub highlight_ranges: Vec<TextHighlightRange>,
    #[serde(default)]
    pub in_active_turn: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceCodeMatch {
    pub rel_path: String,
    pub line_number: u32,
    pub column_utf16: u32,
    pub line_text: String,
    #[serde(default)]
    pub highlight_ranges: Vec<TextHighlightRange>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceDiagSeverity {
    #[default]
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceDiagToolchain {
    Rust,
    TypeScript,
    JsTsFast,
    PythonFast,
    PythonType,
    Go,
    Swift,
    #[default]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceDiagnosticEntry {
    pub rel_path: String,
    pub line: u32,
    pub column: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_column: Option<u32>,
    #[serde(default)]
    pub severity: WorkspaceDiagSeverity,
    #[serde(default)]
    pub toolchain: WorkspaceDiagToolchain,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceDiagnosticsSnapshot {
    pub workspace_scope_id: WorkspaceScopeId,
    #[serde(default)]
    pub revision: SafeU64,
    #[serde(default)]
    pub diagnostics: Vec<WorkspaceDiagnosticEntry>,
    #[serde(default)]
    pub error_count: u32,
    #[serde(default)]
    pub warning_count: u32,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_cause_summary: Option<String>,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceEntryKind {
    File,
    Directory,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TrashInspectResult {
    pub rel_path: String,
    #[serde(default)] pub is_dir: bool,
    #[serde(default)] pub is_symlink: bool,
    #[serde(default)] pub descendant_count: u32,
    #[serde(default)] pub count_capped: bool,
}

/// Private daemon->desktop one-time proof for `NSFileManager.trashItemAtURL` (`INV-V38-TREE-01`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashProof {
    pub canonical_path: String,
    pub dev: SafeU64,
    pub ino: SafeU64,
    pub parent_dev: SafeU64,
    pub parent_ino: SafeU64,
    #[serde(default)] pub is_dir: bool,
    #[serde(default)] pub is_symlink: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
#[specta(transparent)]
pub struct ImportBatchId(String);

impl ImportBatchId {
    #[must_use] pub fn new(raw: impl Into<String>) -> Self { Self(raw.into()) }
    #[must_use] pub fn as_str(&self) -> &str { &self.0 }
    #[must_use] pub fn into_inner(self) -> String { self.0 }
}
impl From<String> for ImportBatchId { fn from(value: String) -> Self { Self(value) } }
impl From<&str> for ImportBatchId { fn from(value: &str) -> Self { Self(value.to_owned()) } }
impl fmt::Display for ImportBatchId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DropConflictResolution { KeepBoth, Overwrite, Skip }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StagedDropConflict {
    pub rel_path: String,
    pub expected_sha256: Sha256Hex,
    #[serde(default)] pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct StageDroppedImportResult {
    pub batch_id: ImportBatchId,
    pub session_id: SessionId,
    pub scope_id: WorkspaceScopeId,
    #[serde(default)] pub target_rel_dir: String,
    #[serde(default)] pub auto_committed: bool,
    #[serde(default)] pub imported_count: u32,
    #[serde(default)] pub conflicts: Vec<StagedDropConflict>,
    #[serde(default)] pub skipped_protected_count: u32,
    #[serde(default)] pub skipped_symlink_count: u32,
    #[serde(default)] pub expires_at_ms: SafeU64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CommitDroppedImportDecision {
    pub rel_path: String,
    pub resolution: DropConflictResolution,
    #[serde(default)] pub expected_sha256: Option<Sha256Hex>,
}

/// Compact Stage 2 commit payload (`default_action` + sparse `overrides`, `< 52 KiB` for 500 items).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CommitDroppedImportRequest {
    pub batch_id: ImportBatchId,
    pub session_id: SessionId,
    pub scope_id: WorkspaceScopeId,
    #[serde(default)] pub default_action: Option<DropConflictResolution>,
    #[serde(default)] pub overrides: Vec<CommitDroppedImportDecision>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CommitDroppedImportResult {
    pub batch_id: ImportBatchId,
    #[serde(default)] pub imported_count: u32,
    #[serde(default)] pub skipped_protected_count: u32,
    #[serde(default)] pub skipped_symlink_count: u32,
    #[serde(default)] pub conflict_aborted_paths: Vec<String>,
}
