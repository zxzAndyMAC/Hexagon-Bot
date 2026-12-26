//! ADE-CORE-P1C (P1-6B / D61) single-writer Chat <-> Native CLI interop lease
//! and Tier 0 declarative CLI adapter manifest wire contracts.
//!
//! Safety invariant:
//! - At most ONE process holds write ownership over a `native_session_id` at any time.
//! - Declarative Tier 0 manifests carry only allowlisted binary paths, fixed argument templates,
//!   and non-secret environment variable keys; secret values NEVER appear in manifests.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{BackendId, BotId, PtySessionId, SafeU64, SessionId, Sha256Hex, UuidV7};

/// Maximum UTF-8 byte length permitted for a single D61 reconcile summary string (`4 KiB`).
pub const MAX_CLI_INTEROP_SUMMARY_BYTES: usize = 4_096;

/// Maximum UTF-8 byte length permitted for a persisted Tier 0 manifest JSON payload (`16 KiB`).
pub const MAX_CLI_MANIFEST_JSON_BYTES: usize = 16_384;

/// Maximum argument templates permitted in `new_args` or `resume_args` (`32`).
pub const MAX_CLI_MANIFEST_ARGS: usize = 32;

/// Maximum non-secret environment variable keys permitted in `env_allowlist` (`32`).
pub const MAX_CLI_MANIFEST_ENV_KEYS: usize = 32;

/// Maximum items in `edits` or `pending` within a [`CliInteropReconcileSummary`].
pub const MAX_CLI_RECONCILE_ITEMS: usize = 32;

/// Five-state single-writer session lease FSM (D61 §4.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CliInteropLeaseState {
    #[default]
    StructuredActive,
    QuiescingForCli,
    CliPtyOwner,
    ReconcilingOnExit,
}

/// Safe handoff mode selected for a D61 CLI escape-hatch transition.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CliInteropHandoffMode {
    SharedServiceAttach,
    #[default]
    ExclusiveLeaseHandoff,
}

/// Immutable exit reconciliation summary appended to `canonical_events` (`cli_interop_delta`)
/// and projected into `wire_timeline` after `waitpid` confirms CLI process-group teardown.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CliInteropReconcileSummary {
    pub lease_id: UuidV7,
    #[serde(default)]
    pub auth_or_config_only: bool,
    #[serde(default)]
    pub new_turns_detected: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<String>,
    #[serde(default)]
    pub auth_changed: bool,
    /// `true` when Claude Code workspace rules or permission mode changed during the escape hatch,
    /// warning the user that `--system-prompt-snapshot` froze the initial prompt until a new `ContextEpoch`.
    #[serde(default)]
    pub claude_context_epoch_recommended: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced_through_seq: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline_entry_seq: Option<SafeU64>,
    pub reconciled_at_ms: SafeU64,
}

/// Authoritative snapshot of a session's D61 single-writer CLI interop lease (`cli_interop_leases` table).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CliInteropLeaseView {
    pub lease_id: UuidV7,
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub backend_id: BackendId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_session_id: Option<String>,
    #[serde(default)]
    pub state: CliInteropLeaseState,
    #[serde(default)]
    pub handoff_mode: CliInteropHandoffMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty_session_id: Option<PtySessionId>,
    pub started_at_ms: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciled_at_ms: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reconcile: Option<CliInteropReconcileSummary>,
}

/// Tier 0 declarative CLI adapter manifest (`cli_adapter_manifests` table, 0 Rust code to onboard a new CLI).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CliAdapterManifest {
    pub manifest_id: String,
    pub display_name: String,
    pub bin_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bin_sha256: Option<Sha256Hex>,
    #[serde(default)]
    pub new_args: Vec<String>,
    #[serde(default)]
    pub resume_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id_regex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_glob: Option<String>,
    #[serde(default)]
    pub env_allowlist: Vec<String>,
    #[serde(default)]
    pub supports_slash_escape: bool,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub updated_at_ms: SafeU64,
}
