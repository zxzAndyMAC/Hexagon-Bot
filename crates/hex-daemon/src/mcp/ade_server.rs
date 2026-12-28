//! Built-in local ADE MCP Server (`P0-5`, `INV-ADE-15, 16, 17`).
//! On-demand `0o700` dir + `0o600` UDS / stdio JSON-RPC 2.0 server with constant-time
//! 256-bit per-session auth token, recursive `effective_session_permission`, and
pub use super::AdeMcpUdsListener;
use super::cred_free_bridge::mint_session_token;
use crate::hooks::{run_ade_post_tool, run_ade_pre_tool};
use crate::transport::wire::ask_wizard::{self, ade::Binding as AskBinding};
use crate::transport::wire::{AdeWorkRoot, browser_tools, effective_session_permission};
use crate::{Error, Result, pty::proc_host::ManagedProcHost, store::Store};
use browser_tools::TOOL_BROWSER_INTERACT;
use hex_core::SessionPermissionMode as CoreMode;
use hex_protocol::{BotId, SessionId, WorkspaceScopeId};
use ring::hmac;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

pub(crate) use super::exposure::GroupCoordBinding;
pub use super::exposure::{ADE_MCP_TOOLS, AdeToolSurface, SESSION_CONTROL_MCP_TOOLS};
#[derive(Clone, Debug)]
pub struct AdeMcpSessionBinding {
    pub session_id: SessionId,
    pub workspace_scope_id: WorkspaceScopeId,
    pub generation: String,
    pub workspace_path: PathBuf,
}

pub(crate) type ApproveMcp =
    Arc<dyn Fn(&str, bool, CoreMode, &AtomicBool) -> Result<()> + Send + Sync>;

pub(crate) type ControlledExecutor =
    Arc<dyn Fn(&str, &Value, &AtomicBool) -> Result<String> + Send + Sync>;

pub struct AdeMcpServer {
    controlled: Option<(Vec<hex_agent::ToolDefinition>, ControlledExecutor)>,
    pub(super) observed: Arc<AtomicBool>,
    group_coord: Option<GroupCoordBinding>,
    ask: Option<AskBinding>,
    approve_mcp: Option<ApproveMcp>,
    surface: AdeToolSurface,
    external: Option<super::registry::Route>,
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

impl AdeMcpServer {
    pub fn new(
        store: Store,
        binding: AdeMcpSessionBinding,
        proc_host: Arc<ManagedProcHost>,
        browser: Arc<AdeBrowserGateway>,
    ) -> Result<Self> {
        let (binding, work_root) = binding.verify(&store)?;
        let external = binding.external(&store, None).ok();
        let mut server = Self::new_session_control(store, binding.session_id.clone(), None)?;
        server.surface = if external
            .as_ref()
            .is_some_and(|r| server.store.external_rows(r).is_ok_and(|v| !v.is_empty()))
        {
            AdeToolSurface::FullWorkspaceWithExternalMcp
        } else {
            AdeToolSurface::FullWorkspaceAde
        };
        server.group_coord = GroupCoordBinding::single(&server.store, &binding.session_id);
        server.external = external;
        server.binding = binding;
        server.work_root = Some(work_root);
        server.proc_host = Some(proc_host);
        server.browser = Some(browser);
        Ok(server)
    }

    pub(crate) fn for_launcher(
        store: Store,
        binding: AdeMcpSessionBinding,
        bot: BotId,
        approve: ApproveMcp,
        controlled: Option<(Vec<hex_agent::ToolDefinition>, ControlledExecutor)>,
    ) -> Result<Self> {
        if let Some(controlled) = controlled {
            // Never expose proc_start or external servers as alternative command channels.
            let mut server =
                Self::new_session_control(store, binding.session_id.clone(), Some(bot))?;
            let (binding, root) = binding.verify(&server.store)?;
            server.work_root = Some(root);
            server.binding = binding;
            server.surface = AdeToolSurface::ControlledCodexWorkspace;
            server.controlled = Some(controlled);
            return Ok(server);
        }
        let route = binding.external(&store, Some(bot.clone()))?;
        if store.external_rows(&route)?.is_empty() {
            return Err(Error::Denied);
        }
        let mut server = Self::new(
            store,
            binding,
            Arc::clone(ManagedProcHost::global()),
            Arc::new(AdeBrowserGateway::new(None)),
        )?;
        server.ask = AskBinding::capture(&server.store, &server.binding.session_id, Some(&bot));
        server.group_coord =
            GroupCoordBinding::capture(&server.store, &server.binding.session_id, &bot)?;
        server.bot_id = Some(bot);
        server.external = Some(route);
        server.approve_mcp = Some(approve);
        server.surface = AdeToolSurface::FullWorkspaceWithExternalMcp;
        Ok(server)
    }

    pub fn new_session_control(
        store: Store,
        session_id: SessionId,
        bot_id: Option<BotId>,
    ) -> Result<Self> {
        let (token, token_mac_key, token_tag) = mint_session_token()?;
        let group_coord = bot_id
            .as_ref()
            .map(|b| GroupCoordBinding::capture(&store, &session_id, b))
            .transpose()?
            .flatten();
        Ok(Self {
            group_coord,
            surface: AdeToolSurface::SessionControlOnly,
            controlled: None,
            observed: Arc::default(),
            external: None,
            ask: AskBinding::capture(&store, &session_id, bot_id.as_ref()),
            approve_mcp: None,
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
        if let Some(route) = &self.external
            && let Ok(mut all) = self.store.mcp.external.lock()
        {
            all.remove(route);
        }
        if let Some(ref b) = self.browser {
            b.revoke_session(&self.binding.session_id);
        }
    }

    pub(super) fn respond(&self, req: &Value, id: Value) -> String {
        let Some(method) = req["method"].as_str().filter(|_| req["jsonrpc"] == "2.0") else {
            return rpc_err(id, -32600, "Invalid JSON-RPC 2.0 request");
        };
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
        if self.verify_auth(req, &params).is_err() {
            return rpc_err(id, -32001, "Unauthorized ADE MCP session token");
        }
        match method {
            "initialize" => rpc_ok(
                id,
                json!({"protocolVersion":"2024-11-05","serverInfo":{"name":"hexagon-ade-mcp","version":env!("CARGO_PKG_VERSION")},"capabilities":{"tools":{"listChanged":false}}}),
            ),
            "tools/list" => {
                let mut tools =
                    super::exposure::ade_tools(self.surface, &self.store, self.external.as_ref());
                if let Some((definitions, _)) = &self.controlled {
                    tools.extend(
                        definitions
                            .iter()
                            .map(|t| json!({"name":t.name,"inputSchema":t.schema})),
                    );
                }
                if self.coordinator(&params).is_some() {
                    tools.extend(GroupCoordBinding::definitions());
                }
                if self.ask_binding(&params).is_some() {
                    ask_wizard::append_ade_tool_if_enabled(&mut tools);
                }
                super::exposure::annotate(&mut tools);
                rpc_ok(id, json!({ "tools": tools }))
            }
            "tools/call" => self.handle_tool_call(id, &params),
            _ => rpc_err(id, -32601, "Method not found"),
        }
    }

    fn coordinator(&self, params: &Value) -> Option<&GroupCoordBinding> {
        self.group_coord
            .as_ref()
            .filter(|b| b.matches_rpc(&self.store, &self.binding, params))
    }
    fn ask_binding(&self, params: &Value) -> Option<&AskBinding> {
        self.ask
            .as_ref()
            .filter(|ask| ask.allowed(&self.store, &self.binding, params))
    }

    fn verify_auth(&self, req: &Value, params: &Value) -> Result<()> {
        if self.is_revoked() || !self.binding.scope_ok(self.surface, params) {
            return Err(Error::Denied);
        }
        let supplied = params["_meta"]["auth_token"]
            .as_str()
            .or_else(|| params["auth_token"].as_str())
            .or_else(|| req["auth_token"].as_str())
            .ok_or(Error::Denied)?;
        hmac::verify(
            &self.token_mac_key,
            supplied.as_bytes(),
            self.token_tag.as_ref(),
        )
        .map_err(|_| Error::Denied)
    }

    fn handle_tool_call(&self, id: Value, params: &Value) -> String {
        self.observed.store(true, Ordering::Release);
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
        if !self.binding.scope_ok(self.surface, &args)
            || args.to_string().contains(self.auth_token())
        {
            return rpc_err(id, -32001, "Cross-session or cross-workspace call denied");
        }
        if GroupCoordBinding::is_group_tool(name) {
            let Some(b) = self.coordinator(params) else {
                return rpc_err(id, -32003, "Group coordination unavailable");
            };
            let out = b.invoke_ade(&self.store, name, args, &self.token, self.revoked.clone());
            return self.format_tool_result(id, out);
        }
        if name == ask_wizard::TOOL_ASK_QUESTION {
            let Some(ask) = self.ask_binding(params) else {
                return rpc_err(id, -32003, "Question unavailable");
            };
            return self.format_tool_result(id, ask.call(&self.store, &self.revoked, args));
        }
        if self.surface == AdeToolSurface::SessionControlOnly
            || (matches!(
                self.surface,
                AdeToolSurface::FullWorkspaceWithExternalMcp
                    | AdeToolSurface::ControlledCodexWorkspace
            ) && SESSION_CONTROL_MCP_TOOLS.contains(&name))
        {
            let out = super::dispatch_session_control_mcp(
                &self.store,
                &self.binding.session_id,
                self.bot_id.as_ref(),
                name,
                &args,
            );
            return self.format_tool_result(id, out);
        }
        if let Some((definitions, execute)) = &self.controlled {
            if !definitions.iter().any(|t| t.name == name) || self.is_revoked() {
                return rpc_err(id, -32003, "Workspace tool unavailable");
            }
            let result = execute(name, &args, &self.revoked)
                .map_err(|_| (-32003, "Workspace action denied or failed".to_owned()));
            return self.format_tool_result(id, result);
        }
        let external = self.external.is_some() && super::exposure::is_mcp_meta_tool(name);
        if !external && !ADE_MCP_TOOLS.contains(&name) {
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
            && (external
                || matches!(
                    name,
                    TOOL_BROWSER_INTERACT | TOOL_HEX_PROC_START | TOOL_HEX_PROC_STOP
                ))
        {
            return rpc_err(id, -32003, "Denied by ReadOnlyPlan (L0) policy");
        }
        let (effective_args, hook_req) = match run_ade_pre_tool(
            &self.store,
            &self.binding.session_id,
            &self.binding.workspace_scope_id,
            &self.binding.workspace_path,
            mode,
            name,
            args.clone(),
        ) {
            Ok(res) => res,
            Err(reason) => return rpc_err(id, -32003, &self.scrub(&reason)),
        };
        if !effective_args.is_object() || !self.binding.scope_ok(self.surface, &effective_args) {
            return rpc_err(id, -32001, "Rewritten tool arguments failed scope check");
        }
        let mut out = self.dispatch_tool(name, &effective_args, mode, &args);
        run_ade_post_tool(&self.store, hook_req.as_ref(), &mut out);
        self.format_tool_result(id, out)
    }

    fn format_tool_result(
        &self,
        id: Value,
        out: std::result::Result<String, (i32, String)>,
    ) -> String {
        match out {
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
        original: &Value,
    ) -> std::result::Result<String, (i32, String)> {
        let (canary, b) = (self.token.as_bytes(), &self.binding);
        if super::exposure::is_mcp_meta_tool(name) {
            return self
                .external
                .as_ref()
                .filter(|_| !args.to_string().contains(self.token.as_str()))
                .ok_or(Error::Denied)
                .and_then(|route| {
                    route.external_tool(
                        &self.store,
                        name,
                        (original, args),
                        mode,
                        self.approve_mcp.as_ref(),
                        &self.revoked,
                    )
                })
                .map_err(|_| (-32003, "External MCP tool denied".into()));
        }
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

pub(super) fn rpc_err(id: Value, code: i32, message: &str) -> String {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}).to_string()
}
