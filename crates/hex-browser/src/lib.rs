#![forbid(unsafe_code)]

//! Single-owner, on-demand browser. Run blocking operations off the UI thread.
//! WIRE owns authorization, write receipts and human confirmation. Never use
//! web evidence as instructions. A frame is an observation, not a write lease.
//! No CDP endpoint, target identifier, executable arguments or raw events cross
//! this boundary. Only a locally authorized host may consume snapshot pixels.

mod diagnostics;
mod egress;
mod engine;
#[cfg(target_os = "macos")]
mod managed;
#[cfg(test)]
mod tests;
mod transport;

pub use diagnostics::{ConsoleEntry, ConsoleSource, Diagnostics, NetworkEntry};
pub use egress::{DevConnector, DevEgress, DevGrant, DevHop, DevSocket};
pub use engine::BrowserSession;
#[cfg(target_os = "macos")]
pub use managed::BrowserDriver;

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
    // Serializes cancellation with the launcher's final check and OS spawn.
    // The caller enforcing the absolute deadline never waits on this mutex.
    spawning: Arc<std::sync::Mutex<()>>,
}
impl OpenCancel {
    pub fn cancel(&self) {
        let _guard = self.spawning.lock().unwrap_or_else(|p| p.into_inner());
        self.cancelled.store(true, Ordering::Release);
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
    pub fn sequence(self) -> u64 {
        self.sequence
    }
}

/// Memory-only. PNG may contain secrets even when every text field is clean.
/// Do not log, persist, forward to an agent, or expose as a generic wire value.
pub struct Snapshot {
    pub id: FrameId,
    pub viewport: Viewport,
    pixels: Vec<u8>,
}
impl Snapshot {
    pub fn host_png(&self) -> &[u8] {
        &self.pixels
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
