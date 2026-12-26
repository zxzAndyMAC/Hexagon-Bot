//! Built-in local ADE MCP Server (`P0-5`, `INV-ADE-15, 16, 17`).
//! On-demand `0o700` dir + `0o600` UDS / stdio JSON-RPC 2.0 server with constant-time
//! 256-bit per-session auth token, recursive `effective_session_permission`, and
//! B2 `browser_tools` / `proc_tools` / `plan_tools` dispatch.

use crate::hooks::{run_ade_post_tool, run_ade_pre_tool};
use crate::transport::wire::ask_wizard::{append_ade_tool_if_enabled, try_dispatch_ade_ask};
use crate::transport::wire::{AdeWorkRoot, browser_tools, effective_session_permission};
use crate::{Error, Result, auth::workspace, pty::proc_host::ManagedProcHost, store::Store};
use browser_tools::{
    TOOL_BROWSER_DIAGNOSTICS, TOOL_BROWSER_INTERACT, TOOL_BROWSER_NAVIGATE, TOOL_BROWSER_OPEN,
    TOOL_BROWSER_SNAPSHOT,
};
use hex_core::SessionPermissionMode as CoreMode;
use hex_protocol::{BotId, SessionId, WorkspaceScopeId};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use zeroize::Zeroizing;

pub(crate) use super::{SessionControlLauncherGuard, is_verified_session_control_launcher};

pub use browser_tools::{
    AdeBrowserGateway, BrowserBackendAdapter, BrowserInteractResult, BrowserInvokeRequest,
    BrowserSnapshotSummary, ControlledBrowserTransport, SessionLoopbackConnector,
};

pub const TOOL_HEX_PROC_START: &str = "hex_proc_start";
pub const TOOL_HEX_PROC_READ_LOG: &str = "hex_proc_read_log";
pub const TOOL_HEX_PROC_LIST_PORTS: &str = "hex_proc_list_ports";
pub const TOOL_HEX_PROC_STOP: &str = "hex_proc_stop";
pub const TOOL_HEX_PLAN_UPDATE_STEP: &str = "hex_plan_update_step";
pub const TOOL_HEX_SESSION_ROTATE: &str = "hex_session_rotate";
pub const TOOL_HEX_SESSION_POLICY_SET: &str = "hex_session_policy_set";
pub const MAX_ADE_MCP_LINE_BYTES: usize = 64 * 1024;

/// Least-privilege tool surface exposed by an [`AdeMcpServer`] instance (`item:692`, §1.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdeToolSurface {
    FullWorkspaceAde,
    SessionControlOnly,
}

/// All 10 tools exposed by the full workspace-bound local ADE MCP server.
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

/// Compile-time allowlist for pure BYOS `SessionControlOnly` MCP surface (0 browser/proc/fs/shell).
pub const SESSION_CONTROL_MCP_TOOLS: [&str; 2] =
    [TOOL_HEX_SESSION_ROTATE, TOOL_HEX_SESSION_POLICY_SET];

fn mint_session_token() -> Result<(Zeroizing<String>, hmac::Key, hmac::Tag)> {
    let mut raw = Zeroizing::new([0u8; 32]);
    let rng = SystemRandom::new();
    rng.fill(raw.as_mut()).map_err(|_| Error::Stopped)?;
    let token = Zeroizing::new(raw.iter().map(|b| format!("{b:02x}")).collect::<String>());
    let key = hmac::Key::generate(hmac::HMAC_SHA256, &rng).map_err(|_| Error::Stopped)?;
    let tag = hmac::sign(&key, token.as_bytes());
    Ok((token, key, tag))
}

#[derive(Clone, Debug)]
pub struct AdeMcpSessionBinding {
    pub session_id: SessionId,
    pub workspace_scope_id: WorkspaceScopeId,
    pub generation: String,
    pub workspace_path: PathBuf,
}

pub struct AdeMcpServer {
    surface: AdeToolSurface,
    binding: AdeMcpSessionBinding,
    bot_id: Option<BotId>,
    work_root: Option<AdeWorkRoot>,
    token: Zeroizing<String>,
    token_mac_key: hmac::Key,
    token_tag: hmac::Tag,
    store: Store,
    proc_host: Option<Arc<ManagedProcHost>>,
    browser: Option<Arc<AdeBrowserGateway>>,
    revoked: Arc<AtomicBool>,
}

pub struct AdeMcpUdsListener {
    guard: super::ade_socket::SocketDirGuard,
    stop: Arc<AtomicBool>,
    server: Arc<AdeMcpServer>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl AdeMcpUdsListener {
    pub fn socket_path(&self) -> &Path {
        self.guard.socket_path()
    }
    pub fn auth_token(&self) -> &str {
        self.server.auth_token()
    }
    pub fn revoke(&self) {
        self.server.revoke();
    }
    pub fn shutdown(&mut self) -> Result<()> {
        self.stop.store(true, Ordering::Release);
        self.server.revoke();
        if let Some(h) = self.accept_thread.take() {
            let _ = h.join();
        }
        self.guard.cleanup()
    }
}

impl Drop for AdeMcpUdsListener {
    fn drop(&mut self) {
        if let Err(err) = self.shutdown() {
            let _ = writeln!(std::io::stderr(), "ade-mcp-uds cleanup failed: {err}");
        }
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
        let (token, token_mac_key, token_tag) = mint_session_token()?;
        Ok(Self {
            surface: AdeToolSurface::FullWorkspaceAde,
            binding: AdeMcpSessionBinding {
                workspace_path: canonical,
                ..binding
            },
            bot_id: None,
            work_root: Some(work_root),
            token,
            token_mac_key,
            token_tag,
            store,
            proc_host: Some(proc_host),
            browser: Some(browser),
            revoked: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn new_session_control(
        store: Store,
        session_id: SessionId,
        bot_id: Option<BotId>,
    ) -> Result<Self> {
        let (token, token_mac_key, token_tag) = mint_session_token()?;
        Ok(Self {
            surface: AdeToolSurface::SessionControlOnly,
            binding: AdeMcpSessionBinding {
                session_id,
                workspace_scope_id: WorkspaceScopeId::new(String::new()),
                generation: String::new(),
                workspace_path: PathBuf::new(),
            },
            bot_id,
            work_root: None,
            token,
            token_mac_key,
            token_tag,
            store,
            proc_host: None,
            browser: None,
            revoked: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn surface(&self) -> AdeToolSurface {
        self.surface
    }
    pub fn auth_token(&self) -> &str {
        self.token.as_str()
    }
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
        if let Some(ref b) = self.browser {
            b.revoke_session(&self.binding.session_id);
        }
    }

    /// Binds a private `0o700` short-root dir + `0o600` Unix domain socket on demand.
    pub fn bind_uds(self: Arc<Self>, _base_dir: &Path) -> Result<AdeMcpUdsListener> {
        let (listener, guard) = super::ade_socket::bind_ade_mcp_socket()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (stop_bg, srv_bg) = (Arc::clone(&stop), Arc::clone(&self));
        let accept_thread = thread::Builder::new()
            .name("ade-mcp-uds".into())
            .spawn(move || super::ade_accept_loop(listener, srv_bg, stop_bg))?;
        Ok(AdeMcpUdsListener {
            guard,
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
                let list: &[&str] = match self.surface {
                    AdeToolSurface::FullWorkspaceAde => &ADE_MCP_TOOLS,
                    AdeToolSurface::SessionControlOnly => &SESSION_CONTROL_MCP_TOOLS,
                };
                let mut tools: Vec<Value> = list
                    .iter()
                    .map(|n| json!({"name":n,"description":format!("Hexagon tool {n}"),"inputSchema":{"type":"object"}}))
                    .collect();
                append_ade_tool_if_enabled(&mut tools);
                rpc_ok(id, json!({ "tools": tools }))
            }
            "tools/call" => self.handle_tool_call(id, &params),
            _ => rpc_err(id, -32601, "Method not found"),
        }
    }

    fn scope_ok(&self, obj: &Value) -> bool {
        let eq = |k, want: &str| obj.get(k).and_then(Value::as_str).is_none_or(|v| v == want);
        eq("session_id", self.binding.session_id.as_str())
            && (self.surface == AdeToolSurface::SessionControlOnly
                || eq("workspace_scope_id", self.binding.workspace_scope_id.as_str()))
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
        if let Some(res) = try_dispatch_ade_ask(
            &self.store, &self.revoked, &self.binding.session_id,
            &self.binding.workspace_scope_id, self.bot_id.as_ref(), name, &args,
        ) {
            return self.format_tool_result(id, res);
        }
        if self.surface == AdeToolSurface::SessionControlOnly {
            let out = super::dispatch_session_control_mcp(
                &self.store, &self.binding.session_id, self.bot_id.as_ref(), name, &args,
            );
            return self.format_tool_result(id, out);
        }
        if !ADE_MCP_TOOLS.contains(&name) {
            return rpc_err(id, -32003, "Denied: unknown ADE tool");
        }
        let Some(root) = self.work_root.clone() else {
            return rpc_err(id, -32001, "Workspace binding required");
        };
        let sid = self.binding.session_id.clone();
        let Ok(mode) = self.store.db.call(move |db| {
            root.check(db)?;
            effective_session_permission(db, &sid)
        }) else {
            return rpc_err(id, -32001, "Session binding or permission check failed");
        };
        if mode == CoreMode::ReadOnlyPlan
            && matches!(name, TOOL_BROWSER_INTERACT | TOOL_HEX_PROC_START | TOOL_HEX_PROC_STOP)
        {
            return rpc_err(id, -32003, "Denied by ReadOnlyPlan (L0) policy");
        }
        let (effective_args, hook_req) = match run_ade_pre_tool(
            &self.store, &self.binding.session_id, &self.binding.workspace_scope_id,
            &self.binding.workspace_path, mode, name, args,
        ) {
            Ok(res) => res,
            Err(reason) => return rpc_err(id, -32003, &self.scrub(&reason)),
        };
        if !effective_args.is_object() || !self.scope_ok(&effective_args) {
            return rpc_err(id, -32001, "Rewritten tool arguments failed scope check");
        }
        let mut out = self.dispatch_tool(name, &effective_args, mode);
        run_ade_post_tool(&self.store, hook_req.as_ref(), &mut out);
        self.format_tool_result(id, out)
    }

    fn format_tool_result(&self, id: Value, out: std::result::Result<String, (i32, String)>) -> String {
        match out {
            Ok(text) => rpc_ok(id, json!({"content":[{"type":"text","text":self.scrub(&text)}],"isError":false})),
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
            let browser = self
                .browser
                .as_ref()
                .ok_or_else(|| (-32003, "Browser gateway unavailable".into()))?;
            browser
                .ensure_session_bound(
                    b.session_id.clone(),
                    b.workspace_scope_id.clone(),
                    b.generation.clone(),
                )
                .map_err(|e| (-32003, format!("Browser tool denied: {e}")))?;
            browser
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
            let work_root = self
                .work_root
                .as_ref()
                .ok_or_else(|| (-32003, "Workspace binding required".into()))?;
            let proc_host = self
                .proc_host
                .as_ref()
                .ok_or_else(|| (-32003, "Process host unavailable".into()))?;
            work_root.dispatch_proc_or_plan(
                &self.store,
                proc_host,
                (&b.session_id, &b.workspace_scope_id),
                (name, args, canary),
            )
        }
    }

    fn scrub(&self, raw: &str) -> String {
        super::scrub_ade_output(self.token.as_str(), raw)
    }
}

fn rpc_ok(id: Value, result: Value) -> String {
    json!({"jsonrpc":"2.0","id":id,"result":result}).to_string()
}

fn rpc_err(id: Value, code: i32, message: &str) -> String {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}).to_string()
}
