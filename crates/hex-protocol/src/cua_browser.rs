//! View 4 (Wave 2 reserved): Built-in CDP browser annotations and non-preemptive CUA DTOs.

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::primitives::{CuaRunId, ExecutionHostId, ProcessCleanupStatus, SafeU64, SessionId};

/// Target controlled by a background non-preemptive CUA run.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CuaTarget {
    BuiltinBrowser {
        target_id: String,
        url: String,
    },
    #[serde(rename = "macos_app")]
    MacOsApp {
        bundle_id: String,
        app_name: String,
        window_id: SafeU64,
    },
}

/// Lifecycle states rendered in the View 4 non-preemptive CUA status capsule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CuaRunState {
    Idle,
    RunningBackground,
    PausedForDecision,
    HumanTakeover,
    Aborted,
    Completed,
}

/// Snapshot of a CUA run attached to a canonical session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CuaRunSnapshot {
    pub cua_run_id: CuaRunId,
    pub session_id: SessionId,
    pub host_id: ExecutionHostId,
    pub target: CuaTarget,
    pub state: CuaRunState,
    pub status_summary: String,
    pub decision_prompt: Option<String>,
    pub started_at_ms: SafeU64,
    pub updated_at_ms: SafeU64,
}

/// User-initiated transitions on a paused or active CUA run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CuaControlAction {
    Resume,
    TakeOver,
    HandBackToAgent,
    Terminate,
}

/// Acknowledgement for the global `shift+mod+.` 200ms CUA emergency freeze command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CuaEmergencyStopAck {
    pub cua_run_id: Option<CuaRunId>,
    pub frozen_within_ms: SafeU64,
    pub state: CuaRunState,
    pub cleanup: ProcessCleanupStatus,
}

/// Explicit trust boundary tag for web content captured from the built-in browser.
///
/// Purely untrusted data: MUST NEVER carry execution authority or trigger auto-send.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ContentTrust {
    UntrustedWebContent,
}

/// Bounding box in main-frame CSS viewport coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct ViewportBbox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Pure-data browser element annotation attached to the chat composer (View 4 -> View 1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct ElementAnnotation {
    pub trust: ContentTrust,
    pub url: String,
    pub css_selector: String,
    pub fallback_locator: Option<String>,
    pub dom_snippet: String,
    pub bbox: ViewportBbox,
    pub viewport_dpr: f64,
    pub cropped_png_ref: Option<String>,
    pub user_note: String,
    pub document_epoch: SafeU64,
    pub frame_seq: SafeU64,
}

impl ElementAnnotation {
    /// Constructs an annotation explicitly tagged as [`ContentTrust::UntrustedWebContent`].
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn untrusted(
        url: impl Into<String>,
        css_selector: impl Into<String>,
        fallback_locator: Option<String>,
        dom_snippet: impl Into<String>,
        bbox: ViewportBbox,
        viewport_dpr: f64,
        cropped_png_ref: Option<String>,
        user_note: impl Into<String>,
        document_epoch: SafeU64,
        frame_seq: SafeU64,
    ) -> Self {
        Self {
            trust: ContentTrust::UntrustedWebContent,
            url: url.into(),
            css_selector: css_selector.into(),
            fallback_locator,
            dom_snippet: dom_snippet.into(),
            bbox,
            viewport_dpr,
            cropped_png_ref,
            user_note: user_note.into(),
            document_epoch,
            frame_seq,
        }
    }
}
