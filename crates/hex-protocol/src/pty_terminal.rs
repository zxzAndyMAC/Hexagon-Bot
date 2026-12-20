//! D18 pure-Rust PTY management, Express Lane interactive input, incremental output streaming
//! with backpressure/truncation hints, and sanitized `OSC 7501` structured completion events.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{ProcessCleanupStatus, PtySessionId, SafeU64, SessionId, WorkspaceScopeId};

/// Maximum UTF-8 byte length accepted per `CommandRequest::WritePtyInput` write (`16 KiB`, `P0-4`, `INV-ADE-13`).
///
/// Widened from `512 B` to support interactive terminal paste while remaining strictly beneath
/// the `65,536 B` UDS wire frame hard limit.
pub const MAX_PTY_INPUT_BYTES: usize = 16 * 1024;

/// Terminal grid dimensions in character cells (`cols x rows`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct PtyDimensions {
    pub cols: u16,
    pub rows: u16,
}

/// Scheduling lane for PTY input writes (`Express` bypasses bulk output queueing).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PtyInputLane {
    Standard,
    Express,
}

/// Lifecycle state of a daemon-managed pure-Rust PTY session.
///
/// `Exited` denotes normal child exit (numeric exit status); `Terminated` denotes active
/// termination (`TerminatePtySession`) or signal-induced abort and MUST NOT be conflated with
/// normal `exit_code: Some(0)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PtySessionState {
    Running,
    Exited,
    Terminated,
}

/// Summary of an active or recently exited managed PTY session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PtySessionSummary {
    pub pty_session_id: PtySessionId,
    pub session_id: Option<SessionId>,
    pub workspace_scope_id: Option<WorkspaceScopeId>,
    pub dimensions: PtyDimensions,
    pub state: PtySessionState,
    pub started_at_ms: SafeU64,
    /// Optional human-readable terminal tab title (`P0-4`, additive default `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When `true`, `OutputChunk.data` preserves safe display ANSI/SGR/CSI sequences (`P0-4`, `INV-ADE-13`).
    #[serde(default)]
    pub raw_ansi: bool,
}

/// Backpressure or truncation notice attached to an incremental PTY output chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct PtyBackpressureNotice {
    pub dropped_bytes: SafeU64,
    pub truncated: bool,
    pub coalesced_chunks: u32,
}

/// Phase reported by a sanitized `OSC 7501` terminal status or completion marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum Osc7501CommandPhase {
    StatusUpdate,
    CommandCompleted,
}

/// Sanitized, length-bounded `OSC 7501` structured terminal event.
///
/// Strictly untrusted terminal output: never grants execution authority or approvals.
/// For [`Osc7501CommandPhase::CommandCompleted`], `exit_code` MUST remain `None` when the
/// underlying OSC 7501 marker carries no numeric status code (never fabricated as `Some(0)`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Osc7501Event {
    pub pty_session_id: PtySessionId,
    pub phase: Osc7501CommandPhase,
    pub status_text: String,
    pub truncated: bool,
    pub exit_code: Option<i32>,
    pub command_label: Option<String>,
    pub duration_ms: Option<SafeU64>,
    pub observed_at_ms: SafeU64,
}

/// Append-only stream events emitted for a subscribed managed PTY session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PtyStreamEvent {
    OutputChunk {
        pty_session_id: PtySessionId,
        seq: SafeU64,
        data: String,
        backpressure: Option<PtyBackpressureNotice>,
        timestamp_ms: SafeU64,
    },
    Osc7501 {
        seq: SafeU64,
        event: Osc7501Event,
    },
    /// Terminal lifecycle completion for a managed PTY session.
    ///
    /// `exit_code: Some(code)` represents normal process exit (e.g., `Some(0)` on clean exit),
    /// whereas `exit_code: None` represents active termination or signal-induced abort and MUST
    /// NEVER be coerced to `Some(0)`.
    Exited {
        pty_session_id: PtySessionId,
        seq: SafeU64,
        exit_code: Option<i32>,
        cleanup: ProcessCleanupStatus,
        timestamp_ms: SafeU64,
    },
}
