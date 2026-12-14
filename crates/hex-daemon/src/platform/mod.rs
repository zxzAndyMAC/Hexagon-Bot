use hex_agent::AgentError;
use hex_browser::BrowserError;
use hex_cua::CuaError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Agent(AgentError),
    Browser(BrowserError),
    Cua(CuaError),
}

mod discovery;
pub use discovery::*;
mod process;
use crate::auth::{AuthGate, Authorized, Op, Session};
pub use process::*;
use uuid::Uuid;
pub struct Host<'a> {
    gate: &'a AuthGate,
    session: &'a Session,
}
impl<'a> Host<'a> {
    pub fn new(gate: &'a AuthGate, session: &'a Session) -> Self {
        Self { gate, session }
    }
}
pub type Permit = Authorized<Uuid, Op>;
mod guide;
pub use guide::*;
mod secrets;
pub use secrets::*;
