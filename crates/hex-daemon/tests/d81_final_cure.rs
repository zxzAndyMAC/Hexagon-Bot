//! D81 Final Championship Integration Regression Suite (`INV-D81-01..08`, `INV-D81-10`).
//!
//! Covers all Stage 2A (`D81-BACKEND-CORE`) invariants with positive and negative controls:
//! - `INV-D81-01`: Tier 2 CLI/ACP re-probe stability and fail-closed revocation on binary identity drift.
//! - `INV-D81-02`: Verified non-`composer` HTTP service never shadows ready Tier 2 on `ComposeDraft`;
//!   verified `composer` HTTP service takes priority over Tier 2.
//! - `INV-D81-03`: Persisted `ModelService` `Verified` survives >300s and shares verified state across
//!   sibling fetched models; tampering `Verification` stamp or disabling immediately invalidates.
//! - `INV-D81-04`: Foreground (`background == false`) selection/dispatch allows `enabled && Stored`
//!   non-`Failed(Unauthorized)` services while `#233` `ListBackends` remains honest (`Unknown` /
//!   `Unauthenticated`) and background (`background == true`) strictly requires `Verified + composer`.
//! - `INV-D81-05`: `context::limits()` output reserve formula (16_384 / 8_192 / 2_048 / 2_048 loopback),
//!   and honest `Stop::Truncated` (`ErrorCode::ContextOverflow`, never `BackendUnavailable`).
//! - `INV-D81-06`: DirectLlm HTTP turns preserve all 10 `read_file` (`ReadChip`) tool receipts across
//!   `Q::LoadSession` reload on BOTH normal completion AND mid-turn failure (`Truncated` and HTTP 500),
//!   bounded by `MAX_PERSISTED_RECEIPTS = 16` + 32 KiB guardrail with 0 duplicate timeline entries.
//! - `INV-D81-07`: `DeleteService` returns `ErrorCode::Conflict` with clear actionable human-readable
//!   reasons for all 3 reference kinds (`FallbackChain`, `background_utility_route`,
//!   `image_generation_route`), never bare `"Conflict"`.
//! - `INV-D81-08`: `DeleteSpeechCredential` atomically deletes DB row, retires Keychain key, notifies
//!   changes, returns `SpeechCredentialDeleted`, is idempotent on empty state, and leaks zero plaintext.
//! - `INV-D81-10`: L1 handoff prompt retains `"Request approval before writing files"` and explicitly
//!   instructs direct edit/shell tool invocation rather than async question tools.

use hex_daemon::{
    Error,
    auth::AppKey,
    platform::{Agent, SecretStore},
    transport::{Client, HostServices, Reply, Request, serve_host, serve_with_store},
};
use hex_protocol::{
    self as protocol, ApprovalReceiptId, BackendDispatchReadiness, BackendId, BackendKind,
    BackendUiPrimaryState, ClientFrame, CommandId, CommandRequest as C, CommandResponse as A,
    ComposeDraftKind, ComposeDraftRequest, EffortSpec, ErrorCode, FallbackSlot, FallbackSlotHealth,
    ModelDescriptor, ModelRoute, ModelServiceProtocol, QueryRequest as Q, QueryResponse as R,
    SafeU64, ServerFrame, ServiceDraftInput, ServiceKeyState, ServiceTestMode, ServiceTestState,
    ServiceView, SessionId, SessionTarget, SpeechConfigPatch, SpeechCredentialProvider,
    StreamDeltaEvent, StreamPayload, StreamTopic, SubscriptionId, TimelineEntryKind,
    ToolExecutionStatus, ToolExecutionTier, ToolPermissionProfile, TurnId, WorkspaceScope,
};
use ring::{
    aead,
    digest::{SHA256, digest as ring_sha256},
    hkdf,
};
use rusqlite::{Connection, params};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::TempDir;
use uuid::Uuid;
use zeroize::Zeroizing;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [81; 32];
static SERIAL: Mutex<()> = Mutex::new(());

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_millis() as u64)
}

fn cmd_frame(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: fresh_id().into(),
        command,
    }
}

fn query_frame(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: fresh_id().into(),
        query,
    }
}

fn sha256_json(val: &impl serde::Serialize) -> Test<[u8; 32]> {
    let raw = serde_json::to_string(val)?;
    let d = ring_sha256(&SHA256, raw.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    Ok(out)
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn write_exec(path: &Path, body: &str) -> Test {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn temp_root(prefix: &str) -> Test<(TempDir, PathBuf, PathBuf)> {
    let tmp = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in("/private/tmp")?;
    let base = tmp.path().canonicalize()?;
    let home = private_dir(&base, "home")?;
    for rel in [
        ".local",
        ".local/bin",
        ".codex",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        private_dir(&home, rel)?;
    }
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","display_name":"GPT 5.4","visibility":"list","supported_in_api":true,"supported_reasoning_levels":[{"effort":"low","description":"low"},{"effort":"high","description":"high"}]}]}"#,
    )?;
    let repo = private_dir(&home, "repo-d81")?;
    fs::write(repo.join("README.md"), "hello-d81\n")?;
    Ok((tmp, home, repo))
}

#[derive(Clone, Default)]
struct MemorySecretStore {
    map: Arc<Mutex<HashMap<Uuid, Zeroizing<Vec<u8>>>>>,
    reads: Arc<AtomicUsize>,
    removals: Arc<AtomicUsize>,
}

impl MemorySecretStore {
    fn key_count(&self) -> usize {
        self.map.lock().map(|m| m.len()).unwrap_or(0)
    }
}

impl SecretStore for MemorySecretStore {
    fn put(&self, id: Uuid, bytes: &[u8]) -> hex_daemon::Result<()> {
        self.map
            .lock()
            .map_err(|_| Error::Stopped)?
            .insert(id, Zeroizing::new(bytes.to_vec()));
        Ok(())
    }
    fn read(&self, id: Uuid) -> hex_daemon::Result<Zeroizing<Vec<u8>>> {
        self.reads.fetch_add(1, Ordering::AcqRel);
        self.map
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(&id)
            .cloned()
            .ok_or(Error::Denied)
    }
    fn remove(&self, id: Uuid) -> hex_daemon::Result<()> {
        self.removals.fetch_add(1, Ordering::AcqRel);
        self.map.lock().map_err(|_| Error::Stopped)?.remove(&id);
        Ok(())
    }
}

struct Daemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start(home: &Path) -> Test<Self> {
        let services = HostServices::default().with_home_dir(home.to_owned());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn start_with_store(
        home: &Path,
        store: impl SecretStore + Send + Sync + 'static,
    ) -> Test<Self> {
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_with_store(&run, KEY, None, store));
        Ok(Self {
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn stop(mut self) -> Test {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok(())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    let dbg = format!("{cmd:?}");
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command failed ({dbg}): {frame:?}").into()),
    }
}

fn command_err(c: &mut Client, cmd: C) -> Test<(ErrorCode, String)> {
    let dbg = format!("{cmd:?}");
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::Error { error, .. } => Ok((error.code, error.message)),
        frame => Err(format!("expected Error ({dbg}), got: {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    let dbg = format!("{q:?}");
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query failed ({dbg}): {frame:?}").into()),
    }
}

fn attest(
    c: &mut Client,
    kind: &str,
    target_id: &str,
    expected_rev_or_pin: String,
    resource_digest: [u8; 32],
    decision_digest: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: target_id.into(),
        expected_rev_or_pin,
        resource_digest,
        decision_digest,
    })?
    else {
        return Err("AttestHumanApproval failed".into());
    };
    Ok(id.to_string().into())
}

fn seal_credential(
    key: &[u8; 32],
    epoch: u64,
    receipt_id: &str,
    binding_digest: [u8; 32],
    secret: &[u8],
) -> Test<Vec<u8>> {
    let receipt = Uuid::parse_str(receipt_id)?;
    let epoch_be = epoch.to_be_bytes();
    let info: &[&[u8]] = &[b"key", &epoch_be, receipt.as_bytes(), &binding_digest];
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"hex-deposit-aead-v1").extract(key);
    let okm = prk
        .expand(info, &aead::CHACHA20_POLY1305)
        .map_err(|_| "hkdf expand")?;
    let aead_key = aead::LessSafeKey::new(aead::UnboundKey::from(okm));
    let aad = [
        b"hex-deposit-v1".as_slice(),
        &epoch_be,
        receipt.as_bytes(),
        &binding_digest,
    ]
    .concat();
    let nonce = [9u8; 12];
    let mut ct = secret.to_vec();
    let tag = aead_key
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad),
            &mut ct,
        )
        .map_err(|_| "seal")?;
    let mut payload = Vec::with_capacity(12 + ct.len() + 16);
    payload.extend_from_slice(&nonce);
    payload.extend_from_slice(&ct);
    payload.extend_from_slice(tag.as_ref());
    Ok(payload)
}

fn raw_deposit(
    sock_path: &Path,
    key: &[u8; 32],
    receipt_id: Uuid,
    binding_digest: [u8; 32],
    sealed: &[u8],
) -> Test<Reply> {
    let mut stream = UnixStream::connect(sock_path)?;
    let app_key = AppKey::new(*key);
    let mut nonce = [0u8; 32];
    stream.read_exact(&mut nonce)?;
    let client_nonce = [0x51u8; 32];
    stream.write_all(&[app_key.prove(&nonce), client_nonce].concat())?;
    let mut ack = [0u8; 32];
    stream.read_exact(&mut ack)?;

    let write_frame = |io: &mut UnixStream, bytes: &[u8]| -> Test {
        io.write_all(&(bytes.len() as u32).to_be_bytes())?;
        io.write_all(bytes)?;
        Ok(())
    };
    let req = serde_json::to_vec(&Request::DepositCredential {
        receipt_id,
        binding_digest,
    })?;
    write_frame(&mut stream, &req)?;
    write_frame(&mut stream, sealed)?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    let mut resp = vec![0u8; len];
    stream.read_exact(&mut resp)?;
    Ok(serde_json::from_slice(&resp)?)
}

fn read_http_request(stream: &mut TcpStream) -> Test<(String, String)> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut header_end = None;
    let mut content_len = 0usize;
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let hdr_str = String::from_utf8_lossy(&buf[..pos]).to_ascii_lowercase();
            content_len = hdr_str
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
        }
        if let Some(end) = header_end
            && buf.len() >= end + content_len
        {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            let body = String::from_utf8_lossy(&buf[end..end + content_len]).into_owned();
            return Ok((head, body));
        }
    }
    Err("incomplete HTTP request".into())
}

fn write_sse_headers(stream: &mut TcpStream) -> Test {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
    )?;
    Ok(())
}

fn write_sse_chunk(stream: &mut TcpStream, delta: serde_json::Value, finish: Option<&str>) -> Test {
    let payload = serde_json::json!({
        "model": "lab-chat",
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish,
        }]
    });
    stream.write_all(format!("data: {payload}\n\n").as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn write_sse_done(stream: &mut TcpStream) -> Test {
    stream.write_all(b"data: [DONE]\n\n")?;
    stream.flush()?;
    Ok(())
}

fn enroll_local_service(
    c: &mut Client,
    addr: SocketAddr,
    name: &str,
) -> Test<(ServiceView, BackendId)> {
    let A::ServicePrepared { prepared } = command(
        c,
        C::PrepareService {
            draft: ServiceDraftInput {
                preset_id: None,
                name: name.into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                base_url: format!("http://{addr}/v1"),
                local_no_key: true,
                brand_key: None,
            },
            expected_rev: None,
            target_service_id: None,
        },
    )?
    else {
        return Err("PrepareService failed".into());
    };
    let _ = query(
        c,
        Q::FetchServiceModels {
            service_or_draft_id: prepared.draft_id.to_string(),
            cursor: None,
        },
    )?;
    let A::ServiceSaved { service } = command(
        c,
        C::CreateService {
            command_id: CommandId::new(fresh_id()),
            draft_id: prepared.draft_id,
            credential_receipt_id: None,
            enabled: true,
        },
    )?
    else {
        return Err("CreateService failed".into());
    };
    let R::BackendList { backends } = query(
        c,
        Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        },
    )?
    else {
        return Err("ListBackends failed".into());
    };
    let b = backends
        .into_iter()
        .find(|b| b.display_name == name)
        .ok_or("enrolled backend missing")?;
    Ok((service, b.backend_id))
}

fn wait_backend_ready(c: &mut Client, agent: Agent) -> Test<protocol::AgentBackendStatus> {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends
            .into_iter()
            .find(|b| b.display_name == agent.binary())
            && b.orthogonal.auth == protocol::AuthState::Authenticated
            && b.ui_status.primary == BackendUiPrimaryState::Ready
            && b.dispatch_readiness == Some(BackendDispatchReadiness::ReadyDirect)
        {
            return Ok(b);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for backend {}", agent.binary()).into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn read_wire_frame(stream: &mut UnixStream) -> Test<Option<ServerFrame>> {
    let mut hdr = [0u8; 4];
    match stream.read_exact(&mut hdr) {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(hdr) as usize;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

fn open_session_stream(sock_path: &Path, session_id: &SessionId) -> Test<UnixStream> {
    let mut stream = UnixStream::connect(sock_path)?;
    let app_key = AppKey::new(KEY);
    let mut nonce = [0u8; 32];
    stream.read_exact(&mut nonce)?;
    let client_nonce = [0x52u8; 32];
    stream.write_all(&[app_key.prove(&nonce), client_nonce].concat())?;
    let mut ack = [0u8; 32];
    stream.read_exact(&mut ack)?;

    let frame = ClientFrame::Subscribe {
        subscription_id: SubscriptionId::new(fresh_id()),
        topic: StreamTopic::SessionTimeline {
            session_id: session_id.clone(),
        },
        since_seq: None,
    };
    let bytes = serde_json::to_vec(&frame)?;
    stream.write_all(&(bytes.len() as u32).to_be_bytes())?;
    stream.write_all(&bytes)?;
    stream.set_read_timeout(Some(Duration::from_millis(100)))?;
    let _ = read_wire_frame(&mut stream)?;
    Ok(stream)
}

fn wait_for_turn_terminal(
    sock_path: &Path,
    session_id: &SessionId,
    turn_id: &TurnId,
    timeout: Duration,
) -> Test<StreamDeltaEvent> {
    let mut stream = open_session_stream(sock_path, session_id)?;
    let deadline = Instant::now() + timeout;
    loop {
        if Instant::now() >= deadline {
            return Err("timed out waiting for turn terminal event".into());
        }
        let Some(ServerFrame::StreamEvent { payload, .. }) = read_wire_frame(&mut stream)? else {
            continue;
        };
        if let StreamPayload::SessionDelta { delta } = payload {
            match &delta {
                StreamDeltaEvent::TurnCompleted { turn_id: tid, .. }
                | StreamDeltaEvent::TurnFailed { turn_id: tid, .. }
                    if tid == turn_id =>
                {
                    return Ok(delta);
                }
                _ => {}
            }
        }
    }
}

fn wait_draft_origin(
    db_path: &Path,
    draft_id: &protocol::DraftId,
    timeout: Duration,
) -> Test<serde_json::Value> {
    let deadline = Instant::now() + timeout;
    loop {
        let db = Connection::open(db_path)?;
        let raw: Option<String> = db
            .query_row(
                "SELECT body FROM wire_records WHERE kind='Draft' AND id=?",
                [draft_id.as_str()],
                |r| r.get(0),
            )
            .ok();
        if let Some(raw) = raw {
            let v: serde_json::Value = serde_json::from_str(&raw)?;
            let status = v["status"].as_str().unwrap_or("");
            if status == "Ready" {
                return Ok(v["origin"].clone());
            }
            if status == "Failed" {
                return Err(format!("draft failed: {raw}").into());
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for draft {}", draft_id.as_str()).into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn install_fake_codex(home: &Path, proposal_json: &str) -> Test<PathBuf> {
    let codex_bin = home.join(".local/bin/codex");
    let delta_line = serde_json::json!({
        "method": "item/agentMessage/delta",
        "params": {
            "threadId": "th-d81",
            "turnId": "tu-d81",
            "itemId": "m1",
            "delta": proposal_json,
        }
    })
    .to_string();
    let script = format!(
        r##"#!/bin/sh
if [ "$1" = "--version" ]; then echo "codex-cli 0.177.4"; exit 0; fi
if [ "$1" = "login" ] && [ "$2" = "status" ]; then echo "Logged in using ChatGPT"; exit 0; fi
emit() {{ printf '%s\n' "$1"; }}
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{{"id":'"$rid"',"result":{{"serverInfo":{{"name":"codex","version":"0.177.4"}}}}}}'
      ;;
    *'"method":"thread/start"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{{"id":'"$rid"',"result":{{"thread":{{"id":"th-d81"}}}}}}'
      ;;
    *'"method":"turn/start"'*)
      rid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      emit '{{"id":'"$rid"',"result":{{"turn":{{"id":"tu-d81"}}}}}}'
      emit '{delta_line}'
      emit '{{"method":"turn/completed","params":{{"threadId":"th-d81","turn":{{"id":"tu-d81","status":"completed"}}}}}}'
      ;;
  esac
done
"##
    );
    write_exec(&codex_bin, &script)?;
    Ok(codex_bin)
}

#[test]
fn inv_d81_01_tier2_binary_drift_fail_closed_and_scan_stability() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d81-01-")?;
    let codex_bin = install_fake_codex(
        &home,
        r#"{"rationale":"tier2 ok","members":[{"name":"Scout","soul":"Inspect carefully"}]}"#,
    )?;
    let daemon = Daemon::start(&home)?;
    let mut c = daemon.client()?;
    let codex_b = wait_backend_ready(&mut c, Agent::Codex)?;
    assert_eq!(
        codex_b.dispatch_readiness,
        Some(BackendDispatchReadiness::ReadyDirect)
    );

    // Explicit scan without binary drift keeps Tier 2 healthy and ReadyDirect.
    let _ = command(
        &mut c,
        C::ProbeAllBackends {
            include_login_shell_path: false,
        },
    )?;
    let after_scan = wait_backend_ready(&mut c, Agent::Codex)?;
    assert_eq!(after_scan.backend_id, codex_b.backend_id);

    // Negative control: mutate binary content on disk -> identity drift immediately revokes fail-closed!
    fs::write(&codex_bin, "#!/bin/sh\necho tampered-binary\n")?;
    let R::BackendList { backends } = query(&mut c, Q::ListBackends { kind_filter: None })? else {
        return Err("ListBackends failed".into());
    };
    let drifted = backends
        .into_iter()
        .find(|b| b.backend_id == codex_b.backend_id)
        .ok_or("codex row missing")?;
    assert_eq!(
        drifted.orthogonal.installation,
        protocol::InstallationState::Missing,
        "binary drift must immediately revoke Tier 2 live entry fail-closed"
    );
    assert_eq!(
        drifted.dispatch_readiness,
        Some(BackendDispatchReadiness::NotInstalled)
    );
    daemon.stop()
}

#[test]
fn inv_d81_02_non_composer_http_service_never_shadows_tier2_compose_draft() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d81-02-")?;
    let cli = install_fake_codex(
        &home,
        r#"{"rationale":"Tier2 drafted bot","members":[{"name":"Tier2Bot","soul":"Built by Tier 2 Codex"}]}"#,
    )?;
    let starts = home.join("cli-starts");
    let inference = home.join("cli-inference");
    let script = fs::read_to_string(&cli)?
        .replacen(
            "#!/bin/sh",
            &format!("#!/bin/sh\necho x >> '{}'", starts.display()),
            1,
        )
        .replacen(
            r#"*'"method":"thread/start"'*)"#,
            &format!(
                r#"*'"method":"thread/start"'*) touch '{}' ;"#,
                inference.display()
            ),
            1,
        );
    write_exec(&cli, &script)?;

    // Loopback HTTP server supporting /models, MinimalGeneration, and ComposeDraft chat completion.
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let http_draft_hits = Arc::new(AtomicUsize::new(0));
    let http_draft_hits_c = Arc::clone(&http_draft_hits);
    let srv = thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_c.load(Ordering::Acquire) {
            let Ok((mut io, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let Ok((head, body)) = read_http_request(&mut io) else {
                continue;
            };
            if head.starts_with("GET /v1/models") {
                let payload = r#"{"data":[{"id":"lab-chat"}]}"#;
                let _ = io.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                    .as_bytes(),
                );
            } else if body.contains("Say A") {
                let _ = write_sse_headers(&mut io);
                let _ = write_sse_chunk(&mut io, serde_json::json!({"content": "A"}), Some("stop"));
                let _ = write_sse_done(&mut io);
            } else {
                http_draft_hits_c.fetch_add(1, Ordering::AcqRel);
                let proposal = r#"{"rationale":"Composer HTTP drafted bot","members":[{"name":"ComposerBot","soul":"Built by Composer HTTP"}]}"#;
                let _ = write_sse_headers(&mut io);
                let _ = write_sse_chunk(
                    &mut io,
                    serde_json::json!({"content": proposal}),
                    Some("stop"),
                );
                let _ = write_sse_done(&mut io);
            }
        }
    });

    let daemon = Daemon::start(&home)?;
    let mut c = daemon.client()?;
    let codex_b = wait_backend_ready(&mut c, Agent::Codex)?;
    let (service, http_backend) = enroll_local_service(&mut c, addr, "NonComposerLab")?;

    // Verify the HTTP service via MinimalGeneration while is_background_utility == false (composer == false).
    let kind = "TestServiceMinimalGeneration";
    let _ = attest(
        &mut c,
        kind,
        service.id.as_str(),
        service.rev.get().to_string(),
        sha256_json(&(
            service.id.as_str(),
            service.rev,
            &service.endpoint_display,
            ModelServiceProtocol::OpenAiChat,
            ServiceKeyState::LocalNoKey,
        ))?,
        sha256_json(&(kind, service.id.as_str(), "lab-chat"))?,
    )?;
    let _ = command(
        &mut c,
        C::TestService {
            service_or_draft_id: service.id.to_string(),
            mode: ServiceTestMode::MinimalGeneration,
            model_id: Some("lab-chat".into()),
        },
    )?;

    // Part A: a ready native route cannot be used for background work.
    assert_eq!(
        codex_b.dispatch_readiness,
        Some(BackendDispatchReadiness::ReadyDirect)
    );
    let baseline = fs::read_to_string(&starts)?;
    assert!(!baseline.is_empty() && !inference.exists());
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let A::ComposeDraftStarted { draft_id } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                preferred_kind: Some(ComposeDraftKind::Bot),
                prompt: "Design a Rust code reviewer".into(),
                preferred_backend_id: None,
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("ComposeDraftStarted expected".into());
    };
    let origin = wait_draft_origin(&db_path, &draft_id, Duration::from_secs(12))?;
    assert_eq!(
        origin,
        serde_json::json!({"OfflineTemplate":{"reason":"NoAuthorizedProvider"}})
    );
    assert_eq!(fs::read_to_string(&starts)?, baseline);
    assert!(!inference.exists());
    assert_eq!(http_draft_hits.load(Ordering::Acquire), 0);

    // Part B: designate HTTP service as background_utility_route (composer == true) -> HTTP composer takes priority!
    let _ = command(
        &mut c,
        C::SetBackgroundUtilityRoute {
            command_id: CommandId::new(fresh_id()),
            service_id: Some(service.id.clone()),
            model_id: Some("lab-chat".into()),
        },
    )?;
    let A::ComposeDraftStarted { draft_id: draft2 } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                preferred_kind: Some(ComposeDraftKind::Bot),
                prompt: "Design a composer bot".into(),
                preferred_backend_id: None,
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("ComposeDraftStarted 2 expected".into());
    };
    let origin2 = wait_draft_origin(&db_path, &draft2, Duration::from_secs(12))?;
    let picked2 = origin2["Fixture"]["backend_id"]
        .as_str()
        .or_else(|| origin2["ModelGenerated"]["backend_id"].as_str());
    assert_eq!(
        picked2,
        Some(http_backend.as_str()),
        "verified composer HTTP route must take priority over Tier 2; got {origin2:?}"
    );
    assert!(http_draft_hits.load(Ordering::Acquire) >= 1);

    stop.store(true, Ordering::Release);
    let _ = srv.join();
    daemon.stop()
}

#[test]
fn inv_d81_03_and_04_persistent_verified_dual_track_and_honest_readiness() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d81-0304-")?;
    let vault = MemorySecretStore::default();
    let daemon = Daemon::start_with_store(&home, vault.clone())?;
    daemon.stop()?;

    // Seed two keyed HTTPS services directly in SQLite:
    // 1) `svc_verified`: Verified 600s ago (2x past 300s) on "deepseek-flash" with sibling "deepseek-pro".
    // 2) `svc_reachable`: Reachable (unverified), enabled + Stored key, with "qwen-chat".
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let now = now_ms();
    let checked_old = SafeU64::new(now.saturating_sub(600_000))?;
    let until_old = SafeU64::new(checked_old.get() + 300_000)?;
    let k_verified = Uuid::now_v7();
    let k_reachable = Uuid::now_v7();
    vault.put(k_verified, b"sk-test-verified-0001")?;
    vault.put(k_reachable, b"sk-test-reachable-0002")?;

    let svc_verified = ServiceView {
        id: fresh_id().into(),
        rev: SafeU64::from_u32(1),
        preset_id: None,
        brand_key: None,
        name: "DeepSeekPersistent".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        endpoint_display: "https://api.deepseek.com/v1/chat/completions".into(),
        enabled: true,
        key_state: ServiceKeyState::Stored {
            fingerprint_redacted: "ref-aaaaaaaaaaaa".into(),
        },
        test_state: ServiceTestState::Verified {
            checked_at_ms: checked_old,
            latency_ms: SafeU64::from_u32(15),
            model_id: "deepseek-flash".into(),
            verified_until_ms: until_old,
        },
        model_count: 2,
        is_background_utility: false,
        is_image_generation: false,
    };
    let svc_reachable = ServiceView {
        id: fresh_id().into(),
        rev: SafeU64::from_u32(1),
        preset_id: None,
        brand_key: None,
        name: "UnverifiedForeground".into(),
        protocol: ModelServiceProtocol::OpenAiChat,
        endpoint_display: "https://api.example.invalid/v1/chat/completions".into(),
        enabled: true,
        key_state: ServiceKeyState::Stored {
            fingerprint_redacted: "ref-bbbbbbbbbbbb".into(),
        },
        test_state: ServiceTestState::Reachable {
            checked_at_ms: SafeU64::new(now)?,
            latency_ms: SafeU64::from_u32(20),
            model_count: 1,
        },
        model_count: 1,
        is_background_utility: false,
        is_image_generation: false,
    };
    let b_flash = BackendId::new(fresh_id());
    let b_pro = BackendId::new(fresh_id());
    let b_reach = BackendId::new(fresh_id());
    {
        let db = Connection::open(&db_path)?;
        db.execute(
            "INSERT INTO services(id,body,key_ref) VALUES(?,?,?)",
            params![
                svc_verified.id.as_str(),
                serde_json::to_string(&svc_verified)?,
                k_verified.to_string()
            ],
        )?;
        for (model, backend) in [("deepseek-flash", &b_flash), ("deepseek-pro", &b_pro)] {
            let m = ModelDescriptor {
                id: model.into(),
                display_name: None,
                context_window: Some(1_048_576),
                max_output_tokens: Some(393_216),
                supports_tools: true,
                supports_vision: false,
                effort_spec: EffortSpec::Unknown,
            };
            db.execute(
                "INSERT INTO service_models(service,model,body) VALUES(?,?,?)",
                params![svc_verified.id.as_str(), model, serde_json::to_string(&m)?],
            )?;
            db.execute(
                "INSERT INTO route_bindings(service,model,backend) VALUES(?,?,?)",
                params![svc_verified.id.as_str(), model, backend.as_str()],
            )?;
        }
        let binding = *hex_core::sha256(&serde_json::to_vec(&(
            &svc_verified.id,
            svc_verified.rev,
            &svc_verified.endpoint_display,
            svc_verified.protocol,
            &svc_verified.key_state,
            Some(k_verified),
            &svc_verified.test_state,
        ))?)
        .as_bytes();
        let proof = serde_json::json!({"service": svc_verified.id, "binding": binding});
        db.execute(
            "INSERT INTO wire_records VALUES('Verification',?,?)",
            params![svc_verified.id.as_str(), serde_json::to_string(&proof)?],
        )?;

        db.execute(
            "INSERT INTO services(id,body,key_ref) VALUES(?,?,?)",
            params![
                svc_reachable.id.as_str(),
                serde_json::to_string(&svc_reachable)?,
                k_reachable.to_string()
            ],
        )?;
        let m_reach = ModelDescriptor {
            id: "qwen-chat".into(),
            display_name: None,
            context_window: Some(128_000),
            max_output_tokens: None,
            supports_tools: true,
            supports_vision: false,
            effort_spec: EffortSpec::Unknown,
        };
        db.execute(
            "INSERT INTO service_models(service,model,body) VALUES(?,?,?)",
            params![
                svc_reachable.id.as_str(),
                "qwen-chat",
                serde_json::to_string(&m_reach)?
            ],
        )?;
        db.execute(
            "INSERT INTO route_bindings(service,model,backend) VALUES(?,?,?)",
            params![svc_reachable.id.as_str(), "qwen-chat", b_reach.as_str()],
        )?;
    }

    let daemon = Daemon::start_with_store(&home, vault.clone())?;
    let mut c = daemon.client()?;

    // INV-D81-03: Past 300s (600s elapsed!), Verified survives and BOTH sibling models are Authenticated/Ready!
    let R::ServiceDetail { service: detail } = query(
        &mut c,
        Q::GetService {
            service_id: svc_verified.id.clone(),
        },
    )?
    else {
        return Err("GetService failed".into());
    };
    assert!(
        matches!(detail.test_state, ServiceTestState::Verified { .. }),
        "Verified service must survive >300s without self-destructing: {:?}",
        detail.test_state
    );
    let R::BackendList { backends } = query(
        &mut c,
        Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        },
    )?
    else {
        return Err("ListBackends failed".into());
    };
    for bid in [&b_flash, &b_pro] {
        let b = backends
            .iter()
            .find(|b| b.backend_id == *bid)
            .ok_or("sibling backend missing")?;
        assert_eq!(b.orthogonal.auth, protocol::AuthState::Authenticated);
        assert_eq!(b.ui_status.primary, BackendUiPrimaryState::Ready);
    }

    // INV-D81-04 (#233 honest status): Unverified Reachable service STILL shows Unknown / Unauthenticated!
    let b_unverified = backends
        .iter()
        .find(|b| b.backend_id == b_reach)
        .ok_or("reachable backend missing")?;
    assert_eq!(b_unverified.orthogonal.auth, protocol::AuthState::Unknown);
    assert_eq!(
        b_unverified.ui_status.primary,
        BackendUiPrimaryState::Unauthenticated
    );

    // INV-D81-04 (foreground selection): Bot using unverified enabled+Stored service IS selectable in foreground!
    let A::FallbackChainSaved { chain } = command(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: "foreground-unverified-chain".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: b_reach.clone(),
                model_id: "qwen-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot } = command(
        &mut c,
        C::UpsertBot {
            bot_id: None,
            display_name: "FgBot".into(),
            color_token: "accent".into(),
            soul_markdown: "Helpful assistant".into(),
            fallback_chain_id: chain.chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            look_around: None,
            capability_overrides: None,
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    let A::SessionCreated { session } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot.bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("fg-select".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let R::AgentOptions { options } = query(
        &mut c,
        Q::ListAgentOptions {
            session_id: Some(session.session_id.clone()),
            bot_id: bot.bot_id.clone(),
        },
    )?
    else {
        return Err("ListAgentOptions failed".into());
    };
    assert!(
        options
            .options
            .iter()
            .any(|o| o.backend_id == b_reach && o.selectable),
        "INV-D81-04: foreground ListAgentOptions must allow enabled+Stored unverified service: {:?}",
        options.options
    );
    let _ = command(
        &mut c,
        C::SelectTurnModel {
            session_id: session.session_id.clone(),
            bot_id: bot.bot_id.clone(),
            backend_id: b_reach.clone(),
            model_id: "qwen-chat".into(),
            effort: None,
            policy: protocol::MidTurnSwitchPolicy::NextTurnOnly,
            expected_rev: chain.updated_at_ms,
        },
    )?;

    // INV-D81-04 (background strict): Even if assigned as background_utility_route, unverified service
    // MUST NOT be chosen by ComposeDraft (falls back to OfflineTemplate, 0 vault reads!).
    let _ = command(
        &mut c,
        C::SetBackgroundUtilityRoute {
            command_id: CommandId::new(fresh_id()),
            service_id: Some(svc_reachable.id.clone()),
            model_id: Some("qwen-chat".into()),
        },
    )?;
    let reads_before_compose = vault.reads.load(Ordering::Acquire);
    let A::ComposeDraftStarted { draft_id } = command(
        &mut c,
        C::StartComposeDraft {
            request: ComposeDraftRequest {
                preferred_kind: Some(ComposeDraftKind::Bot),
                prompt: "Background must stay strict".into(),
                preferred_backend_id: Some(b_reach.clone()),
                workspace_scope_id: None,
            },
        },
    )?
    else {
        return Err("ComposeDraftStarted expected".into());
    };
    let d_origin = wait_draft_origin(&db_path, &draft_id, Duration::from_secs(8))?;
    assert!(
        d_origin.get("OfflineTemplate").is_some(),
        "INV-D81-04: unverified background route MUST fall back to OfflineTemplate; got {:?}",
        d_origin
    );
    assert_eq!(
        vault.reads.load(Ordering::Acquire),
        reads_before_compose,
        "unverified background route must perform 0 vault reads"
    );

    // INV-D81-03 negative control: disabling service immediately invalidates Verified -> Untested.
    let _ = command(
        &mut c,
        C::SetServiceEnabled {
            command_id: CommandId::new(fresh_id()),
            service_id: svc_verified.id.clone(),
            expected_rev: detail.rev,
            enabled: false,
        },
    )?;
    let R::ServiceDetail { service: disabled } = query(
        &mut c,
        Q::GetService {
            service_id: svc_verified.id.clone(),
        },
    )?
    else {
        return Err("GetService disabled failed".into());
    };
    assert_eq!(disabled.test_state, ServiceTestState::Untested);

    // INV-D81-03 negative control: tampering Verification stamp in SQLite immediately invalidates Verified!
    daemon.stop()?;
    {
        let db = Connection::open(&db_path)?;
        db.execute(
            "UPDATE services SET body=? WHERE id=?",
            params![
                serde_json::to_string(&svc_verified)?,
                svc_verified.id.as_str()
            ],
        )?;
        let bad_binding = [0u8; 32];
        let bad_proof = serde_json::json!({"service": svc_verified.id, "binding": bad_binding});
        db.execute(
            "INSERT OR REPLACE INTO wire_records VALUES('Verification',?,?)",
            params![svc_verified.id.as_str(), serde_json::to_string(&bad_proof)?],
        )?;
    }
    let daemon = Daemon::start_with_store(&home, vault)?;
    let mut c = daemon.client()?;
    let R::ServiceDetail { service: tampered } = query(
        &mut c,
        Q::GetService {
            service_id: svc_verified.id,
        },
    )?
    else {
        return Err("GetService tampered failed".into());
    };
    assert_eq!(
        tampered.test_state,
        ServiceTestState::Untested,
        "tampered Verification binding must immediately fail closed to Untested"
    );
    daemon.stop()
}

#[test]
fn inv_d81_05_and_06_and_10_truncated_tool_preservation_and_l1_prompt() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, repo) = temp_root("hx-d81-050610-")?;
    for i in 0..18 {
        fs::write(repo.join(format!("f{i}.txt")), format!("content-{i}\n"))?;
    }

    #[derive(Clone, Copy)]
    enum Scenario {
        CompleteTen,
        TruncateTen,
        Http500Ten,
        TruncateEighteen,
        TruncateTen40KiB,
        TruncateZeroTools40KiB,
    }
    let scenario = Arc::new(Mutex::new(Scenario::CompleteTen));
    let scenario_c = Arc::clone(&scenario);
    let captured_requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let captured_c = Arc::clone(&captured_requests);
    let round_counter = Arc::new(AtomicUsize::new(0));
    let round_c = Arc::clone(&round_counter);

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let srv = thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_c.load(Ordering::Acquire) {
            let Ok((mut io, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            let Ok((head, body)) = read_http_request(&mut io) else {
                continue;
            };
            if head.starts_with("GET /v1/models") {
                let payload = r#"{"data":[{"id":"lab-chat"}]}"#;
                let _ = io.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                    .as_bytes(),
                );
                continue;
            }
            if let Ok(mut list) = captured_c.lock() {
                list.push(body.clone());
            }
            let sc = *scenario_c.lock().unwrap_or_else(|e| e.into_inner());
            let r = round_c.fetch_add(1, Ordering::AcqRel);
            if matches!(sc, Scenario::TruncateZeroTools40KiB) {
                let unit = "你好世界-d81-truncated-prefix-";
                let _ = write_sse_headers(&mut io);
                for _ in 0..1_200 {
                    let _ = write_sse_chunk(&mut io, serde_json::json!({"content": unit}), None);
                }
                let _ = write_sse_chunk(&mut io, serde_json::json!({}), Some("length"));
                let _ = write_sse_done(&mut io);
            } else if r == 0 {
                let count = match sc {
                    Scenario::TruncateEighteen => 18,
                    _ => 10,
                };
                let _ = write_sse_headers(&mut io);
                for i in 0..count {
                    let args = format!(r#"{{"rel_path":"f{i}.txt"}}"#);
                    let _ = write_sse_chunk(
                        &mut io,
                        serde_json::json!({
                            "tool_calls": [{
                                "index": i,
                                "id": format!("call-r-{i}"),
                                "type": "function",
                                "function": {"name": "read_file", "arguments": args}
                            }]
                        }),
                        None,
                    );
                }
                let _ = write_sse_chunk(&mut io, serde_json::json!({}), Some("tool_calls"));
                let _ = write_sse_done(&mut io);
            } else {
                match sc {
                    Scenario::CompleteTen => {
                        let _ = write_sse_headers(&mut io);
                        let _ = write_sse_chunk(
                            &mut io,
                            serde_json::json!({"content": "All 10 files inspected cleanly."}),
                            Some("stop"),
                        );
                        let _ = write_sse_done(&mut io);
                    }
                    Scenario::TruncateTen | Scenario::TruncateEighteen => {
                        let _ = write_sse_headers(&mut io);
                        let _ = write_sse_chunk(
                            &mut io,
                            serde_json::json!({"content": "Partial analysis before max_tokens..."}),
                            Some("length"),
                        );
                        let _ = write_sse_done(&mut io);
                    }
                    Scenario::TruncateTen40KiB => {
                        let unit = "深度分析报告-d81-40kib-chunk-";
                        let _ = write_sse_headers(&mut io);
                        for _ in 0..1_200 {
                            let _ = write_sse_chunk(
                                &mut io,
                                serde_json::json!({"content": unit}),
                                None,
                            );
                        }
                        let _ = write_sse_chunk(&mut io, serde_json::json!({}), Some("length"));
                        let _ = write_sse_done(&mut io);
                    }
                    Scenario::TruncateZeroTools40KiB => {}
                    Scenario::Http500Ten => {
                        let _ = io.write_all(
                            b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 26\r\nConnection: close\r\n\r\n{\"error\":\"server failure\"}",
                        );
                    }
                }
            }
        }
    });

    let daemon = Daemon::start(&home)?;
    let mut c = daemon.client()?;
    let (_svc, backend_id) = enroll_local_service(&mut c, addr, "ToolLab")?;
    let A::WorkspaceBound { scope } = command(
        &mut c,
        C::BindWorkspacePath {
            raw_path: repo.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let A::FallbackChainSaved { chain } = command(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: "tool-chain".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "lab-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot } = command(
        &mut c,
        C::UpsertBot {
            bot_id: None,
            display_name: "Explorer".into(),
            color_token: "accent".into(),
            soul_markdown: "Read workspace files thoroughly".into(),
            fallback_chain_id: chain.chain_id,
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            default_workspace_id: None,
            look_around: None,
            capability_overrides: None,
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    let A::SessionCreated { session } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot.bot_id.clone(),
            },
            workspace: scope,
            title: Some("d81-tools".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    let run_turn = |c: &mut Client,
                    daemon: &Daemon,
                    sc: Scenario,
                    prompt: &str|
     -> Test<(TurnId, StreamDeltaEvent, Vec<protocol::TimelineEntry>)> {
        *scenario.lock().unwrap_or_else(|e| e.into_inner()) = sc;
        round_counter.store(0, Ordering::Release);
        let A::MessageAccepted {
            dispatched_turn_ids,
            ..
        } = command(
            c,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid.clone(),
                text: prompt.into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?
        else {
            return Err("MessageAccepted expected".into());
        };
        let tid = dispatched_turn_ids
            .into_iter()
            .next()
            .ok_or("missing turn_id")?;
        let term = wait_for_turn_terminal(&daemon.sock, &sid, &tid, Duration::from_secs(12))?;
        let mut all_entries = Vec::new();
        let mut since_seq = None;
        loop {
            let R::SessionLoaded { snapshot } = query(
                c,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq,
                    limit: None,
                },
            )?
            else {
                return Err("LoadSession failed".into());
            };
            let last_seq = snapshot.entries.last().map(|e| e.seq);
            all_entries.extend(snapshot.entries);
            if !snapshot.truncated {
                break;
            }
            let Some(next) = last_seq else {
                break;
            };
            since_seq = Some(next);
        }
        Ok((tid, term, all_entries))
    };

    // 1. Normal completion after 10 read_file calls + INV-D81-10 L1 prompt check.
    let (t1, term1, entries1) = run_turn(&mut c, &daemon, Scenario::CompleteTen, "read 10")?;
    assert!(matches!(term1, StreamDeltaEvent::TurnCompleted { .. }));
    let msg1: Vec<_> = entries1
        .iter()
        .filter_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                turn_id,
                text,
                tool_receipts,
                ..
            } if *turn_id == t1 => Some((text.as_str(), tool_receipts)),
            _ => None,
        })
        .collect();
    assert_eq!(msg1.len(), 1, "exactly 1 AssistantMessage for turn 1");
    assert_eq!(msg1[0].0, "All 10 files inspected cleanly.");
    assert_eq!(
        msg1[0].1.len(),
        10,
        "INV-D81-06: all 10 ReadChip receipts must survive Q::LoadSession on normal completion"
    );
    assert!(msg1[0].1.iter().all(
        |r| r.tier == ToolExecutionTier::ReadChip && r.status == ToolExecutionStatus::Committed
    ));

    // INV-D81-10: verify L1 prompt sent to model retains substring + direct tool instruction.
    let first_req = captured_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .first()
        .cloned()
        .ok_or("no captured request")?;
    assert!(
        first_req.contains("Request approval before writing files"),
        "L1 prompt must preserve required substring"
    );
    assert!(
        first_req.contains("invoke the edit or shell tool directly")
            && first_req.contains("do not ask for permission via an async question tool first"),
        "INV-D81-10: L1 prompt must instruct direct tool invocation: {first_req}"
    );

    // 2. INV-D81-05 + INV-D81-06: Truncated (max_tokens) after 10 read_file calls!
    let (t2, term2, entries2) = run_turn(&mut c, &daemon, Scenario::TruncateTen, "truncate 10")?;
    assert!(
        matches!(
            term2,
            StreamDeltaEvent::TurnFailed { ref error, .. } if error.code == ErrorCode::ContextOverflow
        ),
        "INV-D81-05: Stop::Truncated MUST report ContextOverflow (never BackendUnavailable): {term2:?}"
    );
    let msg2: Vec<_> = entries2
        .iter()
        .filter_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                turn_id,
                text,
                tool_receipts,
                ..
            } if *turn_id == t2 => Some((text.as_str(), tool_receipts)),
            _ => None,
        })
        .collect();
    assert_eq!(
        msg2.len(),
        1,
        "exactly 1 preserved AssistantMessage on Truncated (0 duplicates)"
    );
    assert_eq!(
        msg2[0].1.len(),
        10,
        "all 10 ReadChip receipts preserved on Truncated"
    );
    assert!(
        msg2[0].0.contains("Partial analysis before max_tokens"),
        "partial output preserved on Truncated: {:?}",
        msg2[0].0
    );
    assert!(
        entries2.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::SystemNotice { code: Some(ErrorCode::ContextOverflow), message, .. }
                if message.contains("max token limit")
        )),
        "SystemNotice must explain max token limit honestly"
    );

    // 3. INV-D81-06: HTTP 500 BackendUnavailable after 10 read_file calls preserves all 10 receipts!
    let (t3, term3, entries3) = run_turn(&mut c, &daemon, Scenario::Http500Ten, "fail 500")?;
    assert!(matches!(
        term3,
        StreamDeltaEvent::TurnFailed { ref error, .. } if error.code == ErrorCode::BackendUnavailable
    ));
    let msg3: Vec<_> = entries3
        .iter()
        .filter_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                turn_id,
                tool_receipts,
                ..
            } if *turn_id == t3 => Some(tool_receipts),
            _ => None,
        })
        .collect();
    assert_eq!(
        msg3.len(),
        1,
        "exactly 1 preserved AssistantMessage on HTTP 500"
    );
    assert_eq!(
        msg3[0].len(),
        10,
        "all 10 ReadChip receipts preserved on HTTP 500"
    );

    // 4. INV-D81-06 guardrail: 18 read_file calls -> bounded to MAX_PERSISTED_RECEIPTS = 16 and <= 32 KiB!
    let (t4, term4, entries4) =
        run_turn(&mut c, &daemon, Scenario::TruncateEighteen, "truncate 18")?;
    assert!(matches!(
        term4,
        StreamDeltaEvent::TurnFailed { ref error, .. } if error.code == ErrorCode::ContextOverflow
    ));
    let entry4 = entries4
        .iter()
        .find(|e| {
            matches!(
                &e.kind,
                TimelineEntryKind::AssistantMessage { turn_id, .. } if *turn_id == t4
            )
        })
        .ok_or("turn 4 preserved AssistantMessage missing")?;
    let TimelineEntryKind::AssistantMessage { tool_receipts, .. } = &entry4.kind else {
        return Err("expected AssistantMessage".into());
    };
    assert_eq!(
        tool_receipts.len(),
        16,
        "guardrail must cap persisted receipts at MAX_PERSISTED_RECEIPTS = 16"
    );
    assert!(serde_json::to_string(entry4)?.len() <= 32 * 1024);

    // 5. P0 Hardening: 10 read_file calls + >40 KiB multibyte UTF-8 partial text on Stop::Truncated ->
    // MUST persist <= 32 KiB AssistantMessage preserving ALL 10 ReadChip receipts and the complete body!
    let (t5, term5, entries5) =
        run_turn(&mut c, &daemon, Scenario::TruncateTen40KiB, "truncate 40k")?;
    assert!(matches!(
        term5,
        StreamDeltaEvent::TurnFailed { ref error, .. } if error.code == ErrorCode::ContextOverflow
    ));
    let entry5 = entries5
        .iter()
        .find(|e| {
            matches!(
                &e.kind,
                TimelineEntryKind::AssistantMessage { turn_id, .. } if *turn_id == t5
            )
        })
        .ok_or("turn 5 preserved 40 KiB AssistantMessage missing")?;
    assert!(
        serde_json::to_string(entry5)?.len() <= 32 * 1024,
        "40 KiB Truncated entry must be bounded <= 32 KiB"
    );
    let TimelineEntryKind::AssistantMessage {
        text: text5,
        tool_receipts: receipts5,
        ..
    } = &entry5.kind
    else {
        return Err("expected AssistantMessage for turn 5".into());
    };
    assert_eq!(
        receipts5.len(),
        10,
        "all 10 ReadChip receipts must survive 40 KiB Truncated partial output"
    );
    let full = "深度分析报告-d81-40kib-chunk-".repeat(1200);
    assert!(full.starts_with(text5) && !text5.is_empty());
    let R::TimelineEntryTextChunk {
        text_chunk,
        total_bytes,
        content_sha256,
        done,
        ..
    } = query(
        &mut c,
        Q::ReadTimelineEntryTextChunk {
            session_id: entry5.session_id.clone(),
            seq: entry5.seq,
            offset: SafeU64::new(text5.len() as u64)?,
            max_bytes: 24576.into(),
        },
    )?
    else {
        return Err("full text".into());
    };
    assert!(done);
    assert_eq!(total_bytes.get(), full.len() as u64);
    assert_eq!(
        content_sha256.as_str(),
        hex_core::sha256(full.as_bytes()).to_hex()
    );
    assert_eq!(format!("{text5}{text_chunk}"), full);

    // 6. P0 Hardening: 0 tool calls + >40 KiB partial text on Stop::Truncated ->
    // MUST still bound & persist <= 32 KiB AssistantMessage with verified full text!
    let (t6, term6, entries6) = run_turn(
        &mut c,
        &daemon,
        Scenario::TruncateZeroTools40KiB,
        "truncate 40k zero tools",
    )?;
    assert!(matches!(
        term6,
        StreamDeltaEvent::TurnFailed { ref error, .. } if error.code == ErrorCode::ContextOverflow
    ));
    let entry6 = entries6
        .iter()
        .find(|e| {
            matches!(
                &e.kind,
                TimelineEntryKind::AssistantMessage { turn_id, .. } if *turn_id == t6
            )
        })
        .ok_or("turn 6 preserved 0-tool 40 KiB AssistantMessage missing")?;
    assert!(serde_json::to_string(entry6)?.len() <= 32 * 1024);
    let TimelineEntryKind::AssistantMessage {
        text: text6,
        tool_receipts: receipts6,
        ..
    } = &entry6.kind
    else {
        return Err("expected AssistantMessage for turn 6".into());
    };
    assert!(receipts6.is_empty());
    let full = "你好世界-d81-truncated-prefix-".repeat(1200);
    assert!(full.starts_with(text6) && !text6.is_empty());
    let R::TimelineEntryTextChunk {
        text_chunk,
        total_bytes,
        content_sha256,
        done,
        ..
    } = query(
        &mut c,
        Q::ReadTimelineEntryTextChunk {
            session_id: entry6.session_id.clone(),
            seq: entry6.seq,
            offset: SafeU64::new(text6.len() as u64)?,
            max_bytes: 24576.into(),
        },
    )?
    else {
        return Err("full text".into());
    };
    assert!(done);
    assert_eq!(total_bytes.get(), full.len() as u64);
    assert_eq!(
        content_sha256.as_str(),
        hex_core::sha256(full.as_bytes()).to_hex()
    );
    assert_eq!(format!("{text6}{text_chunk}"), full);

    stop.store(true, Ordering::Release);
    let _ = srv.join();
    daemon.stop()
}

#[test]
fn inv_d81_07_delete_service_actionable_conflict_for_all_three_references() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d81-07-")?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let srv = thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !stop_c.load(Ordering::Acquire) {
            let Ok((mut io, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(10));
                continue;
            };
            if let Ok((head, _)) = read_http_request(&mut io)
                && head.starts_with("GET /v1/models")
            {
                let payload = r#"{"data":[{"id":"lab-chat"}]}"#;
                let _ = io.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        payload.len(),
                        payload
                    )
                    .as_bytes(),
                );
            }
        }
    });

    let daemon = Daemon::start(&home)?;
    let mut c = daemon.client()?;
    let (service, backend_id) = enroll_local_service(&mut c, addr, "ConflictLab")?;

    // 1. Referenced by FallbackChain -> actionable Conflict naming fallback chain!
    let A::FallbackChainSaved { chain } = command(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: "ref-chain".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "lab-chat".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let (code1, msg1) = command_err(
        &mut c,
        C::DeleteService {
            command_id: CommandId::new(fresh_id()),
            service_id: service.id.clone(),
            expected_rev: service.rev,
        },
    )?;
    assert_eq!(code1, ErrorCode::Conflict);
    assert_ne!(msg1.trim(), "Conflict");
    assert!(
        msg1.to_ascii_lowercase().contains("fallback chain"),
        "expected fallback chain conflict detail, got: {msg1}"
    );

    // Clear FallbackChain reference (reassign to demo slot).
    let R::BackendList { backends } = query(&mut c, Q::ListBackends { kind_filter: None })? else {
        return Err("ListBackends failed".into());
    };
    let demo = backends
        .iter()
        .find(|b| b.display_name.starts_with("Offline demo"))
        .ok_or("demo backend missing")?;
    let demo_model = demo
        .model_descriptors
        .first()
        .map(|m| m.id.clone())
        .or_else(|| demo.available_models.first().cloned())
        .ok_or("demo model missing")?;
    let _ = command(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: Some(chain.chain_id),
            name: "ref-chain".into(),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: demo.backend_id.clone(),
                model_id: demo_model,
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;

    // 2. Referenced by background_utility_route -> actionable Conflict naming background utility route!
    let _ = command(
        &mut c,
        C::SetBackgroundUtilityRoute {
            command_id: CommandId::new(fresh_id()),
            service_id: Some(service.id.clone()),
            model_id: Some("lab-chat".into()),
        },
    )?;
    let R::ServiceDetail { service: s2 } = query(
        &mut c,
        Q::GetService {
            service_id: service.id.clone(),
        },
    )?
    else {
        return Err("GetService 2 failed".into());
    };
    let (code2, msg2) = command_err(
        &mut c,
        C::DeleteService {
            command_id: CommandId::new(fresh_id()),
            service_id: service.id.clone(),
            expected_rev: s2.rev,
        },
    )?;
    assert_eq!(code2, ErrorCode::Conflict);
    assert_ne!(msg2.trim(), "Conflict");
    assert!(
        msg2.to_ascii_lowercase()
            .contains("background utility route"),
        "expected background utility route conflict detail, got: {msg2}"
    );
    let _ = command(
        &mut c,
        C::SetBackgroundUtilityRoute {
            command_id: CommandId::new(fresh_id()),
            service_id: None,
            model_id: None,
        },
    )?;

    // 3. Referenced by image_generation_route -> actionable Conflict naming image generation route!
    let _ = command(
        &mut c,
        C::SetImageGenerationRoute {
            command_id: CommandId::new(fresh_id()),
            route: Some(ModelRoute {
                service_id: service.id.clone(),
                model_id: "lab-chat".into(),
            }),
        },
    )?;
    let R::ServiceDetail { service: s3 } = query(
        &mut c,
        Q::GetService {
            service_id: service.id.clone(),
        },
    )?
    else {
        return Err("GetService 3 failed".into());
    };
    let (code3, msg3) = command_err(
        &mut c,
        C::DeleteService {
            command_id: CommandId::new(fresh_id()),
            service_id: service.id.clone(),
            expected_rev: s3.rev,
        },
    )?;
    assert_eq!(code3, ErrorCode::Conflict);
    assert_ne!(msg3.trim(), "Conflict");
    assert!(
        msg3.to_ascii_lowercase().contains("image generation route"),
        "expected image generation route conflict detail, got: {msg3}"
    );

    // Clear image_generation_route -> DeleteService succeeds cleanly!
    let _ = command(
        &mut c,
        C::SetImageGenerationRoute {
            command_id: CommandId::new(fresh_id()),
            route: None,
        },
    )?;
    let R::ServiceDetail { service: s4 } = query(
        &mut c,
        Q::GetService {
            service_id: service.id.clone(),
        },
    )?
    else {
        return Err("GetService 4 failed".into());
    };
    let A::ServiceDeleted { service_id } = command(
        &mut c,
        C::DeleteService {
            command_id: CommandId::new(fresh_id()),
            service_id: service.id.clone(),
            expected_rev: s4.rev,
        },
    )?
    else {
        return Err("ServiceDeleted expected".into());
    };
    assert_eq!(service_id, service.id);

    stop.store(true, Ordering::Release);
    let _ = srv.join();
    daemon.stop()
}

#[test]
fn inv_d81_08_delete_speech_credential_retires_keychain_idempotent_zero_leak() -> Test {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (_tmp, home, _repo) = temp_root("hx-d81-08-")?;
    let vault = MemorySecretStore::default();
    let daemon = Daemon::start_with_store(&home, vault.clone())?;
    let mut c = daemon.client()?;

    // 1. Idempotent on empty state (before any credential exists).
    let A::SpeechCredentialDeleted { config: empty_cfg } = command(
        &mut c,
        C::DeleteSpeechCredential {
            provider: SpeechCredentialProvider::DoubaoSpeech,
        },
    )?
    else {
        return Err("SpeechCredentialDeleted expected on empty state".into());
    };
    assert!(empty_cfg.stt_provider_key_states.iter().any(|e| {
        e.provider == SpeechCredentialProvider::DoubaoSpeech
            && e.key_state == ServiceKeyState::Missing
    }));

    // 2. Enroll a speech credential via AEAD DepositCredential + SaveSpeechConfig.
    let epoch = match c.ping(ClientFrame::Ping { seq: 1 })? {
        ServerFrame::Pong {
            daemon_instance_epoch,
            ..
        } => daemon_instance_epoch.get(),
        other => return Err(format!("expected Pong, got {other:?}").into()),
    };
    let secret = b"app_d81_secret:token_d81_never_leak_999";
    let A::SpeechCredentialPrepared { challenge } = command(
        &mut c,
        C::PrepareSpeechCredential {
            provider: SpeechCredentialProvider::DoubaoSpeech,
        },
    )?
    else {
        return Err("SpeechCredentialPrepared expected".into());
    };
    let binding_digest = sha256_json(&challenge)?;
    let sealed = seal_credential(
        &KEY,
        epoch,
        challenge.credential_receipt_id.as_str(),
        binding_digest,
        secret,
    )?;
    let reply = raw_deposit(
        &daemon.sock,
        &KEY,
        Uuid::parse_str(challenge.credential_receipt_id.as_str())?,
        binding_digest,
        &sealed,
    )?;
    assert!(matches!(reply, Reply::CredentialDeposited { .. }));
    let A::SpeechConfigSaved { config: saved } = command(
        &mut c,
        C::SaveSpeechConfig {
            receipt_id: Some(challenge.credential_receipt_id),
            patch: SpeechConfigPatch::default(),
        },
    )?
    else {
        return Err("SpeechConfigSaved expected".into());
    };
    assert!(saved.stt_provider_key_states.iter().any(|e| {
        e.provider == SpeechCredentialProvider::DoubaoSpeech
            && matches!(e.key_state, ServiceKeyState::Stored { .. })
    }));
    assert_eq!(vault.key_count(), 1);

    // 3. DeleteSpeechCredential deletes DB row + retires Keychain key + returns redacted config.
    let A::SpeechCredentialDeleted { config: after_del } = command(
        &mut c,
        C::DeleteSpeechCredential {
            provider: SpeechCredentialProvider::DoubaoSpeech,
        },
    )?
    else {
        return Err("SpeechCredentialDeleted expected".into());
    };
    let serialized = serde_json::to_string(&after_del)?;
    assert!(!serialized.contains("token_d81_never_leak_999"));
    assert!(after_del.stt_provider_key_states.iter().any(|e| {
        e.provider == SpeechCredentialProvider::DoubaoSpeech
            && e.key_state == ServiceKeyState::Missing
    }));
    assert_eq!(vault.key_count(), 0, "Keychain vault key must be retired");
    assert!(vault.removals.load(Ordering::Acquire) >= 1);

    // Verify SQLite speech_credentials row is gone and zero plaintext leaked into SQLite.
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    let db = Connection::open(&db_path)?;
    let count: i64 = db.query_row(
        "SELECT count(*) FROM speech_credentials WHERE provider='doubao_speech'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(count, 0);
    drop(db);
    let raw_db = fs::read(&db_path)?;
    assert!(
        !raw_db
            .windows(b"token_d81_never_leak_999".len())
            .any(|w| w == b"token_d81_never_leak_999"),
        "zero plaintext speech secret may ever enter SQLite"
    );

    // 4. Second DeleteSpeechCredential is idempotent.
    let A::SpeechCredentialDeleted { config: second_del } = command(
        &mut c,
        C::DeleteSpeechCredential {
            provider: SpeechCredentialProvider::DoubaoSpeech,
        },
    )?
    else {
        return Err("second SpeechCredentialDeleted expected".into());
    };
    assert!(second_del.stt_provider_key_states.iter().any(|e| {
        e.provider == SpeechCredentialProvider::DoubaoSpeech
            && e.key_state == ServiceKeyState::Missing
    }));

    daemon.stop()
}
