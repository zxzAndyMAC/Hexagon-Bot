//! Pure zero-dependency live-steering decision policy for Hexagon (`crates/hex-core`).
//!
//! Unifies four-state backend steering capabilities, the 1,500 ms ACP grace window,
//! unattended execution guardrails, and the `PausedUnknownSideEffect` fail-closed fence
//! into a single deterministic evaluator.

use core::fmt;

/// Grace window (in milliseconds) for native ACP `_session/steering` confirmation
/// before reporting an honest `Unknown` outcome.
pub const ACP_STEER_GRACE_MS: u64 = 1_500;

/// Maximum consecutive automated steering hops allowed before guard blocking.
pub const MAX_AUTO_STEER_DEPTH: u8 = 3;

/// Honest live-steering capability advertised by an execution backend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SteerCapability {
    /// Host-mediated tool loop injects steering cleanly at tool boundaries.
    ActiveToolBoundary,
    /// Native ACP transport accepts overlapping in-flight prompt steering.
    OverlappingPrompt,
    /// Transport lacks an in-flight steer channel; caller must cancel and requeue.
    CancelAndRequeue,
    /// Live steering is unsupported or not yet proven.
    #[default]
    Unsupported,
}

/// Lifecycle phase of the target turn when a steering request is evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TurnSteerPhase {
    /// Turn is still opening or shaking hands before entering active execution.
    OpeningOrPreparing,
    /// Turn is actively streaming or executing its tool loop.
    StreamingOrToolLoop,
    /// Turn is performing internal maintenance such as compaction.
    CompactingOrMaintenance,
    /// Turn is paused waiting on human tool approval.
    AwaitingApproval,
    /// Turn hit an unknown side effect and is fenced fail-closed.
    PausedUnknownSideEffect,
    /// Turn has completed or the session is currently idle.
    TerminalOrIdle,
}

/// Guardrail inputs describing unattended origin and safety fence conditions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnattendedGuardInput {
    pub is_unattended_origin: bool,
    pub active_turn_running: bool,
    pub has_pending_human_approval: bool,
    pub has_unknown_side_effect: bool,
    pub workspace_dirty_conflict: bool,
    pub quota_hard_skipped: bool,
    pub spend_cap_reached: bool,
    pub session_archived_or_handed_off: bool,
    pub steer_depth_exceeded: bool,
}

/// Complete pure input to [`evaluate_steer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SteerEvalInput<'a> {
    pub capability: SteerCapability,
    pub phase: TurnSteerPhase,
    pub text: &'a str,
    pub has_attachments: bool,
    pub is_disconnected_or_grace_expired: bool,
    pub allow_cancel_requeue_fallback: bool,
    pub unattended: UnattendedGuardInput,
}

/// Authoritative reason why a steering request was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SteerRejectReason {
    EmptyInput,
    SlashCommandForbidden,
    MaintenanceTurnForbidden,
    PausedUnknownSideEffect,
    UnsupportedBackend,
    UnattendedGuardBlocked,
    SessionArchivedOrHandedOff,
}

impl fmt::Display for SteerRejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyInput => f.write_str("steer input text must not be empty"),
            Self::SlashCommandForbidden => {
                f.write_str("slash commands cannot be injected as live steer")
            }
            Self::MaintenanceTurnForbidden => {
                f.write_str("live steer is forbidden during maintenance turns")
            }
            Self::PausedUnknownSideEffect => {
                f.write_str("turn is fenced on an unknown side effect")
            }
            Self::UnsupportedBackend => f.write_str("backend does not support live steer"),
            Self::UnattendedGuardBlocked => {
                f.write_str("unattended steer blocked by safety guardrails")
            }
            Self::SessionArchivedOrHandedOff => f.write_str("session is archived or handed off"),
        }
    }
}

/// Deterministic routing action returned by [`evaluate_steer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SteerAction {
    InjectAtToolBoundary,
    InjectOverlappingPrompt,
    QueueAfterActive,
    InterruptAndRequeue,
    ReportHonestUnknown,
    Reject(SteerRejectReason),
}

const fn has_unattended_hard_block(input: &SteerEvalInput<'_>) -> bool {
    let guard = &input.unattended;
    guard.has_pending_human_approval
        || matches!(input.phase, TurnSteerPhase::AwaitingApproval)
        || guard.has_unknown_side_effect
        || guard.workspace_dirty_conflict
        || guard.quota_hard_skipped
        || guard.spend_cap_reached
        || guard.session_archived_or_handed_off
        || guard.steer_depth_exceeded
}

/// Evaluates a live-steering request according to strict conflict-free priority rules:
///
/// 1. Highest hard rejects (archived/handed-off, unknown side effect, empty text, slash
///    command, maintenance turn).
/// 2. Unattended guardrail hard blocks.
/// 3. Honest disconnect / grace-window expiry reporting (never blind-retrying).
/// 4. Unattended idle fallback and opening/terminal safe queuing.
/// 5. Interactive approval-wait handling.
/// 6. Active streaming/tool-loop capability mapping.
#[must_use]
pub fn evaluate_steer(input: &SteerEvalInput<'_>) -> SteerAction {
    // Priority 1: Highest hard rejects.
    if input.unattended.session_archived_or_handed_off {
        return SteerAction::Reject(SteerRejectReason::SessionArchivedOrHandedOff);
    }
    if input.phase == TurnSteerPhase::PausedUnknownSideEffect
        || input.unattended.has_unknown_side_effect
    {
        return SteerAction::Reject(SteerRejectReason::PausedUnknownSideEffect);
    }
    let trimmed = input.text.trim();
    if trimmed.is_empty() {
        return SteerAction::Reject(SteerRejectReason::EmptyInput);
    }
    if trimmed.starts_with('/') {
        return SteerAction::Reject(SteerRejectReason::SlashCommandForbidden);
    }
    if input.phase == TurnSteerPhase::CompactingOrMaintenance {
        return SteerAction::Reject(SteerRejectReason::MaintenanceTurnForbidden);
    }

    // Priority 2: Unattended guardrail hard blocks.
    if input.unattended.is_unattended_origin && has_unattended_hard_block(input) {
        return SteerAction::Reject(SteerRejectReason::UnattendedGuardBlocked);
    }

    // Priority 3: Honest disconnect / grace-timeout invariant.
    if input.is_disconnected_or_grace_expired {
        return SteerAction::ReportHonestUnknown;
    }

    // Priority 4: Unattended idle fallback + Opening/Terminal safe queue.
    if input.unattended.is_unattended_origin && !input.unattended.active_turn_running {
        return SteerAction::QueueAfterActive;
    }
    if matches!(
        input.phase,
        TurnSteerPhase::OpeningOrPreparing | TurnSteerPhase::TerminalOrIdle
    ) {
        return SteerAction::QueueAfterActive;
    }

    // Priority 5: Interactive approval-wait handling.
    if input.phase == TurnSteerPhase::AwaitingApproval {
        return if input.capability == SteerCapability::ActiveToolBoundary {
            SteerAction::InjectAtToolBoundary
        } else {
            SteerAction::QueueAfterActive
        };
    }

    // Priority 6: Active StreamingOrToolLoop capability mapping.
    match input.capability {
        SteerCapability::ActiveToolBoundary => SteerAction::InjectAtToolBoundary,
        SteerCapability::OverlappingPrompt => SteerAction::InjectOverlappingPrompt,
        SteerCapability::CancelAndRequeue => {
            if input.allow_cancel_requeue_fallback {
                SteerAction::InterruptAndRequeue
            } else {
                SteerAction::QueueAfterActive
            }
        }
        SteerCapability::Unsupported => SteerAction::Reject(SteerRejectReason::UnsupportedBackend),
    }
}
