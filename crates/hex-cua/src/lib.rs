#![forbid(unsafe_code)]

//! Non-preemptive CUA. The original D12 readiness seam never grants write authority.

use hex_core::SessionId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CuaError {
    Unsupported,
}

pub trait CuaBackend {
    fn backend_name(&self) -> &'static str;
    fn check_ready(&self, session_id: &SessionId) -> Result<(), CuaError>;
}

pub mod fake;
mod lease;
#[cfg(target_os = "macos")]
mod macos;
mod policy;

pub use lease::*;
#[cfg(target_os = "macos")]
pub use macos::ControlledApp;
pub use policy::*;

#[cfg(test)]
mod tests;

/// Legacy D12 readiness is session admission only. It never skips fresh AX
/// checks or transfers the guard to another session.
impl CuaBackend for Controller {
    fn backend_name(&self) -> &'static str {
        "hex-cua"
    }
    fn check_ready(&self, session_id: &SessionId) -> Result<(), CuaError> {
        let view = self.snapshot();
        if view.phase == Phase::Running && view.key.is_some_and(|key| key.session == *session_id) {
            Ok(())
        } else {
            Err(CuaError::Unsupported)
        }
    }
}
