//! P1 mutual authentication and framing. No frame leaves the host before server proof.
use crate::{Result, denied, invalid, unavailable};
use hex_protocol::{
    BackendUpdatePlan, BackendUpdatePlanId, ClientFrame, ErrorCode, ProtocolError, SafeU64,
    ServerFrame,
};
use hmac::{Hmac, KeyInit, Mac};
use nix::unistd::geteuid;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::{
    fs::{self, Metadata},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};
use zeroize::Zeroizing;

pub const LIMIT: Duration = Duration::from_secs(3);
const MAX: usize = 65536;
pub const MAX_VOICE_SYNTH_CHUNK_WIRE: usize = 48 * 1024;
pub type Secret = Zeroizing<[u8; 32]>;

pub fn random() -> Result<Secret> {
    let mut bytes = Zeroizing::new([0; 32]);
    getrandom::fill(bytes.as_mut()).map_err(|_| denied())?;
    Ok(bytes)
}

pub fn metadata(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) if !m.is_symlink() && m.uid() == geteuid().as_raw() => Ok(Some(m)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(denied()),
    }
}

// Reject aliases at any depth, including a link above the final run directory.
pub fn endpoint(run: &Path) -> Result<Option<(u64, u64)>> {
    let Some(dir) = metadata(run)? else {
        return Ok(None);
    };
    if !dir.is_dir()
        || dir.mode() & 0o7777 != 0o700
        || run.canonicalize().map_err(|_| denied())? != run
    {
        return Err(denied());
    }
    let Some(m) = metadata(&run.join("daemon.sock"))? else {
        return Ok(None);
    };
    if !m.file_type().is_socket() || m.mode() & 0o7777 != 0o600 || m.nlink() != 1 {
        return Err(denied());
    }
    Ok(Some((m.dev(), m.ino())))
}

pub fn verify_peer(uid: u32, pid: Option<i32>, owner: u32) -> Result<()> {
    if uid != geteuid().as_raw() || pid.and_then(|p| u32::try_from(p).ok()) != Some(owner) {
        return Err(denied());
    }
    Ok(())
}

// One uninterrupted period of activity. New requests during that period
// keep the same cycle, whereas idle permanently retires it.
pub struct Cycle(tokio::sync::watch::Sender<bool>);

impl Cycle {
    pub fn new() -> Self {
        Self(tokio::sync::watch::channel(true).0)
    }

    pub fn active(&self) -> bool {
        *self.0.borrow()
    }

    pub fn retire(&self) -> bool {
        self.0.send_replace(false)
    }

    pub async fn retired(&self) {
        let mut state = self.0.subscribe();
        let _ = state.wait_for(|active| !*active).await;
    }
}

struct PlannedUpdate {
    plan: BackendUpdatePlan,
    pending_page: Option<u64>,
}

pub struct Peer {
    pub run: std::path::PathBuf,
    pub pid: u32,
    pub key: Secret,
    pub epoch: SafeU64,
    pub(crate) ended: tokio::sync::watch::Sender<Option<End>>,
    pub links: crate::links::Links,
    pub tokens: crate::media::Tokens,
    pub batches: crate::media::cancel::Batches,
    approvals: std::sync::Mutex<
        std::collections::HashMap<hex_protocol::ApprovalReceiptId, std::time::Instant>,
    >,
    pub grants: crate::enrollment::Grants,
    history: std::sync::Mutex<crate::rpc::History>,
    plans: std::sync::Mutex<std::collections::VecDeque<PlannedUpdate>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Lost,
    Shutdown,
}

pub(crate) fn end_once(signal: &tokio::sync::watch::Sender<Option<End>>, why: End) {
    signal.send_if_modified(|state| {
        if state.is_some() {
            return false;
        }
        *state = Some(why);
        true
    });
}

impl Peer {
    pub fn new(run: std::path::PathBuf, pid: u32, key: Secret) -> Self {
        Self {
            run,
            pid,
            key,
            epoch: SafeU64::ZERO,
            links: Default::default(),
            tokens: Default::default(),
            batches: Default::default(),
            approvals: Default::default(),
            grants: Default::default(),
            plans: Default::default(),
            history: Default::default(),
            ended: tokio::sync::watch::channel(None).0,
        }
    }

    // As for a tracked write, pin generation and cycle through the commit.
    pub(crate) fn accept_history(
        &self,
        cycle: Option<&Cycle>,
        reply: &hex_protocol::QueryResponse,
    ) -> Result<()> {
        let mut history = self.history.lock().map_err(|_| unavailable())?;
        let generation = self.ended.borrow();
        let activity = cycle.map(|c| c.0.borrow());
        if generation.is_some() || activity.as_deref() == Some(&false) {
            return Err(unavailable());
        }
        history.accept(reply).then_some(()).ok_or_else(invalid)
    }

    pub fn claim_receipt(&self, id: &hex_protocol::ApprovalReceiptId) -> Result<()> {
        let mut seen = self.approvals.lock().map_err(|_| denied())?;
        seen.retain(|_, issued| issued.elapsed() < Duration::from_secs(30));
        if seen.len() >= 128 || seen.contains_key(id) {
            return Err(denied());
        }
        seen.insert(id.clone(), std::time::Instant::now());
        Ok(())
    }

    pub fn remember_plan(&self, page: u64, plan: &BackendUpdatePlan) -> Result<()> {
        let mut plans = self.plans.lock().map_err(|_| unavailable())?;
        if let Some(prior) = plans.iter().find(|p| p.plan.plan_id == plan.plan_id) {
            return (&prior.plan == plan && prior.pending_page == Some(page))
                .then_some(())
                .ok_or_else(crate::bridge::unconfirmed);
        }
        if plans.len() == 16 {
            plans.pop_front();
        }
        plans.push_back(PlannedUpdate {
            plan: plan.clone(),
            pending_page: Some(page),
        });
        Ok(())
    }

    pub fn plan(&self, id: &BackendUpdatePlanId) -> Option<BackendUpdatePlan> {
        self.plans
            .lock()
            .ok()?
            .iter()
            .find(|p| &p.plan.plan_id == id)
            .map(|p| p.plan.clone())
    }

    pub fn claim(&self, page: u64, plan: &BackendUpdatePlan) -> Result<()> {
        let mut plans = self.plans.lock().map_err(|_| unavailable())?;
        let pending = plans
            .iter_mut()
            .find(|p| &p.plan == plan && p.pending_page == Some(page))
            .ok_or_else(denied)?;
        pending.pending_page = None;
        Ok(())
    }

    // Each authenticated generation owns a one-way cancellation signal. A late
    // failure on an old socket can never invalidate its replacement.
    pub fn end(&self, why: End) {
        end_once(&self.ended, why);
    }

    pub fn live(&self) -> bool {
        self.ended.borrow().is_none()
    }

    pub async fn ended(&self) -> End {
        let mut state = self.ended.subscribe();
        loop {
            if let Some(reason) = *state.borrow_and_update() {
                return reason;
            }
            if state.changed().await.is_err() {
                return End::Shutdown;
            }
        }
    }

    // The watch read guards exclude end()/retire() for exactly one
    // nonblocking system call. Never carry a guard across a readiness wait.
    // Recheck on *each* fragment. None means the right to write was lost.
    pub fn try_live_write(
        &self,
        cycle: Option<&Cycle>,
        write: impl FnOnce() -> std::io::Result<usize>,
    ) -> Option<std::io::Result<usize>> {
        let generation = self.ended.borrow();
        let activity = cycle.map(|c| c.0.borrow());
        if generation.is_some() || activity.as_deref() == Some(&false) {
            return None;
        }
        Some(write())
    }

    // Only the subscription can determine whether this document is still current.
    pub async fn send_stream(&self, io: &UnixStream, frame: &ClientFrame) -> Result<()> {
        let mut started = false;
        timeout(
            LIMIT,
            self.write_live(io, &encode(frame)?, &mut started, &|| true),
        )
        .await
        .map_err(|_| unavailable())?
    }

    pub(crate) async fn send_value(&self, io: &UnixStream, value: &impl Serialize) -> Result<()> {
        self.send_bytes(io, &encode(value)?).await
    }
    pub(crate) async fn send_bytes(&self, io: &UnixStream, data: &[u8]) -> Result<()> {
        let mut started = false;
        self.send_tracked(io, data, &mut started, &|| true).await
    }

    // Record progress in the owner's state before yielding. Dropping the
    // send future must not lose evidence of an already-started frame.
    pub(crate) async fn send_tracked(
        &self,
        io: &UnixStream,
        data: &[u8],
        started: &mut bool,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<()> {
        let result = timeout(LIMIT, self.write_live(io, data, started, valid))
            .await
            .map_err(|_| unavailable())?;
        // A local deadline or withdrawn consent is not evidence of a broken peer.
        if matches!(&result, Err(e) if e.code == ErrorCode::BackendUnavailable) {
            self.end(End::Lost);
        }
        result
    }

    async fn write_live(
        &self,
        io: &UnixStream,
        data: &[u8],
        started: &mut bool,
        valid: &(dyn Fn() -> bool + Sync),
    ) -> Result<()> {
        let mut remaining = data;
        while !remaining.is_empty() {
            io.writable().await.map_err(|_| unavailable())?;
            if !valid() {
                return Err(denied());
            }
            match self.try_live_write(None, || io.try_write(remaining)) {
                Some(Ok(0)) | None => return Err(unavailable()),
                Some(Ok(n)) => {
                    *started = true;
                    remaining = &remaining[n..];
                }
                Some(Err(e)) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                Some(Err(_)) => return Err(unavailable()),
            }
        }
        Ok(())
    }

    pub fn check_epoch(&self, epoch: SafeU64) -> Result<()> {
        if epoch != self.epoch {
            self.end(End::Lost);
            return Err(invalid());
        }
        self.live().then_some(()).ok_or_else(unavailable)
    }

    pub fn transport<T>(&self, result: Result<T>) -> Result<T> {
        if matches!(&result, Err(e) if matches!(e.code, ErrorCode::BackendUnavailable | ErrorCode::Unauthorized))
        {
            self.end(End::Lost);
        }
        result
    }

    pub async fn connect(&self) -> Result<UnixStream> {
        self.connect_bounded().await.map_err(|_| unavailable())?
    }

    pub(crate) async fn connect_bounded(
        &self,
    ) -> std::result::Result<Result<UnixStream>, tokio::time::error::Elapsed> {
        timeout(LIMIT, async {
            let id = endpoint(&self.run)?.ok_or_else(unavailable)?;
            let mut io = UnixStream::connect(self.run.join("daemon.sock"))
                .await
                .map_err(|_| unavailable())?;
            // Tokio on Darwin calls LOCAL_PEEREPID and getpeereid on this exact fd.
            let peer = io.peer_cred().map_err(|_| denied())?;
            verify_peer(peer.uid(), peer.pid(), self.pid)?;
            if endpoint(&self.run)? != Some(id) {
                return Err(denied());
            }
            self.authenticate(&mut io).await?;
            Ok(io)
        })
        .await
    }

    async fn authenticate(&self, io: &mut UnixStream) -> Result<()> {
        let mut nonce = [0; 32];
        io.read_exact(&mut nonce).await.map_err(|_| unavailable())?;
        let mac = Hmac::<Sha256>::new_from_slice(self.key.as_ref()).map_err(|_| denied())?;
        let mut proof = mac.clone();
        proof.update(&nonce);
        let challenge = random()?;
        let mut response = Zeroizing::new([0u8; 64]);
        response[..32].copy_from_slice(&proof.finalize().into_bytes());
        response[32..].copy_from_slice(challenge.as_ref());
        io.write_all(response.as_ref())
            .await
            .map_err(|_| unavailable())?;
        let mut tag = [0; 32];
        io.read_exact(&mut tag).await.map_err(|_| unavailable())?;
        let mut server = mac;
        server.update(b"ready");
        server.update(challenge.as_ref());
        server.update(&nonce);
        server.verify_slice(&tag).map_err(|_| denied())
    }
}

// Only the lifecycle exchange accepts the legacy Ok response.
#[derive(Serialize)]
pub enum Control {
    Shutdown,
}
#[derive(Deserialize)]
enum ControlReply {
    Ok,
    Rejected,
}

// W15-W2A: checking only after serialization let large escaped PTY
// inputs allocate their entire expanded JSON before being rejected.
struct FrameBuffer(Vec<u8>);

impl std::io::Write for FrameBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX + 4 - self.0.len() {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut buffer = FrameBuffer(vec![0; 4]);
    serde_json::to_writer(&mut buffer, value).map_err(|_| invalid())?;
    let data = &mut buffer.0;
    let len = data.len() - 4;
    if !(1..=MAX).contains(&len) {
        return Err(invalid());
    }
    data[..4].copy_from_slice(&(len as u32).to_be_bytes());
    Ok(buffer.0)
}

async fn write(io: &mut UnixStream, value: &impl Serialize) -> Result<()> {
    io.write_all(&encode(value)?)
        .await
        .map_err(|_| unavailable())
}

pub async fn send(io: &mut UnixStream, frame: &ClientFrame) -> Result<()> {
    timeout(LIMIT, write(io, frame))
        .await
        .map_err(|_| unavailable())?
}

pub(crate) async fn read(io: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<Vec<u8>> {
    // An idle subscription may be silent. Bound time from the first byte onward.
    let first = io.read_u8().await.map_err(|_| unavailable())?;
    timeout(LIMIT, read_body(io, first))
        .await
        .map_err(|_| unavailable())?
}

async fn read_body(io: &mut (impl tokio::io::AsyncRead + Unpin), first: u8) -> Result<Vec<u8>> {
    let mut prefix = [first; 4];
    io.read_exact(&mut prefix[1..])
        .await
        .map_err(|_| unavailable())?;
    let len = u32::from_be_bytes(prefix) as usize;
    if !(1..=MAX).contains(&len) {
        return Err(invalid());
    }
    let mut bytes = vec![0; len];
    io.read_exact(&mut bytes).await.map_err(|_| unavailable())?;
    Ok(bytes)
}

pub async fn receive(io: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<ServerFrame> {
    decode(&read(io).await?)
}

// RPC callers time the entire frame. A local timer is not an I/O failure.
pub async fn read_rpc(io: &mut UnixStream) -> Result<Vec<u8>> {
    let first = io.read_u8().await.map_err(|_| unavailable())?;
    read_body(io, first).await
}

pub async fn receive_rpc(io: &mut UnixStream) -> Result<ServerFrame> {
    decode(&read_rpc(io).await?)
}

fn decode(data: &[u8]) -> Result<ServerFrame> {
    if let Ok(ControlReply::Rejected) = serde_json::from_slice(data) {
        return Err(ProtocolError::new(
            ErrorCode::Unsupported,
            "Daemon rejected frame",
        ));
    }
    let frame = serde_json::from_slice(data).map_err(|_| invalid())?;
    // B1b: even a 32 KiB slice can exceed the smaller PNG envelope budget
    // with long escaped IDs. Count actual received bytes, including whitespace.
    if data.len() > 52 * 1024
        && matches!(
            frame,
            ServerFrame::QueryResult {
                result: hex_protocol::QueryResponse::BrowserFrameChunk { .. },
                ..
            }
        )
    {
        return Err(invalid());
    }
    Ok(frame)
}

pub fn decode_voice_synth_chunk(data: &[u8]) -> Result<hex_protocol::VoiceSynthChunk> {
    if data.is_empty() || data.len() > MAX_VOICE_SYNTH_CHUNK_WIRE {
        return Err(invalid());
    }
    let chunk: hex_protocol::VoiceSynthChunk =
        serde_json::from_slice(data).map_err(|_| invalid())?;
    crate::bridge::validate_voice_synth_chunk(&chunk)?;
    Ok(chunk)
}

pub async fn shutdown(peer: &Peer) -> Result<()> {
    let mut io = peer.connect().await?;
    write(&mut io, &Control::Shutdown).await?;
    match serde_json::from_slice(&read(&mut io).await?) {
        Ok(ControlReply::Ok) => Ok(()),
        _ => Err(invalid()),
    }
}
