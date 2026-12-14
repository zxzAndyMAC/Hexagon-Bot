use crate::{
    Result, invalid, unavailable,
    wire::{self, Peer},
};
use hex_protocol::{ClientFrame, CommandRequest, ErrorCode, ProtocolError, RequestId, ServerFrame};
use std::time::{Duration, Instant};
use tokio::time::{timeout, timeout_at};
pub const BUDGET: Duration = Duration::from_millis(200);

pub fn urgent(frame: &ClientFrame) -> bool {
    matches!(
        frame,
        ClientFrame::Command {
            command: CommandRequest::EmergencyStopCua { .. },
            ..
        }
    )
}

fn expired() -> ProtocolError {
    ProtocolError::new(
        ErrorCode::BackendUnavailable,
        "Emergency dispatch deadline expired",
    )
}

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
        self.call_at(peer, frame, Instant::now()).await
    }

    pub async fn call_at(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        started: Instant,
    ) -> Result<ServerFrame> {
        let id = self.validate(frame)?;
        let mut io = if urgent(frame) {
            let deadline = started + BUDGET;
            if Instant::now() >= deadline {
                return Err(expired());
            }
            let io = timeout_at(deadline.into(), peer.connect())
                .await
                .map_err(|_| expired())??;
            // No timer-driven retry. A partial frame cannot be dispatched as a command.
            let data = wire::encode(frame)?;
            let mut rest = data.as_slice();
            while !rest.is_empty() {
                timeout_at(deadline.into(), io.writable())
                    .await
                    .map_err(|_| expired())?
                    .map_err(|_| unavailable())?;
                if Instant::now() >= deadline {
                    return Err(expired());
                }
                match io.try_write(rest) {
                    Ok(0) => return Err(unavailable()),
                    Ok(n) => rest = &rest[n..],
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Err(_) => return Err(unconfirmed()),
                }
            }
            if Instant::now() > deadline {
                return Err(unconfirmed());
            }
            io
        } else {
            let mut io = peer.connect().await?;
            if let Err(e) = wire::send(&mut io, frame).await {
                return if matches!(self, Self::Command) && e.code != ErrorCode::InvalidFrame {
                    Err(unconfirmed())
                } else {
                    Err(e)
                };
            }
            io
        };
        let result = timeout(wire::LIMIT, wire::receive(&mut io))
            .await
            .map_err(|_| unavailable())
            .and_then(|r| r);
        match result {
            Ok(reply) => match (&reply, frame) {
                (
                    ServerFrame::QueryResult { request_id, result },
                    ClientFrame::Query { query, .. },
                ) if request_id == id && crate::pair::query(query, result) => Ok(reply),
                (
                    ServerFrame::CommandAck { request_id, result },
                    ClientFrame::Command { command, .. },
                ) if request_id == id && crate::pair::command(command, result) => Ok(reply),
                (
                    ServerFrame::Error {
                        request_id: Some(r),
                        subscription_id: None,
                        error,
                    },
                    _,
                ) if r == id => Err(error.clone()),
                _ if matches!(self, Self::Command) => Err(unconfirmed()),
                _ => Err(invalid()),
            },
            Err(e) if matches!(self, Self::Command) && e.code != ErrorCode::Unsupported => {
                Err(unconfirmed())
            }
            Err(e) => Err(e),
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
