//! B4c Offline End-to-End Integration Suite (`ADE-P0-BROWSER-DEV-EGRESS`).
//!
//! Exercises the DEFAULT production `ResourcesBrowserAdeAdapter` (NO `with_ade_browser`
//! bypass!) backed by `Resources::browser`'s isolated dev-egress pool:
//!   - Real local HTTP + WebSocket server started via `C::StartManagedProcess`
//!   - Live per-session `DevProxy` (`127.0.0.1:0`) enforcing `DevEgress`
//!   - Offline `DevCdpTransport` routing every HTTP fetch through `127.0.0.1:<proxy_port>`
//!   - Real read-only CDP DOM/AXTree `<= 12 KiB` snapshot + epoch-pinned `click_ref`/`type_ref`
//!   - Redacted diagnostics (Console + `Runtime.exceptionThrown` + HTTP 500)
//!   - DirectLlm <-> ADE MCP decision parity & cross-session denial
//!   - Unregistered port, `DevGrant::Control`, `169.254.169.254`, `10.0.0.1`, `example.com`,
//!     and `302` redirects to all of them hard-rejected with `0 B` reaching sentinels
//!   - Live WebSocket abort + immediate `ECONNREFUSED` on `DeleteSession` and `UnbindWorkspace`.

use hex_browser::{BrowserError, DevCdpTransport, MAX_DOM_SNAPSHOT_BYTES};
use hex_daemon::{
    auth::AppKey,
    mcp::ade_server::{AdeBrowserGateway, BrowserInvokeRequest},
    pty::proc_host::ManagedProcHost,
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    AppSettingsPatch, ApprovalReceiptId, AutonomyTier, ClientFrame, CommandRequest as C,
    CommandResponse as A, QueryRequest as Q, QueryResponse as R, ServerFrame, SessionId,
    SessionPermissionMode, SessionTarget, WorkspaceScopeId,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const TEST_KEY: [u8; 32] = [0x4C; 32];
const CANARY_BEARER: &str = "sk-live-canary-9876543210abcdef";
const CANARY_COOKIE: &str = "canary_cookie_secret_999";
const CANARY_QUERY: &str = "canary_query_secret_777";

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
        return Err(format!("git {:?} failed", args).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn init_git_repo(dir: &Path) -> Test {
    fs::create_dir_all(dir)?;
    run_git(dir, &["init", "-q", "-b", "main"])?;
    fs::write(dir.join("README.md"), "b4c e2e fixture\n")?;
    run_git(dir, &["add", "README.md"])?;
    run_git(dir, &["commit", "-qm", "initial"])?;
    Ok(())
}

static IN_PROCESS_DAEMON_LOCK: Mutex<()> = Mutex::new(());

struct InProcessDaemon {
    _tmp: tempfile::TempDir,
    data_root: PathBuf,
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
    _serial: Option<std::sync::MutexGuard<'static, ()>>,
}

impl InProcessDaemon {
    fn start(services: HostServices) -> Test<Self> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        Self::start_at(tmp, data_root, run_root, services)
    }

    fn start_concurrent(services: HostServices) -> Test<Self> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = tmp.path().join("v2");
        let run_root = data_root.join("run");
        Self::start_inner(tmp, data_root, run_root, services, None)
    }

    fn start_at(
        tmp: tempfile::TempDir,
        data_root: PathBuf,
        run_root: PathBuf,
        services: HostServices,
    ) -> Test<Self> {
        let serial = IN_PROCESS_DAEMON_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        Self::start_inner(tmp, data_root, run_root, services, Some(serial))
    }

    fn start_inner(
        tmp: tempfile::TempDir,
        data_root: PathBuf,
        run_root: PathBuf,
        services: HostServices,
        serial: Option<std::sync::MutexGuard<'static, ()>>,
    ) -> Test<Self> {
        fs::create_dir_all(&run_root)?;
        fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))?;
        let sock = run_root.join("daemon.sock");
        let run_bg = run_root.clone();
        let handle = thread::spawn(move || serve_host(&run_bg, TEST_KEY, services));
        let daemon = Self {
            _tmp: tmp,
            data_root,
            sock,
            handle: Some(handle),
            _serial: serial,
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

    fn shutdown(mut self) -> Test {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok(())
    }
}

impl Drop for InProcessDaemon {
    fn drop(&mut self) {
        if self.handle.is_some() {
            if let Ok(mut c) = self.client() {
                let _ = c.request(&Request::Shutdown);
            }
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }
}

struct TestChildGuard(Option<std::process::Child>);

impl TestChildGuard {
    fn spawn(child: std::process::Child) -> Self {
        Self(Some(child))
    }

    fn pid(&self) -> Option<i32> {
        self.0.as_ref().and_then(|c| i32::try_from(c.id()).ok())
    }
}

impl Drop for TestChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn uds_rpc(sock: &Path, req: &Value) -> Test<Value> {
    let mut stream = UnixStream::connect(sock)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let line = format!("{}\n", serde_json::to_string(req)?);
    stream.write_all(line.as_bytes())?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader.read_line(&mut resp)?;
    Ok(serde_json::from_str(&resp)?)
}

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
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
        return Err(format!("attestation failed for {kind}").into());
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
    if settings.default_autonomy_tier == tier {
        return Ok(());
    }
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(tier),
        ..Default::default()
    };
    let res = digest(&settings)?;
    let receipt = Some(attest_approval(
        c,
        "UpdateAppSettings",
        "global_app_settings",
        hex_core::ContentDigest::from_bytes(res).to_hex(),
        res,
        digest(&("UpdateAppSettings", &patch))?,
    )?);
    match c.ping(cmd_frame(C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: receipt,
    }))? {
        ServerFrame::CommandAck {
            result: A::AppSettingsUpdated { .. },
            ..
        } => Ok(()),
        other => Err(format!("UpdateAppSettings failed: {other:?}").into()),
    }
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
    let receipt = Some(attest_approval(
        c,
        "SetSessionPermissionMode",
        session_id.as_str(),
        s.updated_at_ms.get().to_string(),
        digest(&(session_id, &s.target, &s.workspace, s.permission_mode))?,
        digest(&("SetSessionPermissionMode", session_id, mode))?,
    )?);
    match c.ping(cmd_frame(C::SetSessionPermissionMode {
        session_id: session_id.clone(),
        mode,
        host_approval_receipt_id: receipt,
    }))? {
        ServerFrame::CommandAck {
            result: A::SessionPermissionModeUpdated { .. },
            ..
        } => Ok(()),
        other => Err(format!("SetSessionPermissionMode failed: {other:?}").into()),
    }
}

fn bind_workspace_and_create_session(
    c: &mut Client,
    ws_dir: &Path,
) -> Test<(WorkspaceScopeId, SessionId)> {
    let ServerFrame::QueryResult {
        result: R::BotList { bots },
        ..
    } = c.ping(query_frame(Q::ListBots))?
    else {
        return Err("ListBots failed".into());
    };
    let bot_id = bots.into_iter().next().ok_or("no bot")?.bot_id;
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws_dir.to_str().ok_or("ws utf8")?.to_owned(),
    }))?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let scope_id = scope.scope_id().ok_or("scope id")?.clone();
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: Some("B4c Dev Egress".into()),
        is_instant: false,
    }))?
    else {
        return Err("CreateSession failed".into());
    };
    set_global_autonomy(c, AutonomyTier::L3)?;
    set_session_mode(c, &session.session_id, SessionPermissionMode::WorkspaceAuto)?;
    Ok((scope_id, session.session_id))
}

struct Sentinel {
    port: u16,
    bytes: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Sentinel {
    fn start() -> Test<Self> {
        let l = TcpListener::bind("127.0.0.1:0")?;
        let port = l.local_addr()?.port();
        l.set_nonblocking(true)?;
        let bytes = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (b, st) = (Arc::clone(&bytes), Arc::clone(&stop));
        let handle = thread::spawn(move || {
            while !st.load(Ordering::Acquire) {
                if let Ok((mut s, _)) = l.accept() {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                    let mut buf = [0u8; 2048];
                    if let Ok(n) = s.read(&mut buf) {
                        b.fetch_add(n, Ordering::AcqRel);
                    }
                    let _ = s.shutdown(Shutdown::Both);
                } else {
                    wait_ms(5);
                }
            }
        });
        Ok(Self {
            port,
            bytes,
            stop,
            handle: Some(handle),
        })
    }

    fn received_bytes(&self) -> usize {
        self.bytes.load(Ordering::Acquire)
    }
}

impl Drop for Sentinel {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[derive(Default)]
struct DriverTelemetry {
    proxy_ports: Mutex<Vec<u16>>,
    bypass_sw_seen: AtomicBool,
    runtime_eval_count: AtomicUsize,
    mouse_clicks: Mutex<Vec<(f64, f64)>>,
}

struct HistoryPage {
    id: i64,
    url: String,
    title: String,
    body: String,
}

/// Real offline `DevCdpTransport` routing EVERY HTTP fetch through the live
/// `DevProxy` TCP socket (`127.0.0.1:<proxy_port>`), parsing fetched HTML into
/// real AXTree/DOM/BoxModel responses, mutating DOM on real Input events, and
/// emitting real Console / `Runtime.exceptionThrown` / HTTP 500 Network events.
struct ProxyBackedOfflineCdp {
    proxy_port: u16,
    telemetry: Arc<DriverTelemetry>,
    queue: VecDeque<Value>,
    history: Vec<HistoryPage>,
    current_idx: usize,
    next_hist_id: i64,
    loader_seq: u64,
    clicks: u64,
    page2_clicks: u64,
    input_value: String,
    focused_backend_id: Option<u64>,
}

type ProxyHttpResp = (u16, Vec<(String, String)>, String);

impl ProxyBackedOfflineCdp {
    fn new(proxy_port: u16, telemetry: Arc<DriverTelemetry>) -> Self {
        Self {
            proxy_port,
            telemetry,
            queue: VecDeque::new(),
            history: vec![HistoryPage {
                id: 1,
                url: "about:blank".into(),
                title: String::new(),
                body: String::new(),
            }],
            current_idx: 0,
            next_hist_id: 2,
            loader_seq: 1,
            clicks: 0,
            page2_clicks: 0,
            input_value: String::new(),
            focused_backend_id: None,
        }
    }

    fn event(&mut self, method: &str, params: Value) {
        self.queue
            .push_back(json!({"sessionId": "dev-cdp", "method": method, "params": params}));
    }

    fn http_via_proxy(&self, target_url: &str) -> std::result::Result<ProxyHttpResp, BrowserError> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.proxy_port))
            .map_err(|_| BrowserError::Disconnected)?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
        let host = target_url.split_once("://").map_or("127.0.0.1", |(_, r)| {
            r.split(['/', '?']).next().unwrap_or("127.0.0.1")
        });
        let req = format!("GET {target_url} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
        stream
            .write_all(req.as_bytes())
            .map_err(|_| BrowserError::Disconnected)?;
        let mut raw = String::new();
        let _ = stream.read_to_string(&mut raw);
        let (head, body) = raw.split_once("\r\n\r\n").ok_or(BrowserError::Protocol)?;
        let mut lines = head.split("\r\n");
        let status_line = lines.next().ok_or(BrowserError::Protocol)?;
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or(BrowserError::Protocol)?;
        let mut headers = Vec::new();
        for l in lines {
            if let Some((k, v)) = l.split_once(':') {
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
            }
        }
        Ok((status, headers, body.to_owned()))
    }

    fn fetch_following_via_proxy(
        &self,
        initial_url: &str,
    ) -> std::result::Result<(u16, String, String), BrowserError> {
        let mut url = initial_url.to_owned();
        for _ in 0..4 {
            let (status, headers, body) = self.http_via_proxy(&url)?;
            if (300..400).contains(&status) {
                let loc = headers
                    .iter()
                    .find(|(k, _)| k == "location")
                    .map(|(_, v)| v.clone())
                    .ok_or(BrowserError::Protocol)?;
                url = loc;
                continue;
            }
            return Ok((status, url, body));
        }
        Err(BrowserError::Denied)
    }

    fn extract_title(html: &str) -> String {
        html.split_once("<title>")
            .and_then(|(_, rest)| rest.split_once("</title>"))
            .map_or_else(|| "Untitled".to_owned(), |(t, _)| t.to_owned())
    }
}

impl DevCdpTransport for ProxyBackedOfflineCdp {
    fn send(&mut self, mut packet: Value) -> std::result::Result<(), BrowserError> {
        let method = packet["method"]
            .as_str()
            .ok_or(BrowserError::Protocol)?
            .to_owned();
        if method == "Runtime.evaluate" {
            self.telemetry
                .runtime_eval_count
                .fetch_add(1, Ordering::AcqRel);
            return Err(BrowserError::Denied);
        }
        let params = packet["params"].clone();
        let result = match method.as_str() {
            "Browser.setDownloadBehavior" if params == json!({"behavior":"deny"}) => json!({}),
            "Target.getTargets" => json!({
                "targetInfos": [{"type":"page","targetId":"p1","attached":false,"url":"about:blank"}]
            }),
            "Target.attachToTarget" => json!({"sessionId":"dev-cdp"}),
            "Network.setBypassServiceWorker" => {
                if params["bypass"] == true {
                    self.telemetry.bypass_sw_seen.store(true, Ordering::Release);
                }
                json!({})
            }
            "Page.enable"
            | "DOM.enable"
            | "Runtime.enable"
            | "Log.enable"
            | "Network.enable"
            | "Page.setLifecycleEventsEnabled"
            | "Emulation.setDeviceMetricsOverride" => json!({}),
            "Page.getFrameTree" => {
                let cur = &self.history[self.current_idx];
                json!({
                    "frameTree": {
                        "frame": {
                            "id": "main",
                            "loaderId": format!("L{}", self.loader_seq),
                            "url": cur.url
                        }
                    }
                })
            }
            "Page.getNavigationHistory" => {
                let entries: Vec<Value> = self
                    .history
                    .iter()
                    .map(|h| json!({"id": h.id, "url": h.url, "title": h.title}))
                    .collect();
                json!({"currentIndex": self.current_idx, "entries": entries})
            }
            "DOM.getDocument" => json!({"root": {"nodeId": 1}}),
            "Accessibility.getFullAXTree" => {
                let cur = &self.history[self.current_idx];
                let nodes = if cur.body.contains("ADE Page Two") {
                    vec![
                        json!({"backendDOMNodeId": 201, "ignored": false, "role": {"value": "heading"}, "name": {"value": "ADE Page Two"}}),
                        json!({"backendDOMNodeId": 202, "ignored": false, "role": {"value": "button"}, "name": {"value": "Back Link"}, "properties": [{"name":"clickable","value":{"value":true}}]}),
                        json!({"backendDOMNodeId": 203, "ignored": false, "role": {"value": "status"}, "name": {"value": format!("page2_clicks={}", self.page2_clicks)}}),
                    ]
                } else {
                    vec![
                        json!({"backendDOMNodeId": 101, "ignored": false, "role": {"value": "button"}, "name": {"value": "Increment Counter"}, "properties": [{"name":"clickable","value":{"value":true}}]}),
                        json!({"backendDOMNodeId": 102, "ignored": false, "role": {"value": "textbox"}, "name": {"value": "Search Query"}, "value": {"value": self.input_value}, "properties": [{"name":"focusable","value":{"value":true}}]}),
                        json!({"backendDOMNodeId": 103, "ignored": false, "role": {"value": "status"}, "name": {"value": format!("clicks={} status Authorization: Bearer {} Cookie: sid={}", self.clicks, CANARY_BEARER, CANARY_COOKIE)}}),
                    ]
                };
                json!({"nodes": nodes})
            }
            "DOM.getBoxModel" => match params["backendNodeId"].as_u64() {
                Some(101) => json!({"model": {"content": [40, 60, 200, 60, 200, 100, 40, 100]}}),
                Some(102) => json!({"model": {"content": [40, 120, 240, 120, 240, 160, 40, 160]}}),
                Some(202) => json!({"model": {"content": [30, 50, 150, 50, 150, 90, 30, 90]}}),
                _ => json!({"model": {"content": []}}),
            },
            "DOM.focus" => {
                self.focused_backend_id = params["backendNodeId"].as_u64();
                json!({})
            }
            "Input.insertText" => {
                if self.focused_backend_id == Some(102)
                    && let Some(t) = params["text"].as_str()
                {
                    self.input_value = t.to_owned();
                }
                json!({})
            }
            "Input.dispatchMouseEvent" => {
                if params["type"] == "mousePressed" {
                    let x = params["x"].as_f64().unwrap_or(0.0);
                    let y = params["y"].as_f64().unwrap_or(0.0);
                    if let Ok(mut list) = self.telemetry.mouse_clicks.lock() {
                        list.push((x, y));
                    }
                    // Hit-test Page 2 button 202 box [30..150, 50..90] -> center (90, 70),
                    // or Page 1 button 101 box [40..200, 60..100] -> center (120, 80).
                    let on_page_two = self.history[self.current_idx].body.contains("ADE Page Two");
                    if on_page_two && (30.0..=150.0).contains(&x) && (50.0..=90.0).contains(&y) {
                        self.page2_clicks += 1;
                    } else if !on_page_two
                        && (40.0..=200.0).contains(&x)
                        && (60.0..=100.0).contains(&y)
                    {
                        self.clicks += 1;
                        // Trigger real HTTP 500 fetch through DevProxy (propagate any proxy error!).
                        let base = self.history[self.current_idx].url.clone();
                        let (scheme, rest) =
                            base.split_once("://").ok_or(BrowserError::Protocol)?;
                        let host_port = rest.split(['/', '?']).next().unwrap_or_default();
                        let fail_url =
                            format!("{scheme}://{host_port}/api/fail?token={CANARY_QUERY}");
                        let (status, _, _) = self.http_via_proxy(&fail_url)?;
                        self.event(
                            "Runtime.consoleAPICalled",
                            json!({
                                "type": "warn",
                                "timestamp": 1001.0,
                                "args": [{"type": "string", "value": format!("Click failed Authorization: Bearer {CANARY_BEARER} | React key warning")}]
                            }),
                        );
                        self.event(
                            "Runtime.exceptionThrown",
                            json!({
                                "timestamp": 1002.0,
                                "exceptionDetails": {
                                    "exception": {"className": "TypeError", "description": "Cannot read properties of null"},
                                    "stackTrace": {"callFrames": [
                                        {"url": format!("{scheme}://{host_port}/src/app.js?token={CANARY_QUERY}"), "lineNumber": 41, "columnNumber": 6}
                                    ]}
                                }
                            }),
                        );
                        self.event(
                            "Network.requestWillBeSent",
                            json!({
                                "requestId": "req-fail-1",
                                "timestamp": 1.0,
                                "request": {
                                    "method": "GET",
                                    "url": fail_url,
                                    "headers": {
                                        "Authorization": format!("Bearer {CANARY_BEARER}"),
                                        "Cookie": format!("sid={CANARY_COOKIE}")
                                    }
                                }
                            }),
                        );
                        self.event(
                            "Network.responseReceived",
                            json!({
                                "requestId": "req-fail-1",
                                "timestamp": 1.2,
                                "response": {
                                    "status": status,
                                    "mimeType": "text/plain",
                                    "headers": {"Set-Cookie": format!("sid={CANARY_COOKIE}")}
                                }
                            }),
                        );
                    }
                }
                json!({})
            }
            "Page.navigate" => {
                let target = params["url"].as_str().ok_or(BrowserError::Protocol)?;
                let (status, final_url, body) = self.fetch_following_via_proxy(target)?;
                if status == 403 {
                    json!({"frameId": "main", "errorText": "net::ERR_BLOCKED_BY_CLIENT"})
                } else {
                    self.loader_seq += 1;
                    let loader = format!("L{}", self.loader_seq);
                    let title = Self::extract_title(&body);
                    let id = self.next_hist_id;
                    self.next_hist_id += 1;
                    self.history.truncate(self.current_idx + 1);
                    self.history.push(HistoryPage {
                        id,
                        url: final_url,
                        title,
                        body,
                    });
                    self.current_idx = self.history.len() - 1;
                    self.event(
                        "Page.frameNavigated",
                        json!({"frame": {"id": "main", "loaderId": loader}}),
                    );
                    self.event(
                        "Page.lifecycleEvent",
                        json!({"name": "load", "frameId": "main", "loaderId": loader}),
                    );
                    json!({"frameId": "main", "loaderId": loader})
                }
            }
            "Page.navigateToHistoryEntry" => {
                let entry_id = params["entryId"].as_i64().ok_or(BrowserError::Protocol)?;
                let idx = self
                    .history
                    .iter()
                    .position(|h| h.id == entry_id)
                    .ok_or(BrowserError::Protocol)?;
                let url = self.history[idx].url.clone();
                let (status, _, body) = self.fetch_following_via_proxy(&url)?;
                if status == 403 {
                    return Err(BrowserError::Denied);
                }
                self.history[idx].body = body;
                self.current_idx = idx;
                self.loader_seq += 1;
                let loader = format!("L{}", self.loader_seq);
                self.event(
                    "Page.frameNavigated",
                    json!({"frame": {"id": "main", "loaderId": loader}}),
                );
                self.event(
                    "Page.lifecycleEvent",
                    json!({"name": "load", "frameId": "main", "loaderId": loader}),
                );
                json!({})
            }
            "Page.reload" => {
                let url = self.history[self.current_idx].url.clone();
                let _ = self.fetch_following_via_proxy(&url)?;
                self.loader_seq += 1;
                let loader = format!("L{}", self.loader_seq);
                self.event(
                    "Page.frameNavigated",
                    json!({"frame": {"id": "main", "loaderId": loader}}),
                );
                self.event(
                    "Page.lifecycleEvent",
                    json!({"name": "load", "frameId": "main", "loaderId": loader}),
                );
                json!({})
            }
            _ => return Err(BrowserError::Denied),
        };
        let mut reply = json!({"id": packet["id"].take(), "result": result});
        if packet.get("sessionId").is_some() {
            reply["sessionId"] = json!("dev-cdp");
        }
        self.queue.push_back(reply);
        Ok(())
    }

    fn receive(&mut self) -> std::result::Result<Option<Value>, BrowserError> {
        if self.queue.is_empty() {
            thread::sleep(Duration::from_micros(100));
        }
        Ok(self.queue.pop_front())
    }

    fn shutdown(&mut self) -> std::result::Result<(), BrowserError> {
        Ok(())
    }
}

fn write_dev_server_script(
    path: &Path,
    unreg_port: u16,
    ctrl_port: u16,
    fail_hits_path: &Path,
) -> Test {
    let fail_hits = fail_hits_path.to_str().ok_or("fail hits path utf8")?;
    let script = format!(
        r#"import socket, threading, sys

port = int(sys.argv[1])
UNREG = {unreg_port}
CTRL = {ctrl_port}
FAIL_HITS_PATH = {fail_hits:?}
fail_lock = threading.Lock()

def handle(conn):
    try:
        conn.settimeout(3.0)
        data = b""
        while b"\r\n\r\n" not in data and len(data) < 65536:
            chunk = conn.recv(4096)
            if not chunk:
                return
            data += chunk
        head = data.split(b"\r\n\r\n", 1)[0].decode("latin1")
        req_line = head.split("\r\n", 1)[0]
        parts = req_line.split(" ")
        path = parts[1].split("?", 1)[0] if len(parts) > 1 else "/"
        if path == "/ws":
            conn.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
            conn.settimeout(None)
            while True:
                msg = conn.recv(1024)
                if not msg:
                    break
                conn.sendall(msg)
            return
        if path == "/page2":
            body = b"<!doctype html><html><head><title>ADE Page Two</title></head><body><h1>ADE Page Two</h1><button>Back Link</button></body></html>"
            conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
        elif path == "/api/fail":
            with fail_lock:
                with open(FAIL_HITS_PATH, "a", encoding="utf-8") as fh:
                    fh.write("500\n")
            body = b"Internal failure Authorization: Bearer {CANARY_BEARER}"
            conn.sendall(b"HTTP/1.1 500 Internal Server Error\r\nSet-Cookie: sid={CANARY_COOKIE}\r\nContent-Type: text/plain\r\nConnection: close\r\nContent-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
        elif path == "/redirect-meta":
            conn.sendall(b"HTTP/1.1 302 Found\r\nLocation: http://169.254.169.254/latest/meta-data/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
        elif path == "/redirect-private":
            conn.sendall(b"HTTP/1.1 302 Found\r\nLocation: http://10.0.0.1/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
        elif path == "/redirect-public":
            conn.sendall(b"HTTP/1.1 302 Found\r\nLocation: http://example.com/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
        elif path == "/redirect-unreg":
            conn.sendall(f"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{{UNREG}}/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".encode())
        elif path == "/redirect-ctrl":
            conn.sendall(f"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{{CTRL}}/\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".encode())
        else:
            body = b"<!doctype html><html><head><title>ADE Dev App</title></head><body><button id='btn-inc'>Increment Counter</button><input id='input-q' type='text'/></body></html>"
            conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\nContent-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    finally:
        try:
            conn.close()
        except Exception:
            pass

srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", port))
srv.listen(32)
print("READY_DEV_SERVER", flush=True)
while True:
    c, _ = srv.accept()
    threading.Thread(target=handle, args=(c,), daemon=True).start()
"#
    );
    fs::write(path, script)?;
    Ok(())
}

fn start_managed_dev_server(
    c: &mut Client,
    session_id: &SessionId,
    scope_id: &WorkspaceScopeId,
    script_path: &Path,
) -> Test<u16> {
    let probe = TcpListener::bind("127.0.0.1:0")?;
    let dev_port = probe.local_addr()?.port();
    drop(probe);
    let py_cmd = format!(
        "exec /usr/bin/python3 {} {dev_port}",
        script_path.to_str().ok_or("script utf8")?
    );
    let ServerFrame::CommandAck {
        result: A::ManagedProcessStarted { .. },
        ..
    } = c.ping(cmd_frame(C::StartManagedProcess {
        session_id: session_id.clone(),
        workspace_scope_id: scope_id.clone(),
        command: py_cmd,
        ready_pattern: Some("READY_DEV_SERVER".into()),
        port_hint: Some(dev_port),
        cwd_rel: None,
    }))?
    else {
        return Err("StartManagedProcess failed".into());
    };
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        if ManagedProcHost::global()
            .list_ports(session_id)
            .is_ok_and(|ports| ports.iter().any(|p| p.port == dev_port))
        {
            return Ok(dev_port);
        }
        wait_ms(30);
    }
    Err("managed dev server port not detected".into())
}

fn open_live_ws_via_proxy(proxy_port: u16, dev_port: u16) -> Test<TcpStream> {
    let mut ws = TcpStream::connect(("127.0.0.1", proxy_port))?;
    ws.set_read_timeout(Some(Duration::from_secs(2)))?;
    ws.set_write_timeout(Some(Duration::from_secs(2)))?;
    let req = format!(
        "GET http://127.0.0.1:{dev_port}/ws HTTP/1.1\r\nHost: 127.0.0.1:{dev_port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n"
    );
    ws.write_all(req.as_bytes())?;
    let mut hs = [0u8; 256];
    let n = ws.read(&mut hs)?;
    let text = String::from_utf8_lossy(&hs[..n]);
    if !text.starts_with("HTTP/1.1 101 ") {
        return Err(format!("expected 101 Switching Protocols, got: {text}").into());
    }
    ws.write_all(b"hmr-ping")?;
    let mut echo = [0u8; 32];
    let en = ws.read(&mut echo)?;
    if &echo[..en] != b"hmr-ping" {
        return Err("ws echo mismatch".into());
    }
    Ok(ws)
}

fn assert_stream_closed(stream: &mut TcpStream, label: &str) -> Test {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = [0u8; 64];
    match stream.read(&mut buf) {
        Ok(0) => Ok(()),
        Ok(n) => Err(format!("{label}: expected EOF/reset after teardown, read {n} bytes").into()),
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset
                    | ErrorKind::BrokenPipe
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::UnexpectedEof
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(format!(
            "{label}: stream did not close cleanly (kind={:?}): {e}",
            e.kind()
        )
        .into()),
    }
}

#[test]
fn ade_p0_browser_dev_egress_end_to_end() -> Test {
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir)?;

    let unreg_sentinel = Sentinel::start()?;
    let ctrl_sentinel = Sentinel::start()?;
    let server_script = ws_tmp.path().join("dev_srv.py");
    let fail_hits_path = ws_tmp.path().join("api_fail_hits.log");
    write_dev_server_script(
        &server_script,
        unreg_sentinel.port,
        ctrl_sentinel.port,
        &fail_hits_path,
    )?;

    let telemetry = Arc::new(DriverTelemetry::default());
    let tel_factory = Arc::clone(&telemetry);

    // DEFAULT production ResourcesBrowserAdeAdapter (NO with_ade_browser bypass!)
    let services = HostServices::default()
        .with_dev_browser_control_ports(vec![ctrl_sentinel.port])
        .with_dev_browser_transport(move |proxy_port| {
            if let Ok(mut ports) = tel_factory.proxy_ports.lock() {
                ports.push(proxy_port);
            }
            Ok(Box::new(ProxyBackedOfflineCdp::new(
                proxy_port,
                Arc::clone(&tel_factory),
            )))
        });
    let daemon = InProcessDaemon::start(services)?;
    let mut c = daemon.client()?;
    let (scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir)?;
    let dev_port = start_managed_dev_server(&mut c, &session_id, &scope_id, &server_script)?;
    let generation: String = Connection::open(daemon.db_path())?.query_row(
        "SELECT generation FROM workspace_bindings WHERE scope=?",
        [scope_id.as_str()],
        |r| r.get(0),
    )?;

    let Reply::AdeMcpEndpoint {
        socket_path,
        auth_token,
    } = c.request(&Request::EnsureAdeMcpSession(session_id.clone()))?
    else {
        return Err("EnsureAdeMcpSession failed".into());
    };

    // 1. Open -> Snapshot (<= 12 KiB, secret canaries redacted to 0 hits, safe labels intact, real ref_ids).
    let open_res = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {
                "_meta": { "auth_token": auth_token },
                "name": "hex_browser_open",
                "arguments": { "url": format!("http://127.0.0.1:{dev_port}/?token={CANARY_QUERY}") }
            }
        }),
    )?;
    assert_eq!(
        open_res["result"]["isError"], false,
        "open failed: {open_res}"
    );
    assert!(telemetry.bypass_sw_seen.load(Ordering::Acquire));

    let snap_0 = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
        }),
    )?;
    let snap_0_txt = snap_0["result"]["content"][0]["text"]
        .as_str()
        .ok_or("snap_0 text")?;
    assert!(snap_0_txt.len() <= MAX_DOM_SNAPSHOT_BYTES);
    assert!(snap_0_txt.contains("ADE Dev App"));
    assert!(snap_0_txt.contains("Increment Counter"));
    assert!(snap_0_txt.contains("Search Query"));
    for secret in [CANARY_BEARER, CANARY_COOKIE, CANARY_QUERY] {
        assert!(
            !snap_0_txt.contains(secret),
            "canary leaked in snapshot: {secret}"
        );
    }
    let snap_0_val: Value = serde_json::from_str(snap_0_txt)?;
    let refs_0 = snap_0_val["payload"]["element_refs"]
        .as_array()
        .ok_or("element_refs")?;
    let btn_ref = refs_0
        .first()
        .and_then(Value::as_str)
        .ok_or("btn ref")?
        .to_owned();
    let input_ref = refs_0
        .get(1)
        .and_then(Value::as_str)
        .ok_or("input ref")?
        .to_owned();
    assert_eq!(telemetry.runtime_eval_count.load(Ordering::Acquire), 0);

    // 2. interact(click) & interact(type) genuinely mutate DOM state observed in next snapshot.
    let click_res = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {
                "_meta": { "auth_token": auth_token },
                "name": "hex_browser_interact",
                "arguments": { "action": "click", "element_ref": btn_ref }
            }
        }),
    )?;
    assert_eq!(
        click_res["result"]["isError"], false,
        "click failed: {click_res}"
    );

    let type_res = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 4, "method": "tools/call",
            "params": {
                "_meta": { "auth_token": auth_token },
                "name": "hex_browser_interact",
                "arguments": { "action": "type", "element_ref": input_ref, "text": "ade-b4c-verified" }
            }
        }),
    )?;
    assert_eq!(
        type_res["result"]["isError"], false,
        "type failed: {type_res}"
    );

    let clicks_recorded = telemetry.mouse_clicks.lock().map_err(|_| "lock")?.clone();
    assert_eq!(
        clicks_recorded,
        vec![(120.0, 80.0)],
        "must click real box center, never (0,0)"
    );

    let snap_1 = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 5, "method": "tools/call",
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
        snap_1_txt.contains("ade-b4c-verified"),
        "type must mutate DOM: {snap_1_txt}"
    );

    // 5. Diagnostics captures Console + Runtime.exceptionThrown (first frame file/line/col) + HTTP 500 (redacted).
    // Also verify the real local HTTP server genuinely served /api/fail with HTTP 500.
    let server_fail_hits = fs::read_to_string(&fail_hits_path)?
        .lines()
        .filter(|l| *l == "500")
        .count();
    assert_eq!(
        server_fail_hits, 1,
        "local dev server must genuinely handle /api/fail and return HTTP 500"
    );
    let diag_res = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_diagnostics", "arguments": {} }
        }),
    )?;
    let diag_txt = diag_res["result"]["content"][0]["text"]
        .as_str()
        .ok_or("diag text")?;
    let diag_val: Value = serde_json::from_str(diag_txt)?;
    let console_entries = diag_val["payload"]["console"]
        .as_array()
        .ok_or("missing payload.console array")?;
    assert!(
        console_entries.iter().any(|e| e["text"]
            .as_str()
            .is_some_and(|t| t.contains("React key warning"))),
        "console warning lost: {diag_val}"
    );
    assert!(
        console_entries.iter().any(|e| {
            e["text"]
                .as_str()
                .is_some_and(|t| t.contains("/src/app.js") && t.contains(":42:7"))
        }),
        "exception frame file/line/col lost: {diag_val}"
    );
    let network_entries = diag_val["payload"]["network"]
        .as_array()
        .ok_or("missing payload.network array")?;
    assert!(
        network_entries.iter().any(|entry| {
            entry["origin"]
                .as_str()
                .is_some_and(|u| u.contains("/api/fail"))
                && entry["status"].as_u64() == Some(500)
        }),
        "expected single structured network entry with /api/fail AND numeric status 500: {diag_val}"
    );
    for secret in [CANARY_BEARER, CANARY_COOKIE, CANARY_QUERY] {
        assert!(
            !diag_txt.contains(secret),
            "canary leaked in diagnostics: {secret}"
        );
    }

    // 3. navigate(goto /page2) -> snapshot Page 2 FIRST -> monotonic disjoint refs!
    let nav_2 = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {
                "_meta": { "auth_token": auth_token },
                "name": "hex_browser_navigate",
                "arguments": { "action": "goto", "url": format!("http://127.0.0.1:{dev_port}/page2") }
            }
        }),
    )?;
    assert_eq!(nav_2["result"]["isError"], false);

    let snap_p2 = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
        }),
    )?;
    let snap_p2_txt = snap_p2["result"]["content"][0]["text"]
        .as_str()
        .ok_or("p2")?;
    assert!(snap_p2_txt.contains("ADE Page Two"));
    let snap_p2_val: Value = serde_json::from_str(snap_p2_txt)?;
    let p1_refs: Vec<String> = refs_0
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let p2_refs: Vec<String> = snap_p2_val["payload"]["element_refs"]
        .as_array()
        .ok_or("p2 element_refs")?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    assert!(
        p2_refs.len() >= 2 && p2_refs.iter().all(|r| !p1_refs.contains(r)),
        "Page 2 refs {p2_refs:?} must be strictly disjoint from Page 1 refs {p1_refs:?}"
    );
    let p2_btn_ref = p2_refs[1].clone();

    // 4. Stale ref_ids from Page 1 (including e2!) MUST STILL hard-reject StaleFrame even AFTER Page 2 snapshot,
    // dispatching 0 new CDP Input.* events, while Page 2's new ref succeeds and mutates Page 2 DOM!
    let clicks_before_stale = telemetry.mouse_clicks.lock().map_err(|_| "lock")?.len();
    for (req_id, stale_ref) in [(901, &btn_ref), (902, &input_ref)] {
        let stale_click = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": req_id, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_interact",
                    "arguments": { "action": "click", "element_ref": stale_ref }
                }
            }),
        )?;
        assert!(
            stale_click.get("error").is_some(),
            "stale Page 1 ref {stale_ref} must be hard-rejected after Page 2 snapshot: {stale_click}"
        );
    }
    assert_eq!(
        telemetry.mouse_clicks.lock().map_err(|_| "lock")?.len(),
        clicks_before_stale,
        "stale clicks must dispatch 0 new mouse events"
    );

    let p2_click = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": {
                "_meta": { "auth_token": auth_token },
                "name": "hex_browser_interact",
                "arguments": { "action": "click", "element_ref": p2_btn_ref }
            }
        }),
    )?;
    assert_eq!(
        p2_click["result"]["isError"], false,
        "Page 2 new ref click failed: {p2_click}"
    );
    assert_eq!(
        telemetry
            .mouse_clicks
            .lock()
            .map_err(|_| "lock")?
            .last()
            .copied(),
        Some((90.0, 70.0))
    );
    let snap_p2_after = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 903, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
        }),
    )?;
    assert!(
        snap_p2_after["result"]["content"][0]["text"]
            .as_str()
            .ok_or("p2 after")?
            .contains("page2_clicks=1"),
        "Page 2 new ref click must mutate Page 2 DOM"
    );

    let _ = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_navigate", "arguments": { "action": "back" } }
        }),
    )?;
    let snap_back = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
        }),
    )?;
    assert!(
        snap_back["result"]["content"][0]["text"]
            .as_str()
            .ok_or("back")?
            .contains("ADE Dev App")
    );

    let _ = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 12, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_navigate", "arguments": { "action": "forward" } }
        }),
    )?;
    let snap_fwd = uds_rpc(
        &socket_path,
        &json!({
            "jsonrpc": "2.0", "id": 13, "method": "tools/call",
            "params": { "_meta": { "auth_token": auth_token }, "name": "hex_browser_snapshot", "arguments": {} }
        }),
    )?;
    assert!(
        snap_fwd["result"]["content"][0]["text"]
            .as_str()
            .ok_or("fwd")?
            .contains("ADE Page Two")
    );

    // 6. DirectLlm & ADE MCP parity (identical allow + deny decisions; cross-session rejected).
    AdeBrowserGateway::global().ensure_session_bound(
        session_id.clone(),
        scope_id.clone(),
        generation.clone(),
    )?;
    let direct_snap = AdeBrowserGateway::global().invoke(&BrowserInvokeRequest {
        session_id: &session_id,
        workspace_scope_id: &scope_id,
        generation: &generation,
        mode: hex_core::SessionPermissionMode::WorkspaceAuto,
        tool_name: "hex_browser_snapshot",
        args: &json!({}),
        secret: &[],
    })?;
    assert!(direct_snap.contains("ADE Page Two"));
    let foreign_sid = SessionId::new(fresh_id());
    assert!(
        AdeBrowserGateway::global()
            .invoke(&BrowserInvokeRequest {
                session_id: &foreign_sid,
                workspace_scope_id: &scope_id,
                generation: &generation,
                mode: hex_core::SessionPermissionMode::WorkspaceAuto,
                tool_name: "hex_browser_snapshot",
                args: &json!({}),
                secret: &[],
            })
            .is_err()
    );

    // 7. Unregistered port, Control port, 169.254.169.254, 10.0.0.1, example.com AND 302 redirects -> ALL denied, 0 B to sentinels!
    for blocked_url in [
        format!("http://127.0.0.1:{}/", unreg_sentinel.port),
        format!("http://127.0.0.1:{}/", ctrl_sentinel.port),
        "http://169.254.169.254/latest/meta-data/".to_owned(),
        "http://10.0.0.1/".to_owned(),
        "http://example.com/".to_owned(),
    ] {
        let mcp_bad = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 20, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_navigate",
                    "arguments": { "action": "goto", "url": blocked_url }
                }
            }),
        )?;
        assert!(mcp_bad.get("error").is_some(), "must deny {blocked_url}");
        assert!(
            AdeBrowserGateway::global()
                .invoke(&BrowserInvokeRequest {
                    session_id: &session_id,
                    workspace_scope_id: &scope_id,
                    generation: &generation,
                    mode: hex_core::SessionPermissionMode::WorkspaceAuto,
                    tool_name: "hex_browser_navigate",
                    args: &json!({ "action": "goto", "url": blocked_url }),
                    secret: &[],
                })
                .is_err(),
            "DirectLlm parity must deny {blocked_url}"
        );
    }

    for redir_path in [
        "/redirect-meta",
        "/redirect-private",
        "/redirect-public",
        "/redirect-unreg",
        "/redirect-ctrl",
    ] {
        let r = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 30, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_browser_navigate",
                    "arguments": { "action": "goto", "url": format!("http://127.0.0.1:{dev_port}{redir_path}") }
                }
            }),
        )?;
        assert!(
            r.get("error").is_some(),
            "302 redirect {redir_path} must be hard-rejected by dev_proxy: {r}"
        );
    }

    let proxy_port_1 = *telemetry
        .proxy_ports
        .lock()
        .map_err(|_| "lock")?
        .first()
        .ok_or("no proxy port")?;
    // Direct probe to live DevProxy for unauthorized targets -> 403 Forbidden, 0 B to sentinels.
    for probe in [
        format!(
            "GET http://127.0.0.1:{}/ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            unreg_sentinel.port, unreg_sentinel.port
        ),
        format!(
            "GET http://127.0.0.1:{}/ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            ctrl_sentinel.port, ctrl_sentinel.port
        ),
        format!(
            "CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            ctrl_sentinel.port, ctrl_sentinel.port
        ),
    ] {
        let mut s = TcpStream::connect(("127.0.0.1", proxy_port_1))?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.write_all(probe.as_bytes())?;
        let mut resp = String::new();
        let _ = s.read_to_string(&mut resp);
        assert!(
            resp.starts_with("HTTP/1.1 403 Forbidden"),
            "expected 403, got: {resp}"
        );
    }
    assert_eq!(
        unreg_sentinel.received_bytes(),
        0,
        "unregistered sentinel must receive 0 B"
    );
    assert_eq!(
        ctrl_sentinel.received_bytes(),
        0,
        "control sentinel must receive 0 B"
    );

    // 8a. Live WebSocket aborted + immediate ECONNREFUSED on DeleteSession!
    let mut ws1 = open_live_ws_via_proxy(proxy_port_1, dev_port)?;
    let del_ack = c.ping(cmd_frame(C::DeleteSession {
        session_id: session_id.clone(),
    }))?;
    assert!(matches!(del_ack, ServerFrame::CommandAck { .. }));
    let conn_err = TcpStream::connect(("127.0.0.1", proxy_port_1))
        .err()
        .ok_or("proxy port 1 still open after DeleteSession")?;
    assert_eq!(conn_err.kind(), ErrorKind::ConnectionRefused);
    assert_stream_closed(&mut ws1, "DeleteSession live ws")?;

    // 8b. Live WebSocket aborted + immediate ECONNREFUSED on UnbindWorkspace!
    let ws_dir_2 = ws_tmp.path().join("repo2");
    init_git_repo(&ws_dir_2)?;
    let (scope_2, session_2) = bind_workspace_and_create_session(&mut c, &ws_dir_2)?;
    let dev_port_2 = start_managed_dev_server(&mut c, &session_2, &scope_2, &server_script)?;
    let Reply::AdeMcpEndpoint {
        socket_path: sock_2,
        auth_token: tok_2,
    } = c.request(&Request::EnsureAdeMcpSession(session_2.clone()))?
    else {
        return Err("EnsureAdeMcpSession 2 failed".into());
    };
    let open_2 = uds_rpc(
        &sock_2,
        &json!({
            "jsonrpc": "2.0", "id": 40, "method": "tools/call",
            "params": {
                "_meta": { "auth_token": tok_2 },
                "name": "hex_browser_open",
                "arguments": { "url": format!("http://127.0.0.1:{dev_port_2}/") }
            }
        }),
    )?;
    assert_eq!(open_2["result"]["isError"], false);
    let proxy_port_2 = *telemetry
        .proxy_ports
        .lock()
        .map_err(|_| "lock")?
        .last()
        .ok_or("no proxy port 2")?;
    let mut ws2 = open_live_ws_via_proxy(proxy_port_2, dev_port_2)?;
    let unbind_ack = c.ping(cmd_frame(C::UnbindWorkspace {
        workspace_scope_id: scope_2,
    }))?;
    assert!(matches!(unbind_ack, ServerFrame::CommandAck { .. }));
    let conn_err_2 = TcpStream::connect(("127.0.0.1", proxy_port_2))
        .err()
        .ok_or("proxy port 2 still open after UnbindWorkspace")?;
    assert_eq!(conn_err_2.kind(), ErrorKind::ConnectionRefused);
    assert_stream_closed(&mut ws2, "UnbindWorkspace live ws")?;
    assert_eq!(unreg_sentinel.received_bytes(), 0);
    assert_eq!(ctrl_sentinel.received_bytes(), 0);

    daemon.shutdown()?;
    Ok(())
}

#[test]
fn wd_fix_h2_w4_unified_short_root_boundaries_unicode_and_auth() -> Test {
    use std::os::unix::ffi::OsStrExt;

    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir)?;

    // Old layout was `<run_root>/ade-mcp-<36-char-uuid>/ade-mcp.sock` (+58 bytes over run_root).
    // Test exact old total-length boundaries 100 / 103 / 104 / 111 B, simulated macOS
    // Application Support path, and multi-byte Unicode run_dir!
    let mut cases: Vec<(&str, PathBuf, tempfile::TempDir)> = Vec::new();
    for target_old_total in [100usize, 103, 104, 111] {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let base = tmp.path().canonicalize()?;
        let desired_run_len = target_old_total - 58;
        let base_len = base.as_os_str().as_bytes().len();
        let pad_len = desired_run_len.saturating_sub(base_len + "/v2/run".len() + 1);
        let run_root = base.join("p".repeat(pad_len.max(1))).join("v2/run");
        assert_eq!(
            run_root.as_os_str().as_bytes().len() + 58,
            target_old_total.max(base_len + 1 + 1 + "/v2/run".len() + 58)
        );
        cases.push(("boundary", run_root, tmp));
    }
    {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let run_root = tmp
            .path()
            .canonicalize()?
            .join("Library/Application Support/com.hexagon.desktop/v2/run");
        cases.push(("macos-app-support", run_root, tmp));
    }
    {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let run_root = tmp.path().canonicalize()?.join("测试-工作区-αβγ/v2/run");
        cases.push(("unicode", run_root, tmp));
    }

    for (label, run_root, tmp) in cases {
        let data_root = run_root
            .parent()
            .ok_or("missing data_root parent")?
            .to_path_buf();
        let daemon = InProcessDaemon::start_at(tmp, data_root, run_root, HostServices::default())?;
        let mut c = daemon.client()?;
        let (_scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir)?;
        let Reply::AdeMcpEndpoint {
            socket_path,
            auth_token,
        } = c.request(&Request::EnsureAdeMcpSession(session_id.clone()))?
        else {
            return Err(format!("{label}: EnsureAdeMcpSession failed").into());
        };
        #[cfg(target_os = "macos")]
        assert_eq!(
            socket_path.as_os_str().as_bytes().len(),
            52,
            "{label}: expected unified 52-byte short root, got {socket_path:?}"
        );
        assert!(
            socket_path.to_string_lossy().contains("/hx-m-"),
            "{label}: expected hx-m- prefix: {socket_path:?}"
        );

        let init_ok = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "_meta": { "auth_token": auth_token } }
            }),
        )?;
        assert!(
            init_ok.get("result").is_some(),
            "{label}: initialize failed: {init_ok}"
        );

        let bad_auth = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/list",
                "params": { "_meta": { "auth_token": "0".repeat(64) } }
            }),
        )?;
        assert_eq!(bad_auth["error"]["code"], -32001);

        let sock_dir = socket_path
            .parent()
            .ok_or("missing sock dir")?
            .to_path_buf();
        let del_ack = c.ping(cmd_frame(C::DeleteSession {
            session_id: session_id.clone(),
        }))?;
        assert!(matches!(del_ack, ServerFrame::CommandAck { .. }));
        assert!(
            !socket_path.exists() && !sock_dir.exists(),
            "{label}: socket dir must be cleaned up on DeleteSession"
        );
        daemon.shutdown()?;
    }
    Ok(())
}

#[test]
fn wd_fix_h2_w4_early_drop_zero_leak_managed_processes_and_dev_srv() -> Test {
    use nix::{errno::Errno, sys::signal::killpg, unistd::Pid};

    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir)?;
    let pgid_start_path = ws_tmp.path().join("pgid_start.txt");
    let pgid_mcp_path = ws_tmp.path().join("pgid_mcp.txt");

    let reserve_port = || -> Test<u16> {
        let l = TcpListener::bind("127.0.0.1:0")?;
        let p = l.local_addr()?.port();
        drop(l);
        Ok(p)
    };
    let port_1 = reserve_port()?;
    let port_2 = reserve_port()?;
    let port_3 = reserve_port()?;

    let helper_py = ws_tmp.path().join("leak_probe.py");
    fs::write(
        &helper_py,
        r#"import os, socket, sys
port = int(sys.argv[1])
pgid_path = sys.argv[2]
with open(pgid_path, "w", encoding="utf-8") as fh:
    fh.write(str(os.getpgrp()))
srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
srv.bind(("127.0.0.1", port))
srv.listen(8)
print("PROBE_READY", flush=True)
while True:
    c, _ = srv.accept()
    c.close()
"#,
    )?;
    let helper_str = helper_py.to_str().ok_or("helper utf8")?.to_owned();
    let standalone_pgid_path = ws_tmp.path().join("pgid_standalone.txt");

    let (sock_path, sock_dir, pgid_1, pgid_2, standalone_pid) = {
        let daemon = InProcessDaemon::start(HostServices::default())?;
        let mut c = daemon.client()?;
        let (scope_id, session_id) = bind_workspace_and_create_session(&mut c, &ws_dir)?;

        // 1. Start managed process via C::StartManagedProcess.
        let cmd1 = format!(
            "exec /usr/bin/python3 {helper_str} {port_1} {}",
            pgid_start_path.to_str().ok_or("utf8")?
        );
        let ack1 = c.ping(cmd_frame(C::StartManagedProcess {
            session_id: session_id.clone(),
            workspace_scope_id: scope_id.clone(),
            command: cmd1,
            ready_pattern: Some("PROBE_READY".into()),
            port_hint: Some(port_1),
            cwd_rel: None,
        }))?;
        assert!(matches!(
            ack1,
            ServerFrame::CommandAck {
                result: A::ManagedProcessStarted { .. },
                ..
            }
        ));

        // 2. Start second managed process via ADE MCP hex_proc_start.
        let Reply::AdeMcpEndpoint {
            socket_path,
            auth_token,
        } = c.request(&Request::EnsureAdeMcpSession(session_id.clone()))?
        else {
            return Err("EnsureAdeMcpSession failed".into());
        };
        let cmd2 = format!(
            "exec /usr/bin/python3 {helper_str} {port_2} {}",
            pgid_mcp_path.to_str().ok_or("utf8")?
        );
        let mcp_start = uds_rpc(
            &socket_path,
            &json!({
                "jsonrpc": "2.0", "id": 10, "method": "tools/call",
                "params": {
                    "_meta": { "auth_token": auth_token },
                    "name": "hex_proc_start",
                    "arguments": {
                        "command": cmd2,
                        "ready_pattern": "PROBE_READY",
                        "port_hint": port_2
                    }
                }
            }),
        )?;
        assert_eq!(
            mcp_start["result"]["isError"], false,
            "mcp proc start: {mcp_start}"
        );

        // 3. Independent RAII TestChildGuard around a standalone fixture process.
        let child = Command::new("/usr/bin/python3")
            .args([
                helper_str.as_str(),
                &port_3.to_string(),
                standalone_pgid_path.to_str().ok_or("utf8")?,
            ])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        let child_guard = TestChildGuard::spawn(child);
        let standalone_pid = child_guard.pid().ok_or("missing standalone pid")?;

        let read_pgid = |p: &Path| -> Test<i32> {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(raw) = fs::read_to_string(p)
                    && let Ok(v) = raw.trim().parse::<i32>()
                    && v > 1
                {
                    return Ok(v);
                }
                if Instant::now() >= deadline {
                    return Err(format!("pgid file {p:?} not populated").into());
                }
                wait_ms(20);
            }
        };
        let pgid_1 = read_pgid(&pgid_start_path)?;
        let pgid_2 = read_pgid(&pgid_mcp_path)?;
        let _ = read_pgid(&standalone_pgid_path)?;

        let sock_dir = socket_path
            .parent()
            .ok_or("missing sock dir")?
            .to_path_buf();
        // Deliberately drop `daemon` and `child_guard` WITHOUT calling `daemon.shutdown()`!
        (socket_path, sock_dir, pgid_1, pgid_2, standalone_pid)
    };

    // Assert ALL managed PGIDs are dead (ESRCH), standalone child dead, ports re-bindable,
    // and ADE MCP socket + short-root dir removed!
    for (label, pgid) in [("StartManagedProcess", pgid_1), ("hex_proc_start", pgid_2)] {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            match killpg(Pid::from_raw(pgid), None) {
                Err(Errno::ESRCH) => break,
                _ if Instant::now() < deadline => wait_ms(25),
                other => return Err(format!("{label} pgid {pgid} still alive: {other:?}").into()),
            }
        }
    }
    let deadline_child = Instant::now() + Duration::from_secs(3);
    loop {
        match nix::sys::signal::kill(Pid::from_raw(standalone_pid), None) {
            Err(Errno::ESRCH) => break,
            _ if Instant::now() < deadline_child => wait_ms(20),
            other => {
                return Err(
                    format!("standalone child {standalone_pid} still alive: {other:?}").into(),
                );
            }
        }
    }
    for (label, port) in [
        ("StartManagedProcess", port_1),
        ("hex_proc_start", port_2),
        ("standalone", port_3),
    ] {
        let rebound = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("{label} port {port} still bound after early Drop: {e}"))?;
        drop(rebound);
    }
    assert!(
        !sock_path.exists() && !sock_dir.exists(),
        "ADE MCP short-root dir must be cleaned up on early Drop"
    );
    Ok(())
}

#[test]
fn wd_fix_h2_w4_two_host_handover_isolated_teardown() -> Test {
    use nix::{errno::Errno, sys::signal::killpg, unistd::Pid};

    // Hold test-binary lock once at outer scope so parallel tests sharing global browser gateway
    // stay isolated while Host A and Host B run truly simultaneously inside this test.
    let _serial = IN_PROCESS_DAEMON_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_a = ws_tmp.path().join("repo_a");
    let ws_b = ws_tmp.path().join("repo_b");
    init_git_repo(&ws_a)?;
    init_git_repo(&ws_b)?;

    let http_py = ws_tmp.path().join("handover_http.py");
    fs::write(
        &http_py,
        r#"import http.server, os, socketserver, sys
port = int(sys.argv[1])
pgid_path = sys.argv[2]
with open(pgid_path, "w", encoding="utf-8") as fh:
    fh.write(str(os.getpgrp()))
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"OK")
    def log_message(self, *args):
        pass
class Srv(socketserver.TCPServer):
    allow_reuse_address = True
srv = Srv(("127.0.0.1", port), Handler)
print("HTTP_READY", flush=True)
srv.serve_forever()
"#,
    )?;
    let http_str = http_py.to_str().ok_or("http_py utf8")?.to_owned();
    let reserve_port = || -> Test<u16> {
        let l = TcpListener::bind("127.0.0.1:0")?;
        let p = l.local_addr()?.port();
        drop(l);
        Ok(p)
    };
    let (port_a, port_b) = (reserve_port()?, reserve_port()?);
    let (pgid_a_path, pgid_b_path) = (ws_tmp.path().join("pgid_a"), ws_tmp.path().join("pgid_b"));

    let http_get_ok = |port: u16| -> Test<bool> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(mut stream) => {
                    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
                    stream.write_all(
                        b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                    )?;
                    stream.flush()?;
                    let mut resp = String::new();
                    stream.read_to_string(&mut resp)?;
                    return Ok(resp.starts_with("HTTP/1.0 200") || resp.starts_with("HTTP/1.1 200"));
                }
                Err(_) if Instant::now() < deadline => wait_ms(20),
                Err(e) => return Err(e.into()),
            }
        }
    };
    let read_pgid = |p: &Path| -> Test<i32> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(raw) = fs::read_to_string(p)
                && let Ok(v) = raw.trim().parse::<i32>()
                && v > 1
            {
                return Ok(v);
            }
            if Instant::now() >= deadline {
                return Err(format!("pgid file {p:?} not populated").into());
            }
            wait_ms(20);
        }
    };

    // Start Host A and Host B simultaneously without holding the global serial lock.
    let host_a = InProcessDaemon::start_concurrent(HostServices::default())?;
    let mut ca = host_a.client()?;
    let (scope_a, sid_a) = bind_workspace_and_create_session(&mut ca, &ws_a)?;
    let ack_a = ca.ping(cmd_frame(C::StartManagedProcess {
        session_id: sid_a.clone(),
        workspace_scope_id: scope_a.clone(),
        command: format!(
            "exec /usr/bin/python3 {http_str} {port_a} {}",
            pgid_a_path.to_str().ok_or("utf8")?
        ),
        ready_pattern: Some("HTTP_READY".into()),
        port_hint: Some(port_a),
        cwd_rel: None,
    }))?;
    assert!(matches!(
        ack_a,
        ServerFrame::CommandAck {
            result: A::ManagedProcessStarted { .. },
            ..
        }
    ));
    let pgid_a = read_pgid(&pgid_a_path)?;
    assert!(http_get_ok(port_a)?, "Host A server must serve HTTP 200");

    let host_b = InProcessDaemon::start_concurrent(HostServices::default())?;
    let mut cb = host_b.client()?;
    let (scope_b, sid_b) = bind_workspace_and_create_session(&mut cb, &ws_b)?;
    let ack_b = cb.ping(cmd_frame(C::StartManagedProcess {
        session_id: sid_b.clone(),
        workspace_scope_id: scope_b.clone(),
        command: format!(
            "exec /usr/bin/python3 {http_str} {port_b} {}",
            pgid_b_path.to_str().ok_or("utf8")?
        ),
        ready_pattern: Some("HTTP_READY".into()),
        port_hint: Some(port_b),
        cwd_rel: None,
    }))?;
    assert!(matches!(
        ack_b,
        ServerFrame::CommandAck {
            result: A::ManagedProcessStarted { .. },
            ..
        }
    ));
    let pgid_b = read_pgid(&pgid_b_path)?;
    assert!(http_get_ok(port_b)?, "Host B server must serve HTTP 200");

    // Also verify concurrent MCP sessions across active Host A + Host B bind distinct 52 B roots.
    let Reply::AdeMcpEndpoint {
        socket_path: sock_a,
        ..
    } = ca.request(&Request::EnsureAdeMcpSession(sid_a))?
    else {
        return Err("EnsureAdeMcpSession A failed".into());
    };
    let Reply::AdeMcpEndpoint {
        socket_path: sock_b,
        ..
    } = cb.request(&Request::EnsureAdeMcpSession(sid_b))?
    else {
        return Err("EnsureAdeMcpSession B failed".into());
    };
    assert_ne!(
        sock_a, sock_b,
        "concurrent hosts must bind distinct MCP dirs"
    );

    // Early-drop Host A while Host B stays alive!
    drop(ca);
    drop(host_a);

    let deadline_a = Instant::now() + Duration::from_secs(4);
    loop {
        match killpg(Pid::from_raw(pgid_a), None) {
            Err(Errno::ESRCH) => break,
            _ if Instant::now() < deadline_a => wait_ms(25),
            other => return Err(format!("Host A pgid {pgid_a} still alive: {other:?}").into()),
        }
    }
    let rebound_a = TcpListener::bind(("127.0.0.1", port_a))
        .map_err(|e| format!("Host A port {port_a} not re-bindable after drop: {e}"))?;
    drop(rebound_a);
    assert!(!sock_a.exists(), "Host A MCP socket must be cleaned up");

    // Host B MUST still be alive and serving HTTP 200!
    assert!(
        killpg(Pid::from_raw(pgid_b), None).is_ok(),
        "Host B managed process must survive Host A drop"
    );
    assert!(
        http_get_ok(port_b)?,
        "Host B server must STILL serve HTTP 200 after Host A drops"
    );
    assert!(
        sock_b.exists(),
        "Host B MCP socket must survive Host A drop"
    );

    // Now drop Host B early -> Host B's managed process and MCP socket must clean up!
    drop(cb);
    drop(host_b);

    let deadline_b = Instant::now() + Duration::from_secs(4);
    loop {
        match killpg(Pid::from_raw(pgid_b), None) {
            Err(Errno::ESRCH) => break,
            _ if Instant::now() < deadline_b => wait_ms(25),
            other => return Err(format!("Host B pgid {pgid_b} still alive: {other:?}").into()),
        }
    }
    let rebound_b = TcpListener::bind(("127.0.0.1", port_b))
        .map_err(|e| format!("Host B port {port_b} not re-bindable after drop: {e}"))?;
    drop(rebound_b);
    assert!(!sock_b.exists(), "Host B MCP socket must be cleaned up");
    Ok(())
}

#[test]
fn wd_fix_h2_w4_host_entrypoint_propagates_mcp_cleanup_failure() -> Test {
    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let ws_dir = ws_tmp.path().join("repo");
    init_git_repo(&ws_dir)?;

    let daemon = InProcessDaemon::start(HostServices::default())?;
    let mut c = daemon.client()?;

    // 1. DeleteSession must explicitly return an error when REMOVEDIR fails due to a planted file,
    //    while still unlinking the owned socket and preserving the planted marker intact.
    let (_scope_1, sid_1) = bind_workspace_and_create_session(&mut c, &ws_dir)?;
    let Reply::AdeMcpEndpoint {
        socket_path: sock_1,
        ..
    } = c.request(&Request::EnsureAdeMcpSession(sid_1.clone()))?
    else {
        return Err("EnsureAdeMcpSession 1 failed".into());
    };
    let dir_1 = sock_1.parent().ok_or("missing dir_1")?.to_path_buf();
    let marker_1 = dir_1.join("planted-marker.txt");
    fs::write(&marker_1, b"preserve-marker-1")?;

    let del_resp = c.ping(cmd_frame(C::DeleteSession { session_id: sid_1 }))?;
    assert!(
        matches!(del_resp, ServerFrame::Error { .. }),
        "DeleteSession MUST propagate MCP cleanup failure instead of silent Ok: {del_resp:?}"
    );
    assert!(
        !sock_1.exists(),
        "owned socket should be unlinked before ENOTEMPTY"
    );
    assert_eq!(
        fs::read(&marker_1)?,
        b"preserve-marker-1",
        "planted marker must remain intact on disk"
    );
    fs::remove_file(&marker_1)?;
    fs::remove_dir(&dir_1)?;
    assert!(!dir_1.exists());

    // 2. EnsureAdeMcpSession replace path must explicitly propagate old-server cleanup failure
    //    (NEVER silently returning Ok(new_endpoint)) and preserve the planted marker intact.
    let (_scope_2, sid_2) = bind_workspace_and_create_session(&mut c, &ws_dir)?;
    let Reply::AdeMcpEndpoint {
        socket_path: sock_2,
        ..
    } = c.request(&Request::EnsureAdeMcpSession(sid_2.clone()))?
    else {
        return Err("EnsureAdeMcpSession 2 failed".into());
    };
    let dir_2 = sock_2.parent().ok_or("missing dir_2")?.to_path_buf();
    let marker_2 = dir_2.join("planted-replace-marker.txt");
    fs::write(&marker_2, b"preserve-marker-2")?;
    // Remove socket so EnsureAdeMcpSession triggers stale-listener replacement + old.shutdown().
    fs::remove_file(&sock_2)?;

    let replace_reply = c.request(&Request::EnsureAdeMcpSession(sid_2.clone()))?;
    assert!(
        matches!(replace_reply, Reply::Rejected),
        "EnsureAdeMcpSession replace MUST return Reply::Rejected when old listener cleanup fails"
    );
    assert_eq!(
        fs::read(&marker_2)?,
        b"preserve-marker-2",
        "planted marker in replaced dir must remain intact"
    );
    fs::remove_file(&marker_2)?;
    fs::remove_dir(&dir_2)?;
    assert!(!dir_2.exists());

    // After blocker clears, a fresh EnsureAdeMcpSession + DeleteSession succeeds cleanly.
    let Reply::AdeMcpEndpoint {
        socket_path: sock_3,
        ..
    } = c.request(&Request::EnsureAdeMcpSession(sid_2.clone()))?
    else {
        return Err("EnsureAdeMcpSession 3 failed".into());
    };
    let dir_3 = sock_3.parent().ok_or("missing dir_3")?.to_path_buf();
    let del_ok = c.ping(cmd_frame(C::DeleteSession { session_id: sid_2 }))?;
    assert!(matches!(del_ok, ServerFrame::CommandAck { .. }));
    assert!(!sock_3.exists() && !dir_3.exists());

    daemon.shutdown()?;
    Ok(())
}
