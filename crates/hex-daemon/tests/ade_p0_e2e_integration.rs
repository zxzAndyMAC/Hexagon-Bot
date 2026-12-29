//! ADE-CORE-P0 B4 End-to-End Integration & Red-Team Verification Suite.
//!
//! Offline, deterministic, zero external network, zero `unsafe`, zero `#[allow]`.
//! Covers:
//! - Suite 1: Local ADE MCP Server (`0o600` UDS + stdio, constant-time 256-bit token,
//!   10 tools, `AdeBrowserGateway` controlled loopback egress, SSRF rejection, teardown)
//!   (`INV-ADE-15, 16, 17`)
//! - Suite 2: Unified `Host::run` Turn-Boundary Shadow Checkpoint (10 files -> strictly
//!   1 Pre + 1 Post, `run_shell` writes, Pre failure -> 0 writes, `RevertTurnCheckpoint`
//!   atomic memory rollback + conflict preservation + idempotency) (`INV-ADE-18, 21, 22, 23`)
//! - Suite 3: Production `with_github` wiring, `probe_cache` `needs_schema` legacy DB upgrade,
//!   B3 GitHub wire routing (`ResolveWorkspaceGitRemote`, `FetchGitHubFailedCheckLogs`,
//!   `CreateGitHubPullRequest` 32x concurrent replay -> strictly 1 success, `WatchGitHubPullRequest`),
//!   and lock-free post-turn semantic compaction (`INV-ADE-02, 24, 28`)
//! - Suite 4: Full 16-cell 4x4 `ForkSession` ancestor permission matrix + parent downgrade +
//!   3-level grandparent + cycle + missing-ancestor fail-closed across DirectLlm, ADE MCP,
//!   `terminal.rs`, and `w3_work/files.rs` (`INV-ADE-01`).

use hex_daemon::{
    auth::AppKey,
    mcp::ade_server::{
        ADE_MCP_TOOLS, AdeBrowserGateway, AdeMcpServer, AdeMcpSessionBinding,
        BrowserBackendAdapter, BrowserInteractResult, BrowserInvokeRequest, BrowserSnapshotSummary,
        ControlledBrowserTransport, SessionLoopbackConnector, TOOL_HEX_PLAN_UPDATE_STEP,
        TOOL_HEX_PROC_LIST_PORTS, TOOL_HEX_PROC_START,
    },
    platform::{
        Agent,
        probe_cache::{InferenceLease, InferenceTarget},
    },
    pty::proc_host::ManagedProcHost,
    scm::{ApiError, Http, HttpRequest, HttpResponse, ShadowCheckpointStore},
    transport::{
        Client, GitHubWireOverride, HostServices, Reply, Request,
        discover_authorized_github_scopes, prod_github_http_with_wire_override,
        register_github_account_scope, serve_host, serve_live, shadow_checkpoint_counters,
    },
    upgrade,
};
use hex_protocol::{
    AppSettingsPatch, ApprovalReceiptId, AutonomyTier, BackendId, ClientFrame, CommandId,
    CommandRequest as C, CommandResponse as A, FallbackSlot, FallbackSlotHealth, GitHubQueryKind,
    MemoryEntry, MemoryId, MemoryKind, MemoryScope, MemorySource, ProposedPlanCard, ProposedPlanId,
    ProposedPlanStatus, ProposedPlanStep, QueryRequest as Q, QueryResponse as R, SafeU64,
    ScmAccountScope, ScmRequestPriority, ServerFrame, SessionId, SessionPermissionMode,
    SessionSummary, SessionTarget, ToolPermissionProfile, TurnId, WorkspaceScopeId,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TEST_KEY: [u8; 32] = [0x4B; 32];

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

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

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}

fn run_git(dir: &Path, args: &[&str]) -> Test<String> {
    let out = Command::new("/usr/bin/git")
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn init_git_repo(dir: &Path, remote_url: Option<&str>) -> Test {
    fs::create_dir_all(dir)?;
    run_git(dir, &["init", "-q", "-b", "main"])?;
    fs::write(dir.join("README.md"), "initial readme\n")?;
    run_git(dir, &["add", "README.md"])?;
    run_git(dir, &["commit", "-qm", "initial"])?;
    if let Some(url) = remote_url {
        run_git(dir, &["remote", "add", "origin", url])?;
    }
    Ok(())
}

struct InProcessDaemon {
    _tmp: Option<tempfile::TempDir>,
    data_root: PathBuf,
    run_root: PathBuf,
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl InProcessDaemon {
    fn start_host(services: HostServices) -> Test<Self> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        Self::start_host_in(tmp, services)
    }

    fn start_host_in(tmp: tempfile::TempDir, services: HostServices) -> Test<Self> {
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        let sock = run_root.join("daemon.sock");
        let run_bg = run_root.clone();
        let handle = thread::spawn(move || serve_host(&run_bg, TEST_KEY, services));
        let daemon = Self {
            _tmp: Some(tmp),
            data_root,
            run_root,
            sock,
            handle: Some(handle),
        };
        let _ = daemon.client()?;
        Ok(daemon)
    }

    fn start_native_inference_in(
        tmp: tempfile::TempDir,
        home_dir: PathBuf,
        peers: Vec<(Agent, hex_core::ContentDigest)>,
    ) -> Test<Self> {
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        let sock = run_root.join("daemon.sock");
        let run_bg = run_root.clone();
        let handle = thread::spawn(move || {
            let services = HostServices::default().with_home_dir(home_dir);
            services.serve_with_native_inference(
                &run_bg,
                TEST_KEY,
                move |target: &InferenceTarget| {
                    peers.contains(&(target.agent, target.binary)).then(|| {
                        InferenceLease::new(
                            target,
                            Instant::now() + Duration::from_secs(60),
                            hex_agent::live::TurnCancel::default(),
                        )
                    })
                },
            )
        });
        let daemon = Self {
            _tmp: Some(tmp),
            data_root,
            run_root,
            sock,
            handle: Some(handle),
        };
        let _ = daemon.client()?;
        Ok(daemon)
    }

    fn start_live(providers_json: Value) -> Test<Self> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        fs::create_dir_all(&run_root)?;
        fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        let sock = run_root.join("daemon.sock");
        let bytes = serde_json::to_vec(&providers_json)?;
        let run_bg = run_root.clone();
        let handle = thread::spawn(move || serve_live(&run_bg, TEST_KEY, Some(&bytes)));
        let daemon = Self {
            _tmp: Some(tmp),
            data_root,
            run_root,
            sock,
            handle: Some(handle),
        };
        let _ = daemon.client()?;
        Ok(daemon)
    }

    fn db_path(&self) -> PathBuf {
        self.data_root.join("db/main.sqlite")
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(6);
        loop {
            match Client::connect(&self.sock, &AppKey::new(TEST_KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => wait_ms(10),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn shutdown_keep_tmp(mut self) -> Test<tempfile::TempDir> {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        self._tmp.take().ok_or("tmp already taken".into())
    }

    fn shutdown(self) -> Test {
        let _tmp = self.shutdown_keep_tmp()?;
        Ok(())
    }
}

impl Drop for InProcessDaemon {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            if let Ok(mut c) = Client::connect(&self.sock, &AppKey::new(TEST_KEY)) {
                let _ = c.request(&Request::Shutdown);
            }
            let _ = h.join();
        }
    }
}

fn attest_approval(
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
        return Err(format!("attestation failed for {kind} target={target_id}").into());
    };
    Ok(id.to_string().into())
}

fn set_global_autonomy(c: &mut Client, tier: AutonomyTier) -> Test {
    let ServerFrame::QueryResult {
        result: R::AppSettings { settings },
        ..
    } = c.ping(query_frame(Q::GetAppSettings))?
    else {
        return Err("GetAppSettings failed".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(tier),
        ..Default::default()
    };
    let receipt = if matches!(tier, AutonomyTier::L2 | AutonomyTier::L3) {
        let res = digest(&settings)?;
        Some(attest_approval(
            c,
            "UpdateAppSettings",
            "global_app_settings",
            hex_core::ContentDigest::from_bytes(res).to_hex(),
            res,
            digest(&("UpdateAppSettings", &patch))?,
        )?)
    } else {
        None
    };
    let ServerFrame::CommandAck {
        result: A::AppSettingsUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: receipt,
    }))?
    else {
        return Err("UpdateAppSettings failed".into());
    };
    Ok(())
}

fn set_session_mode(c: &mut Client, session_id: &SessionId, mode: SessionPermissionMode) -> Test {
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = c.ping(query_frame(Q::LoadSession {
        session_id: session_id.clone(),
        since_seq: None,
        limit: Some(0),
    }))?
    else {
        return Err("LoadSession failed".into());
    };
    let s = &snapshot.summary;
    if s.permission_mode == mode {
        return Ok(());
    }
    let upgrade = matches!(
        (s.permission_mode, mode),
        (
            SessionPermissionMode::ReadOnlyPlan | SessionPermissionMode::ControlledApproval,
            SessionPermissionMode::WorkspaceAuto | SessionPermissionMode::FullAutonomy
        ) | (
            SessionPermissionMode::WorkspaceAuto,
            SessionPermissionMode::FullAutonomy
        )
    );
    let receipt = if upgrade {
        Some(attest_approval(
            c,
            "SetSessionPermissionMode",
            session_id.as_str(),
            s.updated_at_ms.get().to_string(),
            digest(&(session_id, &s.target, &s.workspace, s.permission_mode))?,
            digest(&("SetSessionPermissionMode", session_id, mode))?,
        )?)
    } else {
        None
    };
    let ServerFrame::CommandAck {
        result: A::SessionPermissionModeUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::SetSessionPermissionMode {
        session_id: session_id.clone(),
        mode,
        host_approval_receipt_id: receipt,
    }))?
    else {
        return Err(format!("SetSessionPermissionMode({mode:?}) failed").into());
    };
    Ok(())
}

fn bind_workspace_and_create_session(
    c: &mut Client,
    ws_path: &Path,
    bot_id: hex_protocol::BotId,
) -> Test<(WorkspaceScopeId, SessionId)> {
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws_path.to_str().ok_or("utf8 path")?.to_owned(),
    }))?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let scope_id = scope.scope_id().cloned().ok_or("missing scope_id")?;
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        title: Some("ADE E2E".into()),
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        is_instant: false,
    }))?
    else {
        return Err("CreateSession failed".into());
    };
    Ok((scope_id, session.session_id))
}

static TURN_COUNTER_SERIAL: Mutex<()> = Mutex::new(());

fn lock_shadow_test() -> std::sync::MutexGuard<'static, ()> {
    TURN_COUNTER_SERIAL
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn configure_live_bot(c: &mut Client, backend_id: &BackendId) -> Test<hex_protocol::BotId> {
    configure_bot_model(c, backend_id, "demo-chat")
}

fn configure_bot_model(
    c: &mut Client,
    backend_id: &BackendId,
    model_id: &str,
) -> Test<hex_protocol::BotId> {
    let ServerFrame::QueryResult {
        result: R::BotList { bots },
        ..
    } = c.ping(query_frame(Q::ListBots))?
    else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("no default bot")?;
    let ServerFrame::CommandAck {
        result: A::FallbackChainSaved { .. },
        ..
    } = c.ping(cmd_frame(C::UpsertFallbackChain {
        chain_id: Some(bot.fallback_chain_id.clone()),
        name: "B4 E2E Chain".into(),
        shared: true,
        slots: vec![FallbackSlot {
            backend_id: backend_id.clone(),
            model_id: model_id.into(),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        }],
    }))?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::BotSaved { bot },
        ..
    } = c.ping(cmd_frame(C::UpsertBot {
        bot_id: Some(bot.bot_id.clone()),
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: bot.default_workspace_id,
        capability_overrides: Some(bot.capability_overrides),
        look_around: Some(bot.look_around),
    }))?
    else {
        return Err("UpsertBot failed".into());
    };
    Ok(bot.bot_id)
}

fn accept_http_json(listener: &TcpListener) -> Test<(TcpStream, Value)> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut stream = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < deadline => wait_ms(5),
            Err(err) => return Err(err.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") && header.len() < 16_384 {
        let mut b = [0u8; 1];
        stream.read_exact(&mut b)?;
        header.push(b[0]);
    }
    let content_len = String::from_utf8(header)?
        .to_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .ok_or("missing content-length")?
        .trim()
        .parse::<usize>()?;
    let mut body = vec![0u8; content_len];
    stream.read_exact(&mut body)?;
    Ok((stream, serde_json::from_slice(&body)?))
}

fn send_sse_tool_call(
    stream: &mut TcpStream,
    call_id: &str,
    name: &str,
    args: &Value,
    prompt_toks: u64,
) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":10}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn send_sse_text(stream: &mut TcpStream, text: &str, prompt_toks: u64) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": { "content": text }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":8}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn wait_for_turn_idle(c: &mut Client, session_id: &SessionId) -> Test {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = c.ping(query_frame(Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(50),
        }))?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for turn idle: running={} entries={:?} counters={:?}",
                snapshot.summary.is_running,
                snapshot.entries.len(),
                shadow_checkpoint_counters()
            )
            .into());
        }
        wait_ms(20);
    }
}

fn uds_rpc(sock: &Path, req: &Value) -> Test<Value> {
    let mut stream = UnixStream::connect(sock)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(stream, "{req}")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    Ok(serde_json::from_str(line.trim())?)
}

// ===========================================================================
// Suite 1: Live Running Daemon ADE MCP Lifecycle & Real Browser Adapter
// (`P0-5`, `INV-ADE-15, 16, 17`)
// ===========================================================================

#[derive(Default)]
struct DomPageState {
    url: String,
    title: String,
    clicks: u32,
    input_value: String,
}

#[derive(Default)]
struct StatefulSessionBrowser {
    history: Vec<DomPageState>,
    index: Option<usize>,
    console: Vec<Value>,
    network: Vec<Value>,
}

struct StatefulDomBrowserBackend {
    sessions: Mutex<HashMap<SessionId, StatefulSessionBrowser>>,
    backend_hits: Arc<AtomicUsize>,
}

impl StatefulDomBrowserBackend {
    fn new(backend_hits: Arc<AtomicUsize>) -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            backend_hits,
        }
    }

    fn render_dom(page: &DomPageState) -> String {
        format!(
            "<html><title>{}</title><body><button id=\"btn-save\">clicks={}</button><input id=\"input-q\" value=\"{}\" /></body></html>",
            page.title, page.clicks, page.input_value
        )
    }

    fn title_for(url: &str) -> String {
        if url.contains("/page-b") {
            "Page B".to_owned()
        } else {
            "Page A".to_owned()
        }
    }
}

impl BrowserBackendAdapter for StatefulDomBrowserBackend {
    fn open(&self, session_id: &SessionId, url: &str) -> hex_daemon::Result<()> {
        self.backend_hits.fetch_add(1, Ordering::AcqRel);
        let mut map = self
            .sessions
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?;
        let st = map.entry(session_id.clone()).or_default();
        if let Some(idx) = st.index {
            st.history.truncate(idx + 1);
        }
        st.history.push(DomPageState {
            url: url.to_owned(),
            title: Self::title_for(url),
            clicks: 0,
            input_value: String::new(),
        });
        st.index = Some(st.history.len() - 1);
        st.console.push(json!({
            "level": "info",
            "source": "console",
            "text": format!("loaded {url} key=sk-ant-api03-1234567890abcdef"),
            "timestamp_ms": 1001
        }));
        st.console.push(json!({
            "level": "error",
            "source": "exception",
            "text": "Runtime.exceptionThrown: TypeError: null ref at /app/src/main.ts:42 (token=supersecret999)",
            "timestamp_ms": 1002
        }));
        st.network.push(json!({
            "method": "GET",
            "url": format!("{url}&api_key=supersecret999"),
            "status": 500,
            "error_text": "ERR_HTTP_500",
            "timestamp_ms": 1003
        }));
        Ok(())
    }

    fn navigate(
        &self,
        session_id: &SessionId,
        action: &str,
        url: Option<&str>,
    ) -> hex_daemon::Result<()> {
        self.backend_hits.fetch_add(1, Ordering::AcqRel);
        let mut map = self
            .sessions
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?;
        let st = map.get_mut(session_id).ok_or(hex_daemon::Error::Rpc(
            hex_protocol::ErrorCode::BrowserUnavailable,
        ))?;
        match action {
            "goto" => {
                let target = url.ok_or(hex_daemon::Error::Invalid)?;
                drop(map);
                self.open(session_id, target)
            }
            "reload" => {
                st.index.ok_or(hex_daemon::Error::Rpc(
                    hex_protocol::ErrorCode::BrowserUnavailable,
                ))?;
                Ok(())
            }
            "back" => {
                let idx = st.index.ok_or(hex_daemon::Error::Rpc(
                    hex_protocol::ErrorCode::BrowserUnavailable,
                ))?;
                if idx == 0 {
                    return Err(hex_daemon::Error::Rpc(
                        hex_protocol::ErrorCode::BrowserUnavailable,
                    ));
                }
                st.index = Some(idx - 1);
                Ok(())
            }
            "forward" => {
                let idx = st.index.ok_or(hex_daemon::Error::Rpc(
                    hex_protocol::ErrorCode::BrowserUnavailable,
                ))?;
                if idx + 1 >= st.history.len() {
                    return Err(hex_daemon::Error::Rpc(
                        hex_protocol::ErrorCode::BrowserUnavailable,
                    ));
                }
                st.index = Some(idx + 1);
                Ok(())
            }
            _ => Err(hex_daemon::Error::Invalid),
        }
    }

    fn snapshot(&self, session_id: &SessionId) -> hex_daemon::Result<BrowserSnapshotSummary> {
        let map = self
            .sessions
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?;
        let st = map.get(session_id).ok_or(hex_daemon::Error::Rpc(
            hex_protocol::ErrorCode::BrowserUnavailable,
        ))?;
        let idx = st.index.ok_or(hex_daemon::Error::Rpc(
            hex_protocol::ErrorCode::BrowserUnavailable,
        ))?;
        let page = &st.history[idx];
        Ok(BrowserSnapshotSummary {
            url: page.url.clone(),
            title: page.title.clone(),
            dom_summary: Self::render_dom(page),
            element_refs: vec!["btn-save".to_owned(), "input-q".to_owned()],
        })
    }

    fn diagnostics(&self, session_id: &SessionId) -> hex_daemon::Result<Value> {
        let map = self
            .sessions
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?;
        let st = map.get(session_id).ok_or(hex_daemon::Error::Rpc(
            hex_protocol::ErrorCode::BrowserUnavailable,
        ))?;
        let redactor = hex_core::SecretRedactor::new();
        let sanitize_field = |v: &Value| -> Value {
            let mut out = v.clone();
            if let Some(obj) = out.as_object_mut() {
                for field in ["text", "url"] {
                    if let Some(s) = obj.get(field).and_then(Value::as_str) {
                        obj.insert(
                            field.to_owned(),
                            Value::String(redactor.redact_for_diagnostic(s)),
                        );
                    }
                }
            }
            out
        };
        let console: Vec<Value> = st.console.iter().map(&sanitize_field).collect();
        let network: Vec<Value> = st.network.iter().map(&sanitize_field).collect();
        Ok(json!({
            "session_id": session_id,
            "console": console,
            "network": network,
            "history_index": st.index,
            "history_len": st.history.len(),
        }))
    }

    fn interact(
        &self,
        session_id: &SessionId,
        action: &str,
        element_ref: Option<&str>,
        text: Option<&str>,
    ) -> hex_daemon::Result<BrowserInteractResult> {
        let mut map = self
            .sessions
            .lock()
            .map_err(|_| hex_daemon::Error::Stopped)?;
        let st = map.get_mut(session_id).ok_or(hex_daemon::Error::Rpc(
            hex_protocol::ErrorCode::BrowserUnavailable,
        ))?;
        let idx = st.index.ok_or(hex_daemon::Error::Rpc(
            hex_protocol::ErrorCode::BrowserUnavailable,
        ))?;
        let page = &mut st.history[idx];
        match action {
            "click" if element_ref == Some("btn-save") => {
                page.clicks += 1;
                Ok(BrowserInteractResult {
                    action: "click".to_owned(),
                    element_ref: Some("btn-save".to_owned()),
                    draft_annotation: None,
                })
            }
            "type" if element_ref == Some("input-q") => {
                let body = text
                    .filter(|t| !t.is_empty())
                    .ok_or(hex_daemon::Error::Invalid)?;
                page.input_value.push_str(body);
                Ok(BrowserInteractResult {
                    action: "type".to_owned(),
                    element_ref: Some("input-q".to_owned()),
                    draft_annotation: None,
                })
            }
            _ => Err(hex_daemon::Error::Rpc(
                hex_protocol::ErrorCode::BrowserUnavailable,
            )),
        }
    }
}

#[test]
fn suite1_ade_mcp_uds_permissions_auth_tools_browser_egress_and_teardown() -> Test {
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir, None)?;

    // 1a. Live running daemon with DEFAULT production HostServices (NO with_ade_browser!):
    // verifies 0 idle ADE MCP listeners, live EnsureAdeMcpSession, default Resources::browser
    // fail-closed wiring (zero raw-HTTP fallback), live tool calls, and DeleteSession teardown!
    {
        let daemon = InProcessDaemon::start_host(HostServices::default())?;
        let mut c = daemon.client()?;
        let Reply::Count(idle_count) = c.request(&Request::ActiveAdeMcpCount)? else {
            return Err("ActiveAdeMcpCount failed".into());
        };
        assert_eq!(idle_count, 0, "0 idle ADE MCP listeners at daemon startup");

        let ServerFrame::QueryResult {
            result: R::BotList { bots },
            ..
        } = c.ping(query_frame(Q::ListBots))?
        else {
            return Err("ListBots failed".into());
        };
        let bot_id = bots.into_iter().next().ok_or("no bot")?.bot_id;
        let (scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;
        set_global_autonomy(&mut c, AutonomyTier::L3)?;
        set_session_mode(&mut c, &session_id, SessionPermissionMode::WorkspaceAuto)?;

        // Seed approved plan while daemon is LIVE (never shut down daemon!).
        let plan_id = ProposedPlanId::new(fresh_id());
        {
            let conn = Connection::open(daemon.db_path())?;
            let generation: String = conn.query_row(
                "SELECT generation FROM workspace_bindings WHERE scope=?",
                [scope_id.as_str()],
                |r| r.get(0),
            )?;
            let ts = SafeU64::from_u32(1000);
            let plan = ProposedPlanCard {
                plan_id: plan_id.clone(),
                session_id: session_id.clone(),
                turn_id: Some(TurnId::new(fresh_id())),
                title: "Live ADE MCP Plan".into(),
                steps: vec![ProposedPlanStep {
                    step_id: "1".into(),
                    summary: "Verify live ADE MCP tools".into(),
                    completed: false,
                    evidence_summary: None,
                }],
                status: ProposedPlanStatus::Approved,
                revision_note: None,
                created_at_ms: ts,
                updated_at_ms: ts,
                workspace_scope_id: Some(scope_id.clone()),
            };
            conn.execute(
                "INSERT INTO w3_plans(plan, session, turn, epoch, generation, body) VALUES(?,?,?,?,?,?)",
                params![
                    plan.plan_id.as_str(),
                    session_id.as_str(),
                    plan.turn_id.as_ref().ok_or("turn")?.as_str(),
                    1i64,
                    &generation,
                    serde_json::to_string(&plan)?
                ],
            )?;
        }

        // Request live ADE MCP UDS endpoint from the RUNNING daemon!
        let Reply::AdeMcpEndpoint {
            socket_path,
            auth_token,
        } = c.request(&Request::EnsureAdeMcpSession(session_id.clone()))?
        else {
            return Err("EnsureAdeMcpSession failed".into());
        };
        let Reply::Count(active_count) = c.request(&Request::ActiveAdeMcpCount)? else {
            return Err("ActiveAdeMcpCount after ensure failed".into());
        };
        assert_eq!(active_count, 1);

        let sock_meta = socket_path.symlink_metadata()?;
        assert!(sock_meta.file_type().is_socket());
        assert_eq!(sock_meta.mode() & 0o777, 0o600, "UDS socket must be 0o600");
        let dir_meta = socket_path
            .parent()
            .ok_or("sock parent")?
            .symlink_metadata()?;
        assert_eq!(dir_meta.mode() & 0o777, 0o700, "UDS dir must be 0o700");

        // Missing / wrong / cross-session tokens rejected fail-closed with 0 side effects.
        let no_tok = uds_rpc(
            &socket_path,
            &json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/list", "params": {} }),
        )?;
        assert_eq!(no_tok["error"]["code"], -32001);
        let wrong_tok = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 11, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": "0".repeat(64) },
                    "name": TOOL_HEX_PLAN_UPDATE_STEP,
                    "arguments": { "plan_id": plan_id, "step_id": "1", "completed": true, "evidence_summary": "unauthorized" }
                }
            }),
        )?;
        assert_eq!(wrong_tok["error"]["code"], -32001);
        let cross_sess = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 12, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "session_id": fresh_id(),
                    "name": TOOL_HEX_PROC_LIST_PORTS,
                    "arguments": {}
                }
            }),
        )?;
        assert_eq!(cross_sess["error"]["code"], -32001);

        // Authorized tools/list returns all 10 tools over the LIVE daemon UDS!
        let list_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 13, "method": "tools/list",
                "params": { "_meta": { "auth_token": auth_token } }
            }),
        )?;
        let listed: Vec<&str> = list_res["result"]["tools"]
            .as_array()
            .ok_or("tools array")?
            .iter()
            .filter_map(|v| v["name"].as_str())
            .collect();
        assert_eq!(listed.len(), ADE_MCP_TOOLS.len());
        for expected in ADE_MCP_TOOLS {
            assert!(listed.contains(&expected), "missing tool {expected}");
        }

        // Default production ResourcesBrowserAdeAdapter fails closed honestly with explicit
        // BrowserUnavailable (ZERO fake frame-seq summaries, ZERO (0,0) placeholder refs,
        // ZERO raw-HTTP fallback), with identical DirectLlm <-> ADE MCP decision parity (`INV-ADE-15, 17`).
        let generation: String = Connection::open(daemon.db_path())?.query_row(
            "SELECT generation FROM workspace_bindings WHERE scope=?",
            [scope_id.as_str()],
            |r| r.get(0),
        )?;
        for (req_id, tool_name, args) in [
            (140, "hex_browser_diagnostics", json!({})),
            (141, "hex_browser_snapshot", json!({})),
            (142, "hex_browser_navigate", json!({ "action": "reload" })),
            (143, "hex_browser_interact", json!({ "action": "click" })),
        ] {
            let mcp_res = uds_rpc(
                &socket_path,
                &json!({
                    "jsonrpc": "2.0", "id": req_id, "method": "tools/call",
                    "params": {
                        "_meta": { "auth_token": auth_token },
                        "name": tool_name,
                        "arguments": args
                    }
                }),
            )?;
            let raw_text = mcp_res.to_string();
            assert!(
                mcp_res.get("error").is_some(),
                "default production adapter must fail closed honestly on {tool_name}: {raw_text}"
            );
            assert!(
                !raw_text.contains("frame:")
                    && !raw_text.contains("0:0")
                    && !raw_text.contains("Frame #"),
                "default adapter must never fabricate frame-seq or (0,0) placeholder refs: {raw_text}"
            );

            // DirectLlm parity check through the live AdeBrowserGateway on the exact same call.
            let direct_res = AdeBrowserGateway::global().invoke(&BrowserInvokeRequest {
                session_id: &session_id,
                workspace_scope_id: &scope_id,
                generation: &generation,
                mode: hex_core::SessionPermissionMode::WorkspaceAuto,
                tool_name,
                args: &args,
                secret: &[],
            });
            assert!(
                direct_res.is_err(),
                "DirectLlm and ADE MCP must share identical fail-closed decision on {tool_name}"
            );
        }

        // Cross-session DirectLlm invoke rejected fail-closed identically to ADE MCP (`INV-ADE-15`).
        let bogus_sid = SessionId::new(fresh_id());
        let cross_direct = AdeBrowserGateway::global().invoke(&BrowserInvokeRequest {
            session_id: &bogus_sid,
            workspace_scope_id: &scope_id,
            generation: &generation,
            mode: hex_core::SessionPermissionMode::WorkspaceAuto,
            tool_name: "hex_browser_diagnostics",
            args: &json!({}),
            secret: &[],
        });
        assert!(cross_direct.is_err());

        // Live hex_proc_list_ports & hex_plan_update_step succeed while daemon is running!
        let ports_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 15, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": TOOL_HEX_PROC_LIST_PORTS,
                    "arguments": {}
                }
            }),
        )?;
        assert_eq!(ports_res["result"]["isError"], false);

        let plan_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 16, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": TOOL_HEX_PLAN_UPDATE_STEP,
                    "arguments": {
                        "plan_id": plan_id,
                        "step_id": "1",
                        "completed": true,
                        "evidence_summary": "live daemon ade mcp verified"
                    }
                }
            }),
        )?;
        let plan_text = plan_res["result"]["content"][0]["text"]
            .as_str()
            .ok_or("plan text")?;
        assert!(plan_text.contains("\"completed\":true"));

        // Issue REAL DeleteSession to running daemon -> socket/listener/count drop to 0!
        let del_ack = c.ping(cmd_frame(C::DeleteSession {
            session_id: session_id.clone(),
        }))?;
        assert!(matches!(del_ack, ServerFrame::CommandAck { .. }));
        let Reply::Count(after_del) = c.request(&Request::ActiveAdeMcpCount)? else {
            return Err("ActiveAdeMcpCount after delete failed".into());
        };
        assert_eq!(after_del, 0, "DeleteSession must tear down ADE MCP server");
        assert!(
            !socket_path.exists(),
            "DeleteSession must remove ADE MCP UDS socket file"
        );
        assert!(UnixStream::connect(&socket_path).is_err());

        daemon.shutdown()?;
    }

    // 1b. Stateful DOM / Navigation History / Redacted Diagnostics / Interact / Fail-Closed Egress
    // running inside a LIVE daemon via SessionLoopbackConnector (`DevEgress` + port ownership).
    {
        let backend_hits = Arc::new(AtomicUsize::new(0));
        let transport = ControlledBrowserTransport {
            connector: SessionLoopbackConnector::new(Arc::clone(ManagedProcHost::global())),
            backend: Arc::new(StatefulDomBrowserBackend::new(Arc::clone(&backend_hits))),
        };
        let daemon =
            InProcessDaemon::start_host(HostServices::default().with_ade_browser(transport))?;
        let mut c = daemon.client()?;
        let ServerFrame::QueryResult {
            result: R::BotList { bots },
            ..
        } = c.ping(query_frame(Q::ListBots))?
        else {
            return Err("ListBots failed".into());
        };
        let bot_id = bots.into_iter().next().ok_or("no bot")?.bot_id;
        let (scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;
        set_global_autonomy(&mut c, AutonomyTier::L3)?;
        set_session_mode(&mut c, &session_id, SessionPermissionMode::WorkspaceAuto)?;

        // Start a real loopback dev server via live daemon C::StartManagedProcess so the session owns dev_port.
        let dev_listener = TcpListener::bind("127.0.0.1:0")?;
        let dev_port = dev_listener.local_addr()?.port();
        drop(dev_listener);
        let server_script = ws_tmp.path().join("ade_dev_server.py");
        fs::write(
            &server_script,
            r#"import http.server, socketserver, sys
port = int(sys.argv[1])
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.end_headers()
        self.wfile.write(b'<html><title>ADE Dev</title><body>ok</body></html>')
    def log_message(self, *a):
        pass
socketserver.TCPServer.allow_reuse_address = True
s = socketserver.TCPServer(('127.0.0.1', port), H)
print('READY_PORT', flush=True)
s.serve_forever()
"#,
        )?;
        let py_cmd = format!(
            "exec /usr/bin/python3 {} {dev_port}",
            server_script.to_str().ok_or("utf8 script path")?
        );
        let ServerFrame::CommandAck {
            result: A::ManagedProcessStarted { process, .. },
            ..
        } = c.ping(cmd_frame(C::StartManagedProcess {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id,
            command: py_cmd,
            ready_pattern: Some("READY_PORT".into()),
            port_hint: Some(dev_port),
            cwd_rel: None,
        }))?
        else {
            return Err("StartManagedProcess failed".into());
        };
        let port_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < port_deadline {
            if ManagedProcHost::global()
                .list_ports(&session_id)
                .is_ok_and(|ports| ports.iter().any(|p| p.port == dev_port))
            {
                break;
            }
            wait_ms(40);
        }

        let Reply::AdeMcpEndpoint {
            socket_path,
            auth_token,
        } = c.request(&Request::EnsureAdeMcpSession(session_id.clone()))?
        else {
            return Err("EnsureAdeMcpSession 1b failed".into());
        };

        // Open Page A -> snapshot verifies initial DOM.
        let open_a = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 20, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_open",
                    "arguments": { "url": format!("http://127.0.0.1:{dev_port}/page-a?token=supersecret999") }
                }
            }),
        )?;
        let open_a_txt = open_a["result"]["content"][0]["text"]
            .as_str()
            .ok_or("open_a text")?;
        assert!(open_a_txt.contains("UNTRUSTED_EXTERNAL_WEB_DATA"));
        assert!(!open_a_txt.contains("supersecret999"));

        let snap_0 = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 21, "method": "tools/call",
                "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
            }),
        )?;
        let snap_0_txt = snap_0["result"]["content"][0]["text"]
            .as_str()
            .ok_or("snap_0 text")?;
        assert!(snap_0_txt.contains("Page A"));
        assert!(snap_0_txt.contains("clicks=0"));

        // Click + Type genuinely mutate DOM observed in subsequent snapshot!
        let click_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 22, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_interact",
                    "arguments": { "action": "click", "element_ref": "btn-save" }
                }
            }),
        )?;
        assert_eq!(click_res["result"]["isError"], false);

        let type_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 23, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_interact",
                    "arguments": { "action": "type", "element_ref": "input-q", "text": "ade-p0-live" }
                }
            }),
        )?;
        assert_eq!(type_res["result"]["isError"], false);

        let snap_1 = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 24, "method": "tools/call",
                "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
            }),
        )?;
        let snap_1_txt = snap_1["result"]["content"][0]["text"]
            .as_str()
            .ok_or("snap_1 text")?;
        assert!(
            snap_1_txt.contains("clicks=1"),
            "click must mutate DOM: {snap_1_txt}"
        );
        assert!(
            snap_1_txt.contains("ade-p0-live"),
            "type must mutate DOM: {snap_1_txt}"
        );

        // Navigate open B -> back -> forward genuinely changes history position & DOM!
        let _ = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 25, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_open",
                    "arguments": { "url": format!("http://127.0.0.1:{dev_port}/page-b") }
                }
            }),
        )?;
        let snap_b = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 26, "method": "tools/call",
                "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
            }),
        )?;
        assert!(
            snap_b["result"]["content"][0]["text"]
                .as_str()
                .ok_or("snap_b")?
                .contains("Page B")
        );

        let back_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 27, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_navigate",
                    "arguments": { "action": "back" }
                }
            }),
        )?;
        assert_eq!(back_res["result"]["isError"], false);
        let snap_back = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 28, "method": "tools/call",
                "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
            }),
        )?;
        let snap_back_txt = snap_back["result"]["content"][0]["text"]
            .as_str()
            .ok_or("snap_back")?;
        assert!(snap_back_txt.contains("Page A") && snap_back_txt.contains("clicks=1"));

        let fwd_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 29, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_navigate",
                    "arguments": { "action": "forward" }
                }
            }),
        )?;
        assert_eq!(fwd_res["result"]["isError"], false);
        let snap_fwd = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 30, "method": "tools/call",
                "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
            }),
        )?;
        assert!(
            snap_fwd["result"]["content"][0]["text"]
                .as_str()
                .ok_or("snap_fwd")?
                .contains("Page B")
        );

        // Diagnostics captures Console + Runtime.exceptionThrown stack + failed Network with secrets redacted & path preserved!
        let diag_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 31, "method": "tools/call",
                "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_diagnostics", "arguments": {} }
            }),
        )?;
        let diag_txt = diag_res["result"]["content"][0]["text"]
            .as_str()
            .ok_or("diag_txt")?;
        assert!(diag_txt.contains("UNTRUSTED_EXTERNAL_WEB_DATA"));
        assert!(diag_txt.contains("Runtime.exceptionThrown"));
        assert!(diag_txt.contains("/app/src/main.ts:42"));
        assert!(diag_txt.contains("ERR_HTTP_500"));
        assert!(!diag_txt.contains("supersecret999"));
        assert!(!diag_txt.contains("sk-ant-api03-1234567890abcdef"));

        // Unimplemented actions explicitly fail closed (NEVER fake success / echo!).
        for unimpl_action in ["screenshot", "annotate_draft"] {
            let unsupported = uds_rpc(
                &socket_path,
                &json!({
                    "jsonrpc": "2.0", "id": 32, "method": "tools/call",
                    "params": {
                        "_meta": { "auth_token": auth_token },
                        "name": "hex_browser_interact",
                        "arguments": { "action": unimpl_action, "element_ref": "btn-save" }
                    }
                }),
            )?;
            assert!(
                unsupported.get("error").is_some(),
                "unimplemented browser interact action '{unimpl_action}' must explicitly fail: {unsupported}"
            );
        }

        // SSRF & unregistered loopback port fail closed with 0 backend hits / 0 outbound bytes!
        let hits_before = backend_hits.load(Ordering::Acquire);
        let ssrf_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 33, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_open",
                    "arguments": { "url": "http://169.254.169.254/latest/meta-data/" }
                }
            }),
        )?;
        assert!(ssrf_res.get("error").is_some(), "SSRF must fail closed");
        let unreg_res = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 34, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_open",
                    "arguments": { "url": "http://127.0.0.1:9/" }
                }
            }),
        )?;
        assert!(
            unreg_res.get("error").is_some(),
            "unregistered port must fail closed"
        );
        assert_eq!(
            backend_hits.load(Ordering::Acquire),
            hits_before,
            "SSRF & unregistered port must trigger 0 backend hits"
        );

        let _ = c.ping(cmd_frame(C::StopManagedProcess {
            session_id,
            proc_id: process.proc_id,
        }));
        daemon.shutdown()?;
        assert!(
            !socket_path.exists(),
            "daemon shutdown must tear down ADE MCP UDS socket"
        );
    }

    Ok(())
}

// ===========================================================================
// Suite 2: Unified Host::run Turn Shadow Checkpoint, 3-Way RevertTurnHunk,
// Mock Native CLI Interrupted Recovery & Pre-Failure Control (`INV-ADE-18, 21, 22, 23`)
// ===========================================================================

fn seed_multi_hunk_file(ws_dir: &Path) -> Test {
    let mut lines = String::new();
    for i in 1..=20u32 {
        lines.push_str(&format!("line {i:02}\n"));
    }
    fs::write(ws_dir.join("multi.txt"), lines)?;
    run_git(ws_dir, &["add", "multi.txt"])?;
    run_git(ws_dir, &["commit", "-qm", "add multi.txt"])?;
    Ok(())
}

fn revert_first_hunk(
    c: &mut Client,
    session_id: &SessionId,
    turn_id: &TurnId,
    rel_path: &str,
) -> Test {
    let ServerFrame::QueryResult {
        result: R::TurnDiff { diff },
        ..
    } = c.ping(query_frame(Q::GetTurnDiff {
        session_id: session_id.clone(),
        turn_id: Some(turn_id.clone()),
    }))?
    else {
        return Err("GetTurnDiff failed".into());
    };
    let entry = diff
        .files
        .iter()
        .find(|f| f.relative_path == rel_path)
        .ok_or_else(|| format!("missing diff entry for {rel_path}"))?;
    assert!(
        entry.hunks.len() >= 2,
        "expected >= 2 hunks on {rel_path}, got {}",
        entry.hunks.len()
    );
    let expected_sha256 = entry
        .current_sha256
        .clone()
        .ok_or("missing current_sha256 on diff entry")?;
    let rev = c.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session_id.clone(),
        turn_id: turn_id.clone(),
        rel_path: rel_path.to_owned(),
        hunk_index: 0,
        expected_sha256,
    }))?;
    assert!(
        matches!(
            rev,
            ServerFrame::CommandAck {
                result: A::TurnHunkReverted { .. },
                ..
            }
        ),
        "RevertTurnHunk failed: {rev:?}"
    );
    Ok(())
}

#[test]
fn suite2_unified_host_turn_shadow_checkpoint_10_files_run_shell_and_memory_rollback() -> Test {
    let _serial = lock_shadow_test();
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir, None)?;
    seed_multi_hunk_file(&ws_dir)?;
    let canonical_ws = ws_dir.canonicalize()?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let providers = json!([{
        "id": backend_id,
        "model": "demo-chat",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let daemon = InProcessDaemon::start_live(providers)?;
    let mut c = daemon.client()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;
    let (_scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;
    set_global_autonomy(&mut c, AutonomyTier::L3)?;
    set_session_mode(&mut c, &session_id, SessionPermissionMode::FullAutonomy)?;

    // 2a. 10 separate apply_patch calls in ONE DirectLlm turn (9 creates + 1 two-hunk edit on multi.txt)
    // -> strictly 1 Pre + 1 Post (direct counter assertion!) + RevertTurnHunk on DirectLlm!
    let mock_server = thread::spawn(move || -> Test {
        // Turn 1: 9 creates + 1 two-hunk modify = 10 file edits in ONE turn.
        for i in 0..9usize {
            let (mut io, _) = accept_http_json(&listener)?;
            send_sse_tool_call(
                &mut io,
                &format!("call-patch-{i}"),
                "apply_patch",
                &json!({
                    "op": "create",
                    "rel_path": format!("file_{i}.txt"),
                    "content": format!("content {i}\n")
                }),
                40 + i as u64,
            )?;
        }
        let (mut io, _) = accept_http_json(&listener)?;
        send_sse_tool_call(
            &mut io,
            "call-patch-multi",
            "apply_patch",
            &json!({
                "op": "modify",
                "rel_path": "multi.txt",
                "hunks": [
                    { "old_lines": ["line 02"], "new_lines": ["DIRECT_HUNK_A"] },
                    { "old_lines": ["line 18"], "new_lines": ["DIRECT_HUNK_B"] }
                ]
            }),
            55,
        )?;
        let (mut io, _) = accept_http_json(&listener)?;
        send_sse_text(&mut io, "Edited 10 files.", 120)?;

        // Turn 2: run_shell modifies README.md, creates shell_file.txt, and makes a 2-hunk edit on multi.txt.
        let (mut io, _) = accept_http_json(&listener)?;
        send_sse_tool_call(
            &mut io,
            "call-shell-1",
            "run_shell",
            &json!({
                "command": "printf '%s\\n' shell-modified > README.md && printf '%s\\n' from-shell > shell_file.txt && printf '%s\\n' 'line 01' 'line 02' SHELL_HUNK_A 'line 04' 'line 05' 'line 06' 'line 07' 'line 08' 'line 09' 'line 10' 'line 11' 'line 12' 'line 13' 'line 14' 'line 15' 'line 16' SHELL_HUNK_B DIRECT_HUNK_B 'line 19' 'line 20' > multi.txt"
            }),
            80,
        )?;
        let (mut io, frame) = accept_http_json(&listener)?;
        send_sse_text(&mut io, "Shell edit completed.", 100)?;
        check_shell_result(&frame, "call-shell-1")
    });

    let (pre0, post0, _) = shadow_checkpoint_counters();
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "Edit 10 files".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage turn 1 failed".into());
    };
    let turn1_id = dispatched_turn_ids.into_iter().next().ok_or("turn1_id")?;
    wait_for_turn_idle(&mut c, &session_id)?;
    let (pre1, post1, _) = shadow_checkpoint_counters();
    assert_eq!(
        pre1 - pre0,
        1,
        "10-file DirectLlm turn must invoke strictly 1 Pre"
    );
    assert_eq!(
        post1 - post0,
        1,
        "10-file DirectLlm turn must invoke strictly 1 Post"
    );

    for i in 0..9usize {
        assert_eq!(
            fs::read_to_string(canonical_ws.join(format!("file_{i}.txt")))?,
            format!("content {i}\n")
        );
    }
    let shadow = ShadowCheckpointStore::open_existing(&daemon.data_root, &canonical_ws)?
        .ok_or("missing shadow store after turn 1")?;
    assert!(shadow.has_turn(turn1_id.as_str())?);
    let commit_count = run_git(
        &canonical_ws,
        &[
            "--git-dir",
            shadow.git_dir().to_str().ok_or("git dir")?,
            "rev-list",
            "--all",
            "--count",
        ],
    )?;
    assert_eq!(
        commit_count, "2",
        "10 apply_patch calls in 1 turn must produce strictly 1 Pre + 1 Post commit"
    );
    let fsck = run_git(
        &canonical_ws,
        &[
            "--git-dir",
            shadow.git_dir().to_str().ok_or("git dir")?,
            "fsck",
            "--dangling",
        ],
    )?;
    assert!(
        !fsck.contains("dangling commit"),
        "must have 0 dangling post-turn commits: {fsck}"
    );

    // RevertTurnHunk on DirectLlm path: hunk 0 reverts line 02, hunk 1 keeps DIRECT_HUNK_B!
    revert_first_hunk(&mut c, &session_id, &turn1_id, "multi.txt")?;
    let after_direct_hunk = fs::read_to_string(canonical_ws.join("multi.txt"))?;
    assert!(after_direct_hunk.contains("line 02\n"));
    assert!(!after_direct_hunk.contains("DIRECT_HUNK_A"));
    assert!(after_direct_hunk.contains("DIRECT_HUNK_B\n"));

    // 2b. Turn 2 via run_shell receives strictly 1 Pre + 1 Post + RevertTurnHunk + RevertTurnCheckpoint memory rollback!
    let (pre2_start, post2_start, _) = shadow_checkpoint_counters();
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "Run shell write".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage turn 2 failed".into());
    };
    let turn2_id = dispatched_turn_ids.into_iter().next().ok_or("turn2_id")?;
    wait_for_turn_idle(&mut c, &session_id)?;
    mock_server.join().map_err(|_| "mock server panic")??;
    let (pre2_end, post2_end, _) = shadow_checkpoint_counters();
    assert_eq!(
        pre2_end - pre2_start,
        1,
        "run_shell turn must invoke strictly 1 Pre"
    );
    assert_eq!(
        post2_end - post2_start,
        1,
        "run_shell turn must invoke strictly 1 Post"
    );

    assert_eq!(
        fs::read_to_string(canonical_ws.join("README.md"))?,
        "shell-modified\n"
    );
    assert_eq!(
        fs::read_to_string(canonical_ws.join("shell_file.txt"))?,
        "from-shell\n"
    );
    assert!(shadow.has_turn(turn2_id.as_str())?);

    assert_eq!(
        fs::read_to_string(canonical_ws.join("multi.txt"))?,
        after_direct_hunk
            .replace("line 03", "SHELL_HUNK_A")
            .replace("line 17", "SHELL_HUNK_B")
    );

    // RevertTurnHunk on run_shell path: hunk 0 reverts line 03, hunk 1 keeps SHELL_HUNK_B!
    revert_first_hunk(&mut c, &session_id, &turn2_id, "multi.txt")?;
    let after_shell_hunk = fs::read_to_string(canonical_ws.join("multi.txt"))?;
    assert!(after_shell_hunk.contains("line 03\n"));
    assert!(!after_shell_hunk.contains("SHELL_HUNK_A"));
    assert!(after_shell_hunk.contains("SHELL_HUNK_B\n"));

    // Seed turn-authored memories (1 created, 1 updated, 1 externally edited, 1 user-pinned) in DB.
    let created_mem_id = MemoryId::new(fresh_id());
    let updated_mem_id = MemoryId::new(fresh_id());
    let conflict_mem_id = MemoryId::new(fresh_id());
    let pinned_mem_id = MemoryId::new(fresh_id());
    {
        let conn = Connection::open(daemon.db_path())?;
        let t0 = SafeU64::from_u32(1000);
        let t1 = SafeU64::from_u32(2000);
        let t2 = SafeU64::from_u32(3000);
        let prev_updated = MemoryEntry {
            memory_id: updated_mem_id.clone(),
            scope: MemoryScope::UserPreference,
            kind: MemoryKind::Convention,
            source: MemorySource::Manual,
            content: "Before turn convention preference".into(),
            provenance: None,
            confidence: 1.0,
            pinned: false,
            supersedes: None,
            tombstoned_at_ms: None,
            undo_deadline_ms: None,
            created_at_ms: t0,
            updated_at_ms: t0,
            source_turn_id: None,
        };
        let created_mem = MemoryEntry {
            memory_id: created_mem_id.clone(),
            scope: MemoryScope::UserPreference,
            kind: MemoryKind::Pitfall,
            source: MemorySource::AutoDistilled,
            content: "Turn two created pitfall note".into(),
            provenance: None,
            confidence: 0.9,
            pinned: false,
            supersedes: None,
            tombstoned_at_ms: None,
            undo_deadline_ms: None,
            created_at_ms: t1,
            updated_at_ms: t1,
            source_turn_id: Some(turn2_id.clone()),
        };
        let after_updated = MemoryEntry {
            content: "Turn two overwritten convention".into(),
            updated_at_ms: t1,
            source_turn_id: Some(turn2_id.clone()),
            ..prev_updated.clone()
        };
        let conflict_mem = MemoryEntry {
            memory_id: conflict_mem_id.clone(),
            scope: MemoryScope::UserPreference,
            kind: MemoryKind::Recipe,
            source: MemorySource::Manual,
            content: "Human edited recipe after turn two".into(),
            provenance: None,
            confidence: 1.0,
            pinned: false,
            supersedes: None,
            tombstoned_at_ms: None,
            undo_deadline_ms: None,
            created_at_ms: t1,
            updated_at_ms: t2,
            source_turn_id: None,
        };
        let pinned_mem = MemoryEntry {
            memory_id: pinned_mem_id.clone(),
            scope: MemoryScope::UserPreference,
            kind: MemoryKind::Preference,
            source: MemorySource::AutoDistilled,
            content: "Pinned by user preference".into(),
            provenance: None,
            confidence: 0.9,
            pinned: true,
            supersedes: None,
            tombstoned_at_ms: None,
            undo_deadline_ms: None,
            created_at_ms: t1,
            updated_at_ms: t1,
            source_turn_id: Some(turn2_id.clone()),
        };
        for m in [&created_mem, &after_updated, &conflict_mem, &pinned_mem] {
            conn.execute(
                "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES('MemoryEntry', ?, ?)",
                params![m.memory_id.as_str(), serde_json::to_string(m)?],
            )?;
        }
        let audit_key = format!("{}/{}", session_id.as_str(), turn2_id.as_str());
        let audit_body = json!({
            "session_id": session_id,
            "turn_id": turn2_id,
            "entries": [
                { "memory_id": created_mem_id, "source_turn_id": turn2_id, "previous_entry": null, "written_version": t1 },
                { "memory_id": updated_mem_id, "source_turn_id": turn2_id, "previous_entry": prev_updated, "written_version": t1 },
                { "memory_id": conflict_mem_id, "source_turn_id": turn2_id, "previous_entry": null, "written_version": t1 },
                { "memory_id": pinned_mem_id, "source_turn_id": turn2_id, "previous_entry": null, "written_version": t1 }
            ],
            "rolled_back_at_ms": null,
            "last_report": null
        });
        conn.execute(
            "INSERT OR REPLACE INTO wire_records(kind, id, body) VALUES('TurnMemoryAudit', ?, ?)",
            params![audit_key, audit_body.to_string()],
        )?;
    }

    // Execute RevertTurnCheckpoint via wire RPC.
    let ServerFrame::CommandAck {
        result: A::TurnCheckpointReverted { reverted_files, .. },
        ..
    } = c.ping(cmd_frame(C::RevertTurnCheckpoint {
        session_id: session_id.clone(),
        turn_id: turn2_id.clone(),
    }))?
    else {
        return Err("RevertTurnCheckpoint failed".into());
    };
    assert!(reverted_files.iter().any(|f| f == "README.md"));
    assert_eq!(
        fs::read_to_string(canonical_ws.join("README.md"))?,
        "initial readme\n"
    );
    assert!(!canonical_ws.join("shell_file.txt").exists());

    // Verify atomic memory rollback + preserved conflict/pinned memories.
    let qm_frame = c.ping(query_frame(Q::QueryMemories {
        scope: None,
        search: None,
        include_tombstoned: false,
    }))?;
    let ServerFrame::QueryResult {
        result: R::MemoryList { entries },
        ..
    } = qm_frame
    else {
        return Err(format!("QueryMemories failed: {qm_frame:?}").into());
    };
    assert!(
        !entries.iter().any(|m| m.memory_id == created_mem_id),
        "turn-created memory must be deleted"
    );
    let restored = entries
        .iter()
        .find(|m| m.memory_id == updated_mem_id)
        .ok_or("updated memory missing")?;
    assert_eq!(restored.content, "Before turn convention preference");
    assert!(restored.updated_at_ms.get() > 2000);
    assert_eq!(
        entries
            .iter()
            .find(|m| m.memory_id == conflict_mem_id)
            .ok_or("conflict memory missing")?
            .content,
        "Human edited recipe after turn two"
    );
    assert!(
        entries
            .iter()
            .find(|m| m.memory_id == pinned_mem_id)
            .ok_or("pinned memory missing")?
            .pinned
    );

    // Repeat RevertTurnCheckpoint is strictly idempotent.
    let restored_ts = restored.updated_at_ms;
    let repeat_revert = c.ping(cmd_frame(C::RevertTurnCheckpoint {
        session_id: session_id.clone(),
        turn_id: turn2_id,
    }))?;
    assert!(matches!(repeat_revert, ServerFrame::Error { .. }));
    let ServerFrame::QueryResult {
        result: R::MemoryList { entries: entries2 },
        ..
    } = c.ping(query_frame(Q::QueryMemories {
        scope: None,
        search: None,
        include_tombstoned: false,
    }))?
    else {
        return Err("QueryMemories after repeat revert failed".into());
    };
    assert!(!entries2.iter().any(|m| m.memory_id == created_mem_id));
    assert_eq!(
        entries2
            .iter()
            .find(|m| m.memory_id == updated_mem_id)
            .ok_or("updated memory missing after repeat")?
            .updated_at_ms,
        restored_ts
    );

    daemon.shutdown()?;
    Ok(())
}

#[test]
fn suite2b_mock_native_cli_checkpoint_revert_hunk_and_unconfirmed_exit_recovery() -> Test {
    let _serial = lock_shadow_test();
    let home_tmp = tempfile::tempdir_in("/tmp")?;
    let home_dir = home_tmp.path().canonicalize()?;
    let bin_dir = home_dir.join(".local/bin");
    fs::create_dir_all(&bin_dir)?;
    let marker_dir = home_dir.join("markers");
    fs::create_dir_all(&marker_dir)?;

    let edit1_req = json!({
        "type": "control_request",
        "request_id": "edit1",
        "request": {
            "tool_use_id": "edit1",
            "subtype": "can_use_tool",
            "tool_name": "Edit",
            "input": {
                "file_path": "multi.txt",
                "old_string": "line 04",
                "new_string": "native hunk a 1",
            }
        }
    })
    .to_string();
    let edit2_req = json!({
        "type": "control_request",
        "request_id": "edit2",
        "request": {
            "tool_use_id": "edit2",
            "subtype": "can_use_tool",
            "tool_name": "Edit",
            "input": {
                "file_path": "multi.txt",
                "old_string": "line 16",
                "new_string": "native hunk b 4",
            }
        }
    })
    .to_string();
    let crash_edit_req = json!({
        "type": "control_request",
        "request_id": "crash_edit",
        "request": {
            "tool_use_id": "crash_edit",
            "subtype": "can_use_tool",
            "tool_name": "Edit",
            "input": {
                "file_path": "crash_target.txt",
                "old_string": "crash base 21",
                "new_string": "crash partial 1",
            }
        }
    })
    .to_string();

    let edit1_shell = format!("'{}'", edit1_req.replace('\'', "'\\''"));
    let edit2_shell = format!("'{}'", edit2_req.replace('\'', "'\\''"));
    let crash_edit_shell = format!("'{}'", crash_edit_req.replace('\'', "'\\''"));
    let claude_path = bin_dir.join("claude");
    let script = format!(
        "#!/bin/bash\n\
case \"$1\" in\n\
--version) echo 2.1.346; exit 0;;\n\
--help) printf 'stream-json\\n'; exit 0;;\n\
auth) echo '{{\"loggedIn\":true}}'; exit 0;;\n\
models) echo sample; exit 0;;\n\
esac\n\
IFS= read -r _line || exit 0\n\
printf '%s\\n' '{{\"type\":\"system\",\"subtype\":\"init\",\"session_id\":\"bound1\"}}'\n\
case \"$_line\" in\n\
*FAIL_EXIT_UNCONFIRMED*)\n\
printf '%s\\n' {crash_edit_shell}\n\
IFS= read -r _resp_crash || exit 94\n\
case \"$_resp_crash\" in *'\"request_id\":\"crash_edit\"'*) ;; *) exit 95;; esac\n\
case \"$_resp_crash\" in *'\"behavior\":\"allow\"'*) ;; *) exit 96;; esac\n\
grep -Fxq 'crash base 21' crash_target.txt && /usr/bin/sed -i '' 's/^crash base 21$/crash partial 1/' crash_target.txt && grep -Fxq 'crash partial 1' crash_target.txt || exit 97\n\
exit 2;;\n\
esac\n\
printf '%s\\n' {edit1_shell}\n\
IFS= read -r _resp1 || exit 92\n\
case \"$_resp1\" in *'\"request_id\":\"edit1\"'*) ;; *) exit 95;; esac\n\
case \"$_resp1\" in *'\"behavior\":\"allow\"'*) ;; *) exit 96;; esac\n\
grep -Fxq 'line 04' multi.txt && /usr/bin/sed -i '' 's/^line 04$/native hunk a 1/' multi.txt && grep -Fxq 'native hunk a 1' multi.txt || exit 97\n\
printf '%s\\n' '{{\"type\":\"user\",\"session_id\":\"bound1\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"edit1\",\"is_error\":false}}]}}}}'\n\
printf '%s\\n' {edit2_shell}\n\
IFS= read -r _resp2 || exit 93\n\
case \"$_resp2\" in *'\"request_id\":\"edit2\"'*) ;; *) exit 95;; esac\n\
case \"$_resp2\" in *'\"behavior\":\"allow\"'*) ;; *) exit 96;; esac\n\
grep -Fxq 'line 16' multi.txt && /usr/bin/sed -i '' 's/^line 16$/native hunk b 4/' multi.txt && grep -Fxq 'native hunk b 4' multi.txt || exit 97\n\
printf '%s\\n' '{{\"type\":\"user\",\"session_id\":\"bound1\",\"message\":{{\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"edit2\",\"is_error\":false}}]}}}}'\n\
printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"bound1\",\"is_error\":false,\"result\":\"native ok\"}}'\n\
while IFS= read -r _ignored; do :; done\n"
    );
    fs::write(&claude_path, script.as_bytes())?;
    fs::set_permissions(&claude_path, fs::Permissions::from_mode(0o700))?;
    let peer_digest = hex_core::sha256(&fs::read(&claude_path)?);
    let peers = vec![(Agent::Claude, peer_digest)];

    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir, None)?;
    seed_multi_hunk_file(&ws_dir)?;
    fs::write(ws_dir.join("crash_target.txt"), "crash base 21\n")?;
    let canonical_ws = ws_dir.canonicalize()?;

    let daemon_tmp = tempfile::tempdir_in("/tmp")?;
    let daemon =
        InProcessDaemon::start_native_inference_in(daemon_tmp, home_dir.clone(), peers.clone())?;
    let mut c = daemon.client()?;

    // Wait for B1 async probe to mark mock Claude CLI ready.
    let deadline = Instant::now() + Duration::from_secs(8);
    let (backend_id, model_id) = loop {
        let ServerFrame::QueryResult {
            result: R::BackendList { backends },
            ..
        } = c.ping(query_frame(Q::ListBackends { kind_filter: None }))?
        else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends.into_iter().find(|b| {
            b.display_name == Agent::Claude.binary()
                && !b.available_models.is_empty()
                && b.orthogonal.auth == hex_protocol::AuthState::Authenticated
                && b.capabilities.streaming
        }) {
            break (b.backend_id, b.available_models[0].clone());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for mock Claude CLI backend ready".into());
        }
        wait_ms(25);
    };

    let bot_id = configure_bot_model(&mut c, &backend_id, &model_id)?;
    let (scope_id, session_id) =
        bind_workspace_and_create_session(&mut c, &ws_dir, bot_id.clone())?;
    set_global_autonomy(&mut c, AutonomyTier::L3)?;
    set_session_mode(&mut c, &session_id, SessionPermissionMode::FullAutonomy)?;

    // Turn 1: Normal mock native CLI edit (overwriting multi.txt escalates as DestructiveMutation,
    // approved via real one-time human receipt) -> strictly 1 Pre + 1 Post + RevertTurnHunk!
    let (pre0, post0, _) = shadow_checkpoint_counters();
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "Native edit multi.txt".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage native turn 1 failed".into());
    };
    let turn1_id = dispatched_turn_ids
        .into_iter()
        .next()
        .ok_or("native turn1")?;
    // Approve both DestructiveMutation `native_write` Edit calls with real one-time host approval receipts.
    for _ in 0..2 {
        let approval_deadline = Instant::now() + Duration::from_secs(6);
        let (aid, entry) = loop {
            let ServerFrame::QueryResult {
                result: R::NeedsYouList { entries },
                ..
            } = c.ping(query_frame(Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            }))?
            else {
                return Err("ListNeedsYou failed".into());
            };
            if let Some((aid, item)) = entries.into_iter().find_map(|item| {
                if let hex_protocol::NeedsYouDetail::ToolApproval {
                    session_id: ref sid,
                    ref approval_id,
                    ..
                } = item.detail
                    && sid == &session_id
                {
                    Some((approval_id.clone(), item))
                } else {
                    None
                }
            }) {
                break (aid, item);
            }
            if Instant::now() >= approval_deadline {
                return Err("timed out waiting for native_write Edit ToolApproval".into());
            }
            wait_ms(20);
        };
        let receipt = attest_approval(
            &mut c,
            "ResolveToolApproval",
            aid.as_str(),
            entry.rev.get().to_string(),
            digest(&entry)?,
            digest(&(
                "ResolveToolApproval",
                &session_id,
                &aid,
                hex_protocol::ToolApprovalResolution::ApprovedOnce,
                None::<&String>,
            ))?,
        )?;
        let resolve_ack = c.ping(cmd_frame(C::ResolveToolApproval {
            session_id: session_id.clone(),
            approval_id: aid,
            resolution: hex_protocol::ToolApprovalResolution::ApprovedOnce,
            note: None,
            host_approval_receipt_id: Some(receipt),
        }))?;
        assert!(matches!(
            resolve_ack,
            ServerFrame::CommandAck {
                result: A::ToolApprovalResolved { .. },
                ..
            }
        ));
    }
    wait_for_turn_idle(&mut c, &session_id)?;
    let (pre1, post1, _) = shadow_checkpoint_counters();
    assert_eq!(
        pre1 - pre0,
        1,
        "mock native CLI turn must capture strictly 1 Pre"
    );
    assert_eq!(
        post1 - post0,
        1,
        "mock native CLI turn must capture strictly 1 Post"
    );

    let shadow = ShadowCheckpointStore::open_existing(&daemon.data_root, &canonical_ws)?
        .ok_or("missing shadow store after native CLI turn")?;
    assert!(shadow.has_turn(turn1_id.as_str())?);

    // RevertTurnHunk on mock native CLI path!
    revert_first_hunk(&mut c, &session_id, &turn1_id, "multi.txt")?;
    let after_native_hunk = fs::read_to_string(canonical_ws.join("multi.txt"))?;
    assert!(after_native_hunk.contains("line 04\n"));
    assert!(!after_native_hunk.contains("native hunk a 1"));
    assert!(after_native_hunk.contains("native hunk b 4\n"));

    // Turn 2: Real partial disk write AFTER Pre (`crash_target.txt`: "crash base 21" -> "crash partial 1")
    // with an ALREADY-QUEUED waiting writer (Turn B on iso_session_id blocked on WorktreeWriteGuard!)
    // followed by unconfirmed exit (`exit 2` without result) -> Post MUST NOT be recorded, Pending
    // transitions to Interrupted BEFORE releasing WorktreeWriteGuard, Turn B wakes post-guard and
    // fails closed with explicit ErrorCode::Conflict (0 Pre, 0 writes, 0 replays), and daemon reopen
    // preserves unattributed partial disk content with Conflict + maintained isolation (`INV-ADE-22`)!
    let (pre2_s, post2_s, int2_s) = shadow_checkpoint_counters();
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "FAIL_EXIT_UNCONFIRMED native crash".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage native turn 2 failed".into());
    };
    let turn2_id = dispatched_turn_ids
        .into_iter()
        .next()
        .ok_or("native turn2")?;

    // Wait until Turn 2 pauses at NeedsYou ToolApproval — proving Turn 2 holds WorktreeWriteGuard
    // and has ALREADY persisted durable `Pending` Pre record in SQLite BEFORE first write!
    let (aid, entry) = {
        let approval_deadline = Instant::now() + Duration::from_secs(6);
        loop {
            let ServerFrame::QueryResult {
                result: R::NeedsYouList { entries },
                ..
            } = c.ping(query_frame(Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            }))?
            else {
                return Err("ListNeedsYou turn 2 failed".into());
            };
            if let Some((aid, item)) = entries.into_iter().find_map(|item| {
                if let hex_protocol::NeedsYouDetail::ToolApproval {
                    session_id: ref sid,
                    ref approval_id,
                    ..
                } = item.detail
                    && sid == &session_id
                {
                    Some((approval_id.clone(), item))
                } else {
                    None
                }
            }) {
                break (aid, item);
            }
            if Instant::now() >= approval_deadline {
                return Err("timed out waiting for Turn 2 partial Edit ToolApproval".into());
            }
            wait_ms(20);
        }
    };
    {
        let conn = Connection::open(daemon.db_path())?;
        let pending_body: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [turn2_id.as_str()],
            |r| r.get(0),
        )?;
        let pv: Value = serde_json::from_str(&pending_body)?;
        assert_eq!(
            pv["state"].as_str(),
            Some("Pending"),
            "durable Pending Pre record must exist before first write"
        );
    }

    // (a) Already-queued waiting writer: submit Turn B on iso_session_id (EXACT same root)
    // BEFORE Turn 2 finishes/crashes so Turn B genuinely blocks waiting on WorktreeWriteGuard!
    let (_iso_scope_id, iso_session_id) =
        bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;
    set_session_mode(&mut c, &iso_session_id, SessionPermissionMode::FullAutonomy)?;
    let ServerFrame::CommandAck {
        result: A::MessageAccepted { .. },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: iso_session_id.clone(),
        text: "Queued writer blocked on WorktreeWriteGuard".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("queued iso SendMessage failed".into());
    };
    wait_ms(150);
    assert_eq!(
        shadow_checkpoint_counters().0,
        pre2_s + 1,
        "queued Turn B must still be blocked on WorktreeWriteGuard before Pre capture"
    );

    // Now approve Turn 2's partial Edit -> disk is mutated, Turn 2 exits 2, transitions Pending->Interrupted
    // BEFORE releasing WorktreeWriteGuard -> queued Turn B wakes post-guard and fails closed with Conflict!
    {
        let receipt = attest_approval(
            &mut c,
            "ResolveToolApproval",
            aid.as_str(),
            entry.rev.get().to_string(),
            digest(&entry)?,
            digest(&(
                "ResolveToolApproval",
                &session_id,
                &aid,
                hex_protocol::ToolApprovalResolution::ApprovedOnce,
                None::<&String>,
            ))?,
        )?;
        let resolve_ack = c.ping(cmd_frame(C::ResolveToolApproval {
            session_id: session_id.clone(),
            approval_id: aid,
            resolution: hex_protocol::ToolApprovalResolution::ApprovedOnce,
            note: None,
            host_approval_receipt_id: Some(receipt),
        }))?;
        assert!(matches!(
            resolve_ack,
            ServerFrame::CommandAck {
                result: A::ToolApprovalResolved { .. },
                ..
            }
        ));
    }

    let int_deadline = Instant::now() + Duration::from_secs(8);
    while shadow_checkpoint_counters().2 == int2_s {
        if Instant::now() >= int_deadline {
            return Err("timed out waiting for TurnShadowInterrupted record".into());
        }
        wait_ms(20);
    }
    wait_for_turn_idle(&mut c, &iso_session_id)?;

    let (pre2_e, post2_e, int2_e) = shadow_checkpoint_counters();
    assert_eq!(
        pre2_e - pre2_s,
        1,
        "only Turn 2 captured Pre; queued Turn B MUST NOT capture Pre after post-guard recheck"
    );
    assert_eq!(
        post2_e - post2_s,
        0,
        "Post MUST NOT be captured when native exit is unconfirmed"
    );
    assert!(int2_e > int2_s);
    assert!(!shadow.has_turn(turn2_id.as_str())?);
    assert_eq!(
        fs::read_to_string(canonical_ws.join("crash_target.txt"))?,
        "crash partial 1\n",
        "Turn 2 wrote partial file changes and blocked Turn B wrote 0 bytes"
    );

    // Explicitly assert queued Turn B failed closed with ErrorCode::Conflict!
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot: iso_snap },
        ..
    } = c.ping(query_frame(Q::LoadSession {
        session_id: iso_session_id.clone(),
        since_seq: None,
        limit: Some(50),
    }))?
    else {
        return Err("LoadSession iso_session failed".into());
    };
    assert!(
        iso_snap.entries.iter().any(|e| matches!(
            e.kind,
            hex_protocol::TimelineEntryKind::SystemNotice {
                code: Some(hex_protocol::ErrorCode::Conflict),
                ..
            }
        )),
        "already-queued writer on isolated root must explicitly fail with ErrorCode::Conflict"
    );

    let ws_meta = canonical_ws.symlink_metadata()?;
    let expected_dev_ino = format!("{}:{}:", ws_meta.dev(), ws_meta.ino());
    {
        let conn = Connection::open(daemon.db_path())?;
        let body: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [turn2_id.as_str()],
            |r| r.get(0),
        )?;
        let v: Value = serde_json::from_str(&body)?;
        assert_eq!(v["state"].as_str(), Some("Interrupted"));
        assert_eq!(v["session_id"].as_str(), Some(session_id.as_str()));
        assert_eq!(v["turn_id"].as_str(), Some(turn2_id.as_str()));
        assert_eq!(v["workspace_scope_id"].as_str(), Some(scope_id.as_str()));
        let root_id = v["root_identity"].as_str().ok_or("missing root_identity")?;
        assert!(
            root_id.starts_with(&expected_dev_ino),
            "root_identity must include real dev:ino prefix {expected_dev_ino}, got {root_id}"
        );
        assert!(v["attributed_post_digests"].is_null());
        assert_eq!(v["pre_checkpoint_ref"].as_str().map(str::len), Some(40));
        assert_eq!(v["pre_tree_sha"].as_str().map(str::len), Some(40));
    }

    // Reopen daemon -> unattributed CLI partial write MUST be preserved untouched (0 bytes reverted),
    // TurnShadowReconcileConflict recorded, and root isolation MAINTAINED!
    let reopened_tmp = daemon.shutdown_keep_tmp()?;
    let (pre_reopen_s, post_reopen_s, _) = shadow_checkpoint_counters();
    let reopened = InProcessDaemon::start_native_inference_in(reopened_tmp, home_dir, peers)?;
    let mut c2 = reopened.client()?;
    assert_eq!(
        fs::read_to_string(canonical_ws.join("crash_target.txt"))?,
        "crash partial 1\n",
        "zero-data-loss reopen MUST preserve unattributed partial disk content untouched"
    );
    let after_reopen_multi = fs::read_to_string(canonical_ws.join("multi.txt"))?;
    assert!(after_reopen_multi.contains("line 04\n"));
    assert!(after_reopen_multi.contains("native hunk b 4\n"));
    {
        let conn = Connection::open(reopened.db_path())?;
        let remaining_int: i64 = conn.query_row(
            "SELECT count(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [turn2_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            remaining_int, 1,
            "unattributed partial writes must keep TurnShadowInterrupted active (isolation maintained)"
        );
        let conf_body: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowReconcileConflict' AND id=?",
            [turn2_id.as_str()],
            |r| r.get(0),
        )?;
        let conf_v: Value = serde_json::from_str(&conf_body)?;
        assert_eq!(
            conf_v["detail"].as_str(),
            Some("unattributed_partial_writes_preserved")
        );
    }
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = c2.ping(query_frame(Q::LoadSession {
        session_id: session_id.clone(),
        since_seq: None,
        limit: Some(50),
    }))?
    else {
        return Err("LoadSession after reopen failed".into());
    };
    assert!(
        snapshot.entries.iter().any(|e| matches!(
            e.kind,
            hex_protocol::TimelineEntryKind::SystemNotice {
                code: Some(hex_protocol::ErrorCode::UnknownSideEffectInFlight),
                ..
            }
        )),
        "reopen must preserve UnknownSideEffectInFlight fence without blind replay"
    );
    let (pre_reopen_e, post_reopen_e, _) = shadow_checkpoint_counters();
    assert_eq!(pre_reopen_e, pre_reopen_s);
    assert_eq!(post_reopen_e, post_reopen_s);
    assert!(!shadow.has_turn(turn2_id.as_str())?);

    // Confirm root isolation stays actively enforced AFTER reopen on unattributed conflict!
    let ServerFrame::CommandAck {
        result: A::MessageAccepted { .. },
        ..
    } = c2.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: iso_session_id.clone(),
        text: "Post-reopen write must still be blocked by conflict isolation".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("post-reopen iso SendMessage failed".into());
    };
    wait_for_turn_idle(&mut c2, &iso_session_id)?;
    assert_eq!(
        shadow_checkpoint_counters().0,
        pre_reopen_e,
        "isolated root after reopen must still block new writes before Pre capture"
    );
    reopened.shutdown()?;
    Ok(())
}

/// Booted child `hex-daemon --loopback-v1` resources used by `PendingShadowFixture`.
struct BootedChild {
    tmp: tempfile::TempDir,
    child: std::process::Child,
    home: PathBuf,
    v2_root: PathBuf,
    run_root: PathBuf,
    ws_dir: PathBuf,
    client: Client,
    listener: TcpListener,
    backend_id: BackendId,
    bot_id: hex_protocol::BotId,
    scope_id: WorkspaceScopeId,
    session_id: SessionId,
}

/// Spawns a real child `hex-daemon --loopback-v1` and runs REAL `Host::run` DirectLlm turns
/// (with ZERO direct `UPDATE wire_records`!) for hard-crash, real managed `apply_patch`
/// attribution, human external-edit preservation, inode swap, generation rotation, and
/// mixed `apply_patch` + `run_shell` taint verification (`INV-ADE-22`).
struct PendingShadowFixture {
    _tmp: tempfile::TempDir,
    child: std::process::Child,
    home: PathBuf,
    v2_root: PathBuf,
    run_root: PathBuf,
    ws_dir: PathBuf,
    turn_id: TurnId,
    scope_id: WorkspaceScopeId,
    backend_id: BackendId,
    bot_id: hex_protocol::BotId,
    listener: TcpListener,
    _held_io: Option<TcpStream>,
}

impl PendingShadowFixture {
    fn db_path(&self) -> PathBuf {
        self.v2_root.join("db/main.sqlite")
    }

    fn read_pending_record(&self) -> Test<Value> {
        let conn = Connection::open(self.db_path())?;
        conn.busy_timeout(Duration::from_secs(5))?;
        let raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [self.turn_id.as_str()],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&raw)?)
    }

    fn boot_child(
        initial_file: (&str, &str),
        tier: AutonomyTier,
        mode: SessionPermissionMode,
    ) -> Test<BootedChild> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let home = tmp.path().join("home");
        fs::create_dir_all(&home)?;
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
        let v2_root = home.join(".hexagon/v2");
        let run_root = v2_root.join("run");
        fs::create_dir_all(&v2_root)?;
        fs::set_permissions(&v2_root, fs::Permissions::from_mode(0o700))?;
        let ws_dir = tmp.path().join("ws");
        fs::create_dir_all(&ws_dir)?;
        fs::set_permissions(&ws_dir, fs::Permissions::from_mode(0o700))?;
        fs::write(ws_dir.join(initial_file.0), initial_file.1)?;

        let listener = TcpListener::bind("127.0.0.1:0")?;
        let backend_id = BackendId::new(fresh_id());
        let providers = json!([{
            "id": backend_id,
            "model": "demo-chat",
            "api": "chat",
            "address": listener.local_addr()?,
            "composer": true
        }]);
        let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&run_root)
            .arg("--loopback-v1")
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", "/private/tmp")
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        {
            let mut stdin = child.stdin.take().ok_or("missing child stdin")?;
            stdin.write_all(&TEST_KEY)?;
            stdin.write_all(&serde_json::to_vec(&providers)?)?;
        }
        let sock = run_root.join("daemon.sock");
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut client = loop {
            match Client::connect(&sock, &AppKey::new(TEST_KEY)) {
                Ok(cli) => break cli,
                Err(_) if Instant::now() < deadline => wait_ms(15),
                Err(e) => {
                    let note = format!(
                        "suite2d startup status={:?} run={} socket={}",
                        child.try_wait(),
                        run_root.exists(),
                        sock.exists()
                    );
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{note}: {e:?}").into());
                }
            }
        };
        let bot_id = configure_live_bot(&mut client, &backend_id)?;
        let (scope_id, session_id) =
            bind_workspace_and_create_session(&mut client, &ws_dir, bot_id.clone())?;
        set_global_autonomy(&mut client, tier)?;
        set_session_mode(&mut client, &session_id, mode)?;
        Ok(BootedChild {
            tmp,
            child,
            home,
            v2_root,
            run_root,
            ws_dir,
            client,
            listener,
            backend_id,
            bot_id,
            scope_id,
            session_id,
        })
    }

    /// Spawns a ControlledApproval (L1) turn pausing at NeedsYou BEFORE any managed write commits
    /// (`attributed_post_digests == null`).
    fn spawn_unattributed(initial_file: (&str, &str)) -> Test<Self> {
        let mut booted = Self::boot_child(
            initial_file,
            AutonomyTier::L1,
            SessionPermissionMode::ControlledApproval,
        )?;
        let file_name = initial_file.0.to_owned();
        let old_line = initial_file.1.trim_end().to_owned();
        let ServerFrame::CommandAck {
            result:
                A::MessageAccepted {
                    dispatched_turn_ids,
                    ..
                },
            ..
        } = booted.client.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: booted.session_id.clone(),
            text: "trigger pending shadow".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        }))?
        else {
            return Err("SendMessage fixture failed".into());
        };
        let turn_id = dispatched_turn_ids
            .into_iter()
            .next()
            .ok_or("fixture turn_id")?;

        let (mut io, _) = accept_http_json(&booted.listener)?;
        send_sse_tool_call(
            &mut io,
            "call_pending_1",
            "apply_patch",
            &json!({
                "op": "modify",
                "rel_path": file_name,
                "hunks": [{ "old_lines": [old_line], "new_lines": ["should pause for L1"] }]
            }),
            40,
        )?;
        drop(io);

        let db_path = booted.v2_root.join("db/main.sqlite");
        let p_deadline = Instant::now() + Duration::from_secs(6);
        loop {
            if let Ok(conn) = Connection::open(&db_path)
                && let Ok(raw) = conn.query_row::<String, _, _>(
                    "SELECT body FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
                    [turn_id.as_str()],
                    |r| r.get(0),
                )
                && raw.contains("\"Pending\"")
            {
                break;
            }
            if Instant::now() >= p_deadline {
                let _ = booted.child.kill();
                let _ = booted.child.wait();
                return Err("timed out waiting for durable Pending shadow record".into());
            }
            wait_ms(20);
        }

        Ok(Self {
            _tmp: booted.tmp,
            child: booted.child,
            home: booted.home,
            v2_root: booted.v2_root,
            run_root: booted.run_root,
            ws_dir: booted.ws_dir,
            turn_id,
            scope_id: booted.scope_id,
            backend_id: booted.backend_id,
            bot_id: booted.bot_id,
            listener: booted.listener,
            _held_io: None,
        })
    }

    /// Runs a REAL `Host::run` DirectLlm L2 turn whose Step 1 executes REAL production
    /// `apply_patch` (committing the file AND persisting `attributed_post_digests` via
    /// production code!), then stalls Step 2 BEFORE clean post-turn finalization!
    fn spawn_with_real_apply_patch(initial_file: (&str, &str), new_line: &str) -> Test<Self> {
        let mut booted = Self::boot_child(
            initial_file,
            AutonomyTier::L2,
            SessionPermissionMode::WorkspaceAuto,
        )?;
        let file_name = initial_file.0.to_owned();
        let old_line = initial_file.1.trim_end().to_owned();
        let ServerFrame::CommandAck {
            result:
                A::MessageAccepted {
                    dispatched_turn_ids,
                    ..
                },
            ..
        } = booted.client.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: booted.session_id.clone(),
            text: "real apply_patch then interrupt".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        }))?
        else {
            return Err("SendMessage real apply_patch failed".into());
        };
        let turn_id = dispatched_turn_ids
            .into_iter()
            .next()
            .ok_or("real apply_patch turn_id")?;

        // Round 1: emit real `apply_patch` tool call; Host executes it under L2 WorkspaceAuto
        // and production `patch_tool.rs` persists `attributed_post_digests` into SQLite!
        let (mut io1, _) = accept_http_json(&booted.listener)?;
        send_sse_tool_call(
            &mut io1,
            "call_real_patch_1",
            "apply_patch",
            &json!({
                "op": "modify",
                "rel_path": file_name,
                "hunks": [{ "old_lines": [old_line], "new_lines": [new_line] }]
            }),
            45,
        )?;
        drop(io1);

        // Round 2: Host sends the `apply_patch` tool result back to the LLM — hold socket open
        // so the turn stays mid-flight BEFORE clean post-turn finalization!
        let (io2, _) = accept_http_json(&booted.listener)?;

        Ok(Self {
            _tmp: booted.tmp,
            child: booted.child,
            home: booted.home,
            v2_root: booted.v2_root,
            run_root: booted.run_root,
            ws_dir: booted.ws_dir,
            turn_id,
            scope_id: booted.scope_id,
            backend_id: booted.backend_id,
            bot_id: booted.bot_id,
            listener: booted.listener,
            _held_io: Some(io2),
        })
    }

    /// Runs a REAL `Host::run` DirectLlm L3 turn whose Step 1 executes REAL `apply_patch`
    /// (populating `attributed_post_digests`), Step 2 executes REAL `run_shell` (production
    /// `mark_turn_shadow_opaque_exec` flips `opaque_exec_occurred = true` and clears
    /// `attributed_post_digests = null`!), then stalls Step 3 BEFORE finalization!
    fn spawn_with_mixed_patch_and_shell(
        initial_file: (&str, &str),
        new_line: &str,
        shell_cmd: &str,
    ) -> Test<Self> {
        let mut booted = Self::boot_child(
            initial_file,
            AutonomyTier::L3,
            SessionPermissionMode::FullAutonomy,
        )?;
        let file_name = initial_file.0.to_owned();
        let old_line = initial_file.1.trim_end().to_owned();
        let ServerFrame::CommandAck {
            result:
                A::MessageAccepted {
                    dispatched_turn_ids,
                    ..
                },
            ..
        } = booted.client.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: booted.session_id.clone(),
            text: "mixed apply_patch plus run_shell".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        }))?
        else {
            return Err("SendMessage mixed turn failed".into());
        };
        let turn_id = dispatched_turn_ids
            .into_iter()
            .next()
            .ok_or("mixed turn_id")?;

        let (mut io1, _) = accept_http_json(&booted.listener)?;
        send_sse_tool_call(
            &mut io1,
            "call_mix_1",
            "apply_patch",
            &json!({
                "op": "modify",
                "rel_path": file_name,
                "hunks": [{ "old_lines": [old_line], "new_lines": [new_line] }]
            }),
            50,
        )?;
        drop(io1);

        let (mut io2, _) = accept_http_json(&booted.listener)?;
        send_sse_tool_call(
            &mut io2,
            "call_mix_2",
            "run_shell",
            &json!({ "command": shell_cmd }),
            60,
        )?;
        drop(io2);

        let (io3, frame) = accept_http_json(&booted.listener)?;
        let fixture = Self {
            _tmp: booted.tmp,
            child: booted.child,
            home: booted.home,
            v2_root: booted.v2_root,
            run_root: booted.run_root,
            ws_dir: booted.ws_dir,
            turn_id,
            scope_id: booted.scope_id,
            backend_id: booted.backend_id,
            bot_id: booted.bot_id,
            listener: booted.listener,
            _held_io: Some(io3),
        };
        check_shell_result(&frame, "call_mix_2")?;
        Ok(fixture)
    }

    fn hard_kill(&mut self) -> Test {
        self._held_io.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        Ok(())
    }
}

impl Drop for PendingShadowFixture {
    fn drop(&mut self) {
        self._held_io.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn check_shell_result(frame: &Value, id: &str) -> Test {
    let messages = frame["messages"].as_array().ok_or("missing messages")?;
    let mut results = messages
        .iter()
        .filter(|v| v["role"] == "tool" && v["tool_call_id"] == id);
    let result = results
        .next()
        .and_then(|v| v["content"].as_str())
        .ok_or("missing run_shell result")?;
    assert!(results.next().is_none(), "duplicate run_shell result");
    if result.starts_with("[exit_code: 0]") {
        return Ok(());
    }
    // Never print model history, shell arguments or output when the fixture fails.
    let reason = [
        "PrivacyShield",
        "privacy policy",
        "timed_out",
        "exit_code",
        "denied",
    ]
    .into_iter()
    .find(|key| result.contains(key))
    .unwrap_or("unrecognized response");
    Err(format!("run_shell {id} failed ({reason})").into())
}

#[test]
fn suite2d_shadow_reopen_hard_crash_attributed_clean_external_edit_and_inode_gen_mismatch() -> Test
{
    let _serial = lock_shadow_test();

    // (b) Hard SIGKILL exit without finalization before any managed write commits ->
    // leftover Pending record detected on reopen, unattributed partial write preserved untouched,
    // Conflict recorded, root isolation maintained!
    {
        let mut fx = PendingShadowFixture::spawn_unattributed(("base.txt", "base content\n"))
            .map_err(|e| format!("suite2d stage b: {e}"))?;
        fs::write(
            fx.ws_dir.join("partial_crash.txt"),
            "unfinalized partial write\n",
        )?;
        fx.hard_kill()?;

        let store = upgrade::open(&fx.run_root, &upgrade::System)?;
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("partial_crash.txt"))?,
            "unfinalized partial write\n",
            "hard-crash reopen must preserve partial disk writes untouched"
        );
        let conn = Connection::open(fx.db_path())?;
        let pending_cnt: i64 = conn.query_row(
            "SELECT count(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            pending_cnt, 1,
            "isolation must remain active after hard-crash conflict"
        );
        let conf_raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowReconcileConflict' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert!(conf_raw.contains("unattributed_partial_writes_preserved"));
        drop(conn);
        drop(store);
    }

    // (c1) POSITIVE REAL MANAGED WRITE: real `Host::run` DirectLlm `apply_patch` commits write
    // AND production code ITSELF persists `attributed_post_digests` -> interrupt before finalization
    // -> reopen cleanly restores file to Pre, lifts root isolation, AND a real subsequent turn succeeds!
    {
        let mut fx = PendingShadowFixture::spawn_with_real_apply_patch(
            ("attr.txt", "base attr\n"),
            "attributed write",
        )?;
        let expected_sha = hex_core::sha256(b"attributed write\n").to_hex();
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("attr.txt"))?,
            "attributed write\n"
        );
        // STRICTLY READ-ONLY check: production code ITSELF persisted attributed_post_digests!
        let pv = fx.read_pending_record()?;
        assert_eq!(pv["state"].as_str(), Some("Pending"));
        assert_eq!(pv["opaque_exec_occurred"].as_bool(), Some(false));
        assert_eq!(
            pv["attributed_post_digests"]["attr.txt"].as_str(),
            Some(expected_sha.as_str()),
            "production apply_patch must durably persist attributed_post_digests: {pv}"
        );
        fx.hard_kill()?;

        let live_meta = fx.ws_dir.canonicalize()?.symlink_metadata()?;
        let expected_dev_ino = format!("{}:{}:", live_meta.dev(), live_meta.ino());

        // Reopen a REAL child daemon on the exact same storage -> triggers wire::recover!
        let providers = json!([{
            "id": fx.backend_id,
            "model": "demo-chat",
            "api": "chat",
            "address": fx.listener.local_addr()?,
            "composer": true
        }]);
        let mut reopened = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&fx.run_root)
            .arg("--loopback-v1")
            .env_clear()
            .env("HOME", &fx.home)
            .env("TMPDIR", "/private/tmp")
            .stdin(std::process::Stdio::piped())
            .spawn()?;
        {
            let mut stdin = reopened.stdin.take().ok_or("reopened stdin")?;
            stdin.write_all(&TEST_KEY)?;
            stdin.write_all(&serde_json::to_vec(&providers)?)?;
        }
        let sock = fx.run_root.join("daemon.sock");
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut c2 = loop {
            match Client::connect(&sock, &AppKey::new(TEST_KEY)) {
                Ok(cli) => break cli,
                Err(_) if Instant::now() < deadline => wait_ms(15),
                Err(e) => {
                    let _ = reopened.kill();
                    let _ = reopened.wait();
                    return Err(e.into());
                }
            }
        };

        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("attr.txt"))?,
            "base attr\n",
            "verified clean attributed recovery must revert attributed file back to Pre"
        );
        {
            let conn = Connection::open(fx.db_path())?;
            let rem: i64 = conn.query_row(
                "SELECT count(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
                [fx.turn_id.as_str()],
                |r| r.get(0),
            )?;
            assert_eq!(rem, 0, "clean attributed recovery must lift root isolation");
            let rec_raw: String = conn.query_row(
                "SELECT body FROM wire_records WHERE kind='TurnShadowReconciled' AND id=?",
                [fx.turn_id.as_str()],
                |r| r.get(0),
            )?;
            let rec_v: Value = serde_json::from_str(&rec_raw)?;
            assert!(
                rec_v["root_identity"]
                    .as_str()
                    .is_some_and(|s| s.starts_with(&expected_dev_ino))
            );
            let files: Vec<&str> = rec_v["reverted_files"]
                .as_array()
                .ok_or("reverted_files")?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(files, vec!["attr.txt"]);
        }

        // Prove root isolation is truly lifted: bind a fresh session on the exact same root
        // and complete a REAL subsequent `apply_patch` write turn on the reopened daemon!
        let post_turn_res: Test = (|| {
            let (_post_scope, post_sid) =
                bind_workspace_and_create_session(&mut c2, &fx.ws_dir, fx.bot_id.clone())?;
            set_session_mode(&mut c2, &post_sid, SessionPermissionMode::WorkspaceAuto)?;
            let ServerFrame::CommandAck {
                result: A::MessageAccepted { .. },
                ..
            } = c2.ping(cmd_frame(C::SendMessage {
                retire_queued_item_id: None,
                session_id: post_sid.clone(),
                text: "post-recovery subsequent write turn".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            }))?
            else {
                return Err("post-recovery SendMessage failed".into());
            };
            let (mut io_w1, _) = accept_http_json(&fx.listener)?;
            send_sse_tool_call(
                &mut io_w1,
                "call_post_rec_1",
                "apply_patch",
                &json!({
                    "op": "modify",
                    "rel_path": "attr.txt",
                    "hunks": [{ "old_lines": ["base attr"], "new_lines": ["post recovery ok"] }]
                }),
                40,
            )?;
            drop(io_w1);
            let (mut io_w2, _) = accept_http_json(&fx.listener)?;
            send_sse_text(&mut io_w2, "recovered ok", 50)?;
            drop(io_w2);
            wait_for_turn_idle(&mut c2, &post_sid)?;
            assert_eq!(
                fs::read_to_string(fx.ws_dir.join("attr.txt"))?,
                "post recovery ok\n",
                "post-recovery write turn must succeed cleanly once isolation is lifted"
            );
            Ok(())
        })();
        let _ = c2.request(&Request::Shutdown);
        if post_turn_res.is_err() {
            let _ = reopened.kill();
        }
        let _ = reopened.wait();
        post_turn_res?;
    }

    // (c2) NEGATIVE REAL MANAGED WRITE + HUMAN EXTERNAL EDIT ON EXACT SAME FILE:
    // real `apply_patch` persists `attributed_post_digests`, interrupt before finalization,
    // human edits that EXACT SAME `attr.txt` + adds `human_notes.txt` before reopen ->
    // reopen PRESERVES human edits byte-for-byte, reports Conflict, MAINTAINS root isolation!
    {
        let mut fx = PendingShadowFixture::spawn_with_real_apply_patch(
            ("attr.txt", "base attr\n"),
            "attributed write",
        )?;
        let expected_sha = hex_core::sha256(b"attributed write\n").to_hex();
        let pv = fx.read_pending_record()?;
        assert_eq!(
            pv["attributed_post_digests"]["attr.txt"].as_str(),
            Some(expected_sha.as_str())
        );
        fx.hard_kill()?;
        fs::write(fx.ws_dir.join("attr.txt"), "human precious edit\n")?;
        fs::write(fx.ws_dir.join("human_notes.txt"), "do not lose this\n")?;

        let store = upgrade::open(&fx.run_root, &upgrade::System)?;
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("attr.txt"))?,
            "human precious edit\n",
            "reopen MUST preserve human edit on exact attributed file byte-for-byte"
        );
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("human_notes.txt"))?,
            "do not lose this\n",
            "reopen MUST preserve external human file untouched"
        );
        let conn = Connection::open(fx.db_path())?;
        let rem: i64 = conn.query_row(
            "SELECT count(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            rem, 1,
            "external edit conflict must maintain root isolation"
        );
        let conf_raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowReconcileConflict' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert!(conf_raw.contains("external_edit_drift_preserved"));
        drop(conn);
        drop(store);
    }

    // (d1) Directory inode swap (rename + create_dir_all at exact same path -> new dev:ino!) ->
    // detects root_identity mismatch, preserves disk untouched, records Conflict, maintains isolation!
    {
        let mut fx = PendingShadowFixture::spawn_with_real_apply_patch(
            ("attr.txt", "base attr\n"),
            "attributed write",
        )?;
        fx.hard_kill()?;
        let moved = fx._tmp.path().join("ws_old_inode");
        fs::rename(&fx.ws_dir, &moved)?;
        fs::create_dir_all(&fx.ws_dir)?;
        fs::set_permissions(&fx.ws_dir, fs::Permissions::from_mode(0o700))?;
        fs::write(fx.ws_dir.join("attr.txt"), "attributed write\n")?;

        let store = upgrade::open(&fx.run_root, &upgrade::System)?;
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("attr.txt"))?,
            "attributed write\n",
            "inode swap MUST NOT revert files in the replaced directory"
        );
        let conn = Connection::open(fx.db_path())?;
        let rem: i64 = conn.query_row(
            "SELECT count(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(rem, 1, "inode mismatch must maintain isolation");
        let conf_raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowReconcileConflict' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        let conf_v: Value = serde_json::from_str(&conf_raw)?;
        assert_eq!(
            conf_v["detail"].as_str(),
            Some("root_identity_or_generation_mismatch")
        );
        assert_ne!(
            conf_v["stored_root_identity"],
            conf_v["observed_root_identity"]
        );
        drop(conn);
        drop(store);
    }

    // (d2) Binding generation rotation after interruption -> detects generation mismatch,
    // preserves disk untouched, records Conflict, maintains isolation!
    {
        let mut fx = PendingShadowFixture::spawn_with_real_apply_patch(
            ("attr.txt", "base attr\n"),
            "attributed write",
        )?;
        fx.hard_kill()?;
        {
            let conn = Connection::open(fx.db_path())?;
            conn.execute_batch("PRAGMA foreign_keys = ON;")?;
            conn.execute(
                "DELETE FROM workspace_bindings WHERE scope=?1",
                [fx.scope_id.as_str()],
            )?;
            conn.execute(
                "INSERT INTO workspace_bindings(scope, generation) VALUES(?1, 'rotated-gen-999')",
                [fx.scope_id.as_str()],
            )?;
        }

        let store = upgrade::open(&fx.run_root, &upgrade::System)?;
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("attr.txt"))?,
            "attributed write\n",
            "generation mismatch MUST preserve disk untouched"
        );
        let conn = Connection::open(fx.db_path())?;
        let rem: i64 = conn.query_row(
            "SELECT count(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(rem, 1, "generation mismatch must maintain isolation");
        let conf_raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowReconcileConflict' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        let conf_v: Value = serde_json::from_str(&conf_raw)?;
        assert_eq!(
            conf_v["detail"].as_str(),
            Some("root_identity_or_generation_mismatch")
        );
        assert_eq!(
            conf_v["observed_generation"].as_str(),
            Some("rotated-gen-999")
        );
        drop(conn);
        drop(store);
    }

    // (e) MIXED-TOOL FAIL-CLOSED: Step 1 executes real `apply_patch`, Step 2 executes real
    // `run_shell` -> production `mark_turn_shadow_opaque_exec` taints the turn and clears
    // `attributed_post_digests = null` BEFORE spawning -> reopen preserves ALL disk files
    // untouched, reports Conflict, and maintains root isolation!
    {
        let mut fx = PendingShadowFixture::spawn_with_mixed_patch_and_shell(
            ("attr.txt", "base attr\n"),
            "attributed write",
            "printf '%s\\n' 'shell write' > shell.txt",
        )?;
        let pv = fx.read_pending_record()?;
        assert_eq!(pv["state"].as_str(), Some("Pending"));
        assert_eq!(pv["opaque_exec_occurred"].as_bool(), Some(true));
        assert!(
            pv["attributed_post_digests"].is_null(),
            "run_shell must clear attributed_post_digests fail-closed: {pv}"
        );
        fx.hard_kill()?;

        let store = upgrade::open(&fx.run_root, &upgrade::System)?;
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("attr.txt"))?,
            "attributed write\n",
            "mixed-tool tainted turn must preserve attr.txt untouched"
        );
        assert_eq!(
            fs::read_to_string(fx.ws_dir.join("shell.txt"))?,
            "shell write\n",
            "mixed-tool tainted turn must preserve shell.txt untouched"
        );
        let conn = Connection::open(fx.db_path())?;
        let rem: i64 = conn.query_row(
            "SELECT count(*) FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(rem, 1, "mixed-tool conflict must maintain isolation");
        let conf_raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='TurnShadowReconcileConflict' AND id=?",
            [fx.turn_id.as_str()],
            |r| r.get(0),
        )?;
        assert!(conf_raw.contains("unattributed_partial_writes_preserved"));
        drop(conn);
        drop(store);
    }

    Ok(())
}

#[test]
fn suite2c_identical_write_capable_fixture_normal_control_vs_pre_failure() -> Test {
    let _serial = lock_shadow_test();
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir, None)?;
    let canonical_ws = ws_dir.canonicalize()?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let providers = json!([{
        "id": backend_id,
        "model": "demo-chat",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let daemon = InProcessDaemon::start_live(providers)?;
    let mut c = daemon.client()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;
    let (_scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;
    set_global_autonomy(&mut c, AutonomyTier::L3)?;
    set_session_mode(&mut c, &session_id, SessionPermissionMode::FullAutonomy)?;

    let llm_hits = Arc::new(AtomicUsize::new(0));
    let llm_hits_bg = Arc::clone(&llm_hits);
    let stop_server = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop_server);
    let mock_llm = thread::spawn(move || -> Test {
        listener.set_nonblocking(true)?;
        while !stop_bg.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut io, _)) => {
                    io.set_nonblocking(false)?;
                    io.set_read_timeout(Some(Duration::from_secs(3)))?;
                    let mut header = Vec::new();
                    while !header.ends_with(b"\r\n\r\n") && header.len() < 16_384 {
                        let mut b = [0u8; 1];
                        io.read_exact(&mut b)?;
                        header.push(b[0]);
                    }
                    let len = String::from_utf8(header)?
                        .to_lowercase()
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length: "))
                        .ok_or("missing content-length")?
                        .trim()
                        .parse::<usize>()?;
                    let mut body = vec![0u8; len];
                    io.read_exact(&mut body)?;
                    let n = llm_hits_bg.fetch_add(1, Ordering::AcqRel);
                    if n.is_multiple_of(2) {
                        let target = if n == 0 {
                            "control_ok.txt"
                        } else {
                            "must_never_exist.txt"
                        };
                        send_sse_tool_call(
                            &mut io,
                            &format!("call-ctrl-{n}"),
                            "apply_patch",
                            &json!({ "op": "create", "rel_path": target, "content": "written\n" }),
                            20,
                        )?;
                    } else {
                        send_sse_text(&mut io, "Control write done.", 30)?;
                    }
                }
                Err(_) => wait_ms(5),
            }
        }
        Ok(())
    });

    // Run 1 (Normal Control): exact fixture succeeds -> Pre==1, Post==1, control_ok.txt written!
    let (pre0, post0, _) = shadow_checkpoint_counters();
    let ServerFrame::CommandAck { .. } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "Write control file".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage control run 1 failed".into());
    };
    wait_for_turn_idle(&mut c, &session_id)?;
    let (pre1, post1, _) = shadow_checkpoint_counters();
    assert_eq!(pre1 - pre0, 1, "normal control must record Pre == 1");
    assert_eq!(post1 - post0, 1, "normal control must record Post == 1");
    assert_eq!(
        fs::read_to_string(canonical_ws.join("control_ok.txt"))?,
        "written\n"
    );
    let hits_after_control = llm_hits.load(Ordering::Acquire);
    assert_eq!(hits_after_control, 2);

    // Run 2 (Pre-failure injected on the EXACT SAME write-capable fixture):
    // corrupt shadow git dir -> Pre fails closed -> 0 LLM calls, 0 disk writes, Post == 0!
    let shadow = ShadowCheckpointStore::open_existing(&daemon.data_root, &canonical_ws)?
        .ok_or("missing shadow store")?;
    fs::remove_dir_all(shadow.git_dir())?;
    fs::write(shadow.git_dir(), b"corrupt-non-dir-blocker")?;

    let (pre2_s, post2_s, _) = shadow_checkpoint_counters();
    let ServerFrame::CommandAck { .. } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "Write blocked file".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage pre-fail run 2 submit failed".into());
    };
    wait_for_turn_idle(&mut c, &session_id)?;
    let (pre2_e, post2_e, _) = shadow_checkpoint_counters();
    assert_eq!(
        pre2_e - pre2_s,
        0,
        "Pre failure must not increment Pre count"
    );
    assert_eq!(post2_e - post2_s, 0, "Pre failure must produce Post == 0");
    assert_eq!(
        llm_hits.load(Ordering::Acquire),
        hits_after_control,
        "Pre failure must abort BEFORE dispatching LLM/tool writes"
    );
    assert!(
        !canonical_ws.join("must_never_exist.txt").exists(),
        "Pre failure must produce 0 workspace writes"
    );

    stop_server.store(true, Ordering::Release);
    mock_llm.join().map_err(|_| "mock_llm panic")??;
    daemon.shutdown()?;
    Ok(())
}

// ===========================================================================
// Suite 3: REAL Production GitHub Adapter, Dynamic Store Discovery, ETag/304,
// 429/Retry-After Backoff, 32x PR Replay, probe_cache needs_schema (`INV-ADE-02, 24, 28`)
// ===========================================================================

fn loopback_http_wire_hop(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: &str,
) -> hex_daemon::scm::ApiResult<HttpResponse> {
    let mut stream = TcpStream::connect(addr)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body.as_bytes())?;
    }
    stream.flush()?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw)?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(ApiError::Malformed)?;
    let head = std::str::from_utf8(&raw[..split]).map_err(|_| ApiError::Malformed)?;
    let resp_body = raw[split + 4..].to_vec();
    let mut lines = head.lines();
    let status_line = lines.next().ok_or(ApiError::Malformed)?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .ok_or(ApiError::Malformed)?
        .parse()
        .map_err(|_| ApiError::Malformed)?;
    let mut resp_headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            resp_headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    Ok(HttpResponse {
        status,
        headers: resp_headers,
        body: resp_body,
    })
}

#[test]
fn suite3_upgrade_probe_cache_github_32x_pr_replay_and_lockfree_compaction() -> Test {
    // 3a. Legacy DB missing probe_cache / probe_generations / native_turns upgrades cleanly!
    {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let run = tmp.path().join("v2/run");
        fs::create_dir_all(&run)?;
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
        let store = upgrade::open(&run, &upgrade::System)?;
        drop(store);
        let db_path = tmp.path().join("v2/db/main.sqlite");
        {
            let conn = Connection::open(&db_path)?;
            conn.execute_batch(
                "DROP TABLE IF EXISTS probe_cache;
                 DROP TABLE IF EXISTS probe_generations;
                 DROP TABLE IF EXISTS native_turns;",
            )?;
        }
        let upgraded = upgrade::open(&run, &upgrade::System)?;
        drop(upgraded);
        let conn = Connection::open(&db_path)?;
        let exists = conn.table_exists(None, "probe_cache")?
            && conn.table_exists(None, "probe_generations")?
            && conn.table_exists(None, "native_turns")?;
        assert!(
            exists,
            "needs_schema upgrade must recreate probe_cache tables"
        );
    }

    // 3b. REAL Production GitHub Adapter (`ProdGitHubHttp`) + dynamic store scope discovery
    // + real loopback HTTP server testing 200/ETag, 304 without quota decrement, 429/Retry-After
    // 0-outbound backoff, and 32x concurrent PR receipt replay!
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir, Some("git@github.com:acme/demo-repo.git"))?;
    run_git(&ws_dir, &["checkout", "-qb", "feat-b4"])?;
    fs::write(ws_dir.join("feature.txt"), "b4\n")?;
    run_git(&ws_dir, &["add", "feature.txt"])?;
    run_git(&ws_dir, &["commit", "-qm", "feat"])?;

    let account = ScmAccountScope {
        host: "github.com".into(),
        account_id: "acme-bot".into(),
    };

    // Pre-seed the authorized GitHub scope into the daemon's real SQLite store BEFORE boot
    // so `serve_configured` dynamically discovers it via `discover_authorized_github_scopes(&main)`.
    let daemon_tmp = tempfile::tempdir_in("/tmp")?;
    let run_pre = daemon_tmp.path().join("v2/run");
    fs::create_dir_all(&run_pre)?;
    fs::set_permissions(&run_pre, fs::Permissions::from_mode(0o700))?;
    {
        let store = upgrade::open(&run_pre, &upgrade::System)?;
        register_github_account_scope(&store, account.clone(), "acme/demo-repo".into())?;
        let discovered = discover_authorized_github_scopes(&store);
        assert_eq!(discovered, vec![(account.clone(), "acme/demo-repo".into())]);
    }

    // Real local loopback HTTP server speaking GitHub REST headers & status codes.
    let gh_listener = TcpListener::bind("127.0.0.1:0")?;
    let gh_addr = gh_listener.local_addr()?;
    gh_listener.set_nonblocking(true)?;
    let wire_hits = Arc::new(AtomicUsize::new(0));
    let post_pr_calls = Arc::new(AtomicUsize::new(0));
    let saw_if_none_match = Arc::new(AtomicBool::new(false));
    let saw_if_modified_since = Arc::new(AtomicBool::new(false));
    let saw_bearer_auth = Arc::new(AtomicBool::new(false));
    let stop_gh = Arc::new(AtomicBool::new(false));
    let (hits_bg, post_bg, inm_bg, ims_bg, auth_bg, stop_bg) = (
        Arc::clone(&wire_hits),
        Arc::clone(&post_pr_calls),
        Arc::clone(&saw_if_none_match),
        Arc::clone(&saw_if_modified_since),
        Arc::clone(&saw_bearer_auth),
        Arc::clone(&stop_gh),
    );
    let future_reset = SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .saturating_add(3600);
    let gh_server = thread::spawn(move || -> Test {
        while !stop_bg.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = gh_listener.accept() else {
                wait_ms(5);
                continue;
            };
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(Duration::from_secs(3)))?;
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") && head.len() < 16_384 {
                let mut b = [0u8; 1];
                if stream.read_exact(&mut b).is_err() {
                    break;
                }
                head.push(b[0]);
            }
            let head_str = String::from_utf8_lossy(&head);
            let mut lines = head_str.lines();
            let req_line = lines.next().unwrap_or_default();
            let mut parts = req_line.split_whitespace();
            let method = parts.next().unwrap_or_default();
            let path = parts.next().unwrap_or_default();
            let mut req_headers = Vec::new();
            let mut content_len = 0usize;
            for line in lines {
                if let Some((k, v)) = line.split_once(':') {
                    let k = k.trim();
                    let v = v.trim();
                    if k.eq_ignore_ascii_case("content-length") {
                        content_len = v.parse().unwrap_or(0);
                    }
                    if k.eq_ignore_ascii_case("authorization") && v == "Bearer synthetic-gh-token" {
                        auth_bg.store(true, Ordering::Release);
                    }
                    req_headers.push((k.to_owned(), v.to_owned()));
                }
            }
            if content_len > 0 {
                let mut body = vec![0u8; content_len];
                let _ = stream.read_exact(&mut body);
            }
            hits_bg.fetch_add(1, Ordering::AcqRel);
            let inm = req_headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("if-none-match"))
                .map(|(_, v)| v.as_str());
            let ims = req_headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("if-modified-since"))
                .map(|(_, v)| v.as_str());
            if ims == Some("Wed, 21 Oct 2015 07:28:00 GMT") {
                ims_bg.store(true, Ordering::Release);
            }

            let resp = if method == "GET" && path.starts_with("/repos/acme/demo-repo/pulls") {
                if inm == Some("\"etag-v1\"") {
                    inm_bg.store(true, Ordering::Release);
                    format!(
                        "HTTP/1.1 304 Not Modified\r\nETag: \"etag-v1\"\r\nLink: <https://api.github.com/repos/acme/demo-repo/pulls?page=2>; rel=\"next\"\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 4999\r\nX-RateLimit-Reset: {future_reset}\r\nX-RateLimit-Resource: core\r\nConnection: close\r\n\r\n"
                    )
                } else if inm == Some("\"etag-mismatch\"") {
                    format!(
                        "HTTP/1.1 304 Not Modified\r\nETag: \"etag-v1\"\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 4999\r\nX-RateLimit-Reset: {future_reset}\r\nX-RateLimit-Resource: core\r\nConnection: close\r\n\r\n"
                    )
                } else {
                    let body = json!([{
                        "number": 42,
                        "title": "Wire ADE P0",
                        "state": "open",
                        "draft": false,
                        "head": { "ref": "feat-b4" },
                        "base": { "ref": "main" },
                        "user": { "login": "acme-bot" },
                        "updated_at": "2026-01-01T00:00:00Z"
                    }])
                    .to_string();
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"etag-v1\"\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 4999\r\nX-RateLimit-Reset: {future_reset}\r\nX-RateLimit-Resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                }
            } else if method == "GET" && path.starts_with("/repos/acme/demo-repo/issues") {
                format!(
                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {future_reset}\r\nX-RateLimit-Resource: core\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                )
            } else if method == "POST" && path == "/repos/acme/demo-repo/pulls" {
                post_bg.fetch_add(1, Ordering::AcqRel);
                let body = json!({
                    "number": 42,
                    "html_url": "https://github.com/acme/demo-repo/pull/42",
                    "head": { "ref": "feat-b4" },
                    "base": { "ref": "main" },
                    "draft": false
                })
                .to_string();
                format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 4998\r\nX-RateLimit-Reset: {future_reset}\r\nX-RateLimit-Resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else if method == "GET" && path.contains("/actions/jobs/") {
                let body = "FAIL test_login: token=ghp_1234567890abcdef1234567890abcdef1234\n";
                format!(
                    "HTTP/1.1 200 OK\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 4998\r\nX-RateLimit-Reset: {future_reset}\r\nX-RateLimit-Resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else if method == "GET" && path == "/repos/acme/demo-repo" {
                let body = json!({ "id": 987654u64 }).to_string();
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 4998\r\nX-RateLimit-Reset: {future_reset}\r\nX-RateLimit-Resource: core\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            } else {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned()
            };
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
        Ok(())
    });

    // Boot REAL daemon with ONLY bottom-layer loopback wire hop override (NO with_github bypass!).
    // `serve_configured` dynamically discovers authorized scopes from store AND constructs `ProdGitHubHttp`.
    let services = HostServices::default().with_github_wire_override(GitHubWireOverride {
        registered_ghe: None,
        token: zeroize::Zeroizing::new("synthetic-gh-token".to_owned()),
        hop: Arc::new(move |_scope, method, path, headers, body| {
            loopback_http_wire_hop(gh_addr, method, path, headers, body)
        }),
    });
    let daemon = InProcessDaemon::start_host_in(daemon_tmp, services)?;
    let mut c = daemon.client()?;
    let ServerFrame::QueryResult {
        result: R::BotList { bots },
        ..
    } = c.ping(query_frame(Q::ListBots))?
    else {
        return Err("ListBots failed".into());
    };
    let bot_id = bots.into_iter().next().ok_or("no bot")?.bot_id;
    let (scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;

    // Unregistered repo rejected fail-closed with 0 wire HTTP hits!
    let unreg = c.ping(query_frame(Q::FetchGitHubSummary {
        account_scope: account.clone(),
        repository: "acme/unregistered-repo".into(),
        query: GitHubQueryKind::PullRequests { page: 1 },
        priority: ScmRequestPriority::UserInitiated,
    }))?;
    assert!(matches!(unreg, ServerFrame::Error { .. }));
    assert_eq!(wire_hits.load(Ordering::Acquire), 0);

    // First PullRequests request: 200 OK + ETag + X-RateLimit-* populates cache & quota.
    let ServerFrame::QueryResult {
        result: R::GitHubSummary { summary: page1 },
        ..
    } = c.ping(query_frame(Q::FetchGitHubSummary {
        account_scope: account.clone(),
        repository: "acme/demo-repo".into(),
        query: GitHubQueryKind::PullRequests { page: 1 },
        priority: ScmRequestPriority::UserInitiated,
    }))?
    else {
        return Err("FetchGitHubSummary #1 failed".into());
    };
    assert!(!page1.not_modified_304);
    assert_eq!(page1.pull_requests.len(), 1);
    assert_eq!(page1.pull_requests[0].number, 42);
    let q1 = page1.quota.ok_or("missing quota snapshot on 200 OK")?;
    assert_eq!(q1.limit, 5000);
    assert_eq!(q1.remaining, 4999);
    assert!(saw_bearer_auth.load(Ordering::Acquire));

    // Second PullRequests request: forwards If-None-Match -> 304 Not Modified -> quota NOT decremented!
    let ServerFrame::QueryResult {
        result: R::GitHubSummary { summary: page2 },
        ..
    } = c.ping(query_frame(Q::FetchGitHubSummary {
        account_scope: account.clone(),
        repository: "acme/demo-repo".into(),
        query: GitHubQueryKind::PullRequests { page: 1 },
        priority: ScmRequestPriority::UserInitiated,
    }))?
    else {
        return Err("FetchGitHubSummary #2 (304) failed".into());
    };
    assert!(
        saw_if_none_match.load(Ordering::Acquire),
        "If-None-Match must be sent on wire"
    );
    assert!(
        page2.not_modified_304,
        "304 response must set not_modified_304"
    );
    let q2 = page2.quota.ok_or("missing quota snapshot on 304")?;
    assert_eq!(
        q2.remaining, 4999,
        "304 Not Modified must NOT decrement primary quota"
    );

    // ResolveWorkspaceGitRemote returns real remote (zero hardcoded org).
    let ServerFrame::QueryResult {
        result: R::WorkspaceGitRemote {
            remote: Some(remote),
            ..
        },
        ..
    } = c.ping(query_frame(Q::ResolveWorkspaceGitRemote {
        workspace_scope_id: scope_id.clone(),
    }))?
    else {
        return Err("ResolveWorkspaceGitRemote failed".into());
    };
    assert_eq!(remote.host, "github.com");
    assert_eq!(remote.owner, "acme");
    assert_eq!(remote.repo, "demo-repo");

    // FetchGitHubFailedCheckLogs returns redacted excerpt through ProdGitHubHttp.
    let ServerFrame::QueryResult {
        result:
            R::GitHubFailedCheckLogs {
                log_excerpt,
                redacted,
                ..
            },
        ..
    } = c.ping(query_frame(Q::FetchGitHubFailedCheckLogs {
        account_scope: account.clone(),
        repository: "acme/demo-repo".into(),
        run_id: SafeU64::from_u32(777),
        max_bytes: Some(4096),
    }))?
    else {
        return Err("FetchGitHubFailedCheckLogs failed".into());
    };
    assert!(redacted);
    assert!(!log_excerpt.contains("ghp_1234567890abcdef"));

    // WatchGitHubPullRequest registers watch via ProdGitHubHttp.
    let ServerFrame::CommandAck {
        result:
            A::GitHubPullRequestWatched {
                pr_number,
                watch_generation,
                ..
            },
        ..
    } = c.ping(cmd_frame(C::WatchGitHubPullRequest {
        session_id: session_id.clone(),
        account_scope: account.clone(),
        repository: "acme/demo-repo".into(),
        pr_number: SafeU64::from_u32(42),
        auto_fix_max_attempts: 2,
    }))?
    else {
        return Err("WatchGitHubPullRequest failed".into());
    };
    assert_eq!(pr_number.get(), 42);
    assert!(watch_generation.get() >= 1);

    // Fetch live worktree summary for PR creation.
    let ServerFrame::QueryResult {
        result: R::WorktreeList { worktrees, .. },
        ..
    } = c.ping(query_frame(Q::ListWorktrees {
        workspace_scope_id: scope_id.clone(),
    }))?
    else {
        return Err("ListWorktrees failed".into());
    };
    let tree = worktrees.into_iter().next().ok_or("missing worktree")?;

    // Missing receipt -> fail closed (0 HTTP calls).
    let no_receipt = c.ping(cmd_frame(C::CreateGitHubPullRequest {
        workspace_scope_id: scope_id.clone(),
        worktree_id: tree.worktree_id.clone(),
        title: "Ship B4".into(),
        body: "Summary".into(),
        base_branch: "main".into(),
        draft: false,
        host_approval_receipt_id: None,
    }))?;
    assert!(matches!(no_receipt, ServerFrame::Error { .. }));
    assert_eq!(post_pr_calls.load(Ordering::Acquire), 0);

    // Attest 1 receipt and replay it concurrently across 32 threads -> strictly 1 success!
    let resource = digest(&(
        "CreateGitHubPullRequest",
        &scope_id,
        &tree.worktree_id,
        &remote.host,
        &remote.owner,
        &remote.repo,
        &tree.branch_name,
        &tree.head_oid,
    ))?;
    let decision = digest(&(
        "CreateGitHubPullRequest",
        &scope_id,
        &tree.worktree_id,
        "Ship B4",
        "Summary",
        "main",
        false,
    ))?;
    let receipt = attest_approval(
        &mut c,
        "CreateGitHubPullRequest",
        tree.worktree_id.as_str(),
        hex_core::ContentDigest::from_bytes(resource).to_hex(),
        resource,
        decision,
    )?;

    let barrier = Arc::new(Barrier::new(32));
    let successes = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::with_capacity(32);
    let mut initial_client = Some(c);
    for idx in 0..32usize {
        let sock = daemon.sock.clone();
        let bar = Arc::clone(&barrier);
        let ok_cnt = Arc::clone(&successes);
        let ws = scope_id.clone();
        let wt = tree.worktree_id.clone();
        let rcpt = receipt.clone();
        let reused = if idx == 0 {
            initial_client.take()
        } else {
            None
        };
        threads.push(thread::spawn(move || -> Test {
            let mut cli = match reused {
                Some(existing) => existing,
                None => Client::connect(&sock, &AppKey::new(TEST_KEY))?,
            };
            bar.wait();
            let frame = cli.ping(cmd_frame(C::CreateGitHubPullRequest {
                workspace_scope_id: ws,
                worktree_id: wt,
                title: "Ship B4".into(),
                body: "Summary".into(),
                base_branch: "main".into(),
                draft: false,
                host_approval_receipt_id: Some(rcpt),
            }))?;
            if matches!(
                frame,
                ServerFrame::CommandAck {
                    result: A::GitHubPullRequestCreated { .. },
                    ..
                }
            ) {
                ok_cnt.fetch_add(1, Ordering::AcqRel);
            }
            Ok(())
        }));
    }
    for h in threads {
        h.join().map_err(|_| "pr replay thread panic")??;
    }
    assert_eq!(
        successes.load(Ordering::Acquire),
        1,
        "32x PR receipt replay must succeed strictly once"
    );
    assert_eq!(
        post_pr_calls.load(Ordering::Acquire),
        1,
        "must execute strictly 1 GitHub POST"
    );

    // Rate-limit backoff: 429 + Retry-After: 60 -> subsequent request triggers 0 outbound wire hits!
    let mut c2 = daemon.client()?;
    let hits_before_429 = wire_hits.load(Ordering::Acquire);
    let rl_resp = c2.ping(query_frame(Q::FetchGitHubSummary {
        account_scope: account.clone(),
        repository: "acme/demo-repo".into(),
        query: GitHubQueryKind::Issues { page: 1 },
        priority: ScmRequestPriority::UserInitiated,
    }))?;
    assert!(matches!(rl_resp, ServerFrame::Error { .. }));
    let hits_after_429 = wire_hits.load(Ordering::Acquire);
    assert_eq!(hits_after_429, hits_before_429 + 1);

    let backoff_resp = c2.ping(query_frame(Q::FetchGitHubSummary {
        account_scope: account,
        repository: "acme/demo-repo".into(),
        query: GitHubQueryKind::Issues { page: 1 },
        priority: ScmRequestPriority::UserInitiated,
    }))?;
    assert!(
        matches!(
            backoff_resp,
            ServerFrame::Error {
                error: hex_protocol::ProtocolError {
                    code: hex_protocol::ErrorCode::QuotaExhausted,
                    ..
                },
                ..
            }
        ),
        "rate-limited request inside backoff must return QuotaExhausted: {backoff_resp:?}"
    );
    assert_eq!(
        wire_hits.load(Ordering::Acquire),
        hits_after_429,
        "429 Retry-After backoff must emit 0 outbound requests during wait window"
    );

    // Direct verification of unified ProdGitHubHttp pipeline: BOTH If-None-Match AND
    // If-Modified-Since forwarded verbatim, verbatim upstream ETag/Link/X-RateLimit-* returned
    // (0 synthetic ETag), CRLF header injection & POST conditional headers rejected with 0 sends!
    let unified_http = prod_github_http_with_wire_override(GitHubWireOverride {
        registered_ghe: None,
        token: zeroize::Zeroizing::new("synthetic-gh-token".to_owned()),
        hop: Arc::new(move |_scope, method, path, headers, body| {
            loopback_http_wire_hop(gh_addr, method, path, headers, body)
        }),
    });
    let core_scope = hex_core::scm_worktree::AccountScope::new("github.com", "acme-bot")
        .map_err(|_| "valid account scope")?;
    let poll_ready = |req: HttpRequest| {
        let mut fut = std::pin::pin!(unified_http.send(req));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(res) => res,
            std::task::Poll::Pending => Err(ApiError::Malformed),
        }
    };
    let cond_resp = poll_ready(HttpRequest {
        scope: core_scope.clone(),
        method: "GET",
        path: "/repos/acme/demo-repo/pulls?page=1".into(),
        headers: vec![
            ("If-None-Match".into(), "\"etag-v1\"".into()),
            (
                "If-Modified-Since".into(),
                "Wed, 21 Oct 2015 07:28:00 GMT".into(),
            ),
        ],
        body: String::new(),
    })?;
    assert_eq!(cond_resp.status, 304);
    assert!(
        saw_if_modified_since.load(Ordering::Acquire),
        "unified ProdGitHubHttp must forward If-Modified-Since verbatim on the wire"
    );
    let resp_etag = cond_resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("etag"))
        .map(|(_, v)| v.as_str());
    let resp_link = cond_resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("link"))
        .map(|(_, v)| v.as_str());
    assert_eq!(resp_etag, Some("\"etag-v1\""));
    assert_eq!(
        resp_link,
        Some("<https://api.github.com/repos/acme/demo-repo/pulls?page=2>; rel=\"next\"")
    );

    // Mismatched upstream ETag on 304 MUST be rejected fail-closed by github_http.rs!
    let mismatch_304 = poll_ready(HttpRequest {
        scope: core_scope.clone(),
        method: "GET",
        path: "/repos/acme/demo-repo/pulls?page=1".into(),
        headers: vec![("If-None-Match".into(), "\"etag-mismatch\"".into())],
        body: String::new(),
    });
    assert!(
        matches!(mismatch_304, Err(ApiError::Status(403))),
        "304 ETag mismatch must fail closed via github_http.rs"
    );

    let hits_before_bad = wire_hits.load(Ordering::Acquire);
    let crlf_res = poll_ready(HttpRequest {
        scope: core_scope.clone(),
        method: "GET",
        path: "/repos/acme/demo-repo/pulls?page=1".into(),
        headers: vec![("If-Modified-Since".into(), "Wed\r\nX-Injected: 1".into())],
        body: String::new(),
    });
    assert!(matches!(crlf_res, Err(ApiError::Status(403))));
    let post_cond_res = poll_ready(HttpRequest {
        scope: core_scope,
        method: "POST",
        path: "/repos/acme/demo-repo/pulls".into(),
        headers: vec![("If-None-Match".into(), "\"etag-v1\"".into())],
        body: "{}".into(),
    });
    assert!(matches!(post_cond_res, Err(ApiError::Status(403))));
    assert_eq!(
        wire_hits.load(Ordering::Acquire),
        hits_before_bad,
        "invalid CRLF or POST conditional headers must be rejected with 0 outbound sends"
    );

    // 3d. ReviewProposedPlan single-use human approval receipt attestation + replay rejection (`INV-ADE-02`).
    set_global_autonomy(&mut c2, AutonomyTier::L3)?;
    set_session_mode(&mut c2, &session_id, SessionPermissionMode::ReadOnlyPlan)?;
    let plan_id = ProposedPlanId::new(fresh_id());
    let plan_ts = SafeU64::from_u32(2500);
    {
        let conn = Connection::open(daemon.db_path())?;
        let generation: String = conn.query_row(
            "SELECT generation FROM workspace_bindings WHERE scope=?",
            [scope_id.as_str()],
            |r| r.get(0),
        )?;
        let pending_plan = ProposedPlanCard {
            plan_id: plan_id.clone(),
            session_id: session_id.clone(),
            turn_id: Some(TurnId::new(fresh_id())),
            title: "Approve with escalation".into(),
            steps: vec![ProposedPlanStep {
                step_id: "1".into(),
                summary: "Step 1".into(),
                completed: false,
                evidence_summary: None,
            }],
            status: ProposedPlanStatus::Pending,
            revision_note: None,
            created_at_ms: plan_ts,
            updated_at_ms: plan_ts,
            workspace_scope_id: Some(scope_id.clone()),
        };
        conn.execute(
            "INSERT INTO w3_plans(plan, session, turn, epoch, generation, body) VALUES(?,?,?,?,?,?)",
            params![
                pending_plan.plan_id.as_str(),
                session_id.as_str(),
                pending_plan.turn_id.as_ref().ok_or("turn")?.as_str(),
                1i64,
                &generation,
                serde_json::to_string(&pending_plan)?
            ],
        )?;
    }
    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = c2.ping(query_frame(Q::LoadSession {
        session_id: session_id.clone(),
        since_seq: None,
        limit: Some(0),
    }))?
    else {
        return Err("LoadSession for plan review failed".into());
    };
    let s_sum = &snapshot.summary;
    let no_plan_rcpt = c2.ping(cmd_frame(C::ReviewProposedPlan {
        session_id: session_id.clone(),
        plan_id: plan_id.clone(),
        approved: true,
        revision_note: None,
        transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
        host_approval_receipt_id: None,
    }))?;
    assert!(matches!(no_plan_rcpt, ServerFrame::Error { .. }));

    let plan_res = digest(&(
        &s_sum.session_id,
        &plan_id,
        &s_sum.target,
        &s_sum.workspace,
        s_sum.permission_mode,
        plan_ts,
    ))?;
    let plan_dec = digest(&(
        "ReviewProposedPlan",
        &session_id,
        &plan_id,
        true,
        &Option::<String>::None,
        &Some(SessionPermissionMode::WorkspaceAuto),
    ))?;
    let plan_rcpt = attest_approval(
        &mut c2,
        "ReviewProposedPlan",
        plan_id.as_str(),
        plan_ts.to_string(),
        plan_res,
        plan_dec,
    )?;
    let approved_frame = c2.ping(cmd_frame(C::ReviewProposedPlan {
        session_id: session_id.clone(),
        plan_id: plan_id.clone(),
        approved: true,
        revision_note: None,
        transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
        host_approval_receipt_id: Some(plan_rcpt.clone()),
    }))?;
    assert!(matches!(
        approved_frame,
        ServerFrame::CommandAck {
            result: A::ProposedPlanReviewed { .. },
            ..
        }
    ));
    let replay_plan = c2.ping(cmd_frame(C::ReviewProposedPlan {
        session_id,
        plan_id,
        approved: true,
        revision_note: None,
        transition_to_mode: Some(SessionPermissionMode::WorkspaceAuto),
        host_approval_receipt_id: Some(plan_rcpt),
    }))?;
    assert!(
        matches!(replay_plan, ServerFrame::Error { .. }),
        "replayed plan receipt must fail closed"
    );

    stop_gh.store(true, Ordering::Release);
    gh_server.join().map_err(|_| "gh_server panic")??;
    daemon.shutdown()?;
    Ok(())
}

#[test]
fn suite3e_lockfree_post_turn_semantic_compaction_zero_db_write_lock_held() -> Test {
    let _serial = lock_shadow_test();
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir, None)?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let providers = json!([{
        "id": backend_id,
        "model": "demo-chat",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let daemon = InProcessDaemon::start_live(providers)?;
    let mut c = daemon.client()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;
    let (_scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;
    // Pin the loopback backend as background_utility_route so online semantic compaction executes against mock_llm.
    {
        let conn = Connection::open(daemon.db_path())?;
        conn.execute(
            "INSERT OR REPLACE INTO background_utility_route(singleton, backend) VALUES(1, ?)",
            [backend_id.as_str()],
        )?;
    }

    // Configure a tight working budget (> reserve 2048) so a large turn triggers post-turn automatic compaction.
    let policy_frame = c.ping(cmd_frame(C::SetContextPolicy {
        session_id: session_id.clone(),
        auto_compact_threshold_pct: Some(50),
        working_budget_tokens: Some(SafeU64::from_u32(4800)),
    }))?;
    let ServerFrame::CommandAck { .. } = policy_frame else {
        return Err(format!("SetContextPolicy failed: {policy_frame:?}").into());
    };

    let (compact_entered_tx, compact_entered_rx) = mpsc::channel::<()>();
    let (compact_release_tx, compact_release_rx) = mpsc::channel::<()>();
    let mock_llm = thread::spawn(move || -> Test {
        // Request 1: regular user turn response (large enough to exceed 50% of 4800-token budget).
        let (mut io1, _) = accept_http_json(&listener)?;
        let long_reply =
            "Verified architecture invariants and module wiring across daemon hub. ".repeat(160);
        send_sse_text(&mut io1, &long_reply, 2600)?;

        // Request 2: online semantic compaction call triggered by completion.rs -> TurnHost::automatic_compact.
        let (mut io2, _) = accept_http_json(&listener)?;
        let _ = compact_entered_tx.send(());
        let _ = compact_release_rx.recv_timeout(Duration::from_secs(5));
        let summary_json = json!({
            "goal": "Wire ADE P0 daemon hub",
            "approved_plan_ref": "",
            "architecture_decisions": ["Use lock-free automatic_with_kernel outside SQLite write tx"],
            "touched_files": ["crates/hex-daemon/src/transport/wire/context/host.rs"],
            "verified_tests": ["suite3e_lockfree_post_turn_semantic_compaction_zero_db_write_lock_held"],
            "open_issues": ["None"]
        })
        .to_string();
        send_sse_text(&mut io2, &summary_json, 180)?;
        Ok(())
    });

    let send_frame = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: "Summarize the full daemon wiring status in detail.".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?;
    let ServerFrame::CommandAck {
        result: A::MessageAccepted { .. },
        ..
    } = send_frame
    else {
        return Err(format!("SendMessage for compaction failed: {send_frame:?}").into());
    };

    // Wait until the post-turn semantic compaction HTTP request is actively in-flight.
    compact_entered_rx
        .recv_timeout(Duration::from_secs(8))
        .map_err(|_| "compaction LLM request did not fire after turn completion")?;

    // While compaction LLM HTTP is blocked, execute a real SQLite write RPC -> MUST NOT block!
    let t0 = Instant::now();
    let concurrent_write = c.ping(cmd_frame(C::SetContextPolicy {
        session_id: session_id.clone(),
        auto_compact_threshold_pct: Some(55),
        working_budget_tokens: Some(SafeU64::from_u32(4800)),
    }))?;
    assert!(matches!(concurrent_write, ServerFrame::CommandAck { .. }));
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "SQLite write must not block during external semantic compaction HTTP call"
    );

    let _ = compact_release_tx.send(());
    mock_llm.join().map_err(|_| "mock_llm panic")??;
    wait_for_turn_idle(&mut c, &session_id)?;

    // Wait briefly for the post-compaction CAS commit and verify 6-field JSON landed in context_summaries.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stored_summary: Option<String> = None;
    while Instant::now() < deadline {
        let conn = Connection::open(daemon.db_path())?;
        if let Ok(body) = conn.query_row::<String, _, _>(
            "SELECT body FROM context_summaries WHERE session=? ORDER BY through_seq DESC LIMIT 1",
            [session_id.as_str()],
            |r| r.get(0),
        ) {
            stored_summary = Some(body);
            break;
        }
        wait_ms(25);
    }
    let summary_text =
        stored_summary.ok_or("expected semantic compaction summary in context_summaries")?;
    assert!(summary_text.contains("\"goal\":\"Wire ADE P0 daemon hub\""));

    daemon.shutdown()?;
    Ok(())
}

// ===========================================================================
// Suite 4: Full 16-Cell 4x4 ForkSession Permission Matrix (`INV-ADE-01`)
// ===========================================================================

#[test]
fn suite4_full_16_cell_fork_permission_matrix_and_fail_closed_ancestors() -> Test {
    let _serial = lock_shadow_test();
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir, None)?;
    let canonical_ws = ws_dir.canonicalize()?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let providers = json!([{
        "id": backend_id,
        "model": "demo-chat",
        "api": "chat",
        "address": listener.local_addr()?,
        "composer": true
    }]);
    let daemon = InProcessDaemon::start_live(providers)?;
    let mut c = daemon.client()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;
    set_global_autonomy(&mut c, AutonomyTier::L3)?;

    let modes = [
        SessionPermissionMode::ReadOnlyPlan,
        SessionPermissionMode::ControlledApproval,
        SessionPermissionMode::WorkspaceAuto,
        SessionPermissionMode::FullAutonomy,
    ];

    // 4a. Exhaustive 16-cell (4 parent x 4 child) ForkSession matrix across terminal.rs & files.rs.
    let mut cell_idx = 0usize;
    for &parent_mode in &modes {
        for &child_mode in &modes {
            cell_idx += 1;
            let (scope_id, parent_id) =
                bind_workspace_and_create_session(&mut c, &ws_dir, bot_id.clone())?;
            set_session_mode(&mut c, &parent_id, parent_mode)?;

            let fork_frame = c.ping(cmd_frame(C::ForkSession {
                command_id: CommandId::new(fresh_id()),
                source_session_id: parent_id.clone(),
                up_to_seq: SafeU64::ZERO,
                title: Some(format!("fork {parent_mode:?} {child_mode:?}")),
            }))?;
            let ServerFrame::CommandAck {
                result:
                    A::SessionForked {
                        session: child_session,
                        ..
                    },
                ..
            } = fork_frame
            else {
                return Err(format!("ForkSession failed: {fork_frame:?}").into());
            };
            let child_id = child_session.session_id;
            // Attempt child mode change (including escalation attempts when parent is stricter).
            set_session_mode(&mut c, &child_id, child_mode)?;

            let expected_readonly = parent_mode == SessionPermissionMode::ReadOnlyPlan
                || child_mode == SessionPermissionMode::ReadOnlyPlan;

            // Check 1: w3_work/files.rs 3-phase chunked write (Begin + Append + Commit).
            let payload_bytes = b"hello";
            let payload_sha =
                hex_protocol::Sha256Hex::new(hex_core::sha256(payload_bytes).to_hex());
            let begin_frame = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
                session_id: child_id.clone(),
                workspace_scope_id: scope_id.clone(),
                rel_path: format!("matrix_{cell_idx}.txt"),
                total_bytes: SafeU64::from_u32(payload_bytes.len() as u32),
                expected_sha256: None,
            }))?;
            if expected_readonly {
                assert!(
                    matches!(begin_frame, ServerFrame::Error { .. }),
                    "files.rs must deny ({parent_mode:?}, {child_mode:?})"
                );
            } else if let ServerFrame::CommandAck {
                result: A::WorkspaceFileWriteBegun { upload_id, .. },
                ..
            } = begin_frame
            {
                let append_frame = c.ping(cmd_frame(C::AppendWorkspaceFileChunk {
                    session_id: child_id.clone(),
                    upload_id: upload_id.clone(),
                    offset_bytes: SafeU64::ZERO,
                    chunk_base64: "aGVsbG8=".into(),
                }))?;
                assert!(
                    matches!(append_frame, ServerFrame::CommandAck { .. }),
                    "files.rs append must allow ({parent_mode:?}, {child_mode:?}): {append_frame:?}"
                );
                let commit_frame = c.ping(cmd_frame(C::CommitWorkspaceFileWrite {
                    session_id: child_id.clone(),
                    upload_id,
                    expected_sha256: None,
                    content_sha256: payload_sha,
                }))?;
                assert!(
                    matches!(
                        commit_frame,
                        ServerFrame::CommandAck {
                            result: A::WorkspaceFileWriteCommitted { .. },
                            ..
                        }
                    ),
                    "files.rs commit must allow ({parent_mode:?}, {child_mode:?}): {commit_frame:?}"
                );
            } else {
                return Err(format!(
                    "files.rs must allow ({parent_mode:?}, {child_mode:?}): {begin_frame:?}"
                )
                .into());
            }

            // Check 2: terminal.rs StartManagedProcess.
            let proc_frame = c.ping(cmd_frame(C::StartManagedProcess {
                session_id: child_id.clone(),
                workspace_scope_id: scope_id.clone(),
                command: "echo ok && sleep 1".into(),
                ready_pattern: Some("ok".into()),
                port_hint: None,
                cwd_rel: None,
            }))?;
            if expected_readonly {
                assert!(
                    matches!(proc_frame, ServerFrame::Error { .. }),
                    "terminal.rs must deny ({parent_mode:?}, {child_mode:?})"
                );
            } else if let ServerFrame::CommandAck {
                result: A::ManagedProcessStarted { process, .. },
                ..
            } = proc_frame
            {
                let _ = c.ping(cmd_frame(C::StopManagedProcess {
                    session_id: child_id.clone(),
                    proc_id: process.proc_id,
                }));
            } else {
                return Err(format!(
                    "terminal.rs unexpected frame for ({parent_mode:?}, {child_mode:?})"
                )
                .into());
            }

            // Check 3: Post-fork parent downgrade immediately restricts previously-allowed child!
            if !expected_readonly {
                set_session_mode(&mut c, &parent_id, SessionPermissionMode::ReadOnlyPlan)?;
                let downgraded = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
                    session_id: child_id.clone(),
                    workspace_scope_id: scope_id.clone(),
                    rel_path: "matrix.txt".into(),
                    total_bytes: SafeU64::from_u32(4),
                    expected_sha256: None,
                }))?;
                assert!(
                    matches!(downgraded, ServerFrame::Error { .. }),
                    "parent downgrade after fork must immediately block child write"
                );
            }
        }
    }

    // 4b. DirectLlm (tools/mod.rs) enforces parent ReadOnlyPlan ceiling even if child requests FullAutonomy!
    let (_scope_id, ro_parent) =
        bind_workspace_and_create_session(&mut c, &ws_dir, bot_id.clone())?;
    set_session_mode(&mut c, &ro_parent, SessionPermissionMode::ReadOnlyPlan)?;
    let ServerFrame::CommandAck {
        result: A::SessionForked {
            session: child_session,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::ForkSession {
        command_id: CommandId::new(fresh_id()),
        source_session_id: ro_parent,
        up_to_seq: SafeU64::ZERO,
        title: Some("ro-child-directllm".into()),
    }))?
    else {
        return Err("ForkSession for DirectLlm failed".into());
    };
    let ro_child = child_session.session_id;
    set_session_mode(&mut c, &ro_child, SessionPermissionMode::FullAutonomy)?;

    let mock_ro = thread::spawn(move || -> Test<String> {
        let (mut io, _) = accept_http_json(&listener)?;
        send_sse_tool_call(
            &mut io,
            "call-ro-patch",
            "apply_patch",
            &json!({ "op": "create", "rel_path": "escaped.txt", "content": "nope\n" }),
            30,
        )?;
        let (mut io2, req2) = accept_http_json(&listener)?;
        let tool_reply = req2.to_string();
        send_sse_text(&mut io2, "Denied as expected.", 50)?;
        Ok(tool_reply)
    });

    let ServerFrame::CommandAck {
        result: A::MessageAccepted { .. },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: ro_child.clone(),
        text: "Try creating escaped.txt".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage ro_child failed".into());
    };
    wait_for_turn_idle(&mut c, &ro_child)?;
    let tool_payload = mock_ro.join().map_err(|_| "mock_ro panic")??;
    assert!(
        tool_payload.contains("Denied by read-only autonomy policy"),
        "DirectLlm must enforce ancestor ReadOnlyPlan: {tool_payload}"
    );
    assert!(
        !canonical_ws.join("escaped.txt").exists(),
        "0 writes must occur when parent is ReadOnlyPlan"
    );

    // 4c. 3-level grandparent chain, cycle, and missing/deleted ancestor fail closed to ReadOnlyPlan!
    let (scope_edge, gp_id) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id.clone())?;
    set_session_mode(&mut c, &gp_id, SessionPermissionMode::ReadOnlyPlan)?;
    let ServerFrame::CommandAck {
        result: A::SessionForked { session: mid, .. },
        ..
    } = c.ping(cmd_frame(C::ForkSession {
        command_id: CommandId::new(fresh_id()),
        source_session_id: gp_id,
        up_to_seq: SafeU64::ZERO,
        title: Some("mid".into()),
    }))?
    else {
        return Err("Fork mid failed".into());
    };
    set_session_mode(&mut c, &mid.session_id, SessionPermissionMode::FullAutonomy)?;
    let ServerFrame::CommandAck {
        result: A::SessionForked { session: leaf, .. },
        ..
    } = c.ping(cmd_frame(C::ForkSession {
        command_id: CommandId::new(fresh_id()),
        source_session_id: mid.session_id.clone(),
        up_to_seq: SafeU64::ZERO,
        title: Some("leaf".into()),
    }))?
    else {
        return Err("Fork leaf failed".into());
    };
    set_session_mode(
        &mut c,
        &leaf.session_id,
        SessionPermissionMode::FullAutonomy,
    )?;
    let gp_denied = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
        session_id: leaf.session_id.clone(),
        workspace_scope_id: scope_edge.clone(),
        rel_path: "gp.txt".into(),
        total_bytes: SafeU64::from_u32(4),
        expected_sha256: None,
    }))?;
    assert!(
        matches!(gp_denied, ServerFrame::Error { .. }),
        "3-level grandparent ReadOnlyPlan must deny leaf"
    );

    // Inject cycle (A -> B -> A) and missing ancestor (D -> missing) directly in DB and verify fail-closed!
    let (scope_cyc, cyc_a) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id.clone())?;
    set_session_mode(&mut c, &cyc_a, SessionPermissionMode::FullAutonomy)?;
    let ServerFrame::CommandAck {
        result: A::SessionForked { session: cyc_b, .. },
        ..
    } = c.ping(cmd_frame(C::ForkSession {
        command_id: CommandId::new(fresh_id()),
        source_session_id: cyc_a.clone(),
        up_to_seq: SafeU64::ZERO,
        title: Some("cyc-b".into()),
    }))?
    else {
        return Err("Fork cyc_b failed".into());
    };
    set_session_mode(
        &mut c,
        &cyc_b.session_id,
        SessionPermissionMode::FullAutonomy,
    )?;
    let (_scope_miss, missing_child) = bind_workspace_and_create_session(&mut c, &ws_dir, bot_id)?;
    set_session_mode(&mut c, &missing_child, SessionPermissionMode::FullAutonomy)?;
    {
        let conn = Connection::open(daemon.db_path())?;
        let mut s_a: SessionSummary = serde_json::from_str(&conn.query_row::<String, _, _>(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?",
            [cyc_a.as_str()],
            |r| r.get(0),
        )?)?;
        s_a.parent_session_id = Some(cyc_b.session_id.clone());
        conn.execute(
            "UPDATE wire_records SET body=? WHERE kind='SessionSummary' AND id=?",
            params![serde_json::to_string(&s_a)?, cyc_a.as_str()],
        )?;

        let mut s_miss: SessionSummary = serde_json::from_str(&conn.query_row::<String, _, _>(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?",
            [missing_child.as_str()],
            |r| r.get(0),
        )?)?;
        s_miss.parent_session_id = Some(SessionId::new(fresh_id()));
        conn.execute(
            "UPDATE wire_records SET body=? WHERE kind='SessionSummary' AND id=?",
            params![serde_json::to_string(&s_miss)?, missing_child.as_str()],
        )?;
    }

    let cyc_res = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
        session_id: cyc_a,
        workspace_scope_id: scope_cyc.clone(),
        rel_path: "cyc.txt".into(),
        total_bytes: SafeU64::from_u32(4),
        expected_sha256: None,
    }))?;
    assert!(
        matches!(cyc_res, ServerFrame::Error { .. }),
        "cycle must fail closed to ReadOnlyPlan"
    );

    let miss_res = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
        session_id: missing_child.clone(),
        workspace_scope_id: scope_cyc.clone(),
        rel_path: "miss.txt".into(),
        total_bytes: SafeU64::from_u32(4),
        expected_sha256: None,
    }))?;
    assert!(
        matches!(miss_res, ServerFrame::Error { .. }),
        "missing ancestor must fail closed to ReadOnlyPlan"
    );

    // Verify ADE MCP server also rejects hex_proc_start on missing-ancestor child!
    let generation: String = Connection::open(daemon.db_path())?.query_row(
        "SELECT generation FROM workspace_bindings WHERE scope=?",
        [scope_cyc.as_str()],
        |r| r.get(0),
    )?;
    let run_root = daemon.run_root.clone();
    let _keep_tmp = daemon.shutdown_keep_tmp()?;
    let store = upgrade::open(&run_root, &upgrade::System)?;
    let mcp_srv = AdeMcpServer::new(
        store,
        AdeMcpSessionBinding {
            session_id: missing_child,
            workspace_scope_id: scope_cyc,
            generation,
            workspace_path: canonical_ws,
        },
        Arc::new(ManagedProcHost::default()),
        Arc::new(AdeBrowserGateway::new(None)),
    )?;
    let mcp_denied: Value = serde_json::from_str(
        &mcp_srv
            .handle_jsonrpc_line(
                &json!({
                    "jsonrpc": "2.0", "id": 99, "method": "tools/call",
                    "params": {
                        "_meta": { "auth_token": mcp_srv.auth_token() },
                        "name": TOOL_HEX_PROC_START,
                        "arguments": { "command": "echo should-not-run" }
                    }
                })
                .to_string(),
            )
            .ok_or("missing response")?,
    )?;
    assert_eq!(
        mcp_denied["error"]["code"], -32003,
        "ADE MCP must enforce missing-ancestor ReadOnlyPlan"
    );

    Ok(())
}

// ===========================================================================
// Suite 5: Upgrade Snapshot File I/O Strictly Outside db.write + Explicit
// PRAGMA wal_checkpoint(TRUNCATE) Handling (`INV-ADE-19`)
// ===========================================================================

#[test]
fn suite5_upgrade_snapshot_outside_db_write_integrity_and_wal_busy_fail_closed() -> Test {
    let tmp = tempfile::tempdir_in("/tmp")?;
    let run_root = tmp.path().join("v2/run");
    fs::create_dir_all(&run_root)?;
    fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
    let store = upgrade::open(&run_root, &upgrade::System)?;
    let db_path = tmp.path().join("v2/db/main.sqlite");

    // Seed initial committed row via Store's real db.write transaction.
    register_github_account_scope(
        &store,
        ScmAccountScope {
            host: "github.com".into(),
            account_id: "upgrade-seed".into(),
        },
        "acme/seed-repo".into(),
    )?;

    // 5a. Concurrent SQLite writes alongside prepare_app_update_restart do not deadlock or corrupt snapshot!
    let writer_store = store.clone();
    let writer_stop = Arc::new(AtomicBool::new(false));
    let writer_stop_bg = Arc::clone(&writer_stop);
    let writer_count = Arc::new(AtomicUsize::new(0));
    let writer_count_bg = Arc::clone(&writer_count);
    let writer = thread::spawn(move || -> Test {
        for idx in 0..40usize {
            if writer_stop_bg.load(Ordering::Acquire) {
                break;
            }
            register_github_account_scope(
                &writer_store,
                ScmAccountScope {
                    host: "github.com".into(),
                    account_id: format!("concurrent-{idx}"),
                },
                format!("acme/concurrent-{idx}"),
            )?;
            writer_count_bg.fetch_add(1, Ordering::AcqRel);
            wait_ms(2);
        }
        Ok(())
    });

    // Wait briefly so concurrent writer is actively writing while snapshot runs.
    wait_ms(10);
    let summary = upgrade::prepare_app_update_restart(&store, "2.1.0", u64::MAX)?;
    writer_stop.store(true, Ordering::Release);
    writer.join().map_err(|_| "concurrent writer panicked")??;
    assert!(summary.verified);
    assert!(writer_count.load(Ordering::Acquire) > 0);

    // Find created snapshot DB and verify PRAGMA integrity_check == "ok" + committed seed row!
    let snaps_dir = tmp.path().join("v2/snapshots");
    let mut snap_dbs = Vec::new();
    for entry in fs::read_dir(&snaps_dir)? {
        let p = entry?.path().join("main.sqlite");
        if p.is_file() {
            snap_dbs.push(p);
        }
    }
    assert!(
        !snap_dbs.is_empty(),
        "prepare_app_update_restart must publish verified snapshot main.sqlite"
    );
    let snap_conn = Connection::open(&snap_dbs[0])?;
    let integrity: String = snap_conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
    assert_eq!(
        integrity, "ok",
        "snapshot DB must pass PRAGMA integrity_check"
    );
    let seed_val: String = snap_conn.query_row(
        "SELECT body FROM wire_records WHERE kind='GitHubAccountScope' AND id='github.com:upgrade-seed:acme/seed-repo'",
        [],
        |r| r.get(0),
    )?;
    assert!(seed_val.contains("acme/seed-repo"));
    drop(snap_conn);

    // 5b. Active reader holding WAL busy MUST surface an explicit error (NEVER silently ignored)!
    let reader = Connection::open(&db_path)?;
    reader.execute_batch("BEGIN DEFERRED;")?;
    let _cnt: i64 = reader.query_row("SELECT count(*) FROM wire_records", [], |r| r.get(0))?;

    // Write a new WAL frame while `reader` holds the older read snapshot so TRUNCATE sees busy != 0!
    register_github_account_scope(
        &store,
        ScmAccountScope {
            host: "github.com".into(),
            account_id: "wal-dirty".into(),
        },
        "acme/wal-dirty".into(),
    )?;

    let busy_res = upgrade::prepare_app_update_restart(&store, "2.2.0", u64::MAX);
    assert!(
        matches!(busy_res, Err(hex_daemon::Error::Stale)),
        "WAL checkpoint contention must surface explicit Error::Stale, got {busy_res:?}"
    );

    // Release reader snapshot -> retry succeeds cleanly with PRAGMA integrity_check == "ok"!
    reader.execute_batch("COMMIT;")?;
    drop(reader);
    let clean_summary = upgrade::prepare_app_update_restart(&store, "2.2.0", u64::MAX)?;
    assert!(clean_summary.verified);

    // 5c. Honest online vs stopped-daemon handoff separation + independent on-disk SHA-256
    // verification + 1-byte snapshot tamper negative test (`INV-ADE-19`).
    let snap_dir = snap_dbs[0]
        .parent()
        .ok_or("snapshot dir parent")?
        .to_path_buf();
    let online_handoff = upgrade::verify_snapshot_handoff(&snap_dir, false, u64::MAX)?;
    assert_eq!(
        online_handoff,
        Err(hex_core::upgrade_recovery::SnapshotPrecheckError::OldDaemonStillRunning),
        "online verification (old_daemon_stopped == false) MUST refuse stopped-daemon handoff proof"
    );
    let stopped_handoff = upgrade::verify_snapshot_handoff(&snap_dir, true, u64::MAX)?;
    let proof = stopped_handoff.map_err(|e| format!("expected stopped handoff proof: {e}"))?;
    assert_eq!(
        Some(proof.main_sha256().to_hex()),
        summary.main_sha256.as_ref().map(|h| h.as_str().to_owned()),
        "independent on-disk SHA-256 must match online snapshot summary digest"
    );

    // Tamper 1 byte of the snapshot main.sqlite -> independent on-disk SHA-256 MUST fail closed!
    let mut raw_db = fs::read(&snap_dbs[0])?;
    assert!(!raw_db.is_empty());
    let idx = raw_db.len() - 1;
    raw_db[idx] ^= 0x01;
    fs::write(&snap_dbs[0], &raw_db)?;
    let tampered = upgrade::verify_snapshot_handoff(&snap_dir, true, u64::MAX)?;
    assert!(
        matches!(
            tampered,
            Err(hex_core::upgrade_recovery::SnapshotPrecheckError::MainDigestMismatch { .. })
        ),
        "1-byte snapshot tamper MUST fail closed with MainDigestMismatch, got {tampered:?}"
    );
    Ok(())
}
