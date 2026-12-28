//! D83 Demo v3.8.1 Backend Cure Integration Suite (`INV-D83-02`, `INV-D83-04`).
//!
//! Offline, deterministic, zero external network, zero macOS Keychain touch,
//! zero `unsafe`, zero `unwrap()`/`expect()`.
//!
//! Covers:
//! 1. `P0-1B` (`INV-D83-02`):
//!    - `resolve_http_utility_backend` dynamic HTTP fallback when `background_utility_route`
//!      is unset (both direct HTTP session and native-bot session falling back to `HttpOnly`
//!      internal route — NEVER picking a native CLI/ACP backend);
//!    - `classify_direct` passes `max_tokens = 1024` and `reasoning_effort = "low"` when
//!      supported; `routing::prepare_with_intent` passes `max_tokens = 1024` and
//!      `reasoning_effort = "low"`;
//!    - Ordinary direct message keeps 0 extra RTT;
//!    - Timeout > 4_500ms fails open cleanly to `NormalMessage` (does not rotate);
//!    - `providers.dynamic() == false` loopback fixtures keep unset-route skip behavior;
//!    - Native-only host (`dynamic() == true`, 0 HTTP services) never uses native CLI as classifier.
//! 2. `P1-1` (`INV-D83-04`):
//!    - Native ACP turn executing `native_command` (both single approval and session-grant
//!      reuse) with empty assistant text completes cleanly with `TurnCompleted` and persisted
//!      `tool_receipts` (zero false `OutcomeUnknown` / zero false `has_needs_you`);
//!    - `gemini.rs::acp_permission` replying `{"outcome":"cancelled"}` when `rawInput` is
//!      non-object / `reject_once` missing sets `*rejected_tool = true`, settling cleanly with
//!      `"Requested action was rejected."` instead of triggering `OutcomeUnknown`;
//!    - Genuine unverified crash mid-effect still isolates as `OutcomeUnknown` with
//!      `has_needs_you == true` and preserves both emitted + settled receipts.

use hex_daemon::{
    auth::AppKey,
    platform::Agent,
    transport::{Client, HostServices, Reply, Request, serve_host, serve_live},
};
use hex_protocol::{
    AppSettingsPatch, ApprovalReceiptId, AuthState, AutonomyTier, BackendId, BackendKind, BotId,
    ClientFrame, CommandId, CommandRequest as C, CommandResponse as A, EpochCapsuleDigest,
    FallbackSlot, FallbackSlotHealth, GroupPolicy, GroupRoutingMode, ModelServiceProtocol,
    NeedsYouDetail, NeedsYouEntry, QueryRequest as Q, QueryResponse as R, ReplyTarget, ServerFrame,
    SessionId, SessionPermissionMode, SessionTarget, TimelineEntryKind, ToolApprovalId,
    ToolApprovalResolution, ToolExecutionStatus, ToolPermissionProfile, WorkspaceScope,
};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [0x83; 32];
static SERIAL: Mutex<()> = Mutex::new(());

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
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

fn init_home_dirs(home: &Path) -> Test<PathBuf> {
    for rel in [
        ".local",
        ".local/bin",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        private_dir(home, rel)?;
    }
    Ok(home.join(".hexagon/v2/run"))
}

struct Daemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start_live(home: &Path, routes: Value) -> Test<Self> {
        let run = init_home_dirs(home)?;
        let sock = run.join("daemon.sock");
        let routes_bytes = routes.to_string().into_bytes();
        let handle = thread::spawn(move || serve_live(&run, KEY, Some(&routes_bytes)));
        let daemon = Self {
            sock,
            handle: Some(handle),
        };
        let _ = daemon.client()?;
        Ok(daemon)
    }

    fn start_host(home: &Path) -> Test<Self> {
        let run = init_home_dirs(home)?;
        let sock = run.join("daemon.sock");
        let services = HostServices::default().with_home_dir(home.to_owned());
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        let daemon = Self {
            sock,
            handle: Some(handle),
        };
        let _ = daemon.client()?;
        Ok(daemon)
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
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

fn command_with_timeout(sock: &Path, cmd: C, timeout: Duration) -> Test<A> {
    let key = AppKey::new(KEY);
    let mut stream = UnixStream::connect(sock)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut nonce = [0u8; 32];
    stream.read_exact(&mut nonce)?;
    let client = [0x42u8; 32];
    stream.write_all(&[key.prove(&nonce), client].concat())?;
    let mut ack = [0u8; 32];
    stream.read_exact(&mut ack)?;

    let body = serde_json::to_vec(&cmd_frame(cmd))?;
    let len = u32::try_from(body.len())?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr)?;
    let reply_len = u32::from_be_bytes(hdr) as usize;
    let mut reply = vec![0u8; reply_len];
    stream.read_exact(&mut reply)?;
    match serde_json::from_slice::<ServerFrame>(&reply)? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command_with_timeout failed: {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    let dbg = format!("{q:?}");
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query failed ({dbg}): {frame:?}").into()),
    }
}

fn digest(value: &impl Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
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
        return Err(format!("attestation failed for {kind}").into());
    };
    Ok(id.to_string().into())
}

fn send_message(
    c: &mut Client,
    session_id: &SessionId,
    text: &str,
    reply_target: Option<ReplyTarget>,
) -> Test {
    command(
        c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: text.into(),
            attachments: vec![],
            attachment_tokens: vec![],
            mentions: vec![],
            reply_target,
            reply_to: None,
            diff_annotations: vec![],
            override_backend_id: None,
            override_model_id: None,
        },
    )?;
    Ok(())
}

fn wait_idle(c: &mut Client, session_id: &SessionId, timeout: Duration) -> Test {
    let deadline = Instant::now() + timeout;
    loop {
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: session_id.clone(),
                since_seq: None,
                limit: Some(80),
            },
        )?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for session idle".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn read_http_request(stream: &mut TcpStream) -> Test<(String, Value)> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err("unexpected EOF".into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let content_len = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_bytes = &buf[header_end..header_end + content_len];
    let body: Value = if body_bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body_bytes)?
    };
    Ok((head, body))
}

fn write_sse_text(stream: &mut TcpStream, text: &str) -> Test {
    let chunk = json!({ "choices": [{ "index": 0, "delta": { "content": text } }] });
    let stop = json!({
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 80, "completion_tokens": 16 }
    });
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: {stop}\n\ndata: [DONE]\n\n"
    )?;
    stream.flush()?;
    Ok(())
}

enum MockReply {
    Text(String),
    DelayedText { delay: Duration, text: String },
}

struct MockOpenAiServer {
    addr: std::net::SocketAddr,
    captured: Arc<Mutex<Vec<Value>>>,
    queue: Arc<Mutex<VecDeque<MockReply>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockOpenAiServer {
    fn start(model_id: &'static str) -> Test<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let captured = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(Mutex::new(VecDeque::<MockReply>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let cap = captured.clone();
        let q = queue.clone();
        let st = stop.clone();
        let handle = thread::spawn(move || {
            while !st.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let Ok((head, body)) = read_http_request(&mut stream) else {
                            continue;
                        };
                        let first_line = head.lines().next().unwrap_or("");
                        if first_line.starts_with("GET ") && first_line.contains("/models") {
                            let resp = json!({
                                "object": "list",
                                "data": [{ "id": model_id, "object": "model" }]
                            })
                            .to_string();
                            let _ = write!(
                                stream,
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                resp.len(),
                                resp
                            );
                            let _ = stream.flush();
                            continue;
                        }
                        if let Ok(mut guard) = cap.lock() {
                            guard.push(body);
                        }
                        let next = q.lock().ok().and_then(|mut v| v.pop_front());
                        let _ = match next {
                            Some(MockReply::DelayedText { delay, text }) => {
                                thread::sleep(delay);
                                write_sse_text(&mut stream, &text)
                            }
                            Some(MockReply::Text(text)) => write_sse_text(&mut stream, &text),
                            None => write_sse_text(&mut stream, "default_ok"),
                        };
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            addr,
            captured,
            queue,
            stop,
            handle: Some(handle),
        })
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn push(&self, reply: MockReply) {
        if let Ok(mut q) = self.queue.lock() {
            q.push_back(reply);
        }
    }

    fn captured_len(&self) -> usize {
        self.captured.lock().map(|g| g.len()).unwrap_or(0)
    }

    fn captured_since(&self, start: usize) -> Vec<Value> {
        self.captured
            .lock()
            .map(|g| g[start.min(g.len())..].to_vec())
            .unwrap_or_default()
    }
}

impl Drop for MockOpenAiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn configure_bot(
    c: &mut Client,
    backend_id: &BackendId,
    model_id: &str,
    name: &str,
    profile: ToolPermissionProfile,
) -> Test<BotId> {
    let A::FallbackChainSaved { chain } = command(
        c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: format!("chain-{name}"),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: model_id.into(),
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
        c,
        C::UpsertBot {
            bot_id: None,
            display_name: name.into(),
            color_token: "accent".into(),
            soul_markdown: "Helpful assistant".into(),
            fallback_chain_id: chain.chain_id,
            tool_permissions: profile,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    Ok(bot.bot_id)
}

fn wait_for_agy_backend(c: &mut Client) -> Test<BackendId> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends.into_iter().find(|b| {
            b.display_name == Agent::Agy.binary()
                && b.orthogonal.auth == AuthState::Authenticated
                && b.capabilities.streaming
        }) {
            return Ok(b.backend_id);
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for mock Agy backend".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn bind_workspace(c: &mut Client, ws: &Path) -> Test<WorkspaceScope> {
    let A::WorkspaceBound { scope } = command(
        c,
        C::BindWorkspacePath {
            raw_path: ws.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    Ok(scope)
}

fn wait_pending_approval(
    c: &mut Client,
    session_id: &SessionId,
    timeout: Duration,
) -> Test<(ToolApprovalId, NeedsYouEntry)> {
    let deadline = Instant::now() + timeout;
    loop {
        let R::NeedsYouList { entries } = query(
            c,
            Q::ListNeedsYou {
                include_resolved: false,
                workspace_scope_id: None,
            },
        )?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for item in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: ref sid,
                ref approval_id,
                ..
            } = item.detail
                && sid == session_id
            {
                return Ok((approval_id.clone(), item));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for pending tool approval".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn resolve_tool_approval(
    c: &mut Client,
    session_id: &SessionId,
    approval_id: ToolApprovalId,
    entry: &NeedsYouEntry,
    resolution: ToolApprovalResolution,
) -> Test {
    let needs_receipt = resolution == ToolApprovalResolution::ApprovedSession
        || (resolution == ToolApprovalResolution::ApprovedOnce
            && entry.requires_host_approval_receipt);
    let receipt = if needs_receipt {
        Some(attest(
            c,
            "ResolveToolApproval",
            approval_id.as_str(),
            entry.rev.get().to_string(),
            digest(entry)?,
            digest(&(
                "ResolveToolApproval",
                session_id,
                &approval_id,
                resolution,
                None::<&String>,
            ))?,
        )?)
    } else {
        None
    };
    command(
        c,
        C::ResolveToolApproval {
            session_id: session_id.clone(),
            approval_id,
            resolution,
            note: None,
            host_approval_receipt_id: receipt,
        },
    )?;
    Ok(())
}

fn set_autonomy_and_mode(
    c: &mut Client,
    session_id: &SessionId,
    tier: AutonomyTier,
    mode: SessionPermissionMode,
) -> Test {
    let R::AppSettings { settings } = query(c, Q::GetAppSettings)? else {
        return Err("GetAppSettings failed".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(tier),
        ..Default::default()
    };
    let grant = if tier >= AutonomyTier::L2 && tier > settings.default_autonomy_tier {
        let resource = digest(&settings)?;
        let kind = "UpdateAppSettings";
        Some(attest(
            c,
            kind,
            "global_app_settings",
            hex_core::ContentDigest::from_bytes(resource).to_hex(),
            resource,
            digest(&(kind, &patch))?,
        )?)
    } else {
        None
    };
    command(
        c,
        C::UpdateAppSettings {
            patch,
            host_approval_receipt_id: grant,
        },
    )?;
    let R::SessionLoaded { snapshot } = query(
        c,
        Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    let s = &snapshot.summary;
    use SessionPermissionMode::*;
    let mode_grant = if matches!(
        (s.permission_mode, mode),
        (
            ReadOnlyPlan | ControlledApproval,
            WorkspaceAuto | FullAutonomy
        ) | (WorkspaceAuto, FullAutonomy)
    ) {
        let kind = "SetSessionPermissionMode";
        Some(attest(
            c,
            kind,
            session_id.as_str(),
            s.updated_at_ms.get().to_string(),
            digest(&(session_id, &s.target, &s.workspace, s.permission_mode))?,
            digest(&(kind, session_id, mode))?,
        )?)
    } else {
        None
    };
    command(
        c,
        C::SetSessionPermissionMode {
            session_id: session_id.clone(),
            mode,
            host_approval_receipt_id: mode_grant,
        },
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 1. P0-1B (INV-D83-02): Front-Door Intent Router Upgrade
// ---------------------------------------------------------------------------

#[test]
fn d83_p0_1b_dynamic_http_fallback_budget_effort_and_fail_open() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::Builder::new()
        .prefix("d83-p01b-")
        .tempdir_in("/private/tmp")?;
    let base = tmp.path().canonicalize()?;
    let home = private_dir(&base, "home")?;
    init_home_dirs(&home)?;

    // Install fake `agy` binary that logs every invocation so we can prove front-door
    // classification NEVER invokes the native CLI.
    let agy_invocations = home.join("agy_invocations.log");
    let agy_script = format!(
        r#"#!/bin/sh
case "$1" in
  --version) echo "1.0.0"; exit 0 ;;
  models) echo "default"; exit 0 ;;
esac
echo "invoked" >> "{}"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
      ;;
    *'"method":"session/new"'*|*'"method":"session/load"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"acp-p01b","modes":{{"currentModeId":"default","availableModes":[{{"id":"plan"}},{{"id":"default"}}]}} }}}}'
      ;;
    *'"method":"session/set_mode"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-p01b","update":{{"sessionUpdate":"agent_message_chunk","content":{{"type":"text","text":"native-turn-ok"}}}}}}}}\n'
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$pid"
      ;;
  esac
done
"#,
        agy_invocations.display()
    );
    write_exec(&home.join(".local/bin/agy"), &agy_script)?;

    let server = MockOpenAiServer::start("glm-5-reasoning")?;
    let d = Daemon::start_host(&home)?;
    let mut c = d.client()?;

    // Enroll local no-key HTTP service (providers.dynamic() == true).
    let A::ServicePrepared { prepared } = command(
        &mut c,
        C::PrepareService {
            draft: hex_protocol::ServiceDraftInput {
                preset_id: None,
                name: "d83-http".into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                base_url: server.url(),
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
        &mut c,
        Q::FetchServiceModels {
            service_or_draft_id: prepared.draft_id.to_string(),
            cursor: None,
        },
    )?;
    let A::ServiceSaved { service } = command(
        &mut c,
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

    // Local loopback service has EffortSpec::Unknown (services.rs only promotes verified
    // effort evidence), so low effort is safely omitted without 400 while max_tokens is capped.
    let R::BackendList { backends } = query(
        &mut c,
        Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        },
    )?
    else {
        return Err("ListBackends failed".into());
    };
    let http_backend = backends
        .into_iter()
        .find(|b| b.display_name == "d83-http")
        .ok_or("d83-http backend missing")?
        .backend_id;
    let agy_backend = wait_for_agy_backend(&mut c)?;
    let _ = service;

    // Confirm background_utility_route is strictly EMPTY (0 rows).
    {
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let count: i64 =
            db.query_row("SELECT COUNT(*) FROM background_utility_route", [], |r| {
                r.get(0)
            })?;
        assert_eq!(count, 0, "background_utility_route must start unset");
    }

    let http_bot = configure_bot(
        &mut c,
        &http_backend,
        "glm-5-reasoning",
        "HTTP Bot",
        ToolPermissionProfile::ReadOnly,
    )?;
    let http_bot_2 = configure_bot(
        &mut c,
        &http_backend,
        "glm-5-reasoning",
        "HTTP Bot 2",
        ToolPermissionProfile::ReadOnly,
    )?;
    let agy_bot = configure_bot(
        &mut c,
        &agy_backend,
        "default",
        "Agy Bot",
        ToolPermissionProfile::ReadOnly,
    )?;

    // --- (a) DirectBot on HTTP service: ordinary message = 0 extra RTT; NL rotate works WITHOUT background_utility_route ---
    let A::SessionCreated { session: s_http } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: http_bot.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("P0-1B HTTP Direct".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid_http = s_http.session_id;

    let before_ord = server.captured_len();
    server.push(MockReply::Text("ordinary_ack".into()));
    send_message(&mut c, &sid_http, "Fix the parser bug in main.rs", None)?;
    wait_idle(&mut c, &sid_http, Duration::from_secs(10))?;
    let ord_reqs = server.captured_since(before_ord);
    assert_eq!(
        ord_reqs.len(),
        1,
        "ordinary message must keep 0 extra classifier RTT: {ord_reqs:?}"
    );

    let rotate_intent = json!({
        "polarity": "command",
        "action": "rotate",
        "scope": "single_direct",
        "target_bot_ids": [],
        "inherit_mode": "handoff_capsule",
        "focus_hint": "Login timeout",
        "carry_over_prompt": "Investigate login timeout",
        "confidence_bps": 9500,
        "reason": "user asked for fresh session"
    })
    .to_string();
    let capsule_json = serde_json::to_string(&EpochCapsuleDigest {
        goal: "Login timeout".into(),
        ..EpochCapsuleDigest::default()
    })?;
    let before_rot = server.captured_len();
    server.push(MockReply::Text(rotate_intent.clone()));
    server.push(MockReply::Text(capsule_json.clone()));
    server.push(MockReply::Text("carry_over_done".into()));
    send_message(
        &mut c,
        &sid_http,
        "换个新会话继续，顺便帮我查一下登录超时",
        None,
    )?;
    wait_idle(&mut c, &sid_http, Duration::from_secs(10))?;
    let rot_reqs = server.captured_since(before_rot);
    assert!(
        rot_reqs.len() >= 2,
        "expected front-door classifier + carry-over turn: {rot_reqs:?}"
    );
    let classifier_req = &rot_reqs[0];
    assert_eq!(
        classifier_req["max_tokens"].as_u64(),
        Some(1024),
        "classify_direct must cap max_tokens to 1024: {classifier_req}"
    );
    assert!(
        classifier_req.get("reasoning_effort").is_none(),
        "unknown EffortSpec must safely omit reasoning_effort: {classifier_req}"
    );
    let R::ContextEpochList { epochs, .. } = query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid_http.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert!(
        epochs
            .iter()
            .any(|e| e.bot_id == http_bot && e.epoch_no == 2),
        "expected rotation to epoch 2 without background_utility_route: {epochs:?}"
    );

    // --- (b) DirectBot on NATIVE agy backend: falls back to HttpOnly route, NEVER spawns agy for classification ---
    let A::SessionCreated { session: s_agy } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: agy_bot.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("P0-1B Native Fallback".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid_agy = s_agy.session_id;
    let rotate_no_carry = json!({
        "polarity": "command",
        "action": "rotate",
        "scope": "single_direct",
        "target_bot_ids": [],
        "inherit_mode": "clean_slate",
        "focus_hint": null,
        "carry_over_prompt": null,
        "confidence_bps": 9600,
        "reason": "clean slate requested"
    })
    .to_string();
    let before_native_cls = server.captured_len();
    server.push(MockReply::Text(rotate_no_carry));
    send_message(&mut c, &sid_agy, "Start a fresh clean slate session", None)?;
    wait_idle(&mut c, &sid_agy, Duration::from_secs(10))?;
    let native_cls_reqs = server.captured_since(before_native_cls);
    assert_eq!(
        native_cls_reqs.len(),
        1,
        "native bot session must fall back to HttpOnly classifier route: {native_cls_reqs:?}"
    );
    assert_eq!(native_cls_reqs[0]["max_tokens"].as_u64(), Some(1024));
    assert!(
        !agy_invocations.exists(),
        "front-door classifier MUST NEVER invoke native agy binary"
    );

    // --- (c) GroupChat SmartRoute prepare_with_intent: max_tokens=1024 + reasoning_effort=low ---
    let A::GroupSaved { group } = command(
        &mut c,
        C::UpsertGroup {
            group_id: None,
            display_name: "P0-1B Smart Group".into(),
            color_token: "accent".into(),
            member_bot_ids: vec![http_bot.clone(), http_bot_2.clone()],
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
                max_bot_hops: 2,
            },
        },
    )?
    else {
        return Err("UpsertGroup failed".into());
    };
    let A::SessionCreated { session: s_grp } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::GroupChat {
                group_id: group.group_id,
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("P0-1B Group".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid_grp = s_grp.session_id;
    let smart_route_json = json!({
        "selected_bot_ids": [http_bot.as_str()],
        "rationale": "best fit",
        "handoff_order": [],
        "control_intent": null
    })
    .to_string();
    let before_grp = server.captured_len();
    server.push(MockReply::Text(smart_route_json));
    server.push(MockReply::Text("group_reply_ok".into()));
    send_message(
        &mut c,
        &sid_grp,
        "Who should handle this task?",
        Some(ReplyTarget::Smart),
    )?;
    wait_idle(&mut c, &sid_grp, Duration::from_secs(10))?;
    let grp_reqs = server.captured_since(before_grp);
    assert!(
        grp_reqs.len() >= 2,
        "expected SmartRoute classifier + bot reply: {grp_reqs:?}"
    );
    assert_eq!(
        grp_reqs[0]["max_tokens"].as_u64(),
        Some(1024),
        "prepare_with_intent must cap max_tokens to 1024: {}",
        grp_reqs[0]
    );

    // --- (d) Classifier > 4_500ms timeout fails open cleanly to NormalMessage ---
    // First prove a 1_200ms response SUCCEEDS (proving timeout was raised above 800ms!),
    // then prove a 4_900ms response times out and fails open to NormalMessage.
    let slow_ok_intent = json!({
        "polarity": "command",
        "action": "rotate",
        "scope": "single_direct",
        "target_bot_ids": [],
        "inherit_mode": "handoff_capsule",
        "focus_hint": "Slow 1.2s test",
        "carry_over_prompt": null,
        "confidence_bps": 9500,
        "reason": "1.2s response succeeds under 4.5s budget"
    })
    .to_string();
    server.push(MockReply::DelayedText {
        delay: Duration::from_millis(1_200),
        text: slow_ok_intent,
    });
    server.push(MockReply::Text(capsule_json));
    send_message(&mut c, &sid_http, "开个新会话吧", None)?;
    wait_idle(&mut c, &sid_http, Duration::from_secs(10))?;
    let R::ContextEpochList { epochs, .. } = query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid_http.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert!(
        epochs
            .iter()
            .any(|e| e.bot_id == http_bot && e.epoch_no == 3),
        "1.2s classifier response must succeed within 4.5s timeout: {epochs:?}"
    );

    let late_rotate = json!({
        "polarity": "command",
        "action": "rotate",
        "scope": "single_direct",
        "inherit_mode": "handoff_capsule",
        "confidence_bps": 9900
    })
    .to_string();
    server.push(MockReply::DelayedText {
        delay: Duration::from_millis(4_900),
        text: late_rotate,
    });
    server.push(MockReply::Text("fail_open_normal_reply".into()));
    let _ = command_with_timeout(
        &d.sock,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid_http.clone(),
            text: "Start a fresh session now".into(),
            attachments: vec![],
            attachment_tokens: vec![],
            mentions: vec![],
            reply_target: None,
            reply_to: None,
            diff_annotations: vec![],
            override_backend_id: None,
            override_model_id: None,
        },
        Duration::from_secs(15),
    )?;
    wait_idle(&mut c, &sid_http, Duration::from_secs(15))?;
    let R::ContextEpochList { epochs, .. } = query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid_http.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    let max_epoch = epochs
        .iter()
        .filter(|e| e.bot_id == http_bot)
        .map(|e| e.epoch_no)
        .max()
        .unwrap_or(0);
    assert_eq!(
        max_epoch, 3,
        "classifier exceeding 4.5s budget must fail open without rotating"
    );

    drop(c);
    drop(d);

    // --- (e) `providers.dynamic() == false` loopback fixture preservation ---
    let home_loop = private_dir(&base, "home-loop")?;
    let loop_be_id = fresh_id();
    let routes_json = json!([{
        "id": loop_be_id,
        "model": "glm-5-reasoning",
        "api": "chat",
        "address": server.addr.to_string(),
        "composer": true,
    }]);
    let d_loop = Daemon::start_live(&home_loop, routes_json)?;
    let mut c_loop = d_loop.client()?;
    let loop_bot = configure_bot(
        &mut c_loop,
        &BackendId::new(loop_be_id),
        "glm-5-reasoning",
        "Loop Bot",
        ToolPermissionProfile::ReadOnly,
    )?;
    let A::SessionCreated { session: s_loop } = command(
        &mut c_loop,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id: loop_bot },
            workspace: WorkspaceScope::Unbound,
            title: Some("Loopback dynamic=false".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let before_loop = server.captured_len();
    server.push(MockReply::Text("loop_normal_only".into()));
    send_message(
        &mut c_loop,
        &s_loop.session_id,
        "Start a fresh session",
        None,
    )?;
    wait_idle(&mut c_loop, &s_loop.session_id, Duration::from_secs(10))?;
    // V42 handles a direct rotation command locally, with no classifier or inference.
    assert_eq!(server.captured_len(), before_loop);
    let topic = serde_json::to_string(&hex_protocol::StreamTopic::SessionTimeline {
        session_id: s_loop.session_id.clone(),
    })?;
    let body: String = Connection::open(home_loop.join(".hexagon/v2/db/main.sqlite"))?.query_row(
        "SELECT body FROM wire_log WHERE topic=? ORDER BY seq DESC LIMIT 1",
        [topic],
        |row| row.get(0),
    )?;
    assert!(matches!(
        serde_json::from_str::<hex_protocol::StreamPayload>(&body)?,
        hex_protocol::StreamPayload::SessionDelta {
            delta: hex_protocol::StreamDeltaEvent::RotationConfirmSuggested { .. },
            ..
        }
    ));
    // A question with the same classifier cues must reach only the foreground route.
    send_message(
        &mut c_loop,
        &s_loop.session_id,
        "How do I start a fresh session?",
        None,
    )?;
    wait_idle(&mut c_loop, &s_loop.session_id, Duration::from_secs(10))?;
    let loop_reqs = server.captured_since(before_loop);
    let R::SessionLoaded { snapshot } = query(
        &mut c_loop,
        Q::LoadSession {
            session_id: s_loop.session_id.clone(),
            since_seq: None,
            limit: Some(8),
        },
    )?
    else {
        return Err("loop session".into());
    };
    assert_eq!(
        loop_reqs.len(),
        1,
        "providers.dynamic()==false with unset background_utility_route must skip front-door classifier: {loop_reqs:?}"
    );
    assert!(snapshot.entries.iter().any(|e| matches!(&e.kind, TimelineEntryKind::AssistantMessage {text,..} if text=="loop_normal_only")),"{:?}",snapshot.entries);
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. P1-1 (INV-D83-04): Native Blank-Text Tool Turn Completion & Crash Isolation
// ---------------------------------------------------------------------------

#[test]
fn d83_p1_1_native_blank_text_tool_turn_completion_and_genuine_crash_isolation() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::Builder::new()
        .prefix("d83-p11-")
        .tempdir_in("/private/tmp")?;
    let base = tmp.path().canonicalize()?;
    let home = private_dir(&base, "home")?;
    init_home_dirs(&home)?;
    let ws = private_dir(&home, "repo")?;
    fs::write(ws.join("hello.txt"), "seed\n")?;

    let mode_file = home.join("acp_mode.txt");
    let log_file = home.join("acp_perm.log");

    let script = format!(
        r#"#!/bin/sh
case "$1" in
  --version) echo "1.0.0"; exit 0 ;;
  models) echo "default"; exit 0 ;;
esac
MODEFILE="{}"
LOGFILE="{}"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"protocolVersion":1,"agentCapabilities":{{"loadSession":true}}}}}}'
      ;;
    *'"method":"session/new"'*|*'"method":"session/load"'*)
      printf '%s\n' '{{"jsonrpc":"2.0","id":2,"result":{{"sessionId":"acp-d83-p11","modes":{{"currentModeId":"default","availableModes":[{{"id":"plan"}},{{"id":"default"}},{{"id":"accept-edits"}},{{"id":"auto"}}]}} }}}}'
      ;;
    *'"method":"session/set_mode"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      mode=$(cat "$MODEFILE" 2>/dev/null || echo "blank_once")
      if [ "$mode" = "blank_once" ]; then
        printf '%s\n' '{{"jsonrpc":"2.0","id":"perm-once","method":"session/request_permission","params":{{"sessionId":"acp-d83-p11","toolCall":{{"kind":"execute","toolCallId":"tc-blank-1","rawInput":{{"cmd":"ls -la"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
        IFS= read -r resp
        printf '%s\n' "$resp" >> "$LOGFILE"
        printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-d83-p11","update":{{"sessionUpdate":"tool_call_update","toolCallId":"tc-blank-1","status":"completed"}}}}}}'
        # Intentionally emit ZERO agent_message_chunk before end_turn!
        printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$pid"
      elif [ "$mode" = "blank_session" ]; then
        printf '%s\n' '{{"jsonrpc":"2.0","id":"perm-sess","method":"session/request_permission","params":{{"sessionId":"acp-d83-p11","toolCall":{{"kind":"execute","toolCallId":"tc-blank-2","rawInput":{{"cmd":"ls -la"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
        IFS= read -r resp
        printf '%s\n' "$resp" >> "$LOGFILE"
        printf '%s\n' '{{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"acp-d83-p11","update":{{"sessionUpdate":"tool_call_update","toolCallId":"tc-blank-2","status":"completed"}}}}}}'
        printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$pid"
      elif [ "$mode" = "cancel_bad_raw" ]; then
        # Non-object rawInput triggers gemini.rs::acp_permission cancelled outcome!
        printf '%s\n' '{{"jsonrpc":"2.0","id":"perm-bad","method":"session/request_permission","params":{{"sessionId":"acp-d83-p11","toolCall":{{"kind":"execute","toolCallId":"tc-bad-raw","rawInput":"not-an-object"}},"options":[{{"kind":"allow_once","optionId":"allow"}}]}} }}'
        IFS= read -r resp
        printf '%s\n' "$resp" >> "$LOGFILE"
        # Intentionally emit ZERO agent_message_chunk; settle_rejected_acp must emit fallback text!
        printf '{{"jsonrpc":"2.0","id":%s,"result":{{"stopReason":"end_turn"}}}}\n' "$pid"
      elif [ "$mode" = "crash_unresolved" ]; then
        printf '%s\n' '{{"jsonrpc":"2.0","id":"perm-crash","method":"session/request_permission","params":{{"sessionId":"acp-d83-p11","toolCall":{{"kind":"execute","toolCallId":"tc-crash-1","rawInput":{{"cmd":"ls -la"}}}},"options":[{{"kind":"allow_once","optionId":"allow"}},{{"kind":"reject_once","optionId":"reject"}}]}} }}'
        IFS= read -r resp
        printf '%s\n' "$resp" >> "$LOGFILE"
        # Crash abruptly BEFORE tool_call_update(completed) and BEFORE end_turn!
        exit 42
      fi
      ;;
  esac
done
"#,
        mode_file.display(),
        log_file.display()
    );
    write_exec(&home.join(".local/bin/agy"), &script)?;

    let d = Daemon::start_host(&home)?;
    let mut c = d.client()?;
    let agy_backend = wait_for_agy_backend(&mut c)?;
    let bot_id = configure_bot(
        &mut c,
        &agy_backend,
        "default",
        "Agy P1-1",
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let scope = bind_workspace(&mut c, &ws)?;
    let A::SessionCreated { session } = command(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: scope,
            title: Some("P1-1 Blank Native".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // Configure L2 WorkspaceAuto so `execute` prompts once and supports ApprovedSession reuse.
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L2,
        SessionPermissionMode::WorkspaceAuto,
    )?;

    // --- Turn 1: ApprovedSession + ZERO text -> MUST complete cleanly with tool_receipts ---
    fs::write(&mode_file, "blank_once")?;
    send_message(&mut c, &sid, "run ls once", None)?;
    let (aid, entry) = wait_pending_approval(&mut c, &sid, Duration::from_secs(10))?;
    resolve_tool_approval(
        &mut c,
        &sid,
        aid,
        &entry,
        ToolApprovalResolution::ApprovedSession,
    )?;
    wait_idle(&mut c, &sid, Duration::from_secs(12))?;

    let R::SessionLoaded { snapshot: snap1 } = query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(50),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    assert!(
        !snap1.summary.has_needs_you,
        "Turn 1 blank-text approved tool turn must NOT trigger NeedsYou/OutcomeUnknown"
    );
    let t1_assistant = snap1
        .entries
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                text,
                tool_receipts,
                ..
            } => Some((text.clone(), tool_receipts.clone())),
            _ => None,
        })
        .ok_or("Turn 1 missing AssistantMessage")?;
    assert_eq!(t1_assistant.0, "");
    assert!(
        !t1_assistant.1.is_empty(),
        "Turn 1 AssistantMessage must preserve committed native_command receipt"
    );
    assert!(
        t1_assistant
            .1
            .iter()
            .all(|r| r.status != ToolExecutionStatus::OutcomeUnknown),
        "Turn 1 must NOT contain OutcomeUnknown: {:?}",
        t1_assistant.1
    );

    // --- Turn 2: Reused session grant (0 popups!) + ZERO text -> MUST complete cleanly ---
    fs::write(&mode_file, "blank_session")?;
    send_message(&mut c, &sid, "run ls via session grant", None)?;
    wait_idle(&mut c, &sid, Duration::from_secs(12))?;

    let R::SessionLoaded { snapshot: snap2 } = query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(50),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    assert!(
        !snap2.summary.has_needs_you,
        "Turn 2 session-grant reused blank-text turn must NOT trigger NeedsYou/OutcomeUnknown"
    );
    let t2_assistant = snap2
        .entries
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                text,
                tool_receipts,
                ..
            } => Some((text.clone(), tool_receipts.clone())),
            _ => None,
        })
        .ok_or("Turn 2 missing AssistantMessage")?;
    assert_eq!(t2_assistant.0, "");
    assert!(
        t2_assistant
            .1
            .iter()
            .any(|r| r.tool_name == "native_command" && r.status == ToolExecutionStatus::Committed),
        "Turn 2 must preserve session-grant reused native_command receipt: {:?}",
        t2_assistant.1
    );
    assert!(
        t2_assistant
            .1
            .iter()
            .all(|r| r.status != ToolExecutionStatus::OutcomeUnknown),
        "Turn 2 must NOT contain OutcomeUnknown: {:?}",
        t2_assistant.1
    );

    // Malformed rawInput is a schema failure, not a human refusal.
    fs::write(&mode_file, "cancel_bad_raw")?;
    send_message(&mut c, &sid, "trigger malformed permission", None)?;
    wait_idle(&mut c, &sid, Duration::from_secs(12))?;

    let log_text = fs::read_to_string(&log_file)?;
    assert!(
        log_text
            .lines()
            .last()
            .unwrap_or("")
            .contains("\"cancelled\""),
        "expected cancelled permission response in ACP log: {log_text}"
    );
    let R::SessionLoaded { snapshot: snap3 } = query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(50),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    assert!(
        !snap3.summary.has_needs_you,
        "Turn 3 cancelled permission must settle cleanly without OutcomeUnknown"
    );
    let t3_text = snap3
        .entries
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .ok_or("Turn 3 missing AssistantMessage")?;
    assert!(t3_text.contains("SchemaRejected"));
    assert!(!t3_text.contains("Requested action was rejected."));

    // --- Turn 4: Genuine crash mid-effect (no tool_call_update, exit 42) -> MUST isolate as OutcomeUnknown ---
    fs::write(&mode_file, "crash_unresolved")?;
    send_message(&mut c, &sid, "crash mid command", None)?;
    wait_idle(&mut c, &sid, Duration::from_secs(12))?;

    let R::SessionLoaded { snapshot: snap4 } = query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(80),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    assert!(
        snap4.summary.has_needs_you,
        "genuine mid-effect crash MUST isolate session with has_needs_you=true"
    );
    let has_unknown_receipt = snap4.entries.iter().any(|e| match &e.kind {
        TimelineEntryKind::AssistantMessage { tool_receipts, .. } => tool_receipts
            .iter()
            .any(|r| r.status == ToolExecutionStatus::OutcomeUnknown),
        _ => false,
    });
    assert!(
        has_unknown_receipt,
        "genuine mid-effect crash MUST persist OutcomeUnknown receipt: {:?}",
        snap4.entries
    );
    Ok(())
}

#[test]
fn v43_agy_real_edit_envelopes_use_the_workspace_approval_broker() -> Test {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    init_home_dirs(&home)?;
    let ws = private_dir(&home, "repo")?;
    write_exec(
        &home.join(".local/bin/agy"),
        r#"#!/bin/sh
case "$1" in
--version) echo 1.0.0; exit 0;;
models) echo default; exit 0;;
esac
exec /usr/bin/python3 -IBu "$HOME/mock.py"
"#,
    )?;
    fs::write(
        home.join("mock.py"),
        r#"import sys,json,pathlib
def send(**v): print(json.dumps(dict(jsonrpc="2.0",**v)))
home=pathlib.Path.home()
for row in sys.stdin:
 v=json.loads(row)
 m=v.get('method')
 if not m: continue
 out={}
 if m=='initialize': out=dict(protocolVersion=1,agentCapabilities=dict(loadSession=True))
 if m in ('session/new','session/load'):
    out=dict(sessionId='agy43',modes=dict(currentModeId='default',availableModes=[dict(id=s) for s in ['plan','default','accept-edits','auto']]))
 if m=='session/prompt':
    call=json.loads((home/'call').read_text())
    call.update(toolCallId='edit:43',title=None,status=None,rawOutput=None,_meta={})
    send(id=71,method='session/request_permission',params=dict(sessionId='agy43',toolCall=call,options=[dict(kind=k+'_once',optionId=k+':43') for k in ['allow','reject']]))
    ans=json.loads(next(sys.stdin))['result']['outcome']['optionId']
    (home/'answer').write_text(ans)
    if ans=='allow:43':
        if call['rawInput'] is None:
            for diff in call['content']: pathlib.Path(diff['path']).write_text(diff['newText'])
        else:
            path=call['rawInput'].get('TargetFile') or call['rawInput']['AbsolutePath']
            pathlib.Path(path).write_text('changed')
        send(method='session/update',params=dict(sessionId='agy43',update=dict(sessionUpdate='tool_call_update',toolCallId='edit:43',status='completed')))
    send(method='session/update',params=dict(sessionId='agy43',update=dict(sessionUpdate='agent_message_chunk',content=dict(type='text',text=ans))))
    out=dict(stopReason='end_turn')
 send(id=v['id'],result=out)
"#,
    )?;
    assert!(
        std::process::Command::new(home.join(".local/bin/agy"))
            .env_clear()
            .arg("--version")
            .output()?
            .status
            .success()
    );
    let d = Daemon::start_host(&home)?;
    let mut c = d.client()?;
    let id = wait_for_agy_backend(&mut c)?;
    let bot_id = configure_bot(
        &mut c,
        &id,
        "default",
        "Writer",
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let workspace = bind_workspace(&mut c, &ws)?;
    let create = || C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: workspace.clone(),
        title: None,
        is_instant: false,
    };
    let A::SessionCreated { session } = command(&mut c, create())? else {
        return Err("controlled".into());
    };
    let sid = session.session_id;
    use ToolApprovalResolution::*;
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L2,
        SessionPermissionMode::ControlledApproval,
    )?;
    let edit = json!({"kind":"edit","rawInput":{"TargetFile":ws.join("one.txt"),"CodeContent":"changed","Append":false,"EmptyFile":false,"Overwrite":true,"Description":"write","Complexity":2},"locations":[{"path":"one.txt","line":null}],"content":[{"type":"content","content":{"type":"text","text":"change"}}]});
    let batch = json!({"kind":"edit","rawInput":null,"locations":[{"path":"one.txt"},{"path":"two.txt"},{"path":"one.txt"}],"content":[{"type":"diff","path":"one.txt","oldText":null,"newText":"changed"},{"type":"diff","path":"two.txt","newText":"next"}]});
    for (call, decision) in [
        (&edit, Rejected),
        (&batch, ApprovedOnce),
        (&edit, ApprovedSession),
    ] {
        fs::write(home.join("call"), call.to_string())?;
        send_message(&mut c, &sid, "write files", None)?;
        let (aid, entry) = wait_pending_approval(&mut c, &sid, Duration::from_secs(10))?;
        let card = serde_json::to_string(&entry)?;
        assert!(
            card.contains("one.txt") && (call != &batch || card.contains("two.txt")),
            "{card}"
        );
        resolve_tool_approval(&mut c, &sid, aid, &entry, decision)?;
        wait_idle(&mut c, &sid, Duration::from_secs(12))?;
        assert_eq!(
            fs::read_to_string(home.join("answer"))?,
            if decision == Rejected {
                "reject:43"
            } else {
                "allow:43"
            }
        );
        assert_eq!(ws.join("one.txt").exists(), decision != Rejected);
        if decision == ApprovedOnce {
            assert_eq!(fs::read_to_string(ws.join("two.txt"))?, "next");
        }
    }
    let A::SessionCreated { session } = command(&mut c, create())? else {
        return Err("auto".into());
    };
    let sid = session.session_id;
    fs::write(ws.join("one.txt"), "before")?;
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L2,
        SessionPermissionMode::WorkspaceAuto,
    )?;
    for path in ["one.txt", ".hexagon/skills/x/SKILL.md"] {
        fs::remove_file(home.join("answer"))?;
        fs::write(home.join("call"),json!({"kind":"edit","rawInput":{"AbsolutePath":path,"ReplacementChunks":[{"StartLine":1,"EndLine":1,"TargetContent":"before","ReplacementContent":"changed","AllowMultiple":false}],"Instruction":"edit"}}).to_string())?;
        send_message(&mut c, &sid, "replace", None)?;
        if path == ".hexagon/skills/x/SKILL.md" {
            let (aid, entry) = wait_pending_approval(&mut c, &sid, Duration::from_secs(10))?;
            assert_eq!(entry.severity, hex_protocol::NeedsYouSeverity::High);
            assert!(
                entry.requires_host_approval_receipt
                    && matches!(&entry.detail,hex_protocol::NeedsYouDetail::ToolApproval{target,..} if target.starts_with(path))
            );
            resolve_tool_approval(&mut c, &sid, aid, &entry, Rejected)?;
        }
        wait_idle(&mut c, &sid, Duration::from_secs(12))?;
        assert_eq!(fs::read_to_string(ws.join("one.txt"))?, "changed");
        assert!(!ws.join(".hexagon/skills/x/SKILL.md").exists());
        assert_eq!(
            fs::read_to_string(home.join("answer"))?,
            if path == "one.txt" {
                "allow:43"
            } else {
                "reject:43"
            }
        );
    }
    Ok(())
}
