use hex_agent::AgentError;
use hex_browser::BrowserError;
use hex_cua::CuaError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Agent(AgentError),
    Browser(BrowserError),
    Cua(CuaError),
}

pub(crate) mod direct_launch;
mod discovery;
pub use discovery::*;
pub mod model_probe;
pub mod probe;
pub mod probe_cache;
mod process;
pub mod secure_temp_dir;
mod startup;
use crate::auth::{AuthGate, Authorized, Op, Session};
pub use process::*;
pub(crate) use startup::{Phase, Startup};
use uuid::Uuid;
pub struct Host<'a> {
    pub(crate) startup: Option<&'a Startup>,
    gate: &'a AuthGate,
    session: &'a Session,
}
impl<'a> Host<'a> {
    pub fn new(gate: &'a AuthGate, session: &'a Session) -> Self {
        Self {
            gate,
            session,
            startup: None,
        }
    }
}
pub type Permit = Authorized<Uuid, Op>;
mod guide;
pub use guide::*;
mod secrets;
pub(crate) mod w3_power;
pub use secrets::*;
