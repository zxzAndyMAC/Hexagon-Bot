#![forbid(unsafe_code)]

//! Pure trait boundary for browser automation backends (D12).

use hex_core::SessionId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserError {
    Unsupported,
}

pub trait BrowserBackend {
    fn backend_name(&self) -> &'static str;
    fn check_ready(&self, session_id: &SessionId) -> Result<(), BrowserError>;
}
