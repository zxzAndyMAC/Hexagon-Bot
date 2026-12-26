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

/// Only validated, immutable payloads may be inserted in the composer.
macro_rules! web_drafts {
    ($($draft:ty),+) => {$(
        impl $draft {
            pub const fn document_epoch(&self) -> u64 { self.document_epoch }
            pub const fn valid_for(&self, current: u64) -> bool { self.document_epoch == current }
            pub const fn trust(&self) -> ContentTrust { ContentTrust::UntrustedWebContent }
            pub const fn requires_human_confirmation(&self) -> bool { true }
            pub const fn auto_send_allowed(&self) -> bool { false }
            pub const fn auto_authorize_allowed(&self) -> bool { false }
        }
    )+};
}
web_drafts!(
    MultiElementAnnotationBundle,
    CssDiffPatch,
    BrushAnnotationLayer,
    SparseCursorTrace
);

pub const MAX_SELECTED_ELEMENTS: u8 = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedElement {
    pub document_epoch: u64,
    pub annotation: ElementAnnotation,
    pub source_hint: Option<String>,
    pub attributes: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssDiffEntry {
    pub ref_index: u8,
    pub selector: String,
    pub source_hint: Option<String>,
    pub property: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CssDiffPatch {
    document_epoch: u64,
    entries: Vec<CssDiffEntry>,
}

fn valid_ref(index: u8) -> bool {
    (1..=MAX_SELECTED_ELEMENTS).contains(&index)
}

fn safe_css_value(value: &str) -> bool {
    let mut depth = 0;
    for (i, c) in value.char_indices() {
        match c {
            '(' => {
                let name = value[..i]
                    .split([' ', '(', ','])
                    .next_back()
                    .unwrap_or_default();
                if !matches!(
                    name,
                    "rgb" | "rgba" | "hsl" | "hsla" | "calc" | "min" | "max" | "clamp"
                ) {
                    return false;
                }
                depth += 1;
            }
            ')' if depth > 0 => depth -= 1,
            ' ' | '.' | '-' | '+' | '%' | '#' | ',' | '*' => {}
            c if c.is_ascii_alphanumeric() => {}
            _ => return false,
        }
    }
    depth == 0
}

impl CssDiffPatch {
    pub fn new(
        document_epoch: u64,
        entries: Vec<CssDiffEntry>,
        redactor: &crate::SecretRedactor,
    ) -> Option<Self> {
        for e in &entries {
            if !valid_ref(e.ref_index)
                || e.selector.trim().is_empty()
                || !matches!(
                    e.property.as_str(),
                    "color"
                        | "background-color"
                        | "border-color"
                        | "font-size"
                        | "font-weight"
                        | "line-height"
                        | "width"
                        | "height"
                        | "display"
                        | "opacity"
                        | "padding"
                        | "margin"
                        | "gap"
                        | "border-radius"
                )
                || !safe_css_value(&e.before)
                || !safe_css_value(&e.after)
                || [&e.selector, &e.before, &e.after]
                    .into_iter()
                    .chain(&e.source_hint)
                    .any(|s| {
                        s.len() > 256
                            || s.chars().any(char::is_control)
                            || redactor.inspect(s).is_err()
                    })
            {
                return None;
            }
        }
        Some(Self {
            document_epoch,
            entries,
        })
    }

    pub fn entries(&self) -> &[CssDiffEntry] {
        &self.entries
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrushKind {
    Freehand,
    Rectangle,
    Arrow,
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrushStroke {
    pub kind: BrushKind,
    pub points: Vec<(u16, u16)>,
    pub anchored_element_indices: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrushAnnotationLayer {
    document_epoch: u64,
    screenshot_ref: crate::ContentDigest,
    strokes: Vec<BrushStroke>,
}

impl BrushAnnotationLayer {
    pub fn new(
        document_epoch: u64,
        screenshot_ref: crate::ContentDigest,
        strokes: Vec<BrushStroke>,
        redactor: &crate::SecretRedactor,
    ) -> Option<Self> {
        if strokes.is_empty() {
            return None;
        }
        for s in &strokes {
            let n = s.points.len();
            let shape = match &s.kind {
                BrushKind::Freehand => n > 0,
                BrushKind::Rectangle | BrushKind::Arrow => n == 2,
                BrushKind::Text(text) => {
                    n == 1 && !text.trim().is_empty() && redactor.inspect(text).is_ok()
                }
            };
            let mut seen = [false; 9];
            if !shape
                || s.points.iter().any(|&(x, y)| x > 1000 || y > 1000)
                || s.anchored_element_indices.is_empty()
                || s.anchored_element_indices
                    .iter()
                    .any(|&i| !valid_ref(i) || std::mem::replace(&mut seen[usize::from(i)], true))
            {
                return None;
            }
        }
        Some(Self {
            document_epoch,
            screenshot_ref,
            strokes,
        })
    }

    pub fn screenshot_ref(&self) -> crate::ContentDigest {
        self.screenshot_ref
    }
    pub fn strokes(&self) -> &[BrushStroke] {
        &self.strokes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorKind {
    Move,
    Click,
    Hover,
    Scroll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorSample {
    pub t_ms: u32,
    pub x_permille: u16,
    pub y_permille: u16,
    pub kind: CursorKind,
    pub target_ref_idx: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyframeReason {
    Click,
    ConsoleError,
    NetworkError,
    DomChange,
    RouteChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemanticKeyframe {
    pub t_ms: u32,
    pub reason: KeyframeReason,
    pub asset_ref: crate::ContentDigest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SparseCursorTrace {
    document_epoch: u64,
    samples: Box<[CursorSample]>,
    frames: Box<[SemanticKeyframe]>,
}

const _: () = assert!(
    size_of::<SparseCursorTrace>()
        + 200 * size_of::<CursorSample>()
        + 6 * size_of::<SemanticKeyframe>()
        < 8192
);

impl SparseCursorTrace {
    /// Times are relative to the start of the ten-second capture.
    pub fn new(
        document_epoch: u64,
        samples: &[CursorSample],
        frames: Vec<SemanticKeyframe>,
    ) -> Option<Self> {
        if !(3..=6).contains(&frames.len())
            || frames.iter().any(|f| f.t_ms >= 10_000)
            || frames.windows(2).any(|w| w[0].t_ms >= w[1].t_ms)
            || samples.is_empty()
            || samples.windows(2).any(|w| w[0].t_ms > w[1].t_ms)
        {
            return None;
        }
        let mut kept = Vec::new();
        let mut next = 0;
        for &s in samples {
            if s.t_ms >= 10_000
                || s.x_permille > 1000
                || s.y_permille > 1000
                || s.target_ref_idx.is_some_and(|i| !valid_ref(i))
            {
                return None;
            }
            if s.t_ms >= next {
                next = s.t_ms + 50;
                kept.push(s);
            }
        }
        Some(Self {
            document_epoch,
            samples: kept.into(),
            frames: frames.into(),
        })
    }

    pub fn samples(&self) -> &[CursorSample] {
        &self.samples
    }
    pub fn frames(&self) -> &[SemanticKeyframe] {
        &self.frames
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiElementAnnotationBundle {
    document_epoch: u64,
    elements: Vec<SelectedElement>,
    css_diffs: Option<CssDiffPatch>,
    brush: Option<BrushAnnotationLayer>,
    trace: Option<SparseCursorTrace>,
}

impl MultiElementAnnotationBundle {
    pub fn new(
        document_epoch: u64,
        elements: Vec<SelectedElement>,
        css_diffs: Option<CssDiffPatch>,
        brush: Option<BrushAnnotationLayer>,
        trace: Option<SparseCursorTrace>,
        redactor: &crate::SecretRedactor,
    ) -> Option<Self> {
        if elements.is_empty() || elements.len() > usize::from(MAX_SELECTED_ELEMENTS) {
            return None;
        }
        for e in &elements {
            let a = &e.annotation;
            if e.document_epoch != document_epoch
                || a.css_selector.trim().is_empty()
                || [
                    &a.url,
                    &a.css_selector,
                    &a.dom_snippet,
                    &a.cropped_png_ref,
                    &a.user_note,
                ]
                .into_iter()
                .chain(&a.fallback_locator)
                .chain(&e.source_hint)
                .chain(e.attributes.iter().flat_map(|(k, v)| [k, v]))
                .any(|s| redactor.inspect(s).is_err())
            {
                return None;
            }
        }
        let bundle = Self {
            document_epoch,
            elements,
            css_diffs,
            brush,
            trace,
        };
        if let Some(p) = &bundle.css_diffs {
            if !p.valid_for(document_epoch) {
                return None;
            }
            for diff in p.entries() {
                if bundle.element(diff.ref_index)?.annotation.css_selector != diff.selector {
                    return None;
                }
            }
        }
        if let Some(layer) = &bundle.brush {
            if !layer.valid_for(document_epoch) {
                return None;
            }
            for &i in layer
                .strokes()
                .iter()
                .flat_map(|s| &s.anchored_element_indices)
            {
                bundle.element(i)?;
            }
        }
        if let Some(t) = &bundle.trace {
            if !t.valid_for(document_epoch) {
                return None;
            }
            for i in t.samples().iter().filter_map(|s| s.target_ref_idx) {
                bundle.element(i)?;
            }
        }
        Some(bundle)
    }

    /// References are one-based and remain stable for the lifetime of the bundle.
    pub fn element(&self, index: u8) -> Option<&SelectedElement> {
        self.elements.get(usize::from(index.checked_sub(1)?))
    }

    pub fn elements(&self) -> &[SelectedElement] {
        &self.elements
    }
    pub fn css_diffs(&self) -> Option<&CssDiffPatch> {
        self.css_diffs.as_ref()
    }
    pub fn brush(&self) -> Option<&BrushAnnotationLayer> {
        self.brush.as_ref()
    }
    pub fn trace(&self) -> Option<&SparseCursorTrace> {
        self.trace.as_ref()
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
