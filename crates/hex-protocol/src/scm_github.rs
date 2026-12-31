//! D16/D18 Git worktree lifecycle, two-layer lease snapshots, GitHub PR/Issue/CheckRun
//! summaries with ETag & `QuotaReserveGate` visibility, and non-forgeable Push/Setup Hook
//! `(device_id, inode, sha256)` approval request DTOs.
//!
//! Security boundary:
//! - DTOs carry opaque [`WorktreeId`] and [`WorkspaceScopeId`] handles, NEVER raw absolute
//!   filesystem paths.
//! - DTOs NEVER deserialize or forge `hex_core::Authorized<HumanPrincipal, ApproveOp>`.
//!   Human approval permits are minted and consumed exclusively inside `hex-daemon::auth`;
//!   wire commands carry only the approval request digest and TOCTOU file identity metadata.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{HookPlanId, SafeU64, Sha256Hex, WorkspaceScopeId, WorktreeId};

/// Strict multi-account isolation scope (`(normalized_lowercase_host, account_id)`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type)]
pub struct ScmAccountScope {
    pub host: String,
    pub account_id: String,
}

/// Distinguishes the user's primary shared checkout from an isolated managed worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CheckoutKind {
    SharedCheckout,
    ManagedWorktree,
}

/// Two-stage instant-reclaim lifecycle state for a tracked worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorktreeLifecycle {
    Active,
    Quiescing,
    TombstonedInTrash { tombstoned_at_ms: SafeU64 },
    Reaped { reaped_at_ms: SafeU64 },
}

/// Concurrency mode for a worktree-slot lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum LeaseLevel {
    CheckoutRead,
    ExclusiveWrite,
}

/// Four-slot worktree lease domain aligned with D16/D18 concurrency arbitration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeLeaseSlot {
    WorkspaceDelete,
    GitMutate,
    Terminal,
    TurnStart,
}

/// Read-only summary of active leases held on a single worktree slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct WorktreeLeaseSummary {
    pub slot: WorktreeLeaseSlot,
    pub level: LeaseLevel,
    pub active_count: u32,
}

/// Non-authoritative wire summary for a repository worktree (never leaks absolute paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct WorktreeSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_main: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_current: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_bound: Option<bool>,
    pub worktree_id: WorktreeId,
    pub workspace_scope_id: WorkspaceScopeId,
    pub kind: CheckoutKind,
    pub branch_name: String,
    pub head_oid: Option<String>,
    pub display_label: String,
    pub lifecycle: WorktreeLifecycle,
    pub active_turn_count: u32,
    /// `true` when destructive Git mutations (switch/rebase/reset/reclaim) are currently blocked
    /// by `ActiveTurnGuard` or active leases.
    pub destructive_git_blocked: bool,
    pub active_leases: Vec<WorktreeLeaseSummary>,
    pub account_scope: Option<ScmAccountScope>,
}

/// Individual fail-closed safety gate failure reported when worktree reclaim is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorktreeReclaimGateFailure {
    ActiveTurnsPresent { count: u32 },
    PendingWriteEffects { count: u32 },
    LockHoldingSubprocesses { count: u32 },
    UnsavedApprovals { count: u32 },
    SymlinkTargetRejected,
    ActiveTurnGuardBusy { active_turns: u32 },
    ConflictingWorktreeLeases { active_leases: u32 },
}

/// Two-stage managed worktree reclaim transition requested by the host.
///
/// Contract invariant: `SharedCheckout` and worktrees with active turns are always refused
/// fail-closed by `hex-daemon::scm`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeReclaimStage {
    BeginQuiesce,
    AbortQuiesce,
    TombstoneToTrash,
    CompleteReap,
}

/// Structured outcome of a managed worktree reclaim command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorktreeReclaimOutcome {
    Transitioned {
        lifecycle: WorktreeLifecycle,
    },
    /// Primary `SharedCheckout` can never be tombstoned or moved to trash.
    RejectedSharedCheckout,
    /// One or more active turns protect this worktree from reclamation.
    RejectedActiveTurns {
        active_turns: u32,
    },
    RejectedGatesFailed {
        failures: Vec<WorktreeReclaimGateFailure>,
    },
    /// Cross-volume rename (`EXDEV`) blocked after verified rollback to original tree.
    CrossVolumeRenameBlocked {
        detail: String,
    },
    /// Intermediate rename state could not be proven; manual reconciliation required.
    OutcomeUnknown {
        detail: String,
    },
}

/// Priority class evaluated by `QuotaReserveGate` (10% interactive reserve).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ScmRequestPriority {
    BackgroundPoll,
    UserInitiated,
}

/// Paginated or batched GitHub query selector aligned with `hex-daemon::scm::github`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitHubQueryKind {
    PullRequests { page: u32 },
    Issues { page: u32 },
    CheckRuns { commit_oid: String, page: u32 },
    BatchByNumber { number: u32 },
}

/// Lifecycle state of a deduplicated CI check run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CheckRunStatus {
    Cancelled,
    Superseded,
    Queued,
    InProgress,
    Completed,
}

/// Final conclusion reported by a completed GitHub check run (`P0-8`, `INV-ADE-28`).
///
/// Only [`Self::Success`] may render as a green check status; failure, timeout, cancellation,
/// action-required, and unknown conclusions MUST NOT be flattened into success.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CheckRunConclusion {
    Success,
    Failure,
    Neutral,
    Cancelled,
    TimedOut,
    ActionRequired,
    Skipped,
    Stale,
    Unknown,
}

/// Compact summary of a GitHub pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitHubPullRequestSummary {
    pub number: u32,
    pub title: String,
    pub state: String,
    pub draft: bool,
    pub head_ref: Option<String>,
    pub base_ref: Option<String>,
    pub author_login: Option<String>,
    pub updated_at_ms: Option<SafeU64>,
}

/// Compact summary of a GitHub issue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitHubIssueSummary {
    pub number: u32,
    pub title: String,
    pub state: String,
    pub author_login: Option<String>,
    pub labels: Vec<String>,
    pub updated_at_ms: Option<SafeU64>,
}

/// Deduplicated CI check run summary aligned with `hex_core::CheckRunSample`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct GitHubCheckRunSummary {
    pub run_id: SafeU64,
    pub pipeline_id: String,
    pub trigger_event: String,
    pub check_name: String,
    pub attempt: u32,
    pub started_at_ms: SafeU64,
    pub status: CheckRunStatus,
    /// Optional conclusion for completed check runs; defaults to `None` in legacy JSON payloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<CheckRunConclusion>,
}

/// Account-scoped `QuotaReserveGate` visibility including remaining quota percentage.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct ScmQuotaReserveSnapshot {
    pub limit: u32,
    pub remaining: u32,
    /// Remaining quota percentage in `[0.0, 100.0]`.
    pub remaining_percent: f32,
    /// Reserved interactive threshold in basis points (default `1000` = 10.00%).
    pub reserve_ratio_bps: u16,
    pub background_poll_allowed: bool,
    pub reset_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
}

/// Aggregated GitHub PR/Issue/CheckRun response with ETag cache hit and quota reserve status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct GitHubSummaryPage {
    pub account_scope: ScmAccountScope,
    /// Repository slug in `owner/name` format.
    pub repository: String,
    pub etag_cache_hit: bool,
    pub not_modified_304: bool,
    pub quota: Option<ScmQuotaReserveSnapshot>,
    pub pull_requests: Vec<GitHubPullRequestSummary>,
    pub issues: Vec<GitHubIssueSummary>,
    pub check_runs: Vec<GitHubCheckRunSummary>,
    pub has_next_page: bool,
}

/// Category of Git or worktree hook subject to pre-execution SHA-256 + TOCTOU approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ScmHookKind {
    PrePush,
    ReferenceTransaction,
    PostCheckout,
    WorktreeSetup,
    CustomConfigHook,
}

/// Target SCM action scanned for repository or setup hooks (no raw filesystem paths).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScmHookActionKind {
    Push { remote: String },
    WorktreeSetup { setup_label: String },
}

/// Filesystem TOCTOU identity anchor `(device_id, inode, sha256)` using D15 [`SafeU64`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct HookFileIdentity {
    pub device_id: SafeU64,
    pub inode: SafeU64,
    pub sha256: Sha256Hex,
}

/// Observed redacted snapshot of a single repository hook file awaiting human review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HookFileSnapshotSummary {
    pub kind: ScmHookKind,
    pub relative_label: String,
    pub preview_summary: String,
    pub identity: HookFileIdentity,
}

/// Non-authoritative Push/Setup hook approval request summary presented to a human reviewer.
///
/// Carries ONLY the deterministic `combined_digest` and `(device_id, inode, sha256)` identities
/// to verify; NEVER carries or deserializes an authoritative `Authorized<HumanPrincipal, ApproveOp>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct HookApprovalRequestSummary {
    pub plan_id: HookPlanId,
    pub worktree_id: WorktreeId,
    pub action: ScmHookActionKind,
    pub combined_digest: Sha256Hex,
    pub hooks: Vec<HookFileSnapshotSummary>,
    pub hooks_enabled_by_user: bool,
    pub expires_at_ms: Option<SafeU64>,
}

/// Outcome of executing a Push or Worktree Setup action after human hook verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HookExecutionOutcome {
    PendingHumanApproval {
        summary: HookApprovalRequestSummary,
    },
    ExecutedWithHooksDisabled,
    ExecutedApproved {
        plan_id: HookPlanId,
        combined_digest: Sha256Hex,
    },
    RejectedToctouMismatch {
        detail: String,
    },
    Denied {
        reason: String,
    },
    OutcomeUnknown {
        detail: String,
    },
}
