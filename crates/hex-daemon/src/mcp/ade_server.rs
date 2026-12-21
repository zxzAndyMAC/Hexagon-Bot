//! Built-in local ADE MCP Server (`P0-5`, `INV-ADE-15, 16, 17`).
//! On-demand `0o700` dir + `0o600` UDS / stdio JSON-RPC 2.0 server with constant-time
//! 256-bit per-session auth token, recursive `effective_session_permission`, and
//! B2 `browser_tools` / `proc_tools` / `plan_tools` dispatch.

use crate::transport::wire::{AdeWorkRoot, browser_tools, effective_session_permission};
use crate::{Error, Result, auth::workspace, pty::proc_host::ManagedProcHost, store::Store};
use browser_tools::{
    TOOL_BROWSER_DIAGNOSTICS, TOOL_BROWSER_INTERACT, TOOL_BROWSER_NAVIGATE, TOOL_BROWSER_OPEN,
    TOOL_BROWSER_SNAPSHOT,
};
use hex_core::{SecretRedactor, SessionPermissionMode as CoreMode};
use hex_protocol::{SessionId, WorkspaceScopeId};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::unistd::{geteuid, getpeereid};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::fs::{self, Permissions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{thread, time::Duration};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use browser_tools::{
    AdeBrowserGateway, BrowserBackendAdapter, BrowserInteractResult, BrowserInvokeRequest,
    BrowserSnapshotSummary, ControlledBrowserTransport, SessionLoopbackConnector,
};

pub const TOOL_HEX_PROC_START: &str = "hex_proc_start";
pub const TOOL_HEX_PROC_READ_LOG: &str = "hex_proc_read_log";
pub const TOOL_HEX_PROC_LIST_PORTS: &str = "hex_proc_list_ports";
pub const TOOL_HEX_PROC_STOP: &str = "hex_proc_stop";
pub const TOOL_HEX_PLAN_UPDATE_STEP: &str = "hex_plan_update_step";
pub const MAX_ADE_MCP_LINE_BYTES: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 8;

/// All 10 tools exposed by the built-in local ADE MCP server.
pub const ADE_MCP_TOOLS: [&str; 10] = [
    TOOL_BROWSER_OPEN,
    TOOL_BROWSER_NAVIGATE,
    TOOL_BROWSER_SNAPSHOT,
    TOOL_BROWSER_DIAGNOSTICS,
    TOOL_BROWSER_INTERACT,
    TOOL_HEX_PROC_START,
    TOOL_HEX_PROC_READ_LOG,
    TOOL_HEX_PROC_LIST_PORTS,
    TOOL_HEX_PROC_STOP,
    TOOL_HEX_PLAN_UPDATE_STEP,
];

#[derive(Clone, Debug)]
pub struct AdeMcpSessionBinding {
    pub session_id: SessionId,
    pub workspace_scope_id: WorkspaceScopeId,
    pub generation: String,
    pub workspace_path: PathBuf,
}

pub struct AdeMcpServer {
    binding: AdeMcpSessionBinding,
    work_root: AdeWorkRoot,
    token: Zeroizing<String>,
    token_mac_key: hmac::Key,
    token_tag: hmac::Tag,
    store: Store,
    proc_host: Arc<ManagedProcHost>,
    browser: Arc<AdeBrowserGateway>,
    revoked: Arc<AtomicBool>,
}

pub struct AdeMcpUdsListener {
    socket_path: PathBuf,
    dir_path: PathBuf,
    stop: Arc<AtomicBool>,
    server: Arc<AdeMcpServer>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl AdeMcpUdsListener {
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }
    pub fn auth_token(&self) -> &str {
        self.server.auth_token()
    }
    pub fn revoke(&self) {
        self.server.revoke();
    }
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.server.revoke();
        if let Some(h) = self.accept_thread.take() {
            let _ = h.join();
        }
        let _ = fs::remove_file(&self.socket_path);
        let _ = fs::remove_dir(&self.dir_path);
    }
}

impl Drop for AdeMcpUdsListener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AdeMcpServer {
    pub fn new(
        store: Store,
        binding: AdeMcpSessionBinding,
        proc_host: Arc<ManagedProcHost>,
        browser: Arc<AdeBrowserGateway>,
    ) -> Result<Self> {
        let canonical = binding.workspace_path.canonicalize()?;
        let fp = workspace::fingerprint(&canonical)?;
        let work_root = AdeWorkRoot::from_verified(
            binding.session_id.clone(),
            binding.workspace_scope_id.clone(),
            binding.generation.clone(),
            fp,
            canonical.clone(),
        )?;
        let chk = work_root.clone();
        store.db.call(move |db| chk.check(db))?;
        let mut raw = Zeroizing::new([0u8; 32]);
        let rng = SystemRandom::new();
        rng.fill(raw.as_mut()).map_err(|_| Error::Stopped)?;
        let token = Zeroizing::new(raw.iter().map(|b| format!("{b:02x}")).collect::<String>());
        let token_mac_key =
            hmac::Key::generate(hmac::HMAC_SHA256, &rng).map_err(|_| Error::Stopped)?;
        let token_tag = hmac::sign(&token_mac_key, token.as_bytes());
        Ok(Self {
            binding: AdeMcpSessionBinding {
                workspace_path: canonical,
                ..binding
            },
            work_root,
            token,
            token_mac_key,
            token_tag,
            store,
            proc_host,
            browser,
            revoked: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn auth_token(&self) -> &str {
        self.token.as_str()
    }
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        self.browser.revoke_session(&self.binding.session_id);
    }

    /// Binds a private `0o700` dir + `0o600` Unix domain socket on demand.
    pub fn bind_uds(self: Arc<Self>, base_dir: &Path) -> Result<AdeMcpUdsListener> {
        let dir_path = base_dir.join(format!("ade-mcp-{}", Uuid::now_v7()));
        fs::DirBuilder::new().mode(0o700).create(&dir_path)?;
        let uid = geteuid().as_raw();
        let dm = dir_path.symlink_metadata()?;
        if !dm.is_dir() || dm.uid() != uid || dm.mode() & 0o777 != 0o700 {
            let _ = fs::remove_dir(&dir_path);
            return Err(Error::Denied);
        }
        let socket_path = dir_path.join("ade-mcp.sock");
        let listener = UnixListener::bind(&socket_path).inspect_err(|_| {
            let _ = fs::remove_dir(&dir_path);
        })?;
        let ok = fs::set_permissions(&socket_path, Permissions::from_mode(0o600)).is_ok()
            && listener.set_nonblocking(true).is_ok()
            && socket_path.symlink_metadata().is_ok_and(|m| {
                m.file_type().is_socket() && m.uid() == uid && m.mode() & 0o777 == 0o600
            });
        if !ok {
            let _ = fs::remove_file(&socket_path);
            let _ = fs::remove_dir(&dir_path);
            return Err(Error::Denied);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let (stop_bg, srv_bg) = (Arc::clone(&stop), Arc::clone(&self));
        let accept_thread = thread::Builder::new()
            .name("ade-mcp-uds".into())
            .spawn(move || accept_loop(listener, srv_bg, stop_bg))?;
        Ok(AdeMcpUdsListener {
            socket_path,
            dir_path,
            stop,
            server: self,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn serve_stdio<R: BufRead, W: Write>(&self, mut reader: R, mut writer: W) -> Result<()> {
        while !self.is_revoked() {
            let mut buf = Vec::new();
            let n = reader
                .by_ref()
                .take((MAX_ADE_MCP_LINE_BYTES + 2) as u64)
                .read_until(b'\n', &mut buf)?;
            if n == 0 {
                break;
            }
            let line = match (buf.len() <= MAX_ADE_MCP_LINE_BYTES, String::from_utf8(buf)) {
                (true, Ok(s)) => s,
                _ => {
                    writeln!(writer, "{}", rpc_err(Value::Null, -32600, "Invalid frame"))?;
                    writer.flush()?;
                    break;
                }
            };
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                writeln!(writer, "{}", self.handle_jsonrpc_line(trimmed))?;
                writer.flush()?;
            }
        }
        Ok(())
    }

    pub fn handle_jsonrpc_line(&self, line: &str) -> String {
        if line.len() > MAX_ADE_MCP_LINE_BYTES {
            return rpc_err(Value::Null, -32600, "Request exceeds 64 KiB bound");
        }
        let Ok(req) = serde_json::from_str::<Value>(line) else {
            return rpc_err(Value::Null, -32700, "Malformed JSON");
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = (req.get("jsonrpc").and_then(Value::as_str) == Some("2.0"))
            .then(|| req.get("method").and_then(Value::as_str))
            .flatten()
        else {
            return rpc_err(id, -32600, "Invalid JSON-RPC 2.0 request");
        };
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
        if self.verify_auth(&req, &params).is_err() {
            return rpc_err(id, -32001, "Unauthorized ADE MCP session token");
        }
        match method {
            "initialize" => rpc_ok(
                id,
                json!({"protocolVersion":"2024-11-05","serverInfo":{"name":"hexagon-ade-mcp","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{"listChanged":false}}}),
            ),
            "tools/list" => {
                let tools: Vec<Value> = ADE_MCP_TOOLS
                    .iter()
                    .map(|n| json!({"name":n,"description":format!("Hexagon ADE tool {n}"),"inputSchema":{"type":"object"}}))
                    .collect();
                rpc_ok(id, json!({ "tools": tools }))
            }
            "tools/call" => self.handle_tool_call(id, &params),
            _ => rpc_err(id, -32601, "Method not found"),
        }
    }

    fn scope_ok(&self, obj: &Value) -> bool {
        let eq = |k, want: &str| obj.get(k).and_then(Value::as_str).is_none_or(|v| v == want);
        eq("session_id", self.binding.session_id.as_str())
            && eq(
                "workspace_scope_id",
                self.binding.workspace_scope_id.as_str(),
            )
    }

    fn verify_auth(&self, req: &Value, params: &Value) -> Result<()> {
        if self.is_revoked() || !self.scope_ok(params) {
            return Err(Error::Denied);
        }
        let supplied = params
            .get("_meta")
            .and_then(|m| m.get("auth_token"))
            .and_then(Value::as_str)
            .or_else(|| params.get("auth_token").and_then(Value::as_str))
            .or_else(|| req.get("auth_token").and_then(Value::as_str))
            .ok_or(Error::Denied)?;
        hmac::verify(
            &self.token_mac_key,
            supplied.as_bytes(),
            self.token_tag.as_ref(),
        )
        .map_err(|_| Error::Denied)
    }

    fn handle_tool_call(&self, id: Value, params: &Value) -> String {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return rpc_err(id, -32602, "Missing tool name");
        };
        let args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !args.is_object() {
            return rpc_err(id, -32602, "Tool arguments must be a JSON object");
        }
        if !self.scope_ok(&args) {
            return rpc_err(id, -32001, "Cross-session or cross-workspace call denied");
        }
        let (root, sid) = (self.work_root.clone(), self.binding.session_id.clone());
        let Ok(mode) = self.store.db.call(move |db| {
            root.check(db)?;
            effective_session_permission(db, &sid)
        }) else {
            return rpc_err(id, -32001, "Session binding or permission check failed");
        };
        if mode == CoreMode::ReadOnlyPlan
            && matches!(
                name,
                TOOL_BROWSER_INTERACT | TOOL_HEX_PROC_START | TOOL_HEX_PROC_STOP
            )
        {
            return rpc_err(id, -32003, "Denied by ReadOnlyPlan (L0) policy");
        }
        match self.dispatch_tool(name, &args, mode) {
            Ok(text) => rpc_ok(
                id,
                json!({"content":[{"type":"text","text":self.scrub(&text)}],"isError":false}),
            ),
            Err((code, msg)) => rpc_err(id, code, &self.scrub(&msg)),
        }
    }

    fn dispatch_tool(
        &self,
        name: &str,
        args: &Value,
        mode: CoreMode,
    ) -> std::result::Result<String, (i32, String)> {
        let (canary, b) = (self.token.as_bytes(), &self.binding);
        if ADE_MCP_TOOLS[..5].contains(&name) {
            self.browser
                .ensure_session_bound(
                    b.session_id.clone(),
                    b.workspace_scope_id.clone(),
                    b.generation.clone(),
                )
                .map_err(|e| (-32003, format!("Browser tool denied: {e}")))?;
            self.browser
                .invoke(&BrowserInvokeRequest {
                    session_id: &b.session_id,
                    workspace_scope_id: &b.workspace_scope_id,
                    generation: &b.generation,
                    mode,
                    tool_name: name,
                    args,
                    secret: canary,
                })
                .map_err(|e| (-32003, format!("Browser tool denied: {e}")))
        } else {
            self.work_root.dispatch_proc_or_plan(
                &self.store,
                &self.proc_host,
                (&b.session_id, &b.workspace_scope_id),
                (name, args, canary),
            )
        }
    }

    fn scrub(&self, raw: &str) -> String {
        let mut r = SecretRedactor::new();
        r.register_canary(self.token.as_str());
        let pre = raw.replace(self.token.as_str(), "[REDACTED]");
        let out = serde_json::from_str::<Value>(&pre).map_or_else(
            |_| r.redact_for_diagnostic(&pre),
            |mut v| {
                scrub_json_val(&r, &mut v, None);
                v.to_string()
            },
        );
        if out.contains(self.token.as_str()) {
            "[REDACTED]".into()
        } else {
            out
        }
    }
}

fn scrub_json_val(r: &SecretRedactor, val: &mut Value, key: Option<&str>) {
    match val {
        Value::String(s) if key != Some("plan_digest") => *s = r.redact_for_diagnostic(s),
        Value::Array(arr) => arr.iter_mut().for_each(|v| scrub_json_val(r, v, None)),
        Value::Object(m) => m
            .iter_mut()
            .for_each(|(k, v)| scrub_json_val(r, v, Some(k))),
        _ => {}
    }
}

fn accept_loop(listener: UnixListener, server: Arc<AdeMcpServer>, stop: Arc<AtomicBool>) {
    let mut workers: Vec<(UnixStream, thread::JoinHandle<()>)> = Vec::new();
    while !stop.load(Ordering::Acquire) && !server.is_revoked() {
        workers.retain(|(_, h)| !h.is_finished());
        let mut fds = [PollFd::new(listener.as_fd(), PollFlags::POLLIN)];
        match poll(&mut fds, PollTimeout::from(25_u16)) {
            Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => break,
            Ok(_) => {}
        }
        let Ok((stream, _)) = listener.accept() else {
            continue;
        };
        if workers.len() >= MAX_CONNECTIONS
            || !getpeereid(&stream).is_ok_and(|(u, _)| u == geteuid())
        {
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        let timeout = Some(Duration::from_secs(5));
        let _ = (
            stream.set_nonblocking(false),
            stream.set_read_timeout(timeout),
            stream.set_write_timeout(timeout),
        );
        let (Ok(sh), Ok(rs)) = (stream.try_clone(), stream.try_clone()) else {
            continue;
        };
        let srv = Arc::clone(&server);
        if let Ok(h) = thread::Builder::new()
            .name("ade-mcp-conn".into())
            .spawn(move || {
                let _ = srv.serve_stdio(BufReader::new(rs), stream);
            })
        {
            workers.push((sh, h));
        }
    }
    for (s, h) in workers {
        let _ = s.shutdown(Shutdown::Both);
        let _ = h.join();
    }
}

fn rpc_ok(id: Value, result: Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()
}

fn rpc_err(id: Value, code: i32, message: &str) -> String {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}).to_string()
}
