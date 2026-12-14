//! D21 daily hot-upgrade snapshot state machine visibility and fail-closed crash/restart
//! self-recovery queue contracts.
//!
//! Security & privacy boundary:
//! - Snapshot precheck summaries expose sizes and digests ONLY; local snapshot directory
//!   paths and raw SQLite file paths are never exposed over the wire.
//! - Restart recovery distinguishes deterministic auto-resume safe local work from
//!   `OutcomeUnknown` / `PendingHumanApproval` checkpoints requiring explicit human confirmation.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{ActionId, CommandId, SafeU64, SessionId, Sha256Hex, TurnId};

/// Structured cause recorded when a hot-upgrade trial rolls back to the prior verified release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpgradeRollbackReason {
    SignatureInvalid,
    DigestMismatch,
    TrialFailed {
        detail: String,
    },
    TrialTimedOut {
        elapsed_ms: SafeU64,
        timeout_ms: SafeU64,
    },
}

/// Six-state two-stage hot-upgrade phase aligned with `hex_core::UpgradePhase`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UpgradePhase {
    Idle,
    Downloading {
        target_version: String,
        started_at_ms: SafeU64,
    },
    StagedVerified {
        target_version: String,
        binary_digest: Sha256Hex,
    },
    TrialBoot {
        target_version: String,
        trial_started_at_ms: SafeU64,
        activation_gate_ready: bool,
    },
    Committed {
        active_version: String,
        committed_at_ms: SafeU64,
    },
    RolledBack {
        restored_version: String,
        reason: UpgradeRollbackReason,
        rolled_back_at_ms: SafeU64,
    },
}

/// Pre-migration SQLite snapshot 2.5x space and digest verification summary (no local paths).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UpgradeSnapshotPrecheckSummary {
    pub verified: bool,
    pub main_db_bytes: SafeU64,
    pub required_disk_bytes: SafeU64,
    pub available_disk_bytes: SafeU64,
    pub main_sha256: Option<Sha256Hex>,
    pub has_wal_digest: bool,
    pub has_shm_digest: bool,
}

/// Current D21 hot-upgrade status snapshot queried by the desktop UI.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UpgradeStatusSnapshot {
    pub current_version: String,
    pub phase: UpgradePhase,
    pub trial_timeout_ms: SafeU64,
    pub snapshot_precheck: Option<UpgradeSnapshotPrecheckSummary>,
    pub updated_at_ms: SafeU64,
}

/// Persisted queue state of a restart recovery checkpoint (`hex_daemon::upgrade::RecoveryStatus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryCheckpointStatus {
    Queued,
    Completed,
    Cancelled,
    Review,
    Halted,
}

/// Fail-closed reason preventing automatic crash recovery without explicit human confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryHumanReviewReason {
    UnknownExternalWrite,
    PendingHumanApproval,
    NonIdempotentOperation,
}

/// Recovery disposition distinguishing auto-resume safe local work from human-review checkpoints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecoveryDispositionKind {
    AutoResumeSafe {
        next_attempt: u8,
    },
    OutcomeUnknownReview {
        reasons: Vec<RecoveryHumanReviewReason>,
    },
    PendingHumanApprovalReview {
        reasons: Vec<RecoveryHumanReviewReason>,
    },
    HaltedMaxAttempts {
        attempts: u8,
        max_attempts: u8,
    },
    Terminal,
}

/// Single restart recovery checkpoint entry surfaced to the human reconciliation queue.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RecoveryCheckpointSummary {
    pub command_id: CommandId,
    pub action_id: ActionId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub attempt_count: u8,
    pub max_recovery_attempts: u8,
    pub status: RecoveryCheckpointStatus,
    pub disposition: RecoveryDispositionKind,
    pub has_unknown_external_write: bool,
    pub has_pending_human_approval: bool,
    pub idempotent_safe: bool,
    pub summary: String,
}

/// Snapshot of pending and recently settled restart recovery checkpoints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RecoveryQueueSnapshot {
    pub auto_resume_safe_count: u32,
    pub human_review_required_count: u32,
    pub halted_count: u32,
    pub entries: Vec<RecoveryCheckpointSummary>,
}

/// One-click human confirmation decision for an `OutcomeUnknown` or `PendingHumanApproval` entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryHumanDecision {
    ConfirmResume,
    Abandon,
}
