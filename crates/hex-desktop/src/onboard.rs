//! Narrow translation of hex-daemon's connection-private bootstrap requests.
//! No credential bytes, install source, executable path or general private
//! request is accepted from a WebView.
use crate::{
    Result,
    bridge::{self, unconfirmed},
    busy, denied, invalid, unavailable,
    wire::{self, Peer},
};
use hex_protocol::{
    BackendId, ClientFrame, CommandRequest as C, CredentialHandleId, ErrorCode, GuideAction,
    InstallationState, ProtocolError, QueryRequest, QueryResponse, ServerFrame,
};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::{net::UnixStream, sync::oneshot, time::timeout};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize, PartialEq, Eq, Copy, Clone)]
enum Agent {
    Codex,
    Claude,
    OpenCode,
    Devin,
    Agy,
    Gemini,
}

#[derive(Serialize, Deserialize)]
struct Pin {
    fingerprint: [u8; 32],
    agent: Agent,
    profile: BackendId,
    adapter: u32,
}

#[derive(Serialize)]
enum Request<'a> {
    Inspect(Agent, &'a BackendId, bool),
    Bind(&'a BackendId, Pin),
    Enrollment(&'a BackendId),
    ReadGuide,
    WriteGuide,
    CloseGuide,
}

#[derive(Deserialize)]
enum Reply {
    Candidates(serde::de::IgnoredAny, Vec<Pin>),
    Enrollment(CredentialHandleId, String),
    Ok,
    Rejected,
    Pending,
    GuideEof,
    GuideError,
}

async fn request(peer: &Peer, io: &mut UnixStream, req: Request<'_>) -> Result<Reply> {
    peer.send_value(io, &req).await?;
    response(io).await
}

async fn response(io: &mut UnixStream) -> Result<Reply> {
    serde_json::from_slice(&wire::read(io).await?).map_err(|_| invalid())
}

pub(crate) fn unsupported() -> ProtocolError {
    ProtocolError::new(ErrorCode::Unsupported, "Native guide unavailable")
}

// Only the daemon chooses candidates. Match its signed digest and profile,
// including when the user has already disambiguated a binary in the UI.
async fn inspect(peer: &Peer, io: &mut UnixStream, id: &BackendId) -> Result<()> {
    let request_id: hex_protocol::RequestId = uuid::Uuid::now_v7().to_string().into();
    peer.send_value(
        io,
        &ClientFrame::Query {
            request_id: request_id.clone(),
            query: QueryRequest::ListBackends { kind_filter: None },
        },
    )
    .await?;
    let ServerFrame::QueryResult {
        request_id: echo,
        result: QueryResponse::BackendList { backends },
    } = wire::receive(io).await?
    else {
        return Err(invalid());
    };
    if echo != request_id {
        return Err(invalid());
    }
    let backend = backends
        .into_iter()
        .find(|b| b.host_id.is_local() && b.backend_id == *id)
        .ok_or_else(unsupported)?;
    let agent = match backend.display_name.as_str() {
        "codex" => Agent::Codex,
        "claude" => Agent::Claude,
        "opencode" => Agent::OpenCode,
        "devin" => Agent::Devin,
        "agy" => Agent::Agy,
        "gemini" => Agent::Gemini,
        _ => return Err(unsupported()),
    };
    let InstallationState::Available {
        binary_fingerprint: Some(digest),
        ..
    } = backend.orthogonal.installation
    else {
        return Err(unsupported());
    };
    let Reply::Candidates(_, pins) = request(peer, io, Request::Inspect(agent, id, true)).await?
    else {
        return Err(denied());
    };
    let mut candidates = pins.into_iter().filter(|p| {
        p.profile == *id
            && p.agent == agent
            && p.fingerprint
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
                == digest.as_str()
    });
    let pin = candidates.next().ok_or_else(denied)?;
    if candidates.next().is_some() {
        return Err(denied());
    }
    match request(peer, io, Request::Bind(id, pin)).await? {
        Reply::Ok => Ok(()),
        _ => Err(denied()),
    }
}

pub(crate) async fn prepare(peer: &Peer, io: &mut UnixStream, frame: &ClientFrame) -> Result<()> {
    let ClientFrame::Command { command, .. } = frame else {
        return Ok(());
    };
    timeout(wire::LIMIT, async {
        match command {
            C::GuideBackend {
                backend_id,
                action: GuideAction::StartPtyLogin,
            } => inspect(peer, io, backend_id).await,
            C::BindBackendCredential {
                backend_id,
                credential_handle_id,
                redacted_fingerprint,
            } => match request(peer, io, Request::Enrollment(backend_id)).await? {
                Reply::Enrollment(handle, label)
                    if handle == *credential_handle_id && label == *redacted_fingerprint =>
                {
                    Ok(())
                }
                _ => Err(denied()),
            },
            _ => Ok(()),
        }
    })
    .await
    .map_err(|_| unavailable())?
}

/// Only a native consumer can own this conversation. No renderer input,
/// output, token or exposed channel can be used to attach to a guide.
pub trait Consumer: Send + 'static {
    fn consume(self, guide: &mut Guide<'_>) -> impl Future<Output = Result<()>> + Send;
}

pub enum Read {
    Pending,
    Data(Zeroizing<Vec<u8>>),
    Eof,
}

/// Keep cleanup alive even if the waiting caller drops its future. An
/// interrupted partial frame instead closes the transport via Lease::drop.
pub async fn login(peer: Arc<Peer>, backend_id: BackendId, consumer: impl Consumer) -> Result<()> {
    let (mut done, wait) = oneshot::channel();
    drop(tokio::spawn(async move {
        let result = async {
            let _owner = peer.links.guide_owner.try_lock().map_err(|_| busy())?;
            if done.is_closed() {
                return Err(cancelled());
            }
            bridge::open_guide(&peer, backend_id).await?;
            supervise(
                &peer,
                consumer,
                &mut done,
                tokio::time::sleep(Duration::from_secs(300)),
            )
            .await
        }
        .await;
        let _ = done.send(result);
    }));
    wait.await.map_err(|_| unconfirmed())?
}

fn cancelled() -> ProtocolError {
    ProtocolError::new(ErrorCode::UserCancelled, "Native guide cancelled")
}

// If a native consumer panics or its supervisor is aborted, never return
// the still-owned PTY to the pool. The daemon reaps on socket disconnect.
struct Cleanup<'a>(Option<&'a Peer>);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        if let Some(peer) = self.0 {
            peer.end(wire::End::Lost);
        }
    }
}

pub(crate) async fn supervise(
    peer: &Peer,
    consumer: impl Consumer,
    done: &mut oneshot::Sender<Result<()>>,
    deadline: impl Future<Output = ()>,
) -> Result<()> {
    let mut cleanup = Cleanup(Some(peer));
    let mut guide = Guide {
        peer,
        write_pending: false,
    };
    let result = tokio::select! {
        biased;
        _ = done.closed() => Err(cancelled()),
        _ = deadline => Err(unavailable()),
        result = consumer.consume(&mut guide) => result,
        _ = peer.ended() => Err(unavailable()),
    };
    // The consumer can be dropped mid-write by the overall deadline or
    // caller cancellation. Never send CloseGuide into a partial exchange.
    if guide.write_pending {
        return Err(unconfirmed());
    }
    // A reusable socket must not retain an unconfirmed guide.
    if peer.live() {
        guide.control(None).await?;
        cleanup.0 = None;
    }
    if result.is_ok() && !peer.live() {
        return Err(unconfirmed());
    }
    result
}

pub struct Guide<'a> {
    peer: &'a Peer,
    write_pending: bool,
}
impl Guide<'_> {
    #[cfg(test)]
    pub(crate) fn fixture(peer: &Peer) -> Guide<'_> {
        Guide {
            peer,
            write_pending: false,
        }
    }

    pub async fn read(&mut self) -> Result<Read> {
        let mut link = self.peer.guide_link().await?;
        let exchange = async {
            let reply = request(self.peer, &mut link.io, Request::ReadGuide).await?;
            let result = match reply {
                Reply::Pending => Ok(Read::Pending),
                Reply::Ok => {
                    let data = Zeroizing::new(wire::read(&mut link.io).await?);
                    if data.len() > 4096 {
                        return Err(invalid());
                    }
                    Ok(Read::Data(data))
                }
                Reply::GuideEof => Ok(Read::Eof),
                Reply::GuideError => {
                    Err(ProtocolError::new(ErrorCode::Internal, "Guide I/O failed"))
                }
                Reply::Rejected => Err(denied()),
                _ => return Err(invalid()),
            };
            Ok(result)
        };
        let result = tokio::select! {
            biased;
            _ = self.peer.ended() => return Err(unavailable()),
            value = timeout(wire::LIMIT, exchange) => value.map_err(|_| unavailable())??,
        };
        link.park();
        if !self.peer.live() {
            return Err(unavailable());
        }
        result
    }

    pub async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if !(1..=4096).contains(&bytes.len()) {
            return Err(invalid());
        }
        self.control(Some(bytes)).await
    }

    pub(crate) async fn control(&mut self, bytes: Option<&[u8]>) -> Result<()> {
        let mut link = self.peer.guide_link().await?;
        let exchange = async {
            if let Some(input) = bytes {
                let header = wire::encode(&Request::WriteGuide)?;
                self.peer
                    .send_tracked(&link.io, &header, &mut self.write_pending, &|| true)
                    .await?;
                let mut data = Zeroizing::new((input.len() as u32).to_be_bytes().to_vec());
                data.extend_from_slice(input);
                self.peer.send_bytes(&link.io, &data).await?;
                response(&mut link.io).await
            } else {
                request(self.peer, &mut link.io, Request::CloseGuide).await
            }
        };
        let reply = tokio::select! {
            biased;
            _ = self.peer.ended() => Err(unavailable()),
            value = timeout(wire::LIMIT, exchange) =>
                value.unwrap_or_else(|_| Err(unavailable())),
        };
        let result = match reply {
            Ok(Reply::Ok) => Ok(()),
            Ok(Reply::Rejected) => Err(denied()),
            _ if bytes.is_some() && !self.write_pending => return Err(unavailable()),
            _ => return Err(unconfirmed()),
        };
        link.park();
        if !self.peer.live() {
            return Err(unconfirmed());
        }
        self.write_pending = false;
        result
    }
}
