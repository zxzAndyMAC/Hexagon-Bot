//! View 1: Canonical sessions, derived `WorkspaceScope`, timeline entries,
//! streaming turn deltas, and cross-engine switchover trace contracts.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::cua_browser::{CuaRunSnapshot, CuaRunState, ElementAnnotation};
use crate::primitives::{
    BackendId, BotId, ErrorCode, ExecutionHostId, GroupId, ProcessCleanupStatus, ProtocolError,
    SafeU64, SessionId, Sha256Hex, TurnId, WorkspaceScopeId,
};

/// Algebraic target of a [`SessionSummary`] (eliminates empty or dual-target invalid states).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionTarget {
    DirectBot { bot_id: BotId },
    GroupChat { group_id: GroupId },
}

/// Purely derived workspace binding (no creation ceremony; worktrees share `GitRepo`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceScope {
    Unbound,
    GitRepo {
        scope_id: WorkspaceScopeId,
        common_dir_hash: Sha256Hex,
        display_name: String,
        branch: Option<String>,
        dirty_count: u32,
    },
    Directory {
        scope_id: WorkspaceScopeId,
        dir_hash: Sha256Hex,
        display_name: String,
    },
}

impl WorkspaceScope {
    #[must_use]
    pub const fn is_unbound(&self) -> bool {
        matches!(self, Self::Unbound)
    }

    #[must_use]
    pub fn scope_id(&self) -> Option<&WorkspaceScopeId> {
        match self {
            Self::Unbound => None,
            Self::GitRepo { scope_id, .. } | Self::Directory { scope_id, .. } => Some(scope_id),
        }
    }
}

/// Compact session metadata shown in the flat sidebar history list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionSummary {
    pub session_id: SessionId,
    pub host_id: ExecutionHostId,
    pub title: String,
    pub target: SessionTarget,
    pub workspace: WorkspaceScope,
    pub last_seq: SafeU64,
    pub is_running: bool,
    pub active_cua_state: Option<CuaRunState>,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
}

/// Reference-only user message attachment (never carries plaintext credentials).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageAttachment {
    FileRef {
        display_path: String,
        mime_type: Option<String>,
        byte_len: SafeU64,
    },
    ElementAnnotation {
        annotation: ElementAnnotation,
    },
}

/// View 1 visual density tier for tool execution entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionTier {
    ReadChip,
    WriteOrCommandCard,
}

/// Tool receipt lifecycle status aligned with fail-closed `OutcomeUnknown` fencing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionStatus {
    Running,
    Committed,
    Failed,
    OutcomeUnknown,
}

/// Read-only tool execution receipt rendered in timeline cards and carried in handoff summaries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ToolReceiptSummary {
    pub call_id: String,
    pub tool_name: String,
    pub tier: ToolExecutionTier,
    pub status: ToolExecutionStatus,
    pub summary: String,
    pub digest: Option<Sha256Hex>,
    pub affected_target: Option<String>,
}

/// Collapsed thinking/reasoning block metadata (with elapsed duration and throughput).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct ReasoningFold {
    pub summary_text: String,
    pub duration_ms: SafeU64,
    pub tok_per_sec: Option<f64>,
}

/// Allowed automatic, manual, or recovery reasons for an engine switchover trace.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SwitchoverReason {
    QuotaExhausted,
    RateLimited,
    AuthExpired,
    BackendUnavailable,
    ContextOverflow,
    ManualSwitch,
    PrimaryRecovered,
}

/// Terminal or fail-closed reasons that MUST NOT trigger automatic fallback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SwitchoverFailureKind {
    UserCancelled,
    PermissionDeniedByUser,
    UnknownSideEffectInFlight,
    PolicyHardRefusal,
    ChainExhausted,
}

/// Inline transparent engine switchover trace rendered in the View 1 timeline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SwitchoverTraceEvent {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub bot_id: BotId,
    pub from_attempt_epoch: SafeU64,
    pub to_attempt_epoch: SafeU64,
    pub from_backend_id: BackendId,
    pub from_model_id: String,
    pub to_backend_id: Option<BackendId>,
    pub to_model_id: Option<String>,
    pub reason: SwitchoverReason,
    pub handoff_used: bool,
    pub synced_through_seq: Option<SafeU64>,
    pub timestamp_ms: SafeU64,
    pub summary: String,
}

/// Severity for inline system notices (`Alert` renders with `role="alert"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum NoticeSeverity {
    Info,
    Warning,
    Alert,
}

/// Per-slot failure reason surfaced when a fallback chain is exhausted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SlotFailureReason {
    pub backend_id: BackendId,
    pub model_id: String,
    pub code: ErrorCode,
    pub detail: String,
}

/// Lifecycle state of a single Turn attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    Queued,
    Streaming,
    Switching,
    PausedUnknownSideEffect,
    Completed,
    Cancelled,
    Failed,
}

/// Active or recently completed turn summary attached to a session snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TurnSummary {
    pub turn_id: TurnId,
    pub bot_id: BotId,
    pub attempt_epoch: SafeU64,
    pub backend_id: BackendId,
    pub model_id: String,
    pub state: TurnState,
    pub started_at_ms: SafeU64,
    pub finished_at_ms: Option<SafeU64>,
}

/// Committed timeline entry variants within a `CanonicalSession`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineEntryKind {
    UserMessage {
        text: String,
        attachments: Vec<MessageAttachment>,
        mentions: Vec<BotId>,
    },
    AssistantMessage {
        bot_id: BotId,
        turn_id: TurnId,
        attempt_epoch: SafeU64,
        backend_id: BackendId,
        model_id: String,
        text: String,
        reasoning_summary: Option<ReasoningFold>,
        tool_receipts: Vec<ToolReceiptSummary>,
    },
    SwitchoverNotice {
        trace: SwitchoverTraceEvent,
    },
    WorkspaceChanged {
        previous: WorkspaceScope,
        current: WorkspaceScope,
    },
    SystemNotice {
        code: Option<ErrorCode>,
        message: String,
        severity: NoticeSeverity,
    },
}

/// Strictly ordered entry in the append-only canonical session ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct TimelineEntry {
    pub seq: SafeU64,
    pub session_id: SessionId,
    pub timestamp_ms: SafeU64,
    pub kind: TimelineEntryKind,
}

/// Incremental or full session load response supporting `since_seq` replay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct CanonicalSessionSnapshot {
    pub summary: SessionSummary,
    pub from_seq: SafeU64,
    pub head_seq: SafeU64,
    pub truncated: bool,
    pub entries: Vec<TimelineEntry>,
    pub active_turns: Vec<TurnSummary>,
    pub active_cua: Option<CuaRunSnapshot>,
}

/// Reversible default policy for manual mid-turn backend switchover (D09).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MidTurnSwitchPolicy {
    /// Default: safely abort old backend and resume current turn via `HandoffCapsule`
    /// once any in-flight write tool settles.
    AbortAndHandoff,
    /// Finish current turn on active backend and apply new backend on next turn.
    NextTurnOnly,
}

/// Real-time streaming deltas for an active session (`turn_id` + `attempt_epoch` + `seq`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamDeltaEvent {
    TurnStarted {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        backend_id: BackendId,
        model_id: String,
        seq: SafeU64,
        timestamp_ms: SafeU64,
    },
    TextDelta {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        delta: String,
    },
    ReasoningDelta {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        delta: String,
        elapsed_ms: SafeU64,
        live_tok_per_sec: Option<f64>,
    },
    ToolEvent {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        receipt: ToolReceiptSummary,
    },
    Switchover {
        seq: SafeU64,
        trace: SwitchoverTraceEvent,
    },
    TurnCompleted {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        committed_seq: SafeU64,
        active_generation_ms: SafeU64,
        output_tokens: SafeU64,
        live_tok_per_sec: f64,
    },
    TurnFailed {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        failure: SwitchoverFailureKind,
        error: ProtocolError,
        per_slot_reasons: Vec<SlotFailureReason>,
    },
    TurnCancelled {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        cleanup: ProcessCleanupStatus,
    },
}
