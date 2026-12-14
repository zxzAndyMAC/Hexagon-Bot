//! Private --local-composer-v1 transport. The daemon owns authorization,
//! validation, persistence and the explicit offline template. No renderer
//! input can install a supplier or choose an executable.
use crate::{Result, invalid, unavailable, wire};
use hex_protocol::{ComposeDraftKind, DraftId};
use serde::{Deserialize, Serialize};
use std::{
    os::{fd::OwnedFd, unix::net::UnixStream as Socket},
    pin::Pin,
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, net::UnixStream, sync::mpsc, task::JoinHandle, time::timeout};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub draft_id: DraftId,
    pub kind: ComposeDraftKind,
    pub prompt: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
    Control(Control),
    Start(Job),
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    Cancel { draft_id: DraftId },
}

#[derive(Serialize)]
pub struct Member {
    pub name: String,
    pub soul: String,
}

#[derive(Serialize)]
pub struct Proposal {
    #[serde(skip)]
    pub complete: bool,
    pub members: Vec<Member>,
    pub rationale: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Serialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Delta,
    Ready,
    Failed,
    Cancelled,
}

#[derive(Serialize)]
struct Answer<'a> {
    #[serde(rename = "type")]
    stage: Stage,
    draft_id: &'a DraftId,
    #[serde(flatten)]
    proposal: Option<Proposal>,
}

// A supplier must be cancellation-safe on drop. Its channel is private to
// this job. A late result cannot acquire the next draft's identity.
type Generation = Pin<Box<dyn Future<Output = ()> + Send>>;
pub type Provider = Arc<dyn Fn(Job, mpsc::Sender<Proposal>) -> Generation + Send + Sync>;

struct Active {
    id: DraftId,
    generation: Option<Generation>,
    proposals: mpsc::Receiver<Proposal>,
    remaining: usize,
}

impl Active {
    fn start(job: Job, provider: &Provider) -> Self {
        let (tx, proposals) = mpsc::channel(2);
        Self {
            id: job.draft_id.clone(),
            generation: Some(provider(job, tx)),
            proposals,
            remaining: 128,
        }
    }
    async fn next(&mut self) -> Option<Proposal> {
        if let Some(future) = self.generation.as_mut() {
            tokio::select! {
                biased;
                proposal=self.proposals.recv()=>return proposal,
                ()=future=>self.generation=None,
            }
        }
        self.proposals.recv().await
    }
}

pub struct Port(JoinHandle<()>);
impl Drop for Port {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn pair() -> Result<(Socket, Stdio)> {
    let (parent, child) = Socket::pair().map_err(|_| unavailable())?;
    Ok((parent, Stdio::from(OwnedFd::from(child))))
}

pub async fn connect(socket: Socket, key: &wire::Secret, provider: Provider) -> Result<Port> {
    socket.set_nonblocking(true).map_err(|_| unavailable())?;
    let mut stream = UnixStream::from_std(socket).map_err(|_| unavailable())?;
    let ready =
        wire::encode(&serde_json::json!({"type":"ready","version":1,"offline_fallback":true}))?;
    stream
        .write_all(key.as_ref())
        .await
        .map_err(|_| unavailable())?;
    stream.write_all(&ready).await.map_err(|_| unavailable())?;
    Ok(Port(tokio::spawn(async move {
        // Closing the port on framing loss fails this job. The handshaken
        // fallback policy applies only to subsequent daemon requests.
        let _ = drive(stream, provider).await;
    })))
}

async fn drive(stream: UnixStream, provider: Provider) -> Result<()> {
    let (mut reader, mut writer) = stream.into_split();
    let mut active: Option<Active> = None;
    loop {
        // Keep this read alive across deltas, including a partial prefix.
        let incoming = wire::read(&mut reader);
        tokio::pin!(incoming);
        let input = loop {
            let Some(job) = active.as_mut() else {
                break incoming.await?;
            };
            let proposal = tokio::select! {
                biased;
                bytes=&mut incoming=>break bytes?,
                proposal=timeout(Duration::from_secs(12),job.next())=>proposal.unwrap_or_default(),
            };
            job.remaining -= 1;
            let (stage, proposal) = match proposal {
                Some(p) if p.complete => (Stage::Ready, Some(p)),
                Some(p) if job.remaining > 0 => (Stage::Delta, Some(p)),
                _ => (Stage::Failed, None),
            };
            answer(
                &mut writer,
                Answer {
                    stage,
                    draft_id: &job.id,
                    proposal,
                },
            )
            .await?;
            if stage != Stage::Delta {
                active = None;
            }
        };
        match serde_json::from_slice(&input).map_err(|_| invalid())? {
            Input::Start(job) => {
                if job.draft_id.as_str().is_empty() || job.prompt.is_empty() {
                    return Err(invalid());
                }
                // The daemon processes one job at a time. A new job can
                // supersede a producer after the daemon timed out the old one.
                active = Some(Active::start(job, &provider));
            }
            Input::Control(Control::Cancel { draft_id }) => {
                if active.as_ref().is_some_and(|a| a.id == draft_id) {
                    active = None;
                    answer(
                        &mut writer,
                        Answer {
                            stage: Stage::Cancelled,
                            draft_id: &draft_id,
                            proposal: None,
                        },
                    )
                    .await?;
                }
            }
        }
    }
}

async fn answer(writer: &mut tokio::net::unix::OwnedWriteHalf, answer: Answer<'_>) -> Result<()> {
    let frame = wire::encode(&answer)?;
    timeout(wire::LIMIT, writer.write_all(&frame))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unavailable())
}
