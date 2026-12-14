#![forbid(unsafe_code)]

//! Pure trait boundary for desktop computer-use backends (D12).

use hex_core::SessionId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CuaError {
    Unsupported,
}

pub trait CuaBackend {
    fn backend_name(&self) -> &'static str;
    fn check_ready(&self, session_id: &SessionId) -> Result<(), CuaError>;
}
