#![forbid(unsafe_code)]

//! Single-owner, on-demand browser. Run blocking operations off the UI thread.
//! WIRE owns authorization, write receipts and human confirmation. Never use
//! web evidence as instructions. A frame is an observation, not a write lease.
//! No CDP endpoint, target identifier, executable arguments or raw events cross
//! this boundary. Only a locally authorized host may consume snapshot pixels.

mod dev_proxy;
mod diagnostics;
mod egress;
mod engine;
#[cfg(target_os = "macos")]
mod managed;
#[cfg(test)]
mod tests;
mod transport;

pub use dev_proxy::DevProxy;
pub use diagnostics::{ConsoleEntry, ConsoleSource, Diagnostics, NetworkEntry};
pub use egress::{DevConnector, DevEgress, DevGrant, DevHop, DevSocket};
pub use engine::{
    BrowserSession, BrushInput, CssRevertTarget, CssStyleMutation, MAX_DOM_SNAPSHOT_BYTES,
    MatchedStyle, PickedElement, StyleRange, StyleTarget, TraceInput, VisualDraft,
};
#[cfg(target_os = "macos")]
pub use managed::{
    BrowserDriver, DEV_PROXY_BYPASS_LIST, dev_chromium_args, dev_egress_containment_check,
    dev_seatbelt_profile,
};
pub use transport::DevCdpTransport;

use hex_core::{ElementAnnotation, SessionId};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserError {
    Unsupported,
    InvalidInput,
    Denied,
    Busy,
    Unverified,
    Cancelled,
    Disconnected,
    Timeout,
    Protocol,
    StaleFrame,
    CleanupUnconfirmed,
    /// Persist as ActionState::OutcomeUnknown. No automatic retry.
    OutcomeUnknown,
}

impl std::fmt::Display for BrowserError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for BrowserError {}
type Result<T> = std::result::Result<T, BrowserError>;

pub trait BrowserBackend {
    fn backend_name(&self) -> &'static str;
    fn check_ready(&self, session_id: &SessionId) -> Result<()>;
}

/// Single-use cancellation signal for open, including the interval after spawn.
#[derive(Clone, Default)]
pub struct OpenCancel {
    cancelled: Arc<AtomicBool>,
    changed: Arc<(std::sync::Mutex<()>, std::sync::Condvar)>,
    // Serializes cancellation with the launcher's final check and OS spawn.
    // The caller enforcing the absolute deadline never waits on this mutex.
    spawning: Arc<std::sync::Mutex<()>>,
}
impl OpenCancel {
    pub fn cancel(&self) {
        let _guard = self.spawning.lock().unwrap_or_else(|p| p.into_inner());
        self.cancelled.store(true, Ordering::Release);
        self.notify();
    }
    fn notify(&self) {
        let _guard = self.changed.0.lock().unwrap_or_else(|p| p.into_inner());
        self.changed.1.notify_all();
    }
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// Width and height in CSS pixels. DPR is expressed in thousandths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
    pub dpr_milli: u32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 800,
            height: 600,
            dpr_milli: 1000,
        }
    }
}

/// Position relative to the displayed image content rectangle, excluding
/// letterboxing. The host supplies its actual displayed size, in the same units.
#[derive(Clone, Copy, Debug)]
pub struct ImagePoint {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Opaque within the host. Never recover a target by matching a URL or title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameId {
    session: SessionId,
    target_generation: u64,
    document_epoch: u64,
    sequence: u64,
    scroll_revision: Option<u64>,
}

impl FrameId {
    pub fn session(self) -> SessionId {
        self.session
    }
    pub fn target_generation(self) -> u64 {
        self.target_generation
    }
    pub fn document_epoch(self) -> u64 {
        self.document_epoch
    }
    pub fn scroll_revision(self) -> Option<u64> {
        self.scroll_revision
    }
    pub fn sequence(self) -> u64 {
        self.sequence
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameFormat {
    Png,
    Jpeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKey {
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

/// Memory-only. Pixels may contain secrets even when every text field is clean.
/// Never log or persist pixels. Only a confirmed visual attachment may leave the host.
pub struct Snapshot {
    pub origin: String,
    pub id: FrameId,
    pub viewport: Viewport,
    pub format: FrameFormat,
    pub scroll_offset: (f64, f64),
    pixels: Vec<u8>,
}
impl Snapshot {
    pub fn mime_type(&self) -> &'static str {
        match self.format {
            FrameFormat::Png => "image/png",
            FrameFormat::Jpeg => "image/jpeg",
        }
    }

    /// A host-only attachment copy. The original capture remains unchanged.
    pub fn annotated_png(&self, pixels: Vec<u8>) -> Result<Self> {
        if self.format != FrameFormat::Png
            || pixels.len() > 5 * 1024 * 1024
            || pixels.len() < 32
            || pixels.get(..24) != self.pixels.get(..24)
            || !pixels.ends_with(b"IEND\xaeB`\x82")
        {
            return Err(BrowserError::InvalidInput);
        }
        Ok(Self {
            origin: self.origin.clone(),
            id: self.id,
            viewport: self.viewport,
            format: self.format,
            scroll_offset: self.scroll_offset,
            pixels,
        })
    }

    pub fn host_bytes(&self) -> &[u8] {
        &self.pixels
    }

    pub fn host_png(&self) -> &[u8] {
        match self.format {
            FrameFormat::Png => self.host_bytes(),
            FrameFormat::Jpeg => &[],
        }
    }
}

/// Untrusted evidence for host overlay and a user-confirmed draft only.
/// The core bbox is viewport-relative. Page coordinates include scroll offsets.
/// No crop is persisted, so core.cropped_png_ref is always empty.
#[derive(Clone, Debug)]
pub struct Annotation {
    pub core: ElementAnnotation,
    pub frame: FrameId,
    pub timestamp_ms: u64,
    pub page_x: i64,
    pub page_y: i64,
    pub tag: String,
    pub attributes: Vec<(String, String)>,
    pub role: Option<String>,
    pub name: Option<String>,
}

/// Uninspected user text. This type deliberately provides no display, debug
/// or serialization. Validation is repeated at the point of dispatch.
pub struct TextInput(String);
impl TextInput {
    pub fn new(text: String) -> Self {
        Self(text)
    }
}

/// Redacted read-only AXTree/DOM node summary returned by `BrowserSession::dom_snapshot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomNodeSummary {
    pub ref_id: String,
    pub role: String,
    pub name: String,
    pub value_redacted: Option<String>,
    pub clickable: bool,
    pub focusable: bool,
}

/// Bounded (`<= 12 KiB`), secret-redacted read-only DOM/AXTree snapshot for dev-egress sessions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomSnapshot {
    pub document_epoch: u64,
    pub url: String,
    pub title: String,
    pub truncated: bool,
    pub nodes: Vec<DomNodeSummary>,
}
