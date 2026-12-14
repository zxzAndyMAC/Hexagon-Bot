//! Narrow translation of hex-daemon's connection-private bootstrap requests.
//! No credential bytes, install source, executable path or general private
//! request is accepted from a WebView.
use crate::{
    Result, denied, invalid, unavailable,
    wire::{self, Peer},
};
use hex_protocol::{
    BackendId, ClientFrame, CommandRequest as C, CredentialHandleId, ErrorCode, GuideAction,
    InstallationState, ProtocolError, QueryRequest, QueryResponse, ServerFrame,
};
use serde::{Deserialize, Serialize};
use tokio::{net::UnixStream, time::timeout};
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

fn unsupported() -> ProtocolError {
    ProtocolError::new(ErrorCode::Unsupported, "Native guide unavailable")
}

// Only the daemon chooses candidates. Match its signed digest and profile,
// including when the user has already disambiguated a binary in the UI.
async fn inspect(peer: &Peer, io: &mut UnixStream, id: &BackendId) -> Result<()> {
    let request_id: hex_protocol::RequestId = uuid::Uuid::now_v7().to_string().into();
    peer.send(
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

// Native-only guide I/O. The session reference in the public reply cannot
// open a guide on a different socket. Return one bounded volatile chunk.
pub struct Guide<'a> {
    peer: &'a Peer,
}
impl<'a> Guide<'a> {
    pub fn new(peer: &'a Peer) -> Self {
        Self { peer }
    }
    pub async fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let mut link = self.peer.guide_link().await?;
        let result = timeout(wire::LIMIT, async {
            match request(self.peer, &mut link.io, Request::ReadGuide).await? {
                Reply::Pending => Ok(None),
                Reply::Ok => {
                    let data = Zeroizing::new(wire::read(&mut link.io).await?);
                    if data.len() > 4096 {
                        return Err(invalid());
                    }
                    Ok(Some(data))
                }
                Reply::GuideEof | Reply::GuideError | Reply::Rejected => Err(unsupported()),
                _ => Err(invalid()),
            }
        })
        .await
        .map_err(|_| unavailable())?;
        if result.is_ok() || matches!(&result, Err(e) if e.code == ErrorCode::Unsupported) {
            link.park();
        }
        result
    }
    pub async fn write(&self, bytes: &[u8]) -> Result<()> {
        if !(1..=4096).contains(&bytes.len()) {
            return Err(invalid());
        }
        self.control(Some(bytes)).await
    }
    pub async fn close(&self) -> Result<()> {
        self.control(None).await
    }
    async fn control(&self, bytes: Option<&[u8]>) -> Result<()> {
        let mut link = self.peer.guide_link().await?;
        let result = timeout(wire::LIMIT, async {
            if let Some(input) = bytes {
                self.peer.send_value(&link.io, &Request::WriteGuide).await?;
                let mut data = Zeroizing::new((input.len() as u32).to_be_bytes().to_vec());
                data.extend_from_slice(input);
                self.peer.send_bytes(&link.io, &data).await?;
                response(&mut link.io).await
            } else {
                request(self.peer, &mut link.io, Request::CloseGuide).await
            }
        })
        .await
        .map_err(|_| crate::bridge::unconfirmed())?
        .map_err(|_| crate::bridge::unconfirmed())?;
        match result {
            Reply::Ok => {
                link.park();
                Ok(())
            }
            Reply::Rejected => {
                link.park();
                Err(denied())
            }
            _ => Err(crate::bridge::unconfirmed()),
        }
    }
}
