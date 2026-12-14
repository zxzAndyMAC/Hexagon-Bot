//! D21 two-stage hot upgrade FSM, pre-migration SQLite snapshot 2.5x precheck,
//! and fail-closed crash/restart self-recovery reducer.
//!
//! Reliability & safety cost model (fail-closed):
//! - False negative (rolling back a suspect upgrade or routing an ambiguous crash
//!   checkpoint to human review): keeps the previous verified daemon running or
//!   waits for one explicit human confirmation.
//! - False positive (migrating SQLite without a verified snapshot, committing an
//!   unverified binary, or auto-resuming an unknown external write): risks irreversible
//!   state corruption or duplicated external side effects.

use core::fmt;
use std::collections::BTreeSet;

use crate::hash::ContentDigest;
use crate::id::{SessionId, TurnId, UuidV7};
use crate::time::LogicalTime;

/// Default retry ceiling for [`RecoveryReducer`] before halting automatically.
pub const DEFAULT_MAX_RECOVERY_ATTEMPTS: u8 = 3;

/// Expected pre-migration SQLite snapshot manifest (`main + WAL + SHM`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SqliteSnapshotManifest {
    pub main_db_bytes: u64,
    pub main_sha256: ContentDigest,
    pub wal_sha256: Option<ContentDigest>,
    pub shm_sha256: Option<ContentDigest>,
}

/// Observed local snapshot state collected by the host supervisor before trial boot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotObservedFiles {
    pub old_daemon_stopped: bool,
    pub available_disk_bytes: u64,
    pub main_sha256: ContentDigest,
    pub wal_sha256: Option<ContentDigest>,
    pub shm_sha256: Option<ContentDigest>,
}

/// Fail-closed precheck errors returned by [`SnapshotPrecheck::verify`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotPrecheckError {
    OldDaemonStillRunning,
    EmptyMainDatabase,
    InsufficientDiskSpace {
        required_bytes: u128,
        available_bytes: u64,
    },
    MainDigestMismatch {
        expected: ContentDigest,
        observed: ContentDigest,
    },
    WalDigestMismatch {
        expected: Option<ContentDigest>,
        observed: Option<ContentDigest>,
    },
    ShmDigestMismatch {
        expected: Option<ContentDigest>,
        observed: Option<ContentDigest>,
    },
}

impl fmt::Display for SnapshotPrecheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OldDaemonStillRunning => {
                f.write_str("old daemon process must be stopped before snapshotting SQLite")
            }
            Self::EmptyMainDatabase => f.write_str("main SQLite database size must be > 0"),
            Self::InsufficientDiskSpace {
                required_bytes,
                available_bytes,
            } => write!(
                f,
                "insufficient disk space: required >= {required_bytes} bytes (2.5x), available {available_bytes}"
            ),
            Self::MainDigestMismatch { .. } => f.write_str("main SQLite snapshot SHA-256 mismatch"),
            Self::WalDigestMismatch { .. } => f.write_str("WAL snapshot SHA-256 mismatch"),
            Self::ShmDigestMismatch { .. } => f.write_str("SHM snapshot SHA-256 mismatch"),
        }
    }
}

impl std::error::Error for SnapshotPrecheckError {}

/// Unforgeable single-use proof minted exclusively by [`SnapshotPrecheck::verify`] (`!Clone`, `!Copy`).
///
/// Required by [`UpgradeEvent::StartTrial`] so [`UpgradeFsm`] cannot enter trial boot
/// without a verified pre-migration SQLite snapshot.
#[derive(Debug, PartialEq, Eq)]
pub struct SnapshotPrecheckProof {
    main_db_bytes: u64,
    main_sha256: ContentDigest,
    wal_sha256: Option<ContentDigest>,
    shm_sha256: Option<ContentDigest>,
}

impl SnapshotPrecheckProof {
    #[must_use]
    pub const fn main_db_bytes(&self) -> u64 {
        self.main_db_bytes
    }

    #[must_use]
    pub const fn main_sha256(&self) -> ContentDigest {
        self.main_sha256
    }

    #[must_use]
    pub const fn wal_sha256(&self) -> Option<ContentDigest> {
        self.wal_sha256
    }

    #[must_use]
    pub const fn shm_sha256(&self) -> Option<ContentDigest> {
        self.shm_sha256
    }
}

/// Pure pre-migration SQLite snapshot verifier enforcing exact `>= 2.5x` integer space check.
pub struct SnapshotPrecheck;

impl SnapshotPrecheck {
    /// Returns the exact ceiling of `2.5 * main_db_bytes` without floating-point rounding.
    #[must_use]
    pub const fn required_disk_bytes(main_db_bytes: u64) -> u128 {
        (main_db_bytes as u128 * 5).div_ceil(2)
    }

    /// Verifies stopped-daemon, non-empty DB, exact `>= 2.5x` free disk space,
    /// and exact SHA-256 integrity across `main`, `WAL`, and `SHM`.
    pub fn verify(
        manifest: &SqliteSnapshotManifest,
        observed: &SnapshotObservedFiles,
    ) -> Result<SnapshotPrecheckProof, SnapshotPrecheckError> {
        if !observed.old_daemon_stopped {
            return Err(SnapshotPrecheckError::OldDaemonStillRunning);
        }
        if manifest.main_db_bytes == 0 {
            return Err(SnapshotPrecheckError::EmptyMainDatabase);
        }
        if u128::from(observed.available_disk_bytes) * 2 < u128::from(manifest.main_db_bytes) * 5 {
            return Err(SnapshotPrecheckError::InsufficientDiskSpace {
                required_bytes: Self::required_disk_bytes(manifest.main_db_bytes),
                available_bytes: observed.available_disk_bytes,
            });
        }
        if observed.main_sha256 != manifest.main_sha256 {
            return Err(SnapshotPrecheckError::MainDigestMismatch {
                expected: manifest.main_sha256,
                observed: observed.main_sha256,
            });
        }
        if observed.wal_sha256 != manifest.wal_sha256 {
            return Err(SnapshotPrecheckError::WalDigestMismatch {
                expected: manifest.wal_sha256,
                observed: observed.wal_sha256,
            });
        }
        if observed.shm_sha256 != manifest.shm_sha256 {
            return Err(SnapshotPrecheckError::ShmDigestMismatch {
                expected: manifest.shm_sha256,
                observed: observed.shm_sha256,
            });
        }
        Ok(SnapshotPrecheckProof {
            main_db_bytes: manifest.main_db_bytes,
            main_sha256: manifest.main_sha256,
            wal_sha256: manifest.wal_sha256,
            shm_sha256: manifest.shm_sha256,
        })
    }
}

/// Structured cause recorded when [`UpgradeFsm`] rolls back to the prior verified release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpgradeRollbackReason {
    SignatureInvalid,
    DigestMismatch,
    TrialFailed { detail: String },
    TrialTimedOut { elapsed_ms: u64, timeout_ms: u64 },
}

/// Phase of a two-stage hot upgrade transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpgradePhase {
    Idle,
    Downloading {
        target_version: String,
        started_at: LogicalTime,
    },
    StagedVerified {
        target_version: String,
        binary_digest: ContentDigest,
    },
    TrialBoot {
        target_version: String,
        trial_started_at: LogicalTime,
        activation_gate_ready: bool,
    },
    Committed {
        active_version: String,
        committed_at: LogicalTime,
    },
    RolledBack {
        restored_version: String,
        reason: UpgradeRollbackReason,
        rolled_back_at: LogicalTime,
    },
}

impl UpgradePhase {
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Downloading { .. } => "Downloading",
            Self::StagedVerified { .. } => "StagedVerified",
            Self::TrialBoot { .. } => "TrialBoot",
            Self::Committed { .. } => "Committed",
            Self::RolledBack { .. } => "RolledBack",
        }
    }
}

/// Input events driving [`UpgradeFsm::step`].
#[derive(Debug, PartialEq, Eq)]
pub enum UpgradeEvent {
    BeginDownload {
        target_version: String,
    },
    DownloadVerified {
        binary_digest: ContentDigest,
        ed25519_signature_valid: bool,
        digest_matches: bool,
    },
    StartTrial {
        precheck_proof: SnapshotPrecheckProof,
    },
    ActivationGateReady,
    Commit,
    TrialFailed {
        detail: String,
    },
    Tick,
}

/// Errors returned by [`UpgradeFsm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpgradeError {
    EmptyVersion,
    InvalidTrialTimeout,
    SameVersion { version: String },
    InvalidTransition { current_phase: &'static str },
    ActivationGateNotReady,
    NotInTerminalPhase { current_phase: &'static str },
}

impl fmt::Display for UpgradeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyVersion => f.write_str("release version string must not be empty"),
            Self::InvalidTrialTimeout => f.write_str("trial_timeout_ms must be > 0"),
            Self::SameVersion { version } => {
                write!(f, "target version '{version}' matches current version")
            }
            Self::InvalidTransition { current_phase } => {
                write!(f, "invalid upgrade event in phase {current_phase}")
            }
            Self::ActivationGateNotReady => {
                f.write_str("cannot commit upgrade before activation gate reports ready")
            }
            Self::NotInTerminalPhase { current_phase } => write!(
                f,
                "cannot start next upgrade cycle from non-terminal phase {current_phase}"
            ),
        }
    }
}

impl std::error::Error for UpgradeError {}

/// Pure two-stage hot upgrade FSM (`Idle -> Downloading -> StagedVerified -> TrialBoot -> Committed | RolledBack`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeFsm {
    current_version: String,
    trial_timeout_ms: u64,
    phase: UpgradePhase,
}

impl UpgradeFsm {
    pub fn new(
        current_version: impl Into<String>,
        trial_timeout_ms: u64,
    ) -> Result<Self, UpgradeError> {
        let current = current_version.into();
        if current.trim().is_empty() {
            return Err(UpgradeError::EmptyVersion);
        }
        if trial_timeout_ms == 0 {
            return Err(UpgradeError::InvalidTrialTimeout);
        }
        Ok(Self {
            current_version: current.trim().to_owned(),
            trial_timeout_ms,
            phase: UpgradePhase::Idle,
        })
    }

    #[must_use]
    pub fn current_version(&self) -> &str {
        &self.current_version
    }

    #[must_use]
    pub const fn trial_timeout_ms(&self) -> u64 {
        self.trial_timeout_ms
    }

    #[must_use]
    pub const fn phase(&self) -> &UpgradePhase {
        &self.phase
    }

    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        matches!(
            self.phase,
            UpgradePhase::Committed { .. } | UpgradePhase::RolledBack { .. }
        )
    }

    /// Resets a terminal `Committed` or `RolledBack` transaction back to `Idle` for a future release.
    pub fn start_next_cycle(&mut self) -> Result<(), UpgradeError> {
        if !self.is_terminal() {
            return Err(UpgradeError::NotInTerminalPhase {
                current_phase: self.phase.label(),
            });
        }
        self.phase = UpgradePhase::Idle;
        Ok(())
    }

    /// Advances the hot-upgrade state machine monotonically according to `(event, now)`.
    pub fn step(
        &mut self,
        event: UpgradeEvent,
        now: LogicalTime,
    ) -> Result<&UpgradePhase, UpgradeError> {
        match event {
            UpgradeEvent::BeginDownload { target_version } => {
                if !matches!(self.phase, UpgradePhase::Idle) {
                    return Err(UpgradeError::InvalidTransition {
                        current_phase: self.phase.label(),
                    });
                }
                let trimmed = target_version.trim();
                if trimmed.is_empty() {
                    return Err(UpgradeError::EmptyVersion);
                }
                if trimmed == self.current_version {
                    return Err(UpgradeError::SameVersion {
                        version: trimmed.to_owned(),
                    });
                }
                self.phase = UpgradePhase::Downloading {
                    target_version: trimmed.to_owned(),
                    started_at: now,
                };
                Ok(&self.phase)
            }
            UpgradeEvent::DownloadVerified {
                binary_digest,
                ed25519_signature_valid,
                digest_matches,
            } => {
                let target_version = match &self.phase {
                    UpgradePhase::Downloading { target_version, .. } => target_version.clone(),
                    _ => {
                        return Err(UpgradeError::InvalidTransition {
                            current_phase: self.phase.label(),
                        });
                    }
                };
                if !ed25519_signature_valid {
                    self.phase = UpgradePhase::RolledBack {
                        restored_version: self.current_version.clone(),
                        reason: UpgradeRollbackReason::SignatureInvalid,
                        rolled_back_at: now,
                    };
                } else if !digest_matches {
                    self.phase = UpgradePhase::RolledBack {
                        restored_version: self.current_version.clone(),
                        reason: UpgradeRollbackReason::DigestMismatch,
                        rolled_back_at: now,
                    };
                } else {
                    self.phase = UpgradePhase::StagedVerified {
                        target_version,
                        binary_digest,
                    };
                }
                Ok(&self.phase)
            }
            UpgradeEvent::StartTrial { precheck_proof } => {
                let _verified_snapshot = precheck_proof;
                let target_version = match &self.phase {
                    UpgradePhase::StagedVerified { target_version, .. } => target_version.clone(),
                    _ => {
                        return Err(UpgradeError::InvalidTransition {
                            current_phase: self.phase.label(),
                        });
                    }
                };
                self.phase = UpgradePhase::TrialBoot {
                    target_version,
                    trial_started_at: now,
                    activation_gate_ready: false,
                };
                Ok(&self.phase)
            }
            UpgradeEvent::ActivationGateReady => {
                let UpgradePhase::TrialBoot {
                    activation_gate_ready,
                    ..
                } = &mut self.phase
                else {
                    return Err(UpgradeError::InvalidTransition {
                        current_phase: self.phase.label(),
                    });
                };
                *activation_gate_ready = true;
                Ok(&self.phase)
            }
            UpgradeEvent::Commit => {
                let (target_version, trial_started_at, ready) = match &self.phase {
                    UpgradePhase::TrialBoot {
                        target_version,
                        trial_started_at,
                        activation_gate_ready,
                    } => (
                        target_version.clone(),
                        *trial_started_at,
                        *activation_gate_ready,
                    ),
                    _ => {
                        return Err(UpgradeError::InvalidTransition {
                            current_phase: self.phase.label(),
                        });
                    }
                };
                let elapsed_ms = now.saturating_sub(trial_started_at);
                if now >= trial_started_at && elapsed_ms >= self.trial_timeout_ms {
                    self.phase = UpgradePhase::RolledBack {
                        restored_version: self.current_version.clone(),
                        reason: UpgradeRollbackReason::TrialTimedOut {
                            elapsed_ms,
                            timeout_ms: self.trial_timeout_ms,
                        },
                        rolled_back_at: now,
                    };
                    return Ok(&self.phase);
                }
                if !ready {
                    return Err(UpgradeError::ActivationGateNotReady);
                }
                self.current_version = target_version.clone();
                self.phase = UpgradePhase::Committed {
                    active_version: target_version,
                    committed_at: now,
                };
                Ok(&self.phase)
            }
            UpgradeEvent::TrialFailed { detail } => {
                if !matches!(self.phase, UpgradePhase::TrialBoot { .. }) {
                    return Err(UpgradeError::InvalidTransition {
                        current_phase: self.phase.label(),
                    });
                }
                self.phase = UpgradePhase::RolledBack {
                    restored_version: self.current_version.clone(),
                    reason: UpgradeRollbackReason::TrialFailed { detail },
                    rolled_back_at: now,
                };
                Ok(&self.phase)
            }
            UpgradeEvent::Tick => {
                if let UpgradePhase::TrialBoot {
                    trial_started_at, ..
                } = self.phase
                {
                    let elapsed_ms = now.saturating_sub(trial_started_at);
                    if now >= trial_started_at && elapsed_ms >= self.trial_timeout_ms {
                        self.phase = UpgradePhase::RolledBack {
                            restored_version: self.current_version.clone(),
                            reason: UpgradeRollbackReason::TrialTimedOut {
                                elapsed_ms,
                                timeout_ms: self.trial_timeout_ms,
                            },
                            rolled_back_at: now,
                        };
                    }
                }
                Ok(&self.phase)
            }
        }
    }
}

/// Persisted execution phase of a checkpoint evaluated during crash/restart recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CheckpointPhase {
    InFlight,
    Completed,
    Cancelled,
}

/// Persisted turn/command checkpoint inspected by [`RecoveryReducer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResumeCheckpoint {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub command_id: UuidV7,
    pub attempt_count: u8,
    pub max_recovery_attempts: u8,
    pub phase: CheckpointPhase,
    pub has_unknown_external_write: bool,
    pub has_pending_human_approval: bool,
    pub user_cancelled: bool,
    pub idempotent_safe: bool,
}

/// Individual reason preventing automatic crash recovery without human confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HumanReviewReason {
    UnknownExternalWrite,
    PendingHumanApproval,
    NonIdempotentOperation,
}

/// Deterministic action emitted by [`RecoveryReducer::evaluate`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    AutoResume { next_attempt: u8 },
    RequireHumanReview { reasons: Vec<HumanReviewReason> },
    HaltMaxAttempts { attempts: u8, max_attempts: u8 },
    NoOpAlreadyTerminal,
    DeduplicatedCommand,
}

/// Pure fail-closed crash/restart recovery reducer with command deduplication.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecoveryReducer {
    processed_commands: BTreeSet<UuidV7>,
}

impl RecoveryReducer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn processed_count(&self) -> usize {
        self.processed_commands.len()
    }

    #[must_use]
    pub fn has_processed(&self, command_id: UuidV7) -> bool {
        self.processed_commands.contains(&command_id)
    }

    /// Evaluates a persisted [`ResumeCheckpoint`] under strict fail-closed precedence:
    /// 1. Duplicate `command_id` -> [`RecoveryAction::DeduplicatedCommand`];
    /// 2. `user_cancelled` or `phase != InFlight` -> [`RecoveryAction::NoOpAlreadyTerminal`];
    /// 3. Unknown external write, pending human approval, or non-idempotent op ->
    ///    [`RecoveryAction::RequireHumanReview`] collecting ALL applicable reasons;
    /// 4. `max_recovery_attempts == 0` or `attempt_count >= max_recovery_attempts` ->
    ///    [`RecoveryAction::HaltMaxAttempts`];
    /// 5. Otherwise -> [`RecoveryAction::AutoResume`].
    ///
    /// Note: `command_id` is recorded on every evaluation to guarantee at-most-once
    /// recovery processing per command identifier; post-human-review retries MUST supply
    /// a fresh `command_id`.
    pub fn evaluate(&mut self, checkpoint: &ResumeCheckpoint) -> RecoveryAction {
        if !self.processed_commands.insert(checkpoint.command_id) {
            return RecoveryAction::DeduplicatedCommand;
        }

        if checkpoint.user_cancelled || checkpoint.phase != CheckpointPhase::InFlight {
            return RecoveryAction::NoOpAlreadyTerminal;
        }

        let mut reasons = Vec::new();
        if checkpoint.has_unknown_external_write {
            reasons.push(HumanReviewReason::UnknownExternalWrite);
        }
        if checkpoint.has_pending_human_approval {
            reasons.push(HumanReviewReason::PendingHumanApproval);
        }
        if !checkpoint.idempotent_safe {
            reasons.push(HumanReviewReason::NonIdempotentOperation);
        }
        if !reasons.is_empty() {
            return RecoveryAction::RequireHumanReview { reasons };
        }

        if checkpoint.max_recovery_attempts == 0
            || checkpoint.attempt_count >= checkpoint.max_recovery_attempts
        {
            return RecoveryAction::HaltMaxAttempts {
                attempts: checkpoint.attempt_count,
                max_attempts: checkpoint.max_recovery_attempts,
            };
        }

        RecoveryAction::AutoResume {
            next_attempt: checkpoint.attempt_count.saturating_add(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;
    use crate::id::{DeterministicIdGen, IdGen};

    #[test]
    fn snapshot_precheck_enforces_exact_2_5x_ratio_and_all_digests()
    -> Result<(), Box<dyn std::error::Error>> {
        let main_h = sha256(b"main-db");
        let wal_h = sha256(b"wal-db");
        let shm_h = sha256(b"shm-db");

        // Odd size: 3 bytes * 2.5 = 7.5 -> requires >= 8 bytes (7*2 = 14 < 15 fails; 8*2 = 16 >= 15 passes)
        let manifest = SqliteSnapshotManifest {
            main_db_bytes: 3,
            main_sha256: main_h,
            wal_sha256: Some(wal_h),
            shm_sha256: Some(shm_h),
        };
        assert_eq!(SnapshotPrecheck::required_disk_bytes(3), 8);

        let running = SnapshotObservedFiles {
            old_daemon_stopped: false,
            available_disk_bytes: 100,
            main_sha256: main_h,
            wal_sha256: Some(wal_h),
            shm_sha256: Some(shm_h),
        };
        assert_eq!(
            SnapshotPrecheck::verify(&manifest, &running),
            Err(SnapshotPrecheckError::OldDaemonStillRunning)
        );

        let tight = SnapshotObservedFiles {
            old_daemon_stopped: true,
            available_disk_bytes: 7,
            main_sha256: main_h,
            wal_sha256: Some(wal_h),
            shm_sha256: Some(shm_h),
        };
        assert_eq!(
            SnapshotPrecheck::verify(&manifest, &tight),
            Err(SnapshotPrecheckError::InsufficientDiskSpace {
                required_bytes: 8,
                available_bytes: 7,
            })
        );

        let exact = SnapshotObservedFiles {
            old_daemon_stopped: true,
            available_disk_bytes: 8,
            main_sha256: main_h,
            wal_sha256: Some(wal_h),
            shm_sha256: Some(shm_h),
        };
        let proof = SnapshotPrecheck::verify(&manifest, &exact)?;
        assert_eq!(proof.main_db_bytes(), 3);
        assert_eq!(proof.main_sha256(), main_h);

        let mut bad_wal = exact;
        bad_wal.wal_sha256 = None;
        assert!(matches!(
            SnapshotPrecheck::verify(&manifest, &bad_wal),
            Err(SnapshotPrecheckError::WalDigestMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn upgrade_fsm_enforces_signature_gate_activation_gate_timeout_and_cycle_reset()
    -> Result<(), Box<dyn std::error::Error>> {
        // Zero trial_timeout_ms rejected fail-closed
        assert_eq!(
            UpgradeFsm::new("1.0.0", 0),
            Err(UpgradeError::InvalidTrialTimeout)
        );
        let mut fsm = UpgradeFsm::new("1.0.0", 5_000)?;
        assert_eq!(
            fsm.step(
                UpgradeEvent::BeginDownload {
                    target_version: "1.0.0".to_owned(),
                },
                LogicalTime::new(10),
            ),
            Err(UpgradeError::SameVersion {
                version: "1.0.0".to_owned(),
            })
        );

        // Bad signature rolls back immediately and never enters TrialBoot
        fsm.step(
            UpgradeEvent::BeginDownload {
                target_version: "1.1.0".to_owned(),
            },
            LogicalTime::new(10),
        )?;
        let phase = fsm.step(
            UpgradeEvent::DownloadVerified {
                binary_digest: sha256(b"bin-1.1.0"),
                ed25519_signature_valid: false,
                digest_matches: true,
            },
            LogicalTime::new(20),
        )?;
        assert_eq!(
            *phase,
            UpgradePhase::RolledBack {
                restored_version: "1.0.0".to_owned(),
                reason: UpgradeRollbackReason::SignatureInvalid,
                rolled_back_at: LogicalTime::new(20),
            }
        );
        assert!(fsm.is_terminal());

        // Start next cycle -> full happy path
        fsm.start_next_cycle()?;
        fsm.step(
            UpgradeEvent::BeginDownload {
                target_version: "1.2.0".to_owned(),
            },
            LogicalTime::new(100),
        )?;
        fsm.step(
            UpgradeEvent::DownloadVerified {
                binary_digest: sha256(b"bin-1.2.0"),
                ed25519_signature_valid: true,
                digest_matches: true,
            },
            LogicalTime::new(110),
        )?;

        let manifest = SqliteSnapshotManifest {
            main_db_bytes: 1_000,
            main_sha256: sha256(b"db"),
            wal_sha256: None,
            shm_sha256: None,
        };
        let observed = SnapshotObservedFiles {
            old_daemon_stopped: true,
            available_disk_bytes: 2_500,
            main_sha256: sha256(b"db"),
            wal_sha256: None,
            shm_sha256: None,
        };
        let proof = SnapshotPrecheck::verify(&manifest, &observed)?;
        fsm.step(
            UpgradeEvent::StartTrial {
                precheck_proof: proof,
            },
            LogicalTime::new(120),
        )?;

        // Commit blocked until ActivationGateReady
        assert_eq!(
            fsm.step(UpgradeEvent::Commit, LogicalTime::new(130)),
            Err(UpgradeError::ActivationGateNotReady)
        );
        fsm.step(UpgradeEvent::ActivationGateReady, LogicalTime::new(140))?;
        fsm.step(UpgradeEvent::Commit, LogicalTime::new(150))?;
        assert_eq!(fsm.current_version(), "1.2.0");
        assert_eq!(
            *fsm.phase(),
            UpgradePhase::Committed {
                active_version: "1.2.0".to_owned(),
                committed_at: LogicalTime::new(150),
            }
        );

        // Next cycle times out on TrialBoot
        fsm.start_next_cycle()?;
        fsm.step(
            UpgradeEvent::BeginDownload {
                target_version: "1.3.0".to_owned(),
            },
            LogicalTime::new(1_000),
        )?;
        fsm.step(
            UpgradeEvent::DownloadVerified {
                binary_digest: sha256(b"bin-1.3.0"),
                ed25519_signature_valid: true,
                digest_matches: true,
            },
            LogicalTime::new(1_010),
        )?;
        let proof2 = SnapshotPrecheck::verify(&manifest, &observed)?;
        fsm.step(
            UpgradeEvent::StartTrial {
                precheck_proof: proof2,
            },
            LogicalTime::new(1_020),
        )?;
        let timed_out = fsm.step(UpgradeEvent::Tick, LogicalTime::new(6_020))?;
        assert_eq!(
            *timed_out,
            UpgradePhase::RolledBack {
                restored_version: "1.2.0".to_owned(),
                reason: UpgradeRollbackReason::TrialTimedOut {
                    elapsed_ms: 5_000,
                    timeout_ms: 5_000,
                },
                rolled_back_at: LogicalTime::new(6_020),
            }
        );
        assert_eq!(fsm.current_version(), "1.2.0");

        // Commit past trial_timeout_ms MUST roll back even if Tick was never called!
        fsm.start_next_cycle()?;
        fsm.step(
            UpgradeEvent::BeginDownload {
                target_version: "1.4.0".to_owned(),
            },
            LogicalTime::new(10_000),
        )?;
        fsm.step(
            UpgradeEvent::DownloadVerified {
                binary_digest: sha256(b"bin-1.4.0"),
                ed25519_signature_valid: true,
                digest_matches: true,
            },
            LogicalTime::new(10_010),
        )?;
        let proof3 = SnapshotPrecheck::verify(&manifest, &observed)?;
        fsm.step(
            UpgradeEvent::StartTrial {
                precheck_proof: proof3,
            },
            LogicalTime::new(10_020),
        )?;
        fsm.step(UpgradeEvent::ActivationGateReady, LogicalTime::new(10_030))?;
        let commit_timed_out = fsm.step(UpgradeEvent::Commit, LogicalTime::new(15_020))?;
        assert_eq!(
            *commit_timed_out,
            UpgradePhase::RolledBack {
                restored_version: "1.2.0".to_owned(),
                reason: UpgradeRollbackReason::TrialTimedOut {
                    elapsed_ms: 5_000,
                    timeout_ms: 5_000,
                },
                rolled_back_at: LogicalTime::new(15_020),
            }
        );
        assert_eq!(fsm.current_version(), "1.2.0");
        Ok(())
    }

    #[test]
    fn recovery_reducer_enforces_strict_fail_closed_precedence() {
        let mut id_gen = DeterministicIdGen::new(1_734_150_000_000, 50);
        let session = SessionId::generate(&mut id_gen);
        let turn = TurnId::generate(&mut id_gen);
        let mut reducer = RecoveryReducer::new();

        // 1. Safe in-flight checkpoint auto-resumes; duplicate command_id is deduplicated
        let cmd1 = id_gen.next_uuid_v7();
        let cp1 = ResumeCheckpoint {
            session_id: session,
            turn_id: turn,
            command_id: cmd1,
            attempt_count: 1,
            max_recovery_attempts: DEFAULT_MAX_RECOVERY_ATTEMPTS,
            phase: CheckpointPhase::InFlight,
            has_unknown_external_write: false,
            has_pending_human_approval: false,
            user_cancelled: false,
            idempotent_safe: true,
        };
        assert_eq!(reducer.evaluate(&cp1), RecoveryAction::AutoResume { next_attempt: 2 });
        assert_eq!(reducer.evaluate(&cp1), RecoveryAction::DeduplicatedCommand);

        // 2. User-cancelled or non-InFlight -> NoOpAlreadyTerminal
        let cp_cancelled = ResumeCheckpoint {
            command_id: id_gen.next_uuid_v7(),
            user_cancelled: true,
            has_unknown_external_write: true,
            ..cp1
        };
        assert_eq!(
            reducer.evaluate(&cp_cancelled),
            RecoveryAction::NoOpAlreadyTerminal
        );

        // 3. Multiple safety blockers collected together in RequireHumanReview
        let cp_review = ResumeCheckpoint {
            command_id: id_gen.next_uuid_v7(),
            has_unknown_external_write: true,
            has_pending_human_approval: true,
            idempotent_safe: false,
            attempt_count: 10,
            ..cp1
        };
        assert_eq!(
            reducer.evaluate(&cp_review),
            RecoveryAction::RequireHumanReview {
                reasons: vec![
                    HumanReviewReason::UnknownExternalWrite,
                    HumanReviewReason::PendingHumanApproval,
                    HumanReviewReason::NonIdempotentOperation,
                ],
            }
        );

        // 4. Exhausted attempts or max_recovery_attempts == 0 -> HaltMaxAttempts
        let cp_halt = ResumeCheckpoint {
            command_id: id_gen.next_uuid_v7(),
            attempt_count: 3,
            max_recovery_attempts: 3,
            ..cp1
        };
        assert_eq!(
            reducer.evaluate(&cp_halt),
            RecoveryAction::HaltMaxAttempts {
                attempts: 3,
                max_attempts: 3,
            }
        );
        let cp_zero_max = ResumeCheckpoint {
            command_id: id_gen.next_uuid_v7(),
            attempt_count: 0,
            max_recovery_attempts: 0,
            ..cp1
        };
        assert_eq!(
            reducer.evaluate(&cp_zero_max),
            RecoveryAction::HaltMaxAttempts {
                attempts: 0,
                max_attempts: 0,
            }
        );
    }
}
