#![forbid(unsafe_code)]

//! Agent runtime port traits.

use hex_core::{AttemptEpoch, BotId, SessionId, TurnId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentError {
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnDispatch {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub epoch: AttemptEpoch,
}

pub trait AgentHostPort {
    fn session_exists(&self, session_id: &SessionId) -> bool;
}

pub trait AgentBackend {
    fn backend_name(&self) -> &'static str;
    fn dispatch_turn(
        &mut self,
        host: &dyn AgentHostPort,
        dispatch: &TurnDispatch,
    ) -> Result<(), AgentError>;
}
