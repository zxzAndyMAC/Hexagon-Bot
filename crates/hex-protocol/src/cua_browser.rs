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

/// Authoritative global CUA active-run snapshot bound to a daemon instance epoch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CuaGlobalSnapshot {
    pub instance_epoch: SafeU64,
    pub active_run_count: u32,
    pub active_runs: Vec<CuaRunSnapshot>,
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

/// Explicit four-state outcome for a CUA emergency stop request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CuaStopOutcome {
    Draining,
    Stopped,
    Quarantined,
    Rejected,
}

/// Scope covered by a CUA emergency stop acknowledgement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum CuaStopScope {
    LocalCuaAndBrowserWriteLeases,
    SessionOnly,
}

/// Four-state acknowledgement for the global `shift+mod+.` 200ms CUA emergency stop command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CuaEmergencyStopAck {
    pub session_id: Option<SessionId>,
    pub cua_run_id: Option<CuaRunId>,
    pub outcome: CuaStopOutcome,
    pub scope: CuaStopScope,
    pub affected_run_count: u32,
    pub frozen_within_ms: SafeU64,
    pub state: CuaRunState,
    pub cleanup: ProcessCleanupStatus,
    pub reason: Option<String>,
}

/// Explicit trust boundary tag for web content captured from the built-in browser.
///
/// Purely untrusted data: MUST NEVER carry execution authority or trigger auto-send.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum ContentTrust {
    #[default]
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

/// CSS viewport dimensions and DPR (in thousandths, e.g. `1000` = 1.0x) for `hex-browser`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct BrowserViewport {
    pub width: u32,
    pub height: u32,
    pub dpr_milli: u32,
}

impl Default for BrowserViewport {
    fn default() -> Self {
        Self {
            width: 800,
            height: 600,
            dpr_milli: 1_000,
        }
    }
}

/// Position relative to the displayed image content rectangle, excluding letterboxing.
///
/// CSS projection uses the ratio within `[0, width) x [0, height)` and is never multiplied by DPR.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct ImagePoint {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Opaque monotonic frame handle bound to a canonical session and document epoch.
///
/// Mirrors `hex_browser::FrameId` using D15 [`SafeU64`] counters so callers always name the
/// latest displayed frame and never reacquire targets by URL or title.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct FrameId {
    pub session_id: SessionId,
    pub target_generation: SafeU64,
    pub document_epoch: SafeU64,
    pub sequence: SafeU64,
}

/// Maximum raw pixel payload bytes transferred in a single `QueryResponse::BrowserFrameChunk`
/// frame (`32 KiB`, aliased directly to [`crate::primitives::MAX_MEDIA_CHUNK_BYTES`]).
///
/// Base64-encoded (`43,692` ASCII bytes) plus the JSON wire envelope stays strictly `<= 52 KiB`,
/// safely beneath the `65,536 B` UDS frame hard limit.
pub const MAX_BROWSER_FRAME_CHUNK_BYTES: u64 = crate::primitives::MAX_MEDIA_CHUNK_BYTES;

/// On-demand captured frame summary returned over the wire.
///
/// Security boundary: summary and status frames stay metadata-only (`png_byte_len`). Raw image
/// bytes stay in memory-only authorized host surfaces and are fetched on demand in bounded
/// slices via `QueryRequest::ReadBrowserFrameChunk` (`<= MAX_BROWSER_FRAME_CHUNK_BYTES`),
/// never persisted to disk or forwarded to agents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct BrowserFrameSummary {
    pub frame_id: FrameId,
    pub viewport: BrowserViewport,
    /// Viewport content box in CSS pixels (`x/y` scroll offsets, `width/height` visible box).
    pub viewport_box: ViewportBbox,
    /// Sanitized origin only (no path, credentials, query, or fragment).
    pub origin: String,
    pub png_byte_len: SafeU64,
    pub captured_at_ms: SafeU64,
}

/// Origin classification for a bounded redacted browser console entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BrowserConsoleSource {
    ConsoleApi,
    BrowserLog,
}

/// Single bounded, redacted browser console/log entry tagged as untrusted web content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BrowserConsoleEntry {
    pub trust: ContentTrust,
    pub level: String,
    pub text: String,
    pub source: BrowserConsoleSource,
    /// Browser Log category (e.g. `security`); absent for Console API entries.
    pub category: Option<String>,
    pub timestamp_ms: SafeU64,
}

/// Single bounded, redacted browser network hop summary (origin-only, ring-local ordinal ID).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BrowserNetworkEntry {
    pub trust: ContentTrust,
    /// Ring-local ordinal alias (e.g. `"r1"`); never raw Chromium target/request identifiers.
    pub request_id: String,
    pub method: String,
    /// Retained origin only; never path, query, fragment, or credentials.
    pub origin: String,
    pub status: Option<u16>,
    pub mime: Option<String>,
    pub elapsed_ms: Option<SafeU64>,
    pub failed_error: Option<String>,
}

/// Snapshot of the bounded diagnostic rings (`console` and `network`, 128 entries each).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct BrowserDiagnosticsSnapshot {
    pub session_id: SessionId,
    pub console: Vec<BrowserConsoleEntry>,
    pub network: Vec<BrowserNetworkEntry>,
    pub console_capacity: u32,
    pub network_capacity: u32,
}

/// Allowlisted safe DOM attribute pair surfaced in a pure-CDP visual annotation draft.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
pub struct BrowserAttributePair {
    pub name: String,
    pub value: String,
}

/// Pure-CDP visual element annotation draft returned to the host overlay for human confirmation.
///
/// Strictly tagged [`ContentTrust::UntrustedWebContent`]; NEVER auto-sent or treated as instructions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct BrowserAnnotationDraft {
    pub trust: ContentTrust,
    pub annotation: ElementAnnotation,
    pub frame_id: FrameId,
    pub timestamp_ms: SafeU64,
    pub page_x: i32,
    pub page_y: i32,
    pub tag: String,
    pub attributes: Vec<BrowserAttributePair>,
    pub role: Option<String>,
    pub name: Option<String>,
    /// Always `true`: drafts require explicit human confirmation before composer insertion.
    pub requires_human_confirmation: bool,
}

/// Lifecycle state of an on-demand managed `hex-browser` session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BrowserSessionLifecycleState {
    Closed,
    Opening,
    Ready,
    Closing,
    /// Process-group teardown was not confirmed; driver remains persistently quarantined.
    QuarantinedCleanupUnconfirmed,
}

/// Navigation or viewport mutation command dispatched to an active managed browser session.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserNavigationAction {
    Navigate { url: String },
    Reload,
    Back,
    Forward,
    SetViewport { viewport: BrowserViewport },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum BrowserNavKey {
    ArrowDown,
    ArrowUp,
    ArrowLeft,
    ArrowRight,
    Enter,
    Escape,
    Tab,
    Space,
    Backspace,
}

pub const MAX_BROWSER_DRAG_POINTS: usize = 64;

/// CDP input mutation command bound to the caller's latest displayed [`FrameId`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserInputAction {
    Drag {
        frame_id: FrameId,
        points: Vec<ImagePoint>,
    },
    Click {
        frame_id: FrameId,
        point: ImagePoint,
    },
    /// Plain, non-sensitive text insertion into a focused text/search control.
    /// Host re-validates and fails closed on sensitive inputs or credential patterns.
    InsertText { frame_id: FrameId, text: String },
    Scroll {
        frame_id: FrameId,
        point: ImagePoint,
        delta_x: i32,
        delta_y: i32,
    },
    KeyPress {
        frame_id: FrameId,
        key: BrowserNavKey,
    },
}

/// Streamed lifecycle, frame-summary, and teardown status update for a managed browser session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct BrowserStatusEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screencast_active: Option<bool>,
    pub session_id: SessionId,
    pub state: BrowserSessionLifecycleState,
    pub latest_frame: Option<BrowserFrameSummary>,
    pub cleanup: Option<ProcessCleanupStatus>,
    pub reason: Option<String>,
    pub updated_at_ms: SafeU64,
}

const fn default_human_confirm_required() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct PickedElement {
    #[serde(default)]
    pub trust: ContentTrust,
    pub frame_id: FrameId,
    pub document_epoch: SafeU64,
    pub css_selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_locator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
    pub tag: String,
    pub bbox: ViewportBbox,
    #[serde(default)]
    pub attributes: Vec<BrowserAttributePair>,
    #[serde(default)]
    pub computed_styles: Vec<BrowserAttributePair>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_sheet_id: Option<String>,
    #[serde(default = "default_human_confirm_required")]
    pub requires_human_confirmation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CssStyleMutation {
    pub ref_index: u8,
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style_sheet_id: Option<String>,
    pub property: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CssDiffEntry {
    pub ref_index: u8,
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hint: Option<String>,
    pub property: String,
    pub before: String,
    pub after: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct CssDiffPatch {
    #[serde(default)]
    pub trust: ContentTrust,
    pub document_epoch: SafeU64,
    #[serde(default)]
    pub entries: Vec<CssDiffEntry>,
    #[serde(default)]
    pub inline_style_fallback: bool,
    #[serde(default = "default_human_confirm_required")]
    pub requires_human_confirmation: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CssRevertTarget {
    Single { ref_index: u8, property: String },
    Element { ref_index: u8 },
    All,
}
