use hex_protocol::PROTOCOL_VERSION;

#[must_use]
pub const fn protocol_version() -> u32 {
    PROTOCOL_VERSION
}

use crate::{
    Error, Result,
    auth::{AppKey, AuthGate, Op, Session},
    store::Store,
    telemetry_store::Telemetry,
};
use crate::{
    memory::{Domain, Entry, WorkspaceScope},
    telemetry_store::{Source, Usage},
};
use hex_protocol::{
    AttachmentKind, AttachmentPurpose, AttachmentToken, ClientFrame, SafeU64, ServerFrame,
    Sha256Hex,
};
use nix::{
    poll::{PollFd, PollFlags, PollTimeout, poll},
    unistd::{geteuid, getpeereid},
};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, Permissions},
    io::{ErrorKind, Read, Write},
    net::Shutdown,
    os::{
        fd::AsFd,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

const MAX_FRAME: usize = 64 * 1024;

/// One complete, bounded frame. A future paired link implements the same
/// interface and must supply its remote session to the same dispatcher.
pub trait Transport {
    fn readable(&self, timeout: Option<Duration>) -> Result<bool>;
    fn receive(&mut self) -> Result<Vec<u8>>;
    fn transmit(&mut self, bytes: &[u8]) -> Result<()>;
}
pub trait PairedRelay: Transport {
    fn authenticate(&mut self, gate: &AuthGate) -> Result<Session>;
}
impl Transport for UnixStream {
    fn readable(&self, timeout: Option<Duration>) -> Result<bool> {
        let timeout = timeout.map_or(PollTimeout::NONE, |t| {
            PollTimeout::from((t.as_millis() + 1).min(u16::MAX as u128) as u16)
        });
        let mut fds = [PollFd::new(self.as_fd(), PollFlags::POLLIN)];
        Ok(poll(&mut fds, timeout).map_err(|_| Error::Stopped)? > 0)
    }
    fn receive(&mut self) -> Result<Vec<u8>> {
        let mut header = [0; 4];
        self.read_exact(&mut header)?;
        let size = u32::from_be_bytes(header) as usize;
        if !(1..=MAX_FRAME).contains(&size) {
            return Err(Error::Invalid);
        }
        let mut buf = vec![0; size];
        self.read_exact(&mut buf)?;
        Ok(buf)
    }
    fn transmit(&mut self, bytes: &[u8]) -> Result<()> {
        Ok(self.write_all(&encode_frame(bytes)?)?)
    }
}
fn encode_frame(bytes: &[u8]) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    if bytes.len() > MAX_FRAME {
        return Err(Error::Invalid);
    }
    let mut data = zeroize::Zeroizing::new(Vec::with_capacity(4 + bytes.len()));
    data.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    data.extend_from_slice(bytes);
    Ok(data)
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    ResolveWorkspaceTarget {
        session_id: hex_protocol::SessionId,
        scope_id: hex_protocol::WorkspaceScopeId,
        rel_path: String,
    },
    EnsureAdeMcpSession(hex_protocol::SessionId),
    ActiveAdeMcpCount,
    BeginMedia {
        purpose: AttachmentPurpose,
        session_id: Option<hex_protocol::SessionId>,
        asset_kind: AttachmentKind,
        display_name: String,
        mime_type: String,
        byte_len: SafeU64,
        sha256: Sha256Hex,
    },
    AppendMedia {
        upload_id: Uuid,
        offset: SafeU64,
        data_base64: String,
    },
    FinishMedia {
        upload_id: Uuid,
    },
    AbortMedia {
        upload_id: Uuid,
    },
    DepositCredential {
        receipt_id: Uuid,
        binding_digest: [u8; 32],
    },
    SubscribeVoiceSynth,
    AttestHumanApproval {
        kind: String,
        target_id: String,
        resource_digest: [u8; 32],
        expected_rev_or_pin: String,
        decision_digest: [u8; 32],
    },
    Group(Vec<BotId>),
    WorkspaceGroup(Vec<BotId>),
    Begin(SessionId, BotId),
    Login(BackendId),
    PreviewInstall,
    Install(Uuid),
    CloseGuide,
    GuideReport,
    ReadGuide,
    WriteGuide,
    SaveSecret(BackendId),
    Enrollment(BackendId),
    DeleteSecret(BackendId),
    Revoke(BackendId),
    Inspect(Agent, BackendId, bool),
    Bind(BackendId, Pin),
    Start(Fence, Mode),
    StartWithCredential(Fence, Mode),
    RunCapabilities(Fence),
    Running(Fence),
    Remember(Fence, Domain, String, Option<Uuid>),
    Forget(Fence, Domain, Uuid),
    Undo(Fence, Domain, Uuid),
    Search(Fence, Option<String>),
    Account(Usage),
    Quota(Uuid, u32, Source),
    Intent(Fence, ActionId),
    Receipt(Fence, ActionId, [u8; 32]),
    Cancel(Fence),
    Synced(Fence, Uuid, i64),
    Resume(Fence),
    Workspace {
        backends: Vec<BackendId>,
    },
    Shutdown,
    Open {
        backends: Vec<BackendId>,
    },
    Switch(Fence, Switch),
    Since(SessionId, i64),
    Delta(Fence, String),
}
#[derive(Serialize, Deserialize)]
pub enum Reply {
    WorkspaceTargetResolved {
        canonical_path: PathBuf,
        dev: u64,
        ino: u64,
        is_dir: bool,
    },
    AdeMcpEndpoint {
        socket_path: PathBuf,
        auth_token: String,
    },
    Count(usize),
    MediaStarted {
        upload_id: Uuid,
    },
    MediaProgress {
        upload_id: Uuid,
        next_offset: SafeU64,
    },
    MediaStaged {
        attachment_token: AttachmentToken,
        purpose: AttachmentPurpose,
        asset_kind: AttachmentKind,
        sha256: Sha256Hex,
        byte_len: SafeU64,
        ttl_secs: u32,
    },
    CredentialDeposited {
        fingerprint_redacted: String,
    },
    ApprovalAttested(Uuid),
    Stopped(Termination),
    Revoked(Revocation),
    Capabilities(crate::platform::Capabilities),
    Pending,
    GuideEof,
    GuideError,
    InstallDetails {
        confirmation: Uuid,
        source: String,
        version: String,
        destination: PathBuf,
    },
    Candidates(Discovery, Vec<Pin>),
    Saved(Uuid),
    Enrollment(Uuid, String),
    Entries(Vec<Entry>),
    Recorded(bool),
    Binding(crate::store::Resume),
    Ok,
    Rejected,
    Started(Fence),
    Suspended(Fence),
    CleanupPending(Fence),
    Events(Vec<Event>),
    Committed(i64),
    BatchRejected,
    Batch(BatchAck),
}
fn send(io: &mut impl Transport, value: &impl Serialize) -> Result<()> {
    io.transmit(&serde_json::to_vec(value).map_err(|_| Error::Invalid)?)
}
fn recv<T: serde::de::DeserializeOwned>(io: &mut impl Transport) -> Result<T> {
    serde_json::from_slice(&io.receive()?).map_err(|_| Error::Invalid)
}
fn prepare(socket: &UnixStream) -> Result<()> {
    if getpeereid(socket).map_err(|_| Error::Denied)?.0 != geteuid() {
        return Err(Error::Denied);
    }
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    socket.set_write_timeout(Some(Duration::from_secs(3)))?;
    Ok(())
}
use std::collections::VecDeque;
/// Delta ordinals start at 1 on each authenticated connection. Explicit
/// membership handles interleaving and rejected gaps in the same fence.
#[derive(Serialize, Deserialize)]
pub struct BatchAck {
    pub fence: Fence,
    pub deltas: Vec<u64>,
    pub committed: Option<i64>,
}
impl BatchAck {
    fn legacy(&self) -> Reply {
        self.committed
            .map(Reply::Committed)
            .unwrap_or(Reply::BatchRejected)
    }
}
pub struct Client(UnixStream, VecDeque<BatchAck>, u64);
impl Client {
    pub fn connect(path: &Path, key: &AppKey) -> Result<Self> {
        let mut socket = UnixStream::connect(path)?;
        prepare(&socket)?;
        let mut nonce = [0; 32];
        socket.read_exact(&mut nonce)?;
        let client = key.client_nonce()?;
        socket.write_all(&[key.prove(&nonce), client].concat())?;
        let mut ack = [0; 32];
        socket.read_exact(&mut ack)?;
        key.verify_server(&client, &nonce, &ack)?;
        Ok(Self(socket, VecDeque::new(), 0))
    }
    pub fn ping(&mut self, frame: ClientFrame) -> Result<ServerFrame> {
        send(&mut self.0, &frame)?;
        self.response()
    }
    pub fn delta(&mut self, f: Fence, text: &str) -> Result<()> {
        self.submit_delta(f, text).map(|_| ())
    }
    pub fn submit_delta(&mut self, f: Fence, text: &str) -> Result<u64> {
        let id = self.2.checked_add(1).ok_or(Error::Invalid)?;
        send(&mut self.0, &Request::Delta(f, text.into()))?;
        self.2 = id;
        Ok(id)
    }
    fn response<T: serde::de::DeserializeOwned>(&mut self) -> Result<T> {
        loop {
            let bytes = self.0.receive()?;
            if let Ok(Reply::Batch(ack)) = serde_json::from_slice::<Reply>(&bytes) {
                self.queue_batch(ack)?;
                continue;
            }
            return serde_json::from_slice(&bytes).map_err(|_| Error::Invalid);
        }
    }
    fn queue_batch(&mut self, ack: BatchAck) -> Result<()> {
        if self.1.len() >= 256 {
            return Err(Error::Invalid);
        }
        self.1.push_back(ack);
        Ok(())
    }
    fn read_batch(&mut self) -> Result<BatchAck> {
        match recv(&mut self.0)? {
            Reply::Batch(ack) => Ok(ack),
            _ => Err(Error::Invalid),
        }
    }
    pub fn batch_ack(&mut self) -> Result<BatchAck> {
        match self.1.pop_front() {
            Some(ack) => Ok(ack),
            None => self.read_batch(),
        }
    }
    pub fn batch(&mut self) -> Result<Reply> {
        Ok(self.batch_ack()?.legacy())
    }
    pub fn request(&mut self, r: &Request) -> Result<Reply> {
        if let Request::Delta(f, text) = r {
            let id = self.submit_delta(*f, text)?;
            loop {
                let mut ack = self.read_batch()?;
                if ack.fence == *f
                    && let Some(index) = ack.deltas.iter().position(|&n| n == id)
                {
                    // Only the synchronous ordinal belongs to this caller.
                    // Its async siblings share the result and retain wire order.
                    let reply = ack.legacy();
                    ack.deltas.remove(index);
                    if !ack.deltas.is_empty() {
                        self.queue_batch(ack)?;
                    }
                    return Ok(reply);
                }
                self.queue_batch(ack)?;
            }
        }
        send(&mut self.0, r)?;
        self.response()
    }
}

mod onboarding;
mod runtime;
pub(crate) mod wire;
pub use wire::CuaSupervisor;
pub use wire::streams::lag::{LAG_RESYNC_REASON, MAX_SUBSCRIBER_LAG_BYTES, TopicByteIndex};
mod logs;
use crate::auth::workspace::{self as native_workspace, NativeGrant};
use crate::platform::Preview;
use crate::platform::{Agent, Installation, Mode, Pin};
use runtime::{Owners, Runtime};
struct Kernel {
    native_exec_mode: crate::platform::direct_launch::ModeState,
    turn_host: Arc<wire::context::TurnHost>,
    assets: Arc<crate::assets::AssetStore>,
    hiring: Arc<crate::hiring::HiringRuntime>,
    voice: Arc<crate::voice::VoiceRuntime>,
    receipts: wire::receipts::Book,
    drafts: wire::services::Drafts,
    runtime_state: wire::w3_runtime::State,
    resources: wire::Resources,
    app_update: crate::upgrade::fetch::AppUpdateManager,
    quota_collector: crate::telemetry_store::collectors::ReadOnlyQuotaCollector,
    host: HostServices,
    online: Option<wire::Online>,
    providers: wire::Providers,
    relay_authority: Arc<crate::platform::relay_authority::RelayAuthority>,
    backends: std::sync::Mutex<wire::DiscoveryCache>,
    cua: wire::CuaSupervisor,
    logs: logs::Logs,
    changes: wire::Changes,
    turns: wire::Engine,
    epoch: hex_protocol::SafeU64,
    cleanup_check: fn() -> bool,
    vault: Arc<crate::platform::Vault<crate::platform::LocalStore>>,
    accounts: std::sync::Mutex<std::collections::HashMap<BackendId, onboarding::Account>>,
    composer: Option<wire::Generator>,
    plans: wire::Plans,
    installer: Option<Preview>,
    owners: Owners,
    native: runtime::NativeRuns,
    gate: AuthGate,
    store: Store,
    telemetry: Telemetry,
}
impl Kernel {
    fn authorize(&self, s: &Session, scope: Uuid, op: Op) -> Result<()> {
        let permit = self.gate.issue(s, scope, op, Duration::from_secs(1))?;
        self.gate.consume(s, scope, op, permit)
    }
    fn connection(&self, socket: &mut UnixStream, mut wake: UnixStream) -> Result<()> {
        prepare(socket)?;
        let challenge = self.gate.challenge()?;
        socket.write_all(challenge.bytes())?;
        let mut proof = [0; 32];
        socket.read_exact(&mut proof)?;
        let nonce = *challenge.bytes();
        let session = self.gate.accept(challenge, &proof)?;
        let mut client = [0; 32];
        socket.read_exact(&mut client)?;
        socket.write_all(self.gate.server_mac(&client, &nonce).as_ref())?;
        let connection = self.media_connection(&session)?;
        let result = self.dispatch(socket, &session, &mut wake);
        let cleanup = self.assets.disconnect(connection);
        self.cua.disconnect(session.subject(), None);
        self.gate.revoke(&session)?;
        cleanup?;
        result
    }
    fn dispatch(&self, io: &mut UnixStream, s: &Session, wake: &mut impl Write) -> Result<()> {
        let mut runtime = Runtime::new(self, s);
        let mut listener = self.changes.listen()?;
        let mut streams = wire::Streams::default();
        let mut batches = Batches::default();
        let mut ordinal = 0_u64;
        // On EOF retain all complete deltas, never a partial wire frame.
        let result = (|| loop {
            batches.flush(self, s, io, false)?;
            let deadline = batches
                .0
                .front()
                .map(|batch| batch.at.saturating_duration_since(Instant::now()));
            let deadline = if streams.monitors_shortcut() {
                deadline
                    .into_iter()
                    .chain(self.cua.expire_shortcut(Instant::now())?)
                    .min()
            } else {
                deadline
            };
            streams.pump(self, s, io)?;
            if !listener.wait(io, &mut streams, deadline)? {
                continue;
            }
            let bytes = io.receive()?;
            if let Ok(frame) = serde_json::from_slice::<ClientFrame>(&bytes) {
                self.route(s, io, &mut streams, &mut runtime, frame)?;
                continue;
            }
            if let Some(error) = wire::malformed(&bytes) {
                self.authorize(s, s.subject(), Op::Read)?;
                send(io, &error)?;
                continue;
            }
            let request = serde_json::from_slice::<Request>(&bytes);
            if let Ok(cmd) = &request {
                let (target, operation) = cmd.policy(s.subject());
                self.authorize(s, target, operation)?;
            }
            if !matches!(request, Ok(Request::Delta(..))) {
                batches.flush(self, s, io, true)?;
            }
            match request {
                Ok(Request::Shutdown) => {
                    send(io, &Reply::Ok)?;
                    wake.write_all(&[1])?;
                    return Ok(());
                }
                Ok(Request::Delta(f, part)) => {
                    ordinal = ordinal.checked_add(1).ok_or(Error::Invalid)?;
                    if batches.push(f, part, ordinal).is_err() {
                        send(
                            io,
                            &Reply::Batch(BatchAck {
                                fence: f,
                                deltas: vec![ordinal],
                                committed: None,
                            }),
                        )?;
                    }
                }
                Ok(
                    cmd @ (Request::BeginMedia { .. }
                    | Request::AppendMedia { .. }
                    | Request::FinishMedia { .. }
                    | Request::AbortMedia { .. }),
                ) => {
                    let reply = if bytes.len() + 4 <= 52 * 1024 {
                        self.media(s, cmd).unwrap_or(Reply::Rejected)
                    } else {
                        Reply::Rejected
                    };
                    send(io, &reply)?;
                }
                Ok(Request::DepositCredential {
                    receipt_id,
                    binding_digest,
                }) => {
                    let sealed = zeroize::Zeroizing::new(io.receive()?);
                    send(
                        io,
                        &self
                            .deposit(s, receipt_id, binding_digest, sealed)
                            .unwrap_or(Reply::Rejected),
                    )?;
                }
                Ok(Request::SubscribeVoiceSynth) => {
                    return self.serve_voice_synth_downlink(io, s);
                }
                Ok(Request::AttestHumanApproval {
                    kind,
                    target_id,
                    resource_digest,
                    expected_rev_or_pin,
                    decision_digest,
                }) => {
                    send(
                        io,
                        &self
                            .attest(
                                s,
                                kind,
                                target_id,
                                resource_digest,
                                expected_rev_or_pin,
                                decision_digest,
                            )
                            .unwrap_or(Reply::Rejected),
                    )?;
                }
                Ok(Request::ReadGuide) => runtime.read_guide(io)?,
                Ok(Request::WriteGuide) => runtime.input(io, None)?,
                Ok(Request::SaveSecret(id)) => runtime.input(io, Some(id))?,
                Ok(cmd) => send(
                    io,
                    &self.execute(cmd, &mut runtime).unwrap_or(Reply::Rejected),
                )?,
                Err(_) => send(io, &Reply::Rejected)?,
            }
        })();
        let _ = batches.flush(self, s, io, true);
        result
    }
    fn serve_voice_synth_downlink(&self, io: &mut UnixStream, s: &Session) -> Result<()> {
        self.gate.application(s)?;
        let sub = self.voice.synth_hub().subscribe()?;
        io.set_read_timeout(None)?;
        loop {
            let mut fds = [PollFd::new(
                io.as_fd(),
                PollFlags::POLLIN | PollFlags::POLLHUP,
            )];
            if matches!(poll(&mut fds, PollTimeout::ZERO), Ok(n) if n > 0) {
                return Ok(());
            }
            match sub.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => {
                    if !chunk.validate_bounds() {
                        continue;
                    }
                    let encoded = serde_json::to_vec(&chunk).map_err(|_| Error::Invalid)?;
                    if encoded.len() > crate::voice::MAX_VOICE_SYNTH_CHUNK_WIRE {
                        continue;
                    }
                    io.transmit(&encoded)?;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
    }
}

// Preserve first-arrival ordering between slots, and keep independent
// deadlines. A slow sender cannot extend an existing window.
#[derive(Default)]
struct Batches(VecDeque<PendingBatch>);
struct PendingBatch {
    at: Instant,
    fence: Fence,
    text: String,
    deltas: Vec<u64>,
}
impl Batches {
    fn push(&mut self, f: Fence, part: String, id: u64) -> Result<()> {
        let previous = self.0.iter_mut().find(|b| b.fence == f);
        let mut next = previous
            .as_ref()
            .map(|row| row.text.clone())
            .unwrap_or_default();
        next.push_str(&part);
        if next.len() > 16384
            || serde_json::to_vec(&next).map_err(|_| Error::Invalid)?.len() > 60000
        {
            return Err(Error::Invalid);
        }
        if let Some(row) = previous {
            if row.deltas.len() >= 256 {
                return Err(Error::Invalid);
            }
            row.text = next;
            row.deltas.push(id);
        } else if self.0.len() < 16 {
            self.0.push_back(PendingBatch {
                at: Instant::now() + Duration::from_millis(50),
                fence: f,
                text: next,
                deltas: vec![id],
            })
        } else {
            return Err(Error::Denied);
        }
        Ok(())
    }
    fn flush(&mut self, k: &Kernel, s: &Session, io: &mut impl Transport, all: bool) -> Result<()> {
        let mut delivery = Ok(());
        while self
            .0
            .front()
            .is_some_and(|b| all || Instant::now() >= b.at)
        {
            let PendingBatch {
                fence: f,
                text,
                deltas,
                ..
            } = self.0.pop_front().ok_or(Error::Invalid)?;
            let committed = k
                .authorize(s, f.attempt.into(), Op::Write)
                .and_then(|_| {
                    let _guard = k.native.barrier.read().map_err(|_| Error::Denied)?;
                    native_workspace::native(&k.store, f.session)?;
                    k.store.append(f, &text)
                })
                .ok();
            let ack = Reply::Batch(BatchAck {
                fence: f,
                deltas,
                committed,
            });
            if delivery.is_ok() {
                delivery = send(io, &ack);
            }
        }
        delivery
    }
}
struct Endpoint(PathBuf);
impl Drop for Endpoint {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
pub fn serve(root: &Path, key: [u8; 32]) -> Result<()> {
    serve_with_release(root, key, None)
}
pub fn serve_with_release(root: &Path, key: [u8; 32], installer: Option<Preview>) -> Result<()> {
    serve_with_store(root, key, installer, crate::platform::Protected)
}
/// The trusted composition root supplies the vault. The executable always
/// uses Data Protection Keychain, with no selectable fallback.
pub fn serve_with_store(
    root: &Path,
    key: [u8; 32],
    installer: Option<Preview>,
    store: impl crate::platform::SecretStore + Send + Sync + 'static,
) -> Result<()> {
    serve_configured(
        root,
        key,
        installer,
        Box::new(store),
        || true,
        Default::default(),
        None,
    )
}
/// A trusted host may require extra evidence in addition to PGID disappearance.
pub fn serve_with_cleanup_check(root: &Path, key: [u8; 32], check: fn() -> bool) -> Result<()> {
    serve_configured(
        root,
        key,
        None,
        Box::new(crate::platform::Protected),
        check,
        Default::default(),
        None,
    )
}
/// Trusted composition root for a local executor. No driver is installed by the executable.
pub fn serve_with_cua(root: &Path, key: [u8; 32], cua: CuaSupervisor) -> Result<()> {
    serve_configured(
        root,
        key,
        None,
        Box::new(crate::platform::Protected),
        || true,
        cua,
        None,
    )
}
/// Only a local launcher can supply this inherited, anonymous endpoint.
pub fn serve_with_composer(root: &Path, key: [u8; 32], socket: UnixStream) -> Result<()> {
    serve_configured(
        root,
        key,
        None,
        Box::new(crate::platform::Protected),
        || true,
        Default::default(),
        Some(LiveSource::Socket(socket)),
    )
}
pub fn serve_live(root: &Path, key: [u8; 32], synthetic: Option<&[u8]>) -> Result<()> {
    let providers = wire::Providers::load(key, synthetic)?;
    serve_configured(
        root,
        key,
        None,
        Box::new(crate::platform::Protected),
        || true,
        Default::default(),
        Some(LiveSource::Live(providers, None)),
    )
}
/// Instrument only the numeric loopback transport. No account, native
/// executable or Keychain policy is available on this test launcher.
pub use wire::{LoopbackControls, LoopbackStage};
pub fn serve_observed_loopback(
    root: &Path,
    key: [u8; 32],
    data: &[u8],
    controls: LoopbackControls,
) -> Result<()> {
    let providers = wire::Providers::observed(key, data, controls)?;
    serve_configured(
        root,
        key,
        None,
        Box::new(crate::platform::Protected),
        || true,
        Default::default(),
        Some(LiveSource::Live(providers, None)),
    )
}
pub use wire::shadow_checkpoint_counters;
pub use wire::{
    HostServices, HumanReview,
    w3_runtime::UpdateRelease,
    w3_work::{TurnEdit, TurnEditRequest},
};
/// A process-local capability held only by the trusted launcher for this daemon lifetime.
#[derive(Clone)]
pub struct RelayControl(std::sync::Weak<Kernel>);

impl RelayControl {
    /// Approve the exact, verified service revision reviewed by the host.
    pub fn bind(
        &self,
        agent: Agent,
        service: &hex_protocol::ServiceView,
        expected_model: &str,
    ) -> Result<()> {
        let kernel = self.0.upgrade().ok_or(Error::Stopped)?;
        wire::services::change_binding(
            &kernel,
            agent,
            Some((service.clone(), expected_model.into())),
        )
    }

    pub fn revoke_binding(&self, agent: Agent) -> Result<()> {
        let kernel = self.0.upgrade().ok_or(Error::Stopped)?;
        wire::services::change_binding(&kernel, agent, None)
    }
}

thread_local! {
    static RELAY_CONTROL: std::cell::Cell<Option<std::sync::mpsc::Sender<RelayControl>>> =
        const { std::cell::Cell::new(None) };
}

impl HostServices {
    /// Return a weak management handle on this synchronous launch only. No wire command.
    pub fn serve_with_relay_control(
        self,
        root: &Path,
        key: [u8; 32],
        ready: std::sync::mpsc::Sender<RelayControl>,
    ) -> Result<()> {
        RELAY_CONTROL.set(Some(ready));
        serve_host(root, key, self)
    }
}

pub fn serve_host(root: &Path, key: [u8; 32], services: HostServices) -> Result<()> {
    let store: crate::platform::LocalStore = Box::new(crate::platform::Protected);
    #[cfg(all(test, target_os = "macos"))]
    let store = relay_fixture::STORE.take().unwrap_or(store);
    serve_configured(
        root,
        key,
        None,
        store,
        || true,
        Default::default(),
        Some(LiveSource::Host(Box::new(services))),
    )
}
enum LiveSource {
    Host(Box<HostServices>),
    Socket(UnixStream),
    Live(wire::Providers, Option<Box<HostServices>>),
}
fn serve_configured(
    root: &Path,
    key: [u8; 32],
    installer: Option<Preview>,
    store: crate::platform::LocalStore,
    cleanup_check: fn() -> bool,
    cua: CuaSupervisor,
    generator: Option<LiveSource>,
) -> Result<()> {
    let control = RELAY_CONTROL.take();
    // Parentage is a lifecycle signal only. Authority still comes from
    // the application key and a successful challenge on every channel.
    let launcher = nix::unistd::getppid();
    match fs::DirBuilder::new().mode(0o700).create(root) {
        Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let meta = root.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o777 != 0o700 {
        return Err(Error::Denied);
    }
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(root.join("daemon.lock"))?;
    lock.try_lock().map_err(|_| Error::Denied)?;
    let path = root.join("daemon.sock");
    if let Ok(m) = path.symlink_metadata() {
        if !m.file_type().is_socket() || m.uid() != geteuid().as_raw() {
            return Err(Error::Denied);
        }
        fs::remove_file(&path)?;
    }
    let crate::upgrade::Boot {
        store: main,
        epoch,
        enabled,
        telemetry,
    } = crate::upgrade::locked(root, lock, &crate::upgrade::System)?;
    let data_root = crate::upgrade::data_root(root).canonicalize()?;
    let assets = Arc::new(crate::assets::AssetStore::open(&data_root)?);
    let spool = Arc::new(crate::spool::SpoolStore::open(&data_root)?);
    let logs = logs::Logs::new(root, enabled, main.clone())?;
    let changes = wire::Changes::default();
    cua.attach(changes.clone())?;
    let vault = Arc::new(crate::platform::Vault::new(store));
    let mut host = HostServices::default();
    let (generator, providers) = match generator {
        Some(LiveSource::Host(services)) => {
            host = *services;
            (
                None,
                wire::Providers::stored(
                    key,
                    &main,
                    vault.clone(),
                    std::mem::take(&mut host.evidence),
                )?,
            )
        }
        Some(LiveSource::Live(p, services)) => {
            if let Some(services) = services {
                host = *services;
            }
            (None, p)
        }
        Some(LiveSource::Socket(s)) => (Some(s), Default::default()),
        None => (
            None,
            wire::Providers::stored(key, &main, vault.clone(), Default::default())?,
        ),
    };
    if host.github.is_none() {
        let allowed = discover_authorized_github_scopes(&main);
        if let Some(wire_override) = host.github_wire_override.take() {
            host = with_production_github_wire_override(host, allowed, wire_override);
        } else {
            host = with_production_github(host, allowed, None);
        }
    }
    providers.install(&main)?;
    let composer = generator
        .map(|socket| wire::Generator::launch(socket, main.clone(), changes.clone()))
        .transpose()?
        .flatten();
    let _reaper = crate::scm::Reaper::start(main.clone())?;
    let resources = wire::Resources::default();
    resources.browser.prepare(root)?;
    let runtime_state = wire::w3_runtime::State::load(&main)?;
    let quota_collector = crate::telemetry_store::collectors::ReadOnlyQuotaCollector::new(
        host.quota_source_factory.clone(),
    );
    let kernel = Arc::new(Kernel {
        native_exec_mode: wire::native_mode(&main)?,
        relay_authority: Arc::new(wire::services::load_relay_authority(
            &main,
            providers.clone(),
        )?),
        turn_host: Default::default(),
        assets,
        hiring: Arc::new(crate::hiring::HiringRuntime::default()),
        voice: Arc::new(crate::voice::VoiceRuntime::new()),
        receipts: Default::default(),
        drafts: Default::default(),
        resources,
        app_update: Default::default(),
        quota_collector,
        host,
        epoch,
        backends: Default::default(),
        cua,
        logs: logs.clone(),
        turns: wire::Engine::new(
            main.clone(),
            changes.clone(),
            logs,
            telemetry.clone(),
            providers.clone(),
            runtime_state.clone(),
            Some(spool),
        )?,
        runtime_state,
        online: wire::Online::new(
            main.clone(),
            changes.clone(),
            telemetry.clone(),
            providers.clone(),
        )?,
        providers,
        changes,
        cleanup_check,
        vault,
        accounts: Default::default(),
        plans: Default::default(),
        composer,
        installer,
        owners: Owners::default(),
        native: Default::default(),
        gate: AuthGate::new(key),
        store: main,
        telemetry,
    });
    let turn_host = kernel.turn_host.attach(&kernel)?;
    wire::install_default_ade_browser(&kernel);
    let listener = UnixListener::bind(&path)?;
    let _guard = Endpoint(path.clone());
    fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    let _probes = kernel.start_probes()?;
    let cli_endpoint = wire::cli_sock::bind(root)?;
    let (stop, wake) = UnixStream::pair()?;
    if let Some(ready) = control {
        ready
            .send(RelayControl(Arc::downgrade(&kernel)))
            .map_err(|_| Error::Stopped)?;
    }
    let mut last_sweep = Instant::now();
    let mut maintenance = crate::store::maintenance::MaintenanceState::default();
    let mut workers: Vec<(UnixStream, thread::JoinHandle<()>)> = vec![];
    let mut cli_workers: Vec<(UnixStream, thread::JoinHandle<()>)> = vec![];
    loop {
        let mut fds = [
            PollFd::new(listener.as_fd(), PollFlags::POLLIN),
            PollFd::new(stop.as_fd(), PollFlags::POLLIN),
            PollFd::new(cli_endpoint.listener.as_fd(), PollFlags::POLLIN),
        ];
        if nix::unistd::getppid() != launcher {
            break;
        }
        kernel.native.reap();
        kernel.runtime_state.tick(&kernel.changes);
        kernel.expire_deposits(false)?;
        let _ = crate::store::maintenance::tick(
            &mut maintenance,
            kernel.store.actor(),
            kernel.turns.has_active_turns(),
            Instant::now(),
        );
        if last_sweep.elapsed() >= Duration::from_secs(30) {
            kernel.assets.sweep_expired(Instant::now())?;
            last_sweep = Instant::now();
        }
        match poll(&mut fds, 250_u16) {
            Ok(0) => continue,
            Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => return Err(Error::Stopped),
            Ok(_) => {}
        }
        if fds[1].any().unwrap_or(false) {
            break;
        }
        if fds[2].any().unwrap_or(false) {
            let (mut cli_sock, _) = cli_endpoint.listener.accept()?;
            cli_workers.retain(|(_, h)| !h.is_finished());
            if cli_workers.len() < wire::cli_sock::MAX_CLI_CONNECTIONS {
                let kernel = kernel.clone();
                cli_workers.push((
                    cli_sock.try_clone()?,
                    thread::Builder::new().spawn(move || {
                        let _ = kernel.handle_cli_connection(&mut cli_sock);
                        let _ = cli_sock.shutdown(Shutdown::Both);
                    })?,
                ));
            }
        }
        if !fds[0].any().unwrap_or(false) {
            continue;
        }
        let (mut socket, _) = listener.accept()?;
        workers.retain(|(_, h)| !h.is_finished());
        if workers.len() >= 32 {
            continue;
        }
        let kernel = kernel.clone();
        let wake = wake.try_clone()?;
        workers.push((
            socket.try_clone()?,
            thread::Builder::new().spawn(move || {
                let _ = kernel.connection(&mut socket, wake);
                let _ = socket.shutdown(Shutdown::Both);
            })?,
        ));
    }
    drop(turn_host);
    let mcp_res = kernel.resources.shutdown_ade_mcp();
    kernel.resources.browser.stop_opening();
    kernel.voice.shutdown();
    kernel.hiring.shutdown();
    for (socket, h) in workers {
        let _ = socket.shutdown(Shutdown::Both);
        let _ = h.join();
    }
    for (socket, h) in cli_workers {
        let _ = socket.shutdown(Shutdown::Both);
        let _ = h.join();
    }
    kernel.resources.teardown_managed_procs();
    kernel.expire_deposits(true).and(mcp_res)
}

use crate::ids::*;
use crate::store::{Event, Fence, Switch, Target};
use std::time::Instant;
use uuid::Uuid;
impl Kernel {
    fn execute(&self, cmd: Request, runtime: &mut Runtime<'_>) -> Result<Reply> {
        let db = &self.store;
        // Serialize native check + OS operation against revocation. Never
        // hold this barrier across a socket read or an unrelated login.
        let _guard = match &cmd {
            Request::WorkspaceGroup(_) | Request::Workspace { .. } => {
                Some(self.native.barrier.read().map_err(|_| Error::Denied)?)
            }
            _ => cmd
                .native_session()
                .map(|id| {
                    let guard = self.native.barrier.read().map_err(|_| Error::Denied)?;
                    native_workspace::native(db, id)?;
                    Ok::<_, Error>(guard)
                })
                .transpose()?,
        };
        match cmd {
            Request::ResolveWorkspaceTarget {
                session_id,
                scope_id,
                rel_path,
            } => self.resolve_workspace_target(runtime.session, session_id, scope_id, &rel_path),
            Request::EnsureAdeMcpSession(session_id) => {
                let (socket_path, auth_token) =
                    self.ensure_ade_mcp_session(runtime.session, session_id)?;
                Ok(Reply::AdeMcpEndpoint {
                    socket_path,
                    auth_token,
                })
            }
            Request::ActiveAdeMcpCount => {
                self.gate.application(runtime.session)?;
                Ok(Reply::Count(self.resources.active_ade_mcp_count()))
            }
            Request::WorkspaceGroup(members) => {
                let grant = NativeGrant::cwd(db)?;
                let id = db.group(&members)?;
                let session = db.session(Target::Group(id), Some(grant.resolved.clone()))?;
                grant.attach(db, session)?;
                Ok(Reply::Saved(session.into()))
            }
            Request::Group(members) => {
                let id = db.group(&members)?;
                Ok(Reply::Saved(db.session(Target::Group(id), None)?.into()))
            }
            Request::Begin(session, bot) => Ok(Reply::Started(db.begin(session, bot)?)),
            Request::Inspect(agent, profile, system) => runtime.inspect(agent, profile, system),
            Request::Enrollment(backend) => runtime.enrollment(backend),
            Request::Login(backend) => runtime.login(backend),
            Request::GuideReport => Ok(Reply::Stopped(
                runtime.guide_stop.take().ok_or(Error::Denied)?,
            )),
            Request::CloseGuide => runtime.close_guide(),
            Request::DeleteSecret(backend) => runtime.delete_secret(backend, false),
            Request::Revoke(backend) => runtime.delete_secret(backend, true),
            Request::PreviewInstall => runtime.preview(),
            Request::Install(id) => runtime.install(id),
            Request::Bind(backend, pin) => runtime.bind(backend, pin),
            Request::Start(f, mode) => runtime.start(f, mode, false),
            Request::StartWithCredential(f, mode) => runtime.start(f, mode, true),
            Request::RunCapabilities(f) => runtime.capabilities(f),
            Request::Running(f) => runtime.running(f),
            Request::Remember(f, d, text, old) => {
                Ok(Reply::Saved(db.memory_for(f)?.save(d, &text, old)?))
            }
            Request::Forget(f, d, id) => {
                db.memory_for(f)?.delete(d, id)?;
                Ok(Reply::Ok)
            }
            Request::Undo(f, d, id) => {
                db.memory_for(f)?.undo(d, id)?;
                Ok(Reply::Ok)
            }
            Request::Search(f, term) => {
                Ok(Reply::Entries(db.memory_for(f)?.search(term.as_deref())?))
            }
            Request::Account(u) => Ok(Reply::Recorded(self.telemetry.record(u)?)),
            Request::Quota(id, n, source) => {
                self.telemetry.quota(id, n, source)?;
                Ok(Reply::Ok)
            }
            Request::Intent(f, id) => {
                db.intent(f, id)?;
                Ok(Reply::Ok)
            }
            Request::Receipt(f, id, digest) => {
                db.receipt(f, id, digest)?;
                Ok(Reply::Ok)
            }
            Request::Cancel(f) => runtime.cancel(f),
            // A wire DTO cannot stand in for the backend's receipt.
            Request::Synced(..) => Err(Error::Denied),
            Request::Resume(f) => Ok(Reply::Binding(db.resume(f)?)),
            Request::Workspace { backends } => {
                let grant = NativeGrant::cwd(db)?;
                let bot = db.bot(&backends)?;
                let session = db.session(Target::Direct(bot), Some(grant.resolved.clone()))?;
                grant.attach(db, session)?;
                Ok(Reply::Started(db.begin(session, bot)?))
            }
            Request::Open { backends } => {
                let bot = db.bot(&backends)?;
                let session = db.session(Target::Direct(bot), None)?;
                Ok(Reply::Started(db.begin(session, bot)?))
            }
            Request::Switch(f, why) => runtime.switch(f, why),
            Request::Since(id, seq) => {
                let mut page = vec![];
                let mut remaining = MAX_FRAME - 16;
                for event in db.since(id, seq)? {
                    let len = serde_json::to_vec(&event)
                        .map_err(|_| Error::Invalid)?
                        .len()
                        + 1;
                    if len > remaining {
                        if page.is_empty() {
                            return Err(Error::Invalid);
                        }
                        break;
                    }
                    remaining -= len;
                    page.push(event);
                }
                Ok(Reply::Events(page))
            }
            _ => Err(Error::Invalid),
        }
    }
}

impl Request {
    fn native_session(&self) -> Option<SessionId> {
        use Request::*;
        match self {
            Begin(session, _) => Some(*session),
            Start(f, _)
            | StartWithCredential(f, _)
            | RunCapabilities(f)
            | Running(f)
            | Remember(f, ..)
            | Forget(f, ..)
            | Undo(f, ..)
            | Search(f, _)
            | Intent(f, _)
            | Resume(f)
            | Cancel(f)
            | Switch(f, _) => Some(f.session),
            // An authenticated attempt-scoped write may reconcile a prior
            // intent after revocation. Store::receipt checks the full fence,
            // key and digest in one UPDATE, without any directory access.
            Receipt(..) => None,
            // Historical event reads confer no execution.
            _ => None,
        }
    }
    fn policy(&self, subject: Uuid) -> (Uuid, Op) {
        use Request::*;
        match self {
            Begin(session, _) => ((*session).into(), Op::Write),
            Since(session, _) => ((*session).into(), Op::Read),
            Search(f, _) | RunCapabilities(f) | Running(f) | Resume(f) => {
                (f.attempt.into(), Op::Read)
            }
            Switch(f, _)
            | Delta(f, _)
            | Intent(f, _)
            | Receipt(f, _, _)
            | Cancel(f)
            | Synced(f, _, _)
            | Remember(f, _, _, _)
            | Forget(f, _, _)
            | Undo(f, _, _) => (f.attempt.into(), Op::Write),
            Start(f, _) | StartWithCredential(f, _) => (f.attempt.into(), Op::Run),
            Account(u) => (u.attempt_id.into(), Op::Write),
            Quota(id, _, _) => (*id, Op::Write),
            Bind(id, _) => ((*id).into(), Op::Write),
            Inspect(_, id, _) => ((*id).into(), Op::Read),
            Login(id) => ((*id).into(), Op::Login),
            Install(id) => (*id, Op::Install),
            PreviewInstall => (subject, Op::Install),
            DepositCredential { receipt_id, .. } => (*receipt_id, Op::Keychain),
            SubscribeVoiceSynth => (subject, Op::Read),
            ResolveWorkspaceTarget { .. } | ActiveAdeMcpCount => (subject, Op::Read),
            EnsureAdeMcpSession(_) => (subject, Op::Write),
            BeginMedia { .. }
            | AppendMedia { .. }
            | FinishMedia { .. }
            | AbortMedia { .. }
            | AttestHumanApproval { .. } => (subject, Op::Write),
            Enrollment(id) | SaveSecret(id) | DeleteSecret(id) | Revoke(id) => {
                ((*id).into(), Op::Keychain)
            }
            GuideReport | CloseGuide | WriteGuide | ReadGuide => (subject, Op::Login),
            Open { .. } | Workspace { .. } | Group(_) | WorkspaceGroup(_) | Shutdown => {
                (subject, Op::Write)
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LeaderExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Termination {
    pub reason: crate::platform::StopReason,
    pub protocol_cancel: crate::platform::ProtocolCancel,
    pub eof: bool,
    pub leader_exit: Option<LeaderExit>,
    pub group_cleanup: crate::platform::Cleanup,
    pub cleanup: crate::platform::Cleanup,
}
impl From<crate::platform::StopReport> for Termination {
    fn from(report: crate::platform::StopReport) -> Self {
        use std::os::unix::process::ExitStatusExt;
        Self {
            reason: report.reason,
            protocol_cancel: report.protocol_cancel,
            eof: report.eof,
            leader_exit: report.leader_exit.map(|status| LeaderExit {
                code: status.code(),
                signal: status.signal(),
            }),
            group_cleanup: report.group_cleanup,
            cleanup: report.cleanup,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovery {
    pub observed_at: u64,
    pub candidate_sources: Vec<crate::platform::CandidateSource>,
    pub reason: crate::platform::InspectionReason,
    pub installation: Installation,
    pub auth: crate::platform::Auth,
    pub protocol: crate::platform::Protocol,
    pub profile: BackendId,
    pub adapter: u32,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ConsumerStop {
    pub fence: Fence,
    pub cancelled: bool,
    pub stop: Termination,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Revocation {
    pub consumers: Vec<ConsumerStop>,
    pub deleted: bool,
    pub pending: bool,
}
pub use wire::{DraftOrigin, OfflineReason};

/// L2 installation approval. Does not expose a native launch option on UDS.
pub use wire::{NativeEvidence, NativeProfile};
pub fn serve_native(
    root: &Path,
    key: [u8; 32],
    gate: &AuthGate,
    session: &Session,
    permit: crate::platform::Permit,
    profile: NativeProfile,
) -> Result<()> {
    serve_native_with_selection(root, key, gate, session, permit, profile, None)
}
pub fn serve_native_with_selection(
    root: &Path,
    key: [u8; 32],
    gate: &AuthGate,
    session: &Session,
    permit: crate::platform::Permit,
    profile: NativeProfile,
    proof: Option<&hex_agent::cli_selection::Evidence<'_>>,
) -> Result<()> {
    serve_native_host(
        root,
        key,
        gate,
        session,
        permit,
        (profile, proof),
        HostServices::default(),
    )
}

pub const KIND_GITHUB_ACCOUNT_SCOPE: &str = "GitHubAccountScope";
pub const KIND_GITHUB_ACCOUNT_BINDING: &str = "GitHubAccountBinding";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredGitHubAccountScope {
    account_scope: hex_protocol::ScmAccountScope,
    repository: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredGitHubAccountBinding {
    account_scope: hex_protocol::ScmAccountScope,
}

/// Persists an authorized `(ScmAccountScope, "owner/repo")` pair into the daemon store so
/// production `serve_configured` dynamically discovers and authorizes it on startup (`P0-8`).
pub fn register_github_account_scope(
    store: &Store,
    account_scope: hex_protocol::ScmAccountScope,
    repository: String,
) -> Result<()> {
    let key = format!(
        "{}:{}:{}",
        account_scope.host, account_scope.account_id, repository
    );
    let body = serde_json::to_string(&StoredGitHubAccountScope {
        account_scope,
        repository,
    })
    .map_err(|_| Error::Invalid)?;
    store.db.write(move |db| {
        db.execute(
            "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)",
            rusqlite::params![KIND_GITHUB_ACCOUNT_SCOPE, key, body],
        )?;
        Ok(())
    })
}

/// Dynamically discovers authorized GitHub `(ScmAccountScope, "owner/repo")` pairs from the
/// daemon's persisted store (`GitHubAccountScope`, `PrWatchBinding`, and unambiguous
/// `GitHubAccountBinding` matched against bound `workspace_path_roots` origin remotes).
pub fn discover_authorized_github_scopes(
    store: &Store,
) -> Vec<(hex_protocol::ScmAccountScope, String)> {
    let loaded = store.db.call(|db| {
        let mut scopes: Vec<(hex_protocol::ScmAccountScope, String)> = Vec::new();
        let mut bindings: Vec<hex_protocol::ScmAccountScope> = Vec::new();
        let mut push_unique = |acct: hex_protocol::ScmAccountScope, repo: String| {
            if !scopes.iter().any(|(a, r)| a == &acct && r == &repo) {
                scopes.push((acct, repo));
            }
        };
        if let Ok(mut stmt) = db.prepare("SELECT body FROM wire_records WHERE kind=?1 ORDER BY id")
            && let Ok(rows) = stmt.query_map([KIND_GITHUB_ACCOUNT_SCOPE], |r| r.get::<_, String>(0))
        {
            for raw in rows.flatten() {
                if let Ok(rec) = serde_json::from_str::<StoredGitHubAccountScope>(&raw) {
                    push_unique(rec.account_scope, rec.repository);
                }
            }
        }
        if let Ok(mut stmt) =
            db.prepare("SELECT body FROM wire_records WHERE kind='PrWatchBinding' ORDER BY id")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for raw in rows.flatten() {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
                    && let Some(acct_v) = val.get("account_scope")
                    && let Ok(acct) =
                        serde_json::from_value::<hex_protocol::ScmAccountScope>(acct_v.clone())
                    && let Some(repo) = val.get("repository").and_then(|v| v.as_str())
                {
                    push_unique(acct, repo.to_owned());
                }
            }
        }
        if let Ok(mut stmt) = db.prepare("SELECT body FROM wire_records WHERE kind=?1 ORDER BY id")
            && let Ok(rows) =
                stmt.query_map([KIND_GITHUB_ACCOUNT_BINDING], |r| r.get::<_, String>(0))
        {
            for raw in rows.flatten() {
                if let Ok(rec) = serde_json::from_str::<StoredGitHubAccountBinding>(&raw) {
                    bindings.push(rec.account_scope);
                }
            }
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        if let Ok(mut stmt) = db.prepare("SELECT DISTINCT canonical_path FROM workspace_path_roots")
            && let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0))
        {
            for p in rows.flatten() {
                roots.push(PathBuf::from(p));
            }
        }
        Ok((scopes, bindings, roots))
    });
    let Ok((mut scopes, bindings, roots)) = loaded else {
        return Vec::new();
    };
    for root in roots {
        if let Ok(Some(remote)) = crate::scm::resolve_origin_remote(&root) {
            let mut matches = bindings
                .iter()
                .filter(|b| crate::scm::hosts_compatible(&b.host, &remote.host));
            if let Some(first) = matches.next()
                && matches.next().is_none()
            {
                let repo = format!("{}/{}", remote.owner, remote.repo);
                if !scopes.iter().any(|(a, r)| a == first && r == &repo) {
                    scopes.push((first.clone(), repo));
                }
            }
        }
    }
    scopes
}

/// Lowest-level HTTP wire hop callback used exclusively to direct the production
/// [`ProdGitHubHttp`] adapter at a controlled loopback server during E2E verification
/// without bypassing header translation, `GitHubQuotas`, ETag caching, or `QuotaReserveGate`.
pub type GitHubWireHopFn = Arc<
    dyn Fn(
            &hex_core::scm_worktree::AccountScope,
            &str,
            &str,
            &[(String, String)],
            &str,
        ) -> crate::scm::ApiResult<crate::scm::HttpResponse>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct GitHubWireOverride {
    pub registered_ghe: Option<String>,
    pub token: zeroize::Zeroizing<String>,
    pub hop: GitHubWireHopFn,
}

/// Production GitHub HTTP adapter delegating 100% of host/path validation, conditional
/// `If-None-Match`/`If-Modified-Since` construction, `QuotaReserveGate` reservation, `304`
/// quota refund, `403`/`429` backoff, and verbatim header sanitization through ONE single
/// `hex_agent::live::github_http::GitHubHttpTransport` pipeline (`P0-8`, `INV-ADE-29`).
pub struct ProdGitHubHttp {
    quotas: std::sync::Mutex<
        std::collections::HashMap<
            hex_core::scm_worktree::AccountScope,
            Arc<hex_agent::live::github_http::GitHubQuotas>,
        >,
    >,
    registered_ghe: Option<String>,
    wire_override: Option<GitHubWireOverride>,
}

/// Builds a [`ProdGitHubHttp`] whose ONLY substituted seam is the lowest-level raw HTTP
/// exchange inside `GitHubHttpTransport`, preserving 100% of the single shared pipeline.
pub fn prod_github_http_with_wire_override(wire_override: GitHubWireOverride) -> ProdGitHubHttp {
    ProdGitHubHttp::with_wire_override(wire_override)
}

impl ProdGitHubHttp {
    fn new(registered_ghe: Option<String>) -> Self {
        Self {
            quotas: Default::default(),
            registered_ghe,
            wire_override: None,
        }
    }

    fn with_wire_override(wire_override: GitHubWireOverride) -> Self {
        Self {
            quotas: Default::default(),
            registered_ghe: wire_override.registered_ghe.clone(),
            wire_override: Some(wire_override),
        }
    }

    fn header_val<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn resolve_token(host: &str) -> crate::scm::ApiResult<zeroize::Zeroizing<String>> {
        let hostname = if host == "api.github.com" {
            "github.com"
        } else {
            host
        };
        let gh_bin = ["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/usr/bin/gh"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
            .ok_or(crate::scm::ApiError::Status(401))?;
        let mut cmd = std::process::Command::new(gh_bin);
        cmd.env_clear();
        if let Some(home) = std::env::var_os("HOME") {
            cmd.env("HOME", home);
        }
        cmd.env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
        let output = cmd
            .args(["auth", "token", "--hostname", hostname])
            .output()
            .map_err(|_| crate::scm::ApiError::Status(401))?;
        if !output.status.success() {
            return Err(crate::scm::ApiError::Status(401));
        }
        let raw = String::from_utf8(output.stdout).map_err(|_| crate::scm::ApiError::Malformed)?;
        let token = zeroize::Zeroizing::new(raw.trim().to_owned());
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(crate::scm::ApiError::Status(401));
        }
        Ok(token)
    }

    fn quotas_for(
        &self,
        scope: &hex_core::scm_worktree::AccountScope,
    ) -> crate::scm::ApiResult<Arc<hex_agent::live::github_http::GitHubQuotas>> {
        let mut map = self
            .quotas
            .lock()
            .map_err(|_| crate::scm::ApiError::Malformed)?;
        Ok(map
            .entry(scope.clone())
            .or_insert_with(|| Arc::new(hex_agent::live::github_http::GitHubQuotas::default()))
            .clone())
    }

    fn send_sync(
        &self,
        request: crate::scm::HttpRequest,
    ) -> crate::scm::ApiResult<crate::scm::HttpResponse> {
        if !matches!(request.method, "GET" | "POST") {
            return Err(crate::scm::ApiError::Status(403));
        }
        let quotas = self.quotas_for(&request.scope)?;
        let token = match &self.wire_override {
            Some(ov) => ov.token.clone(),
            None => Self::resolve_token(request.scope.host())?,
        };
        let mut transport = hex_agent::live::github_http::GitHubHttpTransport::bind(
            request.scope.clone(),
            self.registered_ghe.as_deref(),
            token,
            quotas,
        )
        .map_err(|_| crate::scm::ApiError::Status(401))?;
        if let Some(ov) = &self.wire_override {
            let hop = Arc::clone(&ov.hop);
            let scope = request.scope.clone();
            transport = transport.with_raw_exchange(Arc::new(move |method, url, headers, body| {
                let path = url
                    .split_once("://")
                    .and_then(|(_, rest)| rest.find('/').map(|idx| &rest[idx..]))
                    .unwrap_or("/");
                let resp =
                    (hop)(&scope, method, path, headers, body.unwrap_or("")).map_err(|err| {
                        match err {
                            crate::scm::ApiError::Quota(_) => hex_agent::AgentError::Budget,
                            crate::scm::ApiError::Status(401 | 403) => {
                                hex_agent::AgentError::Denied
                            }
                            _ => hex_agent::AgentError::Unavailable,
                        }
                    })?;
                Ok(hex_agent::live::github_http::GitHubRawExchangeResponse {
                    status: resp.status,
                    headers: resp.headers,
                    body: resp.body,
                })
            }));
        }
        let conditional = hex_agent::live::github_http::GitHubConditionalHeaders {
            if_none_match: Self::header_val(&request.headers, "If-None-Match"),
            if_modified_since: Self::header_val(&request.headers, "If-Modified-Since"),
        };
        let body = if request.method == "POST" {
            Some(request.body)
        } else {
            None
        };
        let gh_resp = transport
            .send_blocking_with_headers(
                &request.path,
                body,
                None,
                conditional,
                hex_core::scm_worktree::RequestPriority::UserInitiated,
            )
            .map_err(|err| match err {
                hex_agent::AgentError::Budget => crate::scm::ApiError::Quota(
                    hex_core::scm_worktree::QuotaDenyReason::QuotaExhausted {
                        reset_at: hex_core::LogicalTime::new(0),
                    },
                ),
                hex_agent::AgentError::Denied => crate::scm::ApiError::Status(403),
                hex_agent::AgentError::TooLarge => crate::scm::ApiError::Malformed,
                _ => crate::scm::ApiError::Status(503),
            })?;
        let mut headers = Vec::new();
        if let Some(v) = gh_resp.etag_header {
            headers.push(("ETag".to_owned(), v));
        }
        if let Some(v) = gh_resp.link_header {
            headers.push(("Link".to_owned(), v));
        }
        if let Some(v) = gh_resp.retry_after_secs {
            headers.push(("Retry-After".to_owned(), v.to_string()));
        }
        if let Some(v) = gh_resp.ratelimit_limit {
            headers.push(("X-RateLimit-Limit".to_owned(), v.to_string()));
        }
        if let Some(v) = gh_resp.ratelimit_remaining {
            headers.push(("X-RateLimit-Remaining".to_owned(), v.to_string()));
        }
        if let Some(v) = gh_resp.ratelimit_reset {
            headers.push(("X-RateLimit-Reset".to_owned(), v.to_string()));
        }
        if let Some(v) = gh_resp.ratelimit_resource {
            headers.push(("X-RateLimit-Resource".to_owned(), v));
        }
        Ok(crate::scm::HttpResponse {
            status: gh_resp.status,
            headers,
            body: gh_resp.body,
        })
    }
}

impl crate::scm::Http for ProdGitHubHttp {
    fn send(
        &self,
        request: crate::scm::HttpRequest,
    ) -> impl Future<Output = crate::scm::ApiResult<crate::scm::HttpResponse>> + Send {
        let res = self.send_sync(request);
        std::future::ready(res)
    }
}

/// Attaches the production `hex_agent::live::github_http` transport onto [`HostServices`].
pub fn with_production_github(
    host: HostServices,
    allowed: Vec<(hex_protocol::ScmAccountScope, String)>,
    registered_ghe: Option<String>,
) -> HostServices {
    host.with_github(allowed, ProdGitHubHttp::new(registered_ghe))
}

fn with_production_github_wire_override(
    host: HostServices,
    allowed: Vec<(hex_protocol::ScmAccountScope, String)>,
    wire_override: GitHubWireOverride,
) -> HostServices {
    host.with_github(allowed, ProdGitHubHttp::with_wire_override(wire_override))
}

/// Only the native composition root may supply evidence for this approved installation.
pub fn serve_native_host(
    root: &Path,
    key: [u8; 32],
    gate: &AuthGate,
    session: &Session,
    permit: crate::platform::Permit,
    (profile, proof): (
        NativeProfile,
        Option<&hex_agent::cli_selection::Evidence<'_>>,
    ),
    mut host: HostServices,
) -> Result<()> {
    gate.consume(session, profile.id, Op::Run, permit)?;
    let providers =
        wire::Providers::native(key, profile, proof, std::mem::take(&mut host.evidence))?;
    serve_configured(
        root,
        key,
        None,
        Box::new(crate::platform::Protected),
        || true,
        Default::default(),
        Some(LiveSource::Live(providers, Some(Box::new(host)))),
    )
}

// Only the library test binary substitutes the secret store and final HTTPS hop.
// The actual daemon, native probe, service lookup, authorization and lease run unchanged.
#[cfg(all(test, target_os = "macos"))]
pub(crate) mod relay_fixture {
    use super::*;
    use crate::platform::{
        LocalStore,
        probe_cache::{InferenceLease, InferenceTarget},
        relay_issuer::{RelayPlan, ServiceGrant},
    };
    use hex_agent::{AgentError::Denied, Api, live::inference_relay::Relay};
    use std::{cell::Cell, sync::mpsc::Sender};

    type Hold = Sender<(Arc<Relay>, InferenceLease)>;
    thread_local! {
        pub(crate) static STORE: Cell<Option<LocalStore>> = const { Cell::new(None) };
        pub(crate) static UPSTREAM: Cell<Option<Peer>> = const { Cell::new(None) };
        pub(crate) static HOLD: Cell<Option<Hold>> = const { Cell::new(None) };
    }

    pub(crate) struct Peer {
        pub address: std::net::SocketAddr,
        pub key: Uuid,
        pub app: [u8; 32],
        pub hold: Hold,
    }

    impl Peer {
        pub(in crate::transport) fn redirect(
            &self,
            kernel: &std::sync::Weak<Kernel>,
            grant: &ServiceGrant,
            mut plan: RelayPlan,
        ) -> Option<RelayPlan> {
            if grant.endpoint != "https://approved.invalid/v1/responses"
                || grant.model != "m"
                || grant.fixture.is_some()
            {
                return None;
            }
            let kernel = kernel.clone();
            let (address, key, app, hold) = (self.address, self.key, self.app, self.hold.clone());
            plan.bind = Box::new(move |scope| {
                let k = kernel.upgrade().ok_or(Denied)?;
                let challenge = k.gate.challenge().map_err(|_| Denied)?;
                let proof = AppKey::new(app).prove(challenge.bytes());
                let session = k.gate.accept(challenge, &proof).map_err(|_| Denied)?;
                let host = crate::platform::Host::new(&k.gate, &session);
                let secret = k.vault.read_at(&host, key).map_err(|_| Denied)?;
                if secret.as_slice() != b"fixture-only-canary" {
                    return Err(Denied);
                }
                let relay = Relay::loopback(Api::OpenAiResponses, address, scope)?;
                HOLD.set(Some(hold.clone()));
                Ok(relay)
            });
            Some(plan)
        }
    }

    impl RelayControl {
        pub(crate) fn authorize(&self, t: &InferenceTarget) -> Option<ServiceGrant> {
            self.0.upgrade()?.relay_authority.authorize(t)
        }

        pub(crate) fn actor(&self) -> Result<crate::store::actor::Actor> {
            Ok(self.0.upgrade().ok_or(Error::Stopped)?.store.db.clone())
        }

        pub(crate) fn deposit(
            &self,
            client: &mut Client,
            challenge: &hex_protocol::CredentialEnrollmentChallenge,
            app: &[u8; 32],
        ) -> Result<()> {
            use ring::{aead::*, hkdf};
            let epoch = self.0.upgrade().ok_or(Error::Stopped)?.epoch.get();
            let id = Uuid::try_parse(challenge.credential_receipt_id.as_str())
                .map_err(|_| Error::Invalid)?;
            let body = serde_json::to_vec(challenge).map_err(|_| Error::Invalid)?;
            let digest = *hex_core::sha256(&body).as_bytes();
            let context = [epoch.to_be_bytes().as_slice(), id.as_bytes(), &digest].concat();
            let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"hex-deposit-aead-v1").extract(app);
            let info = [b"key".as_slice(), &context];
            let key = LessSafeKey::new(
                prk.expand(&info, &CHACHA20_POLY1305)
                    .map_err(|_| Error::Invalid)?
                    .into(),
            );
            let aad = [b"hex-deposit-v1".as_slice(), &context].concat();
            let mut data = b"replacement-synthetic".to_vec();
            key.seal_in_place_append_tag(
                Nonce::assume_unique_for_key([7; 12]),
                Aad::from(aad),
                &mut data,
            )
            .map_err(|_| Error::Invalid)?;
            send(
                &mut client.0,
                &Request::DepositCredential {
                    receipt_id: id,
                    binding_digest: digest,
                },
            )?;
            client.0.transmit(&[vec![7; 12], data].concat())?;
            match client.response()? {
                Reply::CredentialDeposited { .. } => Ok(()),
                _ => Err(Error::Denied),
            }
        }
    }
}
