//! Global cross-session history search (FTS5) and workspace instruction / `.hexignore`
//! privacy-shield policy contracts (D41-P1 + D42-1).
//!
//! Security boundaries:
//! - Search hits NEVER include credentials, approval receipts, tool receipt payloads, or
//!   shielded file bodies; snippets use safe UTF-16 code-unit highlight offsets with zero raw HTML.
//! - Workspace context policy snapshots expose ONLY relative filenames, byte/token counts,
//!   digests, and shield status; absolute host paths are strictly forbidden.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{BotId, SafeU64, SessionId, Sha256Hex, WorkspaceScopeId};
use crate::session::SessionTarget;

/// Maximum UTF-8 character count accepted in `QueryRequest::SearchHistory.query`.
pub const MAX_HISTORY_SEARCH_QUERY_CHARS: usize = 256;

/// Maximum UTF-8 character count emitted in [`HistorySearchHit::snippet`].
pub const MAX_HISTORY_SEARCH_SNIPPET_CHARS: usize = 240;

/// Default page limit for `QueryRequest::SearchHistory`.
pub const DEFAULT_HISTORY_SEARCH_LIMIT: u32 = 20;

/// Maximum page limit for `QueryRequest::SearchHistory`.
pub const MAX_HISTORY_SEARCH_LIMIT: u32 = 50;

/// Maximum pagination offset for `QueryRequest::SearchHistory`.
pub const MAX_HISTORY_SEARCH_OFFSET: u32 = 500;

/// Maximum byte size permitted for a workspace `.hexignore` file (`32 KiB`).
pub const MAX_HEXIGNORE_BYTES: usize = 32_768;

/// Maximum effective rule count permitted in a workspace `.hexignore` file.
pub const MAX_HEXIGNORE_RULES: u32 = 256;

/// Maximum byte budget included from a single workspace instruction file (`32 KiB`).
pub const MAX_INSTRUCTION_FILE_BYTES: u64 = 32_768;

/// Maximum combined byte budget across all discovered workspace instruction files (`64 KiB`).
pub const MAX_TOTAL_INSTRUCTION_BYTES: u64 = 65_536;

/// Whitelisted indexed document classification for cross-session history search.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum HistorySearchDocKind {
    Title,
    UserMessage,
    AssistantMessage,
}

/// Half-open UTF-16 code-unit highlight range `[start_utf16, end_utf16)` inside a plain-text
/// snippet, directly compatible with JavaScript `String.prototype.slice` without raw HTML.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct TextHighlightRange {
    pub start_utf16: u32,
    pub end_utf16: u32,
}

impl TextHighlightRange {
    /// Returns `true` iff `start_utf16 < end_utf16`, both offsets lie within `text`'s UTF-16
    /// code-unit length, and neither offset splits a UTF-16 surrogate pair.
    #[must_use]
    pub fn is_valid_for_text(self, text: &str) -> bool {
        let start = self.start_utf16 as usize;
        let end = self.end_utf16 as usize;
        if start >= end {
            return false;
        }
        let mut utf16_pos = 0usize;
        let mut start_aligned = start == 0;
        let mut end_aligned = false;
        for ch in text.chars() {
            utf16_pos += ch.len_utf16();
            if utf16_pos == start {
                start_aligned = true;
            }
            if utf16_pos == end {
                end_aligned = true;
            }
        }
        start_aligned && end_aligned && end <= utf16_pos
    }
}

/// Single cross-session history search match returned by `QueryRequest::SearchHistory`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HistorySearchHit {
    pub session_id: SessionId,
    pub session_title: String,
    pub target: SessionTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub doc_kind: HistorySearchDocKind,
    pub seq: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_id: Option<BotId>,
    pub snippet: String,
    pub highlight_ranges: Vec<TextHighlightRange>,
    pub timestamp_ms: SafeU64,
}

/// Evaluation status of a workspace root `.hexignore` file (fail-closed on `Error`).
///
/// Built-in high-risk secret/credential shields remain unconditionally active regardless of
/// `.hexignore` presence or negation rules.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HexignoreStatus {
    Absent,
    Active { rule_count: u32 },
    Error { reason: String },
}

/// Discovery and safety disposition for a whitelisted workspace instruction file
/// (`AGENTS.md`, `CLAUDE.md`, `.cursorrules`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum InstructionFileStatus {
    Loaded,
    Truncated,
    Deduplicated,
    IgnoredByHexignore,
    BlockedSecretRedaction,
    BlockedUnsafeFile,
    SkippedBudgetExhausted,
}

/// Read-only metadata for a single discovered workspace instruction file (relative path only).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiscoveredInstructionFile {
    pub rel_path: String,
    pub status: InstructionFileStatus,
    pub byte_len: SafeU64,
    pub included_bytes: SafeU64,
    pub estimated_tokens: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<Sha256Hex>,
}

const fn default_true() -> bool {
    true
}

/// On-demand read-only snapshot of workspace instruction discovery and `.hexignore` privacy-shield
/// enforcement returned by `QueryRequest::GetWorkspaceContextPolicy`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorkspaceContextPolicySnapshot {
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    #[serde(default)]
    pub instruction_files: Vec<DiscoveredInstructionFile>,
    pub total_instruction_tokens: SafeU64,
    pub hexignore_status: HexignoreStatus,
    #[serde(default = "default_true")]
    pub builtin_shield_active: bool,
    pub shielded_entry_count: SafeU64,
    #[serde(default)]
    pub scan_truncated: bool,
}
