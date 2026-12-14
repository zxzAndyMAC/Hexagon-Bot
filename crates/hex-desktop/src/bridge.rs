use crate::{
    Result, invalid, unavailable,
    wire::{self, Cycle, Peer},
};
use hex_protocol::{
    ClientFrame, CommandRequest, CommandResponse, ErrorCode, ProtocolError, QueryRequest,
    QueryResponse, RequestId, ServerFrame, WorkspaceScope,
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
                command: CommandRequest::AckCuaShortcutReady { .. }
                    | CommandRequest::BindWorkspacePath { .. },
                ..
            }
        ) {
            return Err(crate::denied());
        }
        // A WebView cannot own the private PTY or guarantee its cleanup.
        if matches!(
            frame,
            ClientFrame::Command {
                command: CommandRequest::GuideBackend {
                    action: hex_protocol::GuideAction::StartPtyLogin,
                    ..
                },
                ..
            }
        ) {
            return Err(crate::onboard::unsupported());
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

    // No write queue or retry. A broken write may have reached the daemon.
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
        let id = self.validate(frame)?;
        let result = tokio::select! {
            biased;
            _ = peer.ended() => return Err(self.stale()),
            _ = async {
                if let Some(cycle) = cycle { cycle.retired().await; }
                else { std::future::pending::<()>().await; }
            } => return Err(self.stale()),
            result = self.exchange(peer,frame,id,started,cycle) => result,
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
        id: &RequestId,
        started: Instant,
        cycle: Option<&Cycle>,
    ) -> Result<ServerFrame> {
        let mut lease;
        let mut stop;
        let io = if urgent(frame) {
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
            stop = io;
            lease = None;
            &mut stop
        } else {
            let mut link = peer.lease(frame).await?;
            if matches!(
                frame,
                ClientFrame::Command {
                    command: CommandRequest::BindWorkspacePath { .. },
                    ..
                }
            ) {
                let (_, epoch) = crate::host::ping_on(&mut link.io).await?;
                peer.check_epoch(epoch)?;
            }
            if let Err(e) = crate::onboard::prepare(peer, &mut link.io, frame).await {
                if matches!(e.code, ErrorCode::Unsupported | ErrorCode::Unauthorized) {
                    link.park();
                }
                return Err(e);
            }
            if !peer.live() {
                return Err(self.stale());
            }
            if let Err(e) = peer.transport(peer.send(&link.io, frame).await) {
                if e.code == ErrorCode::InvalidFrame {
                    link.park();
                }
                return if matches!(self, Self::Command) && e.code != ErrorCode::InvalidFrame {
                    Err(unconfirmed())
                } else {
                    Err(e)
                };
            }
            lease = Some(link);
            &mut lease.as_mut().ok_or_else(unavailable)?.io
        };
        let result = timeout(wire::LIMIT, wire::receive(io))
            .await
            .map_err(|_| unavailable())
            .and_then(|r| peer.transport(r));
        let park = || {
            if let Some(link) = lease {
                link.park();
            }
        };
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
                    park();
                    Ok(reply)
                }
                (
                    ServerFrame::CommandAck { request_id, result },
                    ClientFrame::Command { command, .. },
                ) if request_id == id && crate::pair::command(command, result) => {
                    park();
                    Ok(reply)
                }
                (
                    ServerFrame::Error {
                        request_id: Some(r),
                        subscription_id: None,
                        error,
                    },
                    _,
                ) if r == id => {
                    park();
                    Err(error.clone())
                }
                _ if matches!(self, Self::Command) => Err(unconfirmed()),
                _ => Err(invalid()),
            },
            Err(e) if e.code == ErrorCode::Unsupported => {
                park();
                Err(e)
            }
            Err(_) if matches!(self, Self::Command) => Err(unconfirmed()),
            Err(e) => Err(e),
        }
    }
}

// Native callers must already own the guide and provide a consumer.
pub(crate) async fn open_guide(peer: &Peer, backend_id: hex_protocol::BackendId) -> Result<()> {
    let id = RequestId::new(uuid::Uuid::now_v7().to_string());
    let frame = ClientFrame::Command {
        request_id: id.clone(),
        command: CommandRequest::GuideBackend {
            backend_id,
            action: hex_protocol::GuideAction::StartPtyLogin,
        },
    };
    tokio::select! {
        biased;
        _ = peer.ended() => Err(unconfirmed()),
        reply = Lane::Command.exchange(peer, &frame, &id, Instant::now(), None) => {
            reply?;
            peer.live().then_some(()).ok_or_else(unconfirmed)
        }
    }
}

// This private host route alone can send a path. Ping on the very same
// socket before dispatch, then reconcile the grant against the app registry.
pub async fn bind(peer: &Peer, raw: &str) -> Result<WorkspaceScope> {
    #[cfg(hex_native_fixture)]
    record_gesture(raw)?;
    let id = RequestId::new(uuid::Uuid::now_v7().to_string());
    let frame = ClientFrame::Command {
        request_id: id.clone(),
        command: CommandRequest::BindWorkspacePath {
            raw_path: raw.into(),
        },
    };
    let reply = tokio::select! {
        biased;
        _=peer.ended()=>return Err(unconfirmed()),
        r=Lane::Command.exchange(peer,&frame,&id,Instant::now(),None)=>r?,
    };
    let ServerFrame::CommandAck {
        result: CommandResponse::WorkspaceBound { scope },
        ..
    } = reply
    else {
        return Err(unconfirmed());
    };
    verify_grant(peer, &scope)
        .await
        .map_err(|_| unconfirmed())?;
    Ok(scope)
}

pub async fn verify_grant(peer: &Peer, scope: &WorkspaceScope) -> Result<WorkspaceScope> {
    if !crate::pair::bound(scope) {
        return Err(crate::denied());
    }
    let list = ClientFrame::Query {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        query: QueryRequest::ListBoundWorkspaces,
    };
    match Lane::Query.call(peer, &list).await? {
        ServerFrame::QueryResult {
            result: QueryResponse::BoundWorkspaces { workspaces },
            ..
        } if peer.live() => workspaces
            .into_iter()
            .find(|other| crate::pair::same_scope(scope, other))
            .ok_or_else(crate::denied),
        _ => Err(crate::denied()),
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

// Only compiled into tests/embedded.py's disposable probe. Use the UUID
// parent of the selected fixture directory to correlate even a late bind.
#[cfg(hex_native_fixture)]
fn record_gesture(raw: &str) -> Result<()> {
    use std::{io::Write, path::Path};
    let marker = Path::new(raw)
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .and_then(|name| uuid::Uuid::parse_str(name).ok())
        .map_or_else(|| "unexpected".to_owned(), |id| id.to_string());
    let home = std::env::var_os("HOME").ok_or_else(unavailable)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(Path::new(&home).join("binds"))
        .and_then(|mut f| f.write_all(format!("{marker}\n").as_bytes()))
        .map_err(|_| unavailable())
}
