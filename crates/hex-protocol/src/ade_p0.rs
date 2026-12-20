//! ADE-CORE-P0 additive wire contracts (`PROTOCOL_VERSION = 1`).
//!
//! Covers:
//! - P0-8 GitHub closure DTOs (`GitRemoteInfo`, failed check log bounds, PR watch bounds).
//! - P0-3 session-scoped managed background dev server & loopback port summaries (`INV-ADE-09`, `INV-ADE-10`).
//!
//! Security & privacy invariants:
//! - Non-authoritative DTOs only: zero plaintext credentials, raw host PIDs, or absolute paths.
//! - D15 safe integer strategy: all 64-bit counters, byte offsets, and timestamps wrap [`SafeU64`].
//! - D41 hard rule: strictly zero network redirect or forwarding configuration fields.

use core::fmt;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{SafeU64, SessionId, WorkspaceScopeId};

/// Maximum UTF-8 byte length returned by `FetchGitHubFailedCheckLogs` (`16 KiB`, `P0-8`).
pub const MAX_GITHUB_CHECK_LOG_BYTES: u32 = 16 * 1024;

/// Maximum automatic CI self-fix attempts allowed per `WatchGitHubPullRequest` (`2`, `INV-ADE-28`).
pub const MAX_GITHUB_AUTO_FIX_ATTEMPTS: u8 = 2;

/// Maximum UTF-8 byte length permitted for `CreateGitHubPullRequest.title` (`256 B`).
pub const MAX_GITHUB_PR_TITLE_BYTES: usize = 256;

/// Maximum UTF-8 byte length permitted for `CreateGitHubPullRequest.body` (`32 KiB`).
pub const MAX_GITHUB_PR_BODY_BYTES: usize = 32 * 1024;

/// Maximum concurrent managed background processes permitted per session (`4`, `P0-3`).
pub const MAX_MANAGED_PROCESSES_PER_SESSION: u32 = 4;

/// Maximum redacted ring-buffer log capacity retained per managed process (`256 KiB`, `INV-ADE-10`).
pub const MAX_MANAGED_PROCESS_LOG_RING_BYTES: u64 = 256 * 1024;

/// Maximum UTF-8 byte length returned per `ReadManagedProcessLog` call (`16 KiB`, `INV-ADE-10`).
pub const MAX_MANAGED_PROCESS_LOG_READ_BYTES: u32 = 16 * 1024;

/// Maximum UTF-8 byte length permitted for `StartManagedProcess.command` (`4 KiB`).
pub const MAX_MANAGED_PROCESS_COMMAND_BYTES: usize = 4 * 1024;

/// Maximum UTF-8 byte length permitted for `StartManagedProcess.ready_pattern` (`256 B`).
pub const MAX_MANAGED_PROCESS_READY_PATTERN_BYTES: usize = 256;

/// Nominal identifier for a daemon-managed session background process (`UuidV7`, `P0-3`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
#[serde(transparent)]
#[specta(transparent)]
pub struct ManagedProcessId(String);

impl ManagedProcessId {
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

impl From<String> for ManagedProcessId {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for ManagedProcessId {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Display for ManagedProcessId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Authoritative Git remote coordinates parsed from a bound workspace (`P0-8`).
///
/// Security boundary: exposes only normalized host, owner, repository name, and remote alias;
/// never carries embedded credentials, tokens, or local filesystem paths.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct GitRemoteInfo {
    pub host: String,
    pub owner: String,
    pub repo: String,
    pub remote_name: String,
}

/// Lifecycle state of a session-scoped managed background dev server (`P0-3`, `INV-ADE-09`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ManagedProcessStatus {
    Starting,
    Running,
    Ready,
    Stopping,
    Exited,
    Failed,
    Terminated,
}

/// Non-authoritative wire summary for a managed background dev server (`P0-3`, `INV-ADE-09`).
///
/// Security boundary: bound to `(session_id, workspace_scope_id, run_ref_id)` so cross-session
/// stop or log reads fail closed; never exposes raw host PIDs or secret environment values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ManagedProcessSummary {
    pub proc_id: ManagedProcessId,
    pub session_id: SessionId,
    pub workspace_scope_id: WorkspaceScopeId,
    /// Opaque `RunRef` correlation token bound to process-group ownership and generation.
    pub run_ref_id: String,
    pub command_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd_rel: Option<String>,
    pub status: ManagedProcessStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_hint: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listening_ports: Vec<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub started_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
}

/// Loopback TCP listening port associated with a session's managed process tree (`P0-3`, `INV-ADE-10`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ManagedPortSummary {
    pub port: u16,
    pub host: String,
    pub protocol: String,
    pub session_id: SessionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proc_id: Option<ManagedProcessId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_ref_id: Option<String>,
    pub observed_at_ms: SafeU64,
}
