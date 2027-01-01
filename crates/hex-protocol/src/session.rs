//! View 1: Canonical sessions, derived `WorkspaceScope`, timeline entries,
//! streaming turn deltas, and cross-engine switchover trace contracts.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::cua_browser::{CuaRunSnapshot, CuaRunState, ElementAnnotation};
use crate::harness_mcp::AutonomyTier;
use crate::p1_collab_resilience::{
    AskWizardState, AskWizardView, QuestionBubbleState, QuestionBubbleView,
};
use crate::p1_d61_cli_interop::{CliInteropHandoffMode, CliInteropReconcileSummary};
use crate::p2a_code_intel::{ShadowPrecompactStatus, VerifyPulseEnvelope};
use crate::p2b_visual_workspace::CloneProgressEvent;
use crate::primitives::{
    AttachmentToken, BackendId, BotId, ErrorCode, ExecutionHostId, GroupId, GroupTaskId,
    NeedsYouEntryId, ProcessCleanupStatus, ProposedPlanId, ProtocolError, SafeU64, SessionId,
    Sha256Hex, ToolApprovalId, TurnId, UuidV7, WorkspaceScopeId,
};
use crate::v38_session_rotation::{
    EpochInheritMode, EpochRotationScope, EpochTriggerSource, EpochUndoState,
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

/// Four-tier session authorization mode aligned with `hex-core` D2 `L0..L3` progressive autonomy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SessionPermissionMode {
    ReadOnlyPlan,
    #[default]
    ControlledApproval,
    WorkspaceAuto,
    FullAutonomy,
}

/// Explicit reply target selector for multi-bot group chat messages (D35-4).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReplyTarget {
    Smart,
    All,
    SingleBot { bot_id: BotId },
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
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub is_instant: bool,
    #[serde(default)]
    pub has_needs_you: bool,
    #[serde(default)]
    pub permission_mode: SessionPermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from_seq: Option<SafeU64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_hash: Option<Sha256Hex>,
}

/// Maximum UTF-8 character length permitted for [`ReplyReference::excerpt`].
///
/// Contract invariant: `excerpt` MUST be truncated to `<= 240` characters and MUST NEVER
/// contain sensitive credentials, API keys, or plaintext secrets.
pub const MAX_REPLY_EXCERPT_CHARS: usize = 240;

/// Compact quoted-message reference attached when replying to a timeline message (D29-6).
///
/// Wire identity contract:
/// - Identifies the quoted timeline entry strictly via `(target_session_id, target_seq)`;
///   string-concatenated message IDs are forbidden.
///
/// Security & size boundary:
/// - `excerpt` MUST be truncated to at most [`MAX_REPLY_EXCERPT_CHARS`] (`240`) characters.
/// - `excerpt` MUST NEVER contain sensitive credentials, API keys, or plaintext secrets.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct ReplyReference {
    pub target_session_id: SessionId,
    pub target_seq: SafeU64,
    pub author_display: String,
    pub excerpt: String,
}

/// Media kind classification for content-addressed staged composer attachments (D38).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    Document,
    Folder,
}

/// Reference-only user message attachment (never carries plaintext credentials or inline binary blobs).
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
    /// Lightweight content-addressed reference (`< 1 KiB`) to a host-staged image, document, or folder.
    ///
    /// Security & single-source-of-truth contract (D40):
    /// - `MessageAttachment::StagedAsset` is ONLY authoritatively generated by `hex-daemon` after
    ///   consuming and verifying `CommandRequest::SendMessage.attachment_tokens`, then persisted
    ///   into `TimelineEntryKind::UserMessage`.
    /// - Inbound `CommandRequest::SendMessage.attachments` MUST NOT carry `StagedAsset` (it accepts
    ///   only legacy `FileRef` / `ElementAnnotation`; `hex-daemon` MUST reject any inbound
    ///   `StagedAsset` fail-closed).
    /// - Binary bytes remain on disk and are fetched on demand via `QueryRequest::ReadAttachmentPreview`.
    StagedAsset {
        attachment_id: String,
        asset_kind: AttachmentKind,
        display_name: String,
        mime_type: String,
        byte_len: SafeU64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview_hash: Option<Sha256Hex>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder_file_count: Option<u32>,
        #[serde(default)]
        folder_truncated: bool,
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

/// Human decision for an interactive harness tool approval prompt (D36-3).
///
/// Security contract: `CommandRequest::ResolveToolApproval` is the sole settlement command.
/// Any `ApprovedSession` and any `ApprovedOnce` with `requires_host_approval_receipt == true`
/// MUST supply a host-minted `host_approval_receipt_id`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ToolApprovalResolution {
    ApprovedOnce,
    ApprovedSession,
    Rejected,
}

/// Maximum UTF-8 byte length permitted for [`ToolReceiptPayload::Approval`] `guardian_risk_note`.
pub const MAX_GUARDIAN_RISK_NOTE_BYTES: usize = 512;

/// Outcome produced by deterministic rules or the bounded pre-warmed AI Guardian classifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GuardianVerdictKind {
    AllowLowRisk,
    EscalateNeedsYou,
    DenyPolicy,
}

/// Provenance of a tool approval classification (NEVER fabricates human authorization).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum GuardianReviewSource {
    DeterministicRule,
    PrewarmedGuardian,
    FailClosedFallback,
}

/// Maximum UTF-8 byte length permitted for `SessionDraft.text` / `SaveSessionDraft.text` (`32 KiB`).
pub const MAX_SESSION_DRAFT_TEXT_BYTES: usize = 32 * 1024;
/// Maximum UTF-8 byte length permitted for `SessionDraft.stashed_text` / `SaveSessionDraft.stashed_text` (`32 KiB`).
pub const MAX_SESSION_DRAFT_STASHED_BYTES: usize = 32 * 1024;
/// Combined UTF-8 budget for `text + stashed_text` (`48 KiB`), leaving `>= 8 KiB` for up to 8 attachments & UDS framing.
pub const MAX_SESSION_DRAFT_COMBINED_BYTES: usize = 48 * 1024;
/// Maximum total attachments (`attachment_tokens + retained_attachment_ids`) persisted per session draft (`8`).
pub const MAX_SESSION_DRAFT_ATTACHMENTS: usize = 8;
/// Maximum UTF-8 byte length permitted for each `SaveSessionDraft.attachment_tokens` entry (`128` B).
pub const MAX_SESSION_DRAFT_TOKEN_BYTES: usize = 128;

pub const MAX_SESSION_DRAFT_QUEUED_MESSAGES: usize = 16;
pub const MAX_QUEUED_MESSAGE_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_QUEUED_MESSAGE_MENTIONS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct PersistedQueuedMessage {
    pub id: String,
    pub text: String,
    pub mentions: Vec<BotId>,
    pub created_at_ms: SafeU64,
}
#[must_use]
pub fn valid_queue_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 64 && !id.chars().any(char::is_control)
}
#[must_use]
pub fn valid_draft_queue(
    text: &str,
    stash: Option<&str>,
    queue: &[PersistedQueuedMessage],
) -> bool {
    let mut total = text.len() + stash.map_or(0, str::len);
    queue.len() <= MAX_SESSION_DRAFT_QUEUED_MESSAGES
        && queue.iter().enumerate().all(|(i, q)| {
            total += q.text.len();
            valid_queue_id(&q.id)
                && !queue[..i].iter().any(|other| other.id == q.id)
                && !q.text.trim().is_empty()
                && q.text.len() <= MAX_QUEUED_MESSAGE_TEXT_BYTES
                && !q
                    .text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                && q.mentions.len() <= MAX_QUEUED_MESSAGE_MENTIONS
                && q.mentions.iter().all(|m| valid_queue_id(m.as_str()))
        })
        && total <= MAX_SESSION_DRAFT_COMBINED_BYTES
}

/// Persisted content-addressed draft attachment with transparent disk-liveness state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionDraftAttachment {
    /// Content-addressed SHA-256 hex digest under `<v2_root>/attachments/<attachment_id>`.
    pub attachment_id: String,
    pub asset_kind: AttachmentKind,
    pub display_name: String,
    pub mime_type: String,
    pub byte_len: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_hash: Option<Sha256Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_file_count: Option<u32>,
    #[serde(default)]
    pub folder_truncated: bool,
    /// `true` when daemon `O_NOFOLLOW` `fstatat` detects the backing blob is missing or size-mismatched.
    #[serde(default)]
    pub missing: bool,
    /// Ephemeral session-bound token re-minted on `GetSessionDraft` when `!missing`, allowing
    /// `SendMessage` to redeem via `attachment_tokens` without relaxing the inbound `StagedAsset` ban.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resend_token: Option<AttachmentToken>,
}

/// Durable per-session composer draft persisted in daemon SQLite (`session_drafts`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct SessionDraft {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_messages: Vec<PersistedQueuedMessage>,
    pub session_id: SessionId,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stashed_text: Option<String>,
    #[serde(default)]
    pub attachments: Vec<SessionDraftAttachment>,
    pub updated_at_ms: SafeU64,
    #[serde(default)]
    pub revision: SafeU64,
    #[serde(default)]
    pub writer_window_id: String,
}

/// Structured harness tool execution payload rendered inline in View 1 timeline cards (D36-3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolReceiptPayload {
    Explore {
        op: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pattern: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        match_count: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        excerpt: Option<String>,
    },
    FileEdit {
        path: String,
        added: u32,
        removed: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff_excerpt: Option<String>,
    },
    Bash {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stdout_tail: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stderr_tail: Option<String>,
    },
    Mcp {
        server: String,
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_summary: Option<String>,
    },
    Approval {
        approval_id: ToolApprovalId,
        tool_name: String,
        target: String,
        tier: AutonomyTier,
        requires_host_approval_receipt: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<ToolApprovalResolution>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guardian_verdict: Option<GuardianVerdictKind>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guardian_source: Option<GuardianReviewSource>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guardian_risk_note: Option<String>,
    },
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<ToolReceiptPayload>,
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

/// Single step inside a [`ProposedPlanCard`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ProposedPlanStep {
    pub step_id: String,
    pub summary: String,
    pub completed: bool,
    /// Optional redacted verification evidence recorded when the step completes (`P0-6`, `INV-ADE-24`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_summary: Option<String>,
}

/// Review lifecycle state of a [`ProposedPlanCard`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ProposedPlanStatus {
    Pending,
    Approved,
    RevisionRequested,
}

/// Structured execution plan card rendered in the conversation timeline for human review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ProposedPlanCard {
    pub plan_id: ProposedPlanId,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub title: String,
    pub steps: Vec<ProposedPlanStep>,
    pub status: ProposedPlanStatus,
    pub revision_note: Option<String>,
    pub created_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
    /// Optional workspace scope binding so worktree switches within the same repo preserve the plan (`P0-6`, `INV-ADE-24`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_scope_id: Option<WorkspaceScopeId>,
}

/// Line classification inside a structured [`DiffHunk`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
}

/// Single line inside a [`DiffHunk`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

/// Single hunk inside a [`DiffFileEntry`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiffHunk {
    pub hunk_id: String,
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// Maximum UTF-8 byte length permitted for `CommandRequest::SteerTurn.text` (`32 KiB`).
pub const MAX_STEER_TEXT_BYTES: usize = 32 * 1024;
/// Maximum staged attachment tokens permitted per `CommandRequest::SteerTurn` (`8`).
pub const MAX_STEER_ATTACHMENT_TOKENS: usize = 8;
/// Maximum inline diff review annotations attached to a single `SendMessage` (`16`).
pub const MAX_DIFF_ANNOTATIONS_PER_MESSAGE: usize = 16;
/// Maximum UTF-8 byte length permitted for [`DiffAnnotationRef::comment`] (`1_024` B).
pub const MAX_DIFF_ANNOTATION_COMMENT_BYTES: usize = 1_024;
/// Maximum UTF-8 byte length permitted for [`DiffAnnotationRef::rel_path`] (`512` B).
pub const MAX_DIFF_ANNOTATION_PATH_BYTES: usize = 512;

/// Authoritative disposition returned by `SteerTurn`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum SteerDisposition {
    /// Delivered cleanly into the active turn without killing the process or tearing context.
    Injected,
    /// Turn was opening/preparing or completing; queued safely for immediate follow-up turn.
    QueuedAfterActive,
    /// Caller or policy selected explicit cancel-and-requeue fallback.
    InterruptedForRequeue,
    /// Transport disconnected or exceeded 1,500ms ACP grace window; outcome honestly unknown.
    Unknown,
}

/// Side of a unified diff targeted by a [`DiffAnnotationRef`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum DiffAnnotationSide {
    Old,
    New,
}

/// Structured line/hunk review comment attached by the user from DiffWorkbenchPane.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiffAnnotationRef {
    /// Relative workspace path (MUST NOT be absolute, contain `..`, `\`, NUL, or control chars).
    pub rel_path: String,
    /// Optional hunk identifier matching `DiffHunk::hunk_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunk_id: Option<String>,
    pub side: DiffAnnotationSide,
    pub start_line: u32,
    pub end_line: u32,
    /// Bounded user review comment (`1..=1_024` UTF-8 bytes, non-blank).
    pub comment: String,
}

/// Single workspace file diff entry returned by `GetTurnDiff` (relative path only, no raw host root).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct DiffFileEntry {
    pub relative_path: String,
    pub added_lines: u32,
    pub removed_lines: u32,
    pub binary: bool,
    pub hunks: Vec<DiffHunk>,
    /// Current working-tree SHA-256 of the file when the diff snapshot was captured,
    /// enabling lock-free CAS on `RevertTurnHunk` without an extra file-read round-trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_sha256: Option<Sha256Hex>,
}

/// Turn-scoped working-tree diff snapshot returned by `GetTurnDiff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct TurnDiffSnapshot {
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub checkpoint_available: bool,
    pub total_added_lines: u32,
    pub total_removed_lines: u32,
    pub files: Vec<DiffFileEntry>,
    pub generated_at_ms: SafeU64,
}

/// Five-segment token occupancy breakdown for the D32 context window meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct ContextBreakdown {
    pub system_rules: SafeU64,
    pub mcp_schemas: SafeU64,
    pub memory: SafeU64,
    pub conversation: SafeU64,
    pub output_reserve: SafeU64,
}

/// Maximum basis points permitted for [`ContextUsage::cache_hit_rate_bps`] (`10_000` = `100.00%`).
pub const MAX_CACHE_HIT_RATE_BPS: u16 = 10_000;

const fn is_false(v: &bool) -> bool {
    !*v
}

/// Session context window occupancy telemetry (`used_tokens / window_tokens`) and D32 budget policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct ContextUsage {
    pub used_tokens: SafeU64,
    pub window_tokens: SafeU64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown: Option<ContextBreakdown>,
    /// Auto-compaction trigger threshold percentage (contract range: `50..=90`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_threshold_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_budget_tokens: Option<SafeU64>,
    /// Prefix cache hit rate of the latest finalized authoritative turn in basis points
    /// (`0..=10_000`, e.g. `8520` = `85.2%`). Must be `None` when no eligible cacheable
    /// input sample exists (never fabricate `0%`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_rate_bps: Option<u16>,
    /// Authoritative provider-reported cache read tokens for the latest finalized turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<SafeU64>,
    /// Authoritative provider-reported cache creation/write tokens for the latest finalized turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_creation_tokens: Option<SafeU64>,
    /// Unexpected cache regression warning when L0+L1 digests are unchanged and estimated
    /// prefix is `>= 1,024` tokens, yet the finalized turn reports `cache_read == 0`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cache_regression_warning: bool,
}

/// Committed timeline entry variants within a `CanonicalSession`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineEntryKind {
    UserMessage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        steered_turn_id: Option<TurnId>,
        text: String,
        attachments: Vec<MessageAttachment>,
        mentions: Vec<BotId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<ReplyReference>,
    },
    AssistantMessage {
        #[serde(default, skip_serializing_if = "is_false")]
        interrupted: bool,
        bot_id: BotId,
        turn_id: TurnId,
        attempt_epoch: SafeU64,
        backend_id: BackendId,
        model_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_text_bytes: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        full_text_sha256: Option<Sha256Hex>,
        reasoning_summary: Option<ReasoningFold>,
        tool_receipts: Vec<ToolReceiptSummary>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routing_rationale: Option<String>,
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
    /// In-place context epoch rotation divider committed to the append-only canonical ledger (`item:692`).
    ContextEpochDivider {
        rotation_id: String,
        scope: EpochRotationScope,
        #[serde(default)]
        inherit_mode: EpochInheritMode,
        epoch_no: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capsule_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens_before: Option<SafeU64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tokens_after: Option<SafeU64>,
        #[serde(default)]
        measurement_source: String,
        #[serde(default)]
        trigger_source: EpochTriggerSource,
        #[serde(default)]
        undo_state: EpochUndoState,
    },
    /// Read-only D61 CLI escape-hatch reconciliation summary appended after `waitpid` exit (P1-6B).
    CliInteropDelta {
        lease_id: UuidV7,
        backend_id: BackendId,
        #[serde(default)]
        handoff_mode: CliInteropHandoffMode,
        summary: CliInteropReconcileSummary,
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
    #[serde(default)]
    pub context_usage: Option<ContextUsage>,
    #[serde(default)]
    pub proposed_plans: Vec<ProposedPlanCard>,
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        routing_rationale: Option<String>,
    },
    TextDelta {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        delta: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ttft_ms: Option<SafeU64>,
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
    TurnSteered {
        session_id: SessionId,
        turn_id: TurnId,
        bot_id: BotId,
        attempt_epoch: SafeU64,
        seq: SafeU64,
        disposition: SteerDisposition,
        /// Redacted, bounded preview (`<= 256` UTF-8 bytes) for low-noise timeline/UI badge.
        preview: String,
        timestamp_ms: SafeU64,
    },
    /// Emitted when an in-place context epoch rotation commits to the room ledger (`item:692`).
    ContextEpochRotated {
        session_id: SessionId,
        rotation_id: UuidV7,
        divider_seq: SafeU64,
        seq: SafeU64,
    },
    /// Emitted when a recent context epoch rotation is reverted in place (`item:692`).
    ContextEpochReverted {
        session_id: SessionId,
        rotation_id: UuidV7,
        seq: SafeU64,
    },
    /// Non-blocking reminder emitted when a context epoch policy lever crosses its threshold (`item:692`).
    EpochReminderSuggested {
        session_id: SessionId,
        #[serde(default)]
        bot_ids: Vec<BotId>,
        used_pct: u8,
        #[serde(default)]
        reason: String,
        seq: SafeU64,
    },
    /// Inline confirmation proposal emitted by the natural-language router or session control tools (`item:692`).
    RotationConfirmSuggested {
        session_id: SessionId,
        proposal_id: String,
        scope: EpochRotationScope,
        #[serde(default)]
        inherit_mode: EpochInheritMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        focus_hint: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        carry_over_prompt: Option<String>,
        confidence_bps: u16,
        #[serde(default)]
        reason: String,
        seq: SafeU64,
    },
    /// Emitted when an in-turn `ask_question` wizard opens and releases its DB lock (P1-5).
    QuestionWizardOpened {
        session_id: SessionId,
        turn_id: TurnId,
        wizard: Box<AskWizardView>,
        seq: SafeU64,
    },
    /// Emitted when an in-turn `ask_question` wizard transitions state or expires to NeedsYou (P1-5).
    QuestionWizardUpdated {
        session_id: SessionId,
        wizard_id: UuidV7,
        state: AskWizardState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        needs_you_item_id: Option<NeedsYouEntryId>,
        seq: SafeU64,
    },
    /// Emitted when a child task bubbles a structured question to its parent session (P1-5).
    QuestionBubbleOpened {
        session_id: SessionId,
        bubble: Box<QuestionBubbleView>,
        seq: SafeU64,
    },
    /// Emitted when a child question bubble is answered, dismissed, or superseded by `bubble_epoch` (P1-5).
    QuestionBubbleResolved {
        session_id: SessionId,
        bubble_id: UuidV7,
        child_task_id: GroupTaskId,
        bubble_epoch: SafeU64,
        state: QuestionBubbleState,
        seq: SafeU64,
    },
    VerifyPulseUpdated {
        session_id: SessionId,
        envelope: Box<VerifyPulseEnvelope>,
        seq: SafeU64,
    },
    ShadowPrecompactReady {
        session_id: SessionId,
        status: Box<ShadowPrecompactStatus>,
        seq: SafeU64,
    },
    CloneProgress {
        session_id: SessionId,
        event: CloneProgressEvent,
        seq: SafeU64,
    },
    SessionDraftUpdated {
        session_id: SessionId,
        #[serde(default)]
        revision: SafeU64,
        #[serde(default)]
        writer_window_id: String,
        #[serde(default)]
        updated_at_ms: SafeU64,
        #[serde(default)]
        cleared: bool,
        seq: SafeU64,
    },
}
