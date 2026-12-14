//! Non-preemptive background CUA state, `FocusGuard` / `FocusTicket`, and `ElementAnnotation`.
//!
//! Enforces Z0-INV INV-08 (`model.py` focus model) & Z0-SPEC W2-01/W2-03:
//! - `FocusGuard` validates BOTH `window_id` AND `focus_epoch` AND `permit_active`,
//!   eliminating the `A -> B -> A` (`id_only`) focus-return resurrection bug while clearing
//!   stale pending slots on focus move / permit revocation to prevent deadlock.
//! - `ElementAnnotation` strictly carries `ContentTrust::UntrustedWebContent` and is
//!   NEVER auto-sent or auto-authorized.

use core::fmt;

use crate::id::{CuaRunId, ExecutionHostId, SessionId, WindowId};

/// Target surface driven by a non-preemptive [`CuaRun`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CuaTarget {
    BuiltinBrowser,
    MacOsApp {
        bundle_id: String,
        window_id: WindowId,
    },
}

/// Lifecycle state of a [`CuaRun`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CuaState {
    Idle,
    RunningBackground,
    PausedForDecision,
    HumanTakeover,
    Aborted,
    Completed,
}

/// Non-preemptive background computer-use run attached to a [`CanonicalSession`](crate::CanonicalSession).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CuaRun {
    pub id: CuaRunId,
    pub session_id: SessionId,
    pub host_id: ExecutionHostId,
    pub target: CuaTarget,
    pub state: CuaState,
}

impl CuaRun {
    #[must_use]
    pub const fn new(
        id: CuaRunId,
        session_id: SessionId,
        host_id: ExecutionHostId,
        target: CuaTarget,
    ) -> Self {
        Self {
            id,
            session_id,
            host_id,
            target,
            state: CuaState::Idle,
        }
    }

    pub fn start_background(&mut self) -> bool {
        if matches!(self.state, CuaState::Idle | CuaState::PausedForDecision) {
            self.state = CuaState::RunningBackground;
            true
        } else {
            false
        }
    }

    /// Emergency pause (e.g. `shift+mod+.` hotkey): halts background execution immediately.
    pub fn pause_for_decision(&mut self) {
        if self.state == CuaState::RunningBackground {
            self.state = CuaState::PausedForDecision;
        }
    }

    /// Human takeover: revokes agent write lease until explicit handback.
    pub fn begin_human_takeover(&mut self) {
        if !matches!(self.state, CuaState::Aborted | CuaState::Completed) {
            self.state = CuaState::HumanTakeover;
        }
    }

    pub fn hand_back_to_agent(&mut self) -> bool {
        if self.state == CuaState::HumanTakeover {
            self.state = CuaState::RunningBackground;
            true
        } else {
            false
        }
    }

    pub fn abort(&mut self) {
        self.state = CuaState::Aborted;
    }

    pub fn complete(&mut self) {
        if !matches!(self.state, CuaState::Aborted) {
            self.state = CuaState::Completed;
        }
    }
}

/// Errors returned by [`FocusGuard`] when queuing or committing a window-targeted action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusError {
    PermitInactive,
    TicketAlreadyPending,
    NoPendingTicket,
    WindowMismatch {
        ticket_window: WindowId,
        active_window: WindowId,
    },
    StaleFocusEpoch {
        ticket_epoch: u64,
        active_epoch: u64,
    },
}

impl fmt::Display for FocusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PermitInactive => f.write_str("focus permit is not active"),
            Self::TicketAlreadyPending => f.write_str("a focus ticket is already queued"),
            Self::NoPendingTicket => f.write_str("no focus ticket is currently queued"),
            Self::WindowMismatch { .. } => f.write_str("active window changed since ticket queue"),
            Self::StaleFocusEpoch {
                ticket_epoch,
                active_epoch,
            } => write!(
                f,
                "stale focus epoch: ticket={ticket_epoch}, active={active_epoch}"
            ),
        }
    }
}

impl std::error::Error for FocusError {}

/// Single-use focus ticket bound to BOTH `(window_id, focus_epoch)` (`!Clone`, `!Copy`).
///
/// Rationale (Z0-INV INV-08 / `model.py` `id_only` mutant): checking only `window_id`
/// lets an old queued action fire after `A -> B -> A` focus return. Binding `focus_epoch`
/// and incrementing it on every focus move or permit revocation kills that bug completely.
#[derive(Debug, PartialEq, Eq)]
pub struct FocusTicket {
    window_id: WindowId,
    focus_epoch: u64,
}

impl FocusTicket {
    #[must_use]
    pub const fn window_id(&self) -> WindowId {
        self.window_id
    }

    #[must_use]
    pub const fn focus_epoch(&self) -> u64 {
        self.focus_epoch
    }
}

/// Deterministic focus & permit epoch guard implementing the Z0-INV INV-08 kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusGuard {
    active_window: WindowId,
    focus_epoch: u64,
    permit_active: bool,
    pending: Option<(WindowId, u64)>,
    committed_count: u64,
}

impl FocusGuard {
    #[must_use]
    pub const fn new(initial_window: WindowId, permit_active: bool) -> Self {
        Self {
            active_window: initial_window,
            focus_epoch: 0,
            permit_active,
            pending: None,
            committed_count: 0,
        }
    }

    #[must_use]
    pub const fn active_window(&self) -> WindowId {
        self.active_window
    }

    #[must_use]
    pub const fn focus_epoch(&self) -> u64 {
        self.focus_epoch
    }

    #[must_use]
    pub const fn permit_active(&self) -> bool {
        self.permit_active
    }

    #[must_use]
    pub const fn committed_count(&self) -> u64 {
        self.committed_count
    }

    /// Moves focus to `next_window`, increments `focus_epoch`, and clears any stale pending
    /// slot so newly focused windows never deadlock on `TicketAlreadyPending` (P2-1).
    pub fn move_focus(&mut self, next_window: WindowId) {
        self.active_window = next_window;
        self.focus_epoch = self.focus_epoch.saturating_add(1);
        self.pending = None;
    }

    /// Revokes the active CUA permit, increments `focus_epoch`, and clears any pending slot (P2-1).
    pub fn revoke_permit(&mut self) {
        self.permit_active = false;
        self.focus_epoch = self.focus_epoch.saturating_add(1);
        self.pending = None;
    }

    /// Grants the CUA permit (does NOT re-validate tickets queued at earlier epochs).
    pub fn grant_permit(&mut self) {
        self.permit_active = true;
    }

    /// Explicitly discards an abandoned pending ticket without advancing focus.
    pub fn discard_pending(&mut self) {
        self.pending = None;
    }

    /// Queues a single action bound to the current `(active_window, focus_epoch)`.
    pub fn queue_action(&mut self) -> Result<FocusTicket, FocusError> {
        if !self.permit_active {
            return Err(FocusError::PermitInactive);
        }
        if self.pending.is_some() {
            return Err(FocusError::TicketAlreadyPending);
        }
        let ticket = FocusTicket {
            window_id: self.active_window,
            focus_epoch: self.focus_epoch,
        };
        self.pending = Some((ticket.window_id, ticket.focus_epoch));
        Ok(ticket)
    }

    /// Validates `ticket` against `permit_active`, `active_window`, AND `focus_epoch`
    /// BEFORE checking the pending slot so stale `A -> B -> A` tickets always fail with
    /// `FocusError::StaleFocusEpoch` without disturbing any newer queued ticket.
    pub fn commit_action(&mut self, ticket: FocusTicket) -> Result<u64, FocusError> {
        if !self.permit_active {
            return Err(FocusError::PermitInactive);
        }
        if ticket.window_id != self.active_window {
            return Err(FocusError::WindowMismatch {
                ticket_window: ticket.window_id,
                active_window: self.active_window,
            });
        }
        if ticket.focus_epoch != self.focus_epoch {
            return Err(FocusError::StaleFocusEpoch {
                ticket_epoch: ticket.focus_epoch,
                active_epoch: self.focus_epoch,
            });
        }
        let Some((pending_win, pending_epoch)) = self.pending.take() else {
            return Err(FocusError::NoPendingTicket);
        };
        if pending_win != self.active_window || pending_epoch != self.focus_epoch {
            return Err(FocusError::StaleFocusEpoch {
                ticket_epoch: pending_epoch,
                active_epoch: self.focus_epoch,
            });
        }
        self.committed_count = self.committed_count.saturating_add(1);
        Ok(self.committed_count)
    }
}

/// Explicit content trust marker preventing prompt injection from web DOM annotations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContentTrust {
    UntrustedWebContent,
}

/// Bounding box in main-frame CSS pixels (scaled by 1000 for integer determinism).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CssBoundingBox {
    pub x_milli_px: i64,
    pub y_milli_px: i64,
    pub width_milli_px: u64,
    pub height_milli_px: u64,
}

/// Parameter bundle for [`ElementAnnotation::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementAnnotationInput {
    pub url: String,
    pub css_selector: String,
    pub fallback_locator: Option<String>,
    pub dom_snippet: String,
    pub bbox: CssBoundingBox,
    pub viewport_dpr_milli: u32,
    pub cropped_png_ref: String,
    pub user_note: String,
}

/// Built-in browser element annotation payload (`Z0-SPEC` W2-03, `Z0-ARCH` Decision A).
///
/// Always carries `ContentTrust::UntrustedWebContent`; inserted into composer only and
/// NEVER auto-sent or auto-authorized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementAnnotation {
    trust: ContentTrust,
    pub url: String,
    pub css_selector: String,
    pub fallback_locator: Option<String>,
    pub dom_snippet: String,
    pub bbox: CssBoundingBox,
    pub viewport_dpr_milli: u32,
    pub cropped_png_ref: String,
    pub user_note: String,
}

impl ElementAnnotation {
    #[must_use]
    pub fn new(input: ElementAnnotationInput) -> Self {
        Self {
            trust: ContentTrust::UntrustedWebContent,
            url: input.url,
            css_selector: input.css_selector,
            fallback_locator: input.fallback_locator,
            dom_snippet: input.dom_snippet,
            bbox: input.bbox,
            viewport_dpr_milli: input.viewport_dpr_milli,
            cropped_png_ref: input.cropped_png_ref,
            user_note: input.user_note,
        }
    }

    #[must_use]
    pub const fn trust(&self) -> ContentTrust {
        self.trust
    }

    #[must_use]
    pub const fn auto_send_allowed(&self) -> bool {
        false
    }

    #[must_use]
    pub const fn auto_authorize_allowed(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DeterministicIdGen;

    #[test]
    fn focus_guard_rejects_stale_a_b_a_and_allows_queue_without_deadlock()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 8);
        let win_a = WindowId::generate(&mut id_gen);
        let win_b = WindowId::generate(&mut id_gen);

        let mut guard = FocusGuard::new(win_a, true);
        let stale_ticket = guard.queue_action()?;
        guard.move_focus(win_b);
        guard.move_focus(win_a);

        // Fresh ticket can be queued immediately without deadlock even before stale is discarded
        let fresh_ticket = guard.queue_action()?;
        assert_eq!(
            guard.commit_action(stale_ticket),
            Err(FocusError::StaleFocusEpoch {
                ticket_epoch: 0,
                active_epoch: 2
            })
        );
        assert_eq!(guard.committed_count(), 0);
        assert_eq!(guard.commit_action(fresh_ticket)?, 1);
        Ok(())
    }
}
