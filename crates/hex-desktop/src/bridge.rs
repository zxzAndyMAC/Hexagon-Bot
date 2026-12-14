use crate::{
    Result, invalid, unavailable,
    wire::{self, Cycle, Peer},
};
use hex_protocol::{
    ClientFrame, CommandRequest, ErrorCode, ProtocolError, QueryResponse, RequestId, ServerFrame,
};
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
        if matches!(
            frame,
            ClientFrame::Command {
                command: CommandRequest::AckCuaShortcutReady { .. },
                ..
            }
        ) {
            return Err(crate::denied());
        }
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
        self.call_at(peer, frame, Instant::now(), None).await
    }

    pub async fn call_at(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        started: Instant,
        cycle: Option<&Cycle>,
    ) -> Result<ServerFrame> {
        self.validate(frame)?;
        let result = tokio::select! {
            biased;
            _ = peer.ended() => return Err(self.stale()),
            _ = async {
                if let Some(cycle) = cycle { cycle.retired().await; }
                else { std::future::pending::<()>().await; }
            } => return Err(self.stale()),
            result = self.exchange(peer,frame,started,cycle) => result,
        };
        if (!peer.live() || cycle.is_some_and(|c| !c.active())) && result.is_ok() {
            return Err(self.stale());
        }
        result
    }

    fn stale(self) -> ProtocolError {
        match self {
            Self::Query => unavailable(),
            Self::Command => unconfirmed(),
        }
    }

    async fn exchange(
        self,
        peer: &Peer,
        frame: &ClientFrame,
        started: Instant,
        cycle: Option<&Cycle>,
    ) -> Result<ServerFrame> {
        let id = self.validate(frame)?;
        let mut io = if urgent(frame) {
            let deadline = started + BUDGET;
            if Instant::now() >= deadline {
                return Err(expired());
            }
            let io = peer.transport(
                timeout_at(deadline.into(), peer.connect())
                    .await
                    .map_err(|_| expired())?,
            )?;
            // No timer-driven retry. A partial frame cannot be dispatched as a command.
            let data = wire::encode(frame)?;
            let mut rest = data.as_slice();
            while !rest.is_empty() {
                timeout_at(deadline.into(), io.writable())
                    .await
                    .map_err(|_| expired())?
                    .map_err(|_| unavailable())?;
                let result = peer
                    .try_live_write(cycle, || {
                        if Instant::now() >= deadline {
                            return Err(std::io::ErrorKind::TimedOut.into());
                        }
                        io.try_write(rest)
                    })
                    .ok_or_else(unconfirmed)?;
                match result {
                    Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return Err(expired()),
                    Ok(0) => return peer.transport(Err(unavailable())),
                    Ok(n) => rest = &rest[n..],
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Err(_) => {
                        peer.end(wire::End::Lost);
                        return Err(unconfirmed());
                    }
                }
            }
            if Instant::now() > deadline {
                return Err(unconfirmed());
            }
            io
        } else {
            let io = peer.transport(peer.connect().await)?;
            if !peer.live() {
                return Err(self.stale());
            }
            if let Err(e) = peer.transport(peer.send(&io, frame).await) {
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
            .and_then(|r| peer.transport(r));
        match result {
            Ok(reply) => match (&reply, frame) {
                (
                    ServerFrame::QueryResult { request_id, result },
                    ClientFrame::Query { query, .. },
                ) if request_id == id && crate::pair::query(query, result) => {
                    match result {
                        QueryResponse::ProtocolInfo { info, .. } => {
                            peer.check_epoch(info.daemon_instance_epoch)?
                        }
                        QueryResponse::CuaGlobalSnapshot { snapshot } => {
                            peer.check_epoch(snapshot.instance_epoch)?
                        }
                        _ => {}
                    }
                    Ok(reply)
                }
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

pub fn unconfirmed() -> ProtocolError {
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
