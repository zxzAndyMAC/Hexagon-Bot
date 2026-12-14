use crate::{
    Result, invalid, unavailable,
    wire::{self, Peer},
};
use hex_protocol::{
    ClientFrame, CommandRequest, CommandResponse, CuaRunState, ErrorCode, ProtocolError, RequestId,
    ServerFrame,
};
use tokio::time::timeout;

#[derive(Clone, Copy)]
pub enum Lane {
    Query,
    Command,
}

impl Lane {
    pub fn validate(self, frame: &ClientFrame) -> Result<&RequestId> {
        match (self, frame) {
            (Self::Query, ClientFrame::Query { request_id, .. })
            | (Self::Command, ClientFrame::Command { request_id, .. })
                if !request_id.as_str().is_empty() =>
            {
                Ok(request_id)
            }
            _ => Err(invalid()),
        }
    }

    // No pooling, queuing, or retry. A broken write may have reached the daemon.
    pub async fn call(self, peer: &Peer, frame: &ClientFrame) -> Result<ServerFrame> {
        let id = self.validate(frame)?;
        let mut io = peer.connect().await?;
        let response = async {
            wire::send(&mut io, frame).await?;
            wire::receive(&mut io).await
        };
        let result = timeout(wire::LIMIT, response)
            .await
            .map_err(|_| unavailable())
            .and_then(|r| r);
        let reply = match result {
            Err(e) if matches!(self, Self::Command) && e.code != ErrorCode::Unsupported => {
                return Err(unconfirmed());
            }
            other => other?,
        };
        match (&reply, self) {
            (ServerFrame::QueryResult { request_id, .. }, Self::Query) if request_id == id => {
                Ok(reply)
            }
            (ServerFrame::CommandAck { request_id, result }, Self::Command) if request_id == id => {
                if matches!(
                    frame,
                    ClientFrame::Command {
                        command: CommandRequest::EmergencyStopCua { .. },
                        ..
                    }
                ) {
                    match result {
                        CommandResponse::CuaEmergencyStopped { ack }
                            if !matches!(ack.state, CuaRunState::RunningBackground) => {}
                        _ => return Err(unconfirmed()),
                    }
                }
                Ok(reply)
            }
            (
                ServerFrame::Error {
                    request_id: Some(request_id),
                    subscription_id: None,
                    error,
                },
                _,
            ) if request_id == id => Err(error.clone()),
            (_, Self::Command) => Err(unconfirmed()),
            _ => Err(invalid()),
        }
    }
}

fn unconfirmed() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::UnknownSideEffectInFlight,
        "Command outcome unconfirmed",
    )
}

pub fn emergency() -> ClientFrame {
    ClientFrame::Command {
        request_id: RequestId::new(uuid::Uuid::now_v7().to_string()),
        command: CommandRequest::EmergencyStopCua { session_id: None },
    }
}

pub fn error_frame(request: &ClientFrame, error: ProtocolError) -> ServerFrame {
    ServerFrame::Error {
        request_id: Lane::Command.validate(request).ok().cloned(),
        subscription_id: None,
        error,
    }
}
