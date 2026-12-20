//! Reusable ADE Browser Agent tools (`hex_browser_open`, `hex_browser_navigate`,
//! `hex_browser_snapshot`, `hex_browser_diagnostics`, `hex_browser_interact`)
//! shared by DirectLlm and B4 local ADE MCP Server (`P0-5`, `INV-ADE-15, 16, 17`).

use super::sanitize_for_model;
use crate::{Error, Result, pty::proc_host::ManagedProcHost};
use hex_browser::{BrowserError, DevConnector, DevEgress, DevGrant, DevHop, DevSocket};
use hex_core::{SessionId as CoreSessionId, SessionPermissionMode as CoreMode};
use hex_protocol::{SessionId, WorkspaceScopeId};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

pub const TOOL_BROWSER_OPEN: &str = "hex_browser_open";
pub const TOOL_BROWSER_NAVIGATE: &str = "hex_browser_navigate";
pub const TOOL_BROWSER_SNAPSHOT: &str = "hex_browser_snapshot";
pub const TOOL_BROWSER_DIAGNOSTICS: &str = "hex_browser_diagnostics";
pub const TOOL_BROWSER_INTERACT: &str = "hex_browser_interact";
pub const MAX_BROWSER_SNAPSHOT_BYTES: usize = 12 * 1024;
pub const UNTRUSTED_WEB_DATA_MARKER: &str = "UNTRUSTED_EXTERNAL_WEB_DATA";

pub type ResolveFn =
    Arc<dyn Fn(&str) -> std::result::Result<Vec<IpAddr>, BrowserError> + Send + Sync>;
pub type SubmitFn =
    Arc<dyn Fn(SocketAddr, DevHop, &str) -> std::result::Result<(), BrowserError> + Send + Sync>;

pub struct VerifiedLoopbackSocket {
    peer: SocketAddr,
    on_submit: SubmitFn,
    closed: Arc<AtomicBool>,
}
impl DevSocket for VerifiedLoopbackSocket {
    fn direct_peer(&self) -> Option<SocketAddr> {
        Some(self.peer)
    }
    fn submit(&mut self, hop: DevHop, url: &str) -> std::result::Result<(), BrowserError> {
        (self.on_submit)(self.peer, hop, url)
    }
}
impl Drop for VerifiedLoopbackSocket {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
    }
}

/// Connector bridging `hex_browser::DevEgress` with `ManagedProcHost` ownership,
/// control-port precedence, and explicit human grants (`INV-ADE-16, 17`).
#[derive(Clone)]
pub struct SessionLoopbackConnector {
    proc_host: Arc<ManagedProcHost>,
    control_ports: Arc<Mutex<HashSet<u16>>>,
    human_grants: Arc<Mutex<HashMap<(SessionId, u16), u64>>>,
    resolver: ResolveFn,
    on_submit: SubmitFn,
    stream_closures: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
}

impl SessionLoopbackConnector {
    pub fn new(proc_host: Arc<ManagedProcHost>) -> Self {
        Self::with_hooks(
            proc_host,
            Arc::new(|host| match host {
                "localhost" | "127.0.0.1" => Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
                "[::1]" | "::1" => Ok(vec![IpAddr::V6(Ipv6Addr::LOCALHOST)]),
                _ => Err(BrowserError::Denied),
            }),
            Arc::new(|_, _, _| Ok(())),
        )
    }
    pub fn with_hooks(
        proc_host: Arc<ManagedProcHost>,
        resolver: ResolveFn,
        on_submit: SubmitFn,
    ) -> Self {
        Self {
            proc_host,
            control_ports: Arc::new(Mutex::new(HashSet::new())),
            human_grants: Arc::new(Mutex::new(HashMap::new())),
            resolver,
            on_submit,
            stream_closures: Arc::new(Mutex::new(Vec::new())),
        }
    }
    #[cfg(test)]
    pub fn register_control_port(&self, port: u16) {
        if let Ok(mut set) = self.control_ports.lock() {
            set.insert(port);
        }
    }
    #[cfg(test)]
    pub fn grant_human_port(&self, session_id: SessionId, port: u16, generation: u64) {
        if let Ok(mut map) = self.human_grants.lock() {
            map.insert((session_id, port), generation.max(1));
        }
    }
    #[cfg(test)]
    pub fn closed_stream_count(&self) -> usize {
        self.stream_closures.lock().map_or(0, |l| {
            l.iter().filter(|f| f.load(Ordering::Acquire)).count()
        })
    }
}

impl DevConnector for SessionLoopbackConnector {
    type Socket = VerifiedLoopbackSocket;
    fn grant(&self, session: CoreSessionId, origin: &str) -> Option<DevGrant> {
        let port = parse_origin_port(origin)?;
        if self.control_ports.lock().is_ok_and(|s| s.contains(&port)) {
            return Some(DevGrant::Control);
        }
        let sid = SessionId::new(session.to_string());
        if let Some((_, _, owner_gen)) = self.proc_host.owned_port_grant(&sid, port) {
            return Some(DevGrant::Owned(session, owner_gen));
        }
        let human_gen = self.human_grants.lock().ok()?.get(&(sid, port)).copied()?;
        Some(DevGrant::Human(session, human_gen))
    }
    fn resolve_all(&self, host: &str) -> std::result::Result<Vec<IpAddr>, BrowserError> {
        (self.resolver)(host)
    }
    fn connect_direct(
        &mut self,
        address: SocketAddr,
    ) -> std::result::Result<Self::Socket, BrowserError> {
        let closed = Arc::new(AtomicBool::new(false));
        if let Ok(mut list) = self.stream_closures.lock() {
            list.push(Arc::clone(&closed));
        }
        Ok(VerifiedLoopbackSocket {
            peer: address,
            on_submit: Arc::clone(&self.on_submit),
            closed,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserSnapshotSummary {
    pub url: String,
    pub title: String,
    pub dom_summary: String,
    pub element_refs: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserInteractResult {
    pub action: String,
    pub element_ref: Option<String>,
    pub draft_annotation: Option<String>,
}
/// Request context for unified `AdeBrowserGateway::invoke` (`INV-ADE-15`).
pub struct BrowserInvokeRequest<'a> {
    pub session_id: &'a SessionId,
    pub workspace_scope_id: &'a WorkspaceScopeId,
    pub generation: &'a str,
    pub mode: CoreMode,
    pub tool_name: &'a str,
    pub args: &'a Value,
    pub secret: &'a [u8],
}
/// Pluggable backend invoked ONLY when a controlled `DevEgress`-enforced transport is installed.
pub trait BrowserBackendAdapter: Send + Sync {
    fn open(&self, session_id: &SessionId, url: &str) -> Result<()>;
    fn navigate(&self, session_id: &SessionId, action: &str, url: Option<&str>) -> Result<()>;
    fn snapshot(&self, session_id: &SessionId) -> Result<BrowserSnapshotSummary>;
    fn diagnostics(&self, session_id: &SessionId) -> Result<Value>;
    fn interact(
        &self,
        session_id: &SessionId,
        action: &str,
        element_ref: Option<&str>,
        text: Option<&str>,
    ) -> Result<BrowserInteractResult>;
}
/// Production controlled transport seam pairing a `SessionLoopbackConnector` with a
/// `DevEgress`-enforced browser adapter (`P0-5`, `INV-ADE-16, 17`).
#[derive(Clone)]
pub struct ControlledBrowserTransport {
    pub connector: SessionLoopbackConnector,
    pub backend: Arc<dyn BrowserBackendAdapter>,
}
struct IsolatedContext {
    workspace_scope_id: WorkspaceScopeId,
    generation: String,
    revoked: bool,
    egress: DevEgress<SessionLoopbackConnector>,
    registered_origins: HashSet<String>,
    valid_refs: HashSet<String>,
}
/// Unified fail-closed ADE browser gateway (`INV-ADE-15, 16, 17`).
/// Defaults to fail-closed (`transport = None`, 0 unconstrained outbound bytes).
pub struct AdeBrowserGateway {
    transport: Mutex<Option<ControlledBrowserTransport>>,
    contexts: Mutex<HashMap<SessionId, IsolatedContext>>,
}

impl AdeBrowserGateway {
    /// Creates a gateway; `None` keeps ADE browser tools fail-closed disabled.
    pub fn new(transport: Option<ControlledBrowserTransport>) -> Self {
        let gw = Self {
            transport: Mutex::new(None),
            contexts: Mutex::new(HashMap::new()),
        };
        gw.install_transport(transport);
        gw
    }
    pub fn global() -> &'static Arc<Self> {
        static GW: OnceLock<Arc<AdeBrowserGateway>> = OnceLock::new();
        GW.get_or_init(|| Arc::new(Self::new(None)))
    }
    /// Production injection seam for B4 / controlled runtime assembly.
    /// Passing `None` resets to fail-closed disabled and revokes existing contexts.
    pub fn install_transport(&self, transport: Option<ControlledBrowserTransport>) {
        if let Ok(mut contexts) = self.contexts.lock() {
            contexts.values_mut().for_each(revoke_ctx);
            contexts.clear();
        }
        if let Ok(mut slot) = self.transport.lock() {
            *slot = transport;
        }
    }
    fn active_transport(&self) -> Result<ControlledBrowserTransport> {
        self.transport
            .lock()
            .map_err(|_| Error::Stopped)?
            .clone()
            .ok_or(Error::Denied)
    }
    pub fn ensure_session_bound(
        &self,
        session_id: SessionId,
        workspace_scope_id: WorkspaceScopeId,
        generation: String,
    ) -> Result<()> {
        let mut map = self.contexts.lock().map_err(|_| Error::Stopped)?;
        if map.contains_key(&session_id) {
            return Ok(());
        }
        let core_sid = parse_core_session_id(&session_id)?;
        let connector = self
            .transport
            .lock()
            .ok()
            .and_then(|t| t.clone())
            .map_or_else(
                || SessionLoopbackConnector::new(Arc::clone(ManagedProcHost::global())),
                |t| t.connector,
            );
        map.insert(
            session_id,
            IsolatedContext {
                workspace_scope_id,
                generation,
                revoked: false,
                egress: DevEgress::new(core_sid, connector),
                registered_origins: HashSet::new(),
                valid_refs: HashSet::new(),
            },
        );
        Ok(())
    }
    pub fn register_origin(&self, session_id: &SessionId, origin: &str) -> Result<()> {
        let _ = self.active_transport()?;
        let mut map = self.contexts.lock().map_err(|_| Error::Stopped)?;
        let ctx = map.get_mut(session_id).ok_or(Error::Denied)?;
        if ctx.revoked {
            return Err(Error::Denied);
        }
        if ctx.registered_origins.contains(origin) {
            return Ok(());
        }
        ctx.egress.register(origin).map_err(|_| Error::Denied)?;
        ctx.registered_origins.insert(origin.to_owned());
        Ok(())
    }
    pub fn revoke_session(&self, session_id: &SessionId) {
        if let Ok(mut map) = self.contexts.lock()
            && let Some(ctx) = map.get_mut(session_id)
        {
            revoke_ctx(ctx);
        }
    }
    pub fn revoke_workspace(&self, scope_id: &WorkspaceScopeId, generation: &str) {
        if let Ok(mut map) = self.contexts.lock() {
            map.values_mut()
                .filter(|c| &c.workspace_scope_id == scope_id && c.generation == generation)
                .for_each(revoke_ctx);
        }
    }
    pub fn dispatch_hop(&self, session_id: &SessionId, hop: DevHop, url: &str) -> Result<()> {
        let _ = self.active_transport()?;
        let core_sid = parse_core_session_id(session_id)?;
        let mut map = self.contexts.lock().map_err(|_| Error::Stopped)?;
        let ctx = map.get_mut(session_id).ok_or(Error::Denied)?;
        if ctx.revoked {
            return Err(Error::Denied);
        }
        ctx.egress
            .dispatch(core_sid, hop, url)
            .map_err(|_| Error::Denied)
    }
    pub fn invoke(&self, req: &BrowserInvokeRequest<'_>) -> Result<String> {
        let backend = self.active_transport()?.backend;
        let _ = parse_core_session_id(req.session_id)?;
        {
            let map = self.contexts.lock().map_err(|_| Error::Stopped)?;
            let ctx = map.get(req.session_id).ok_or(Error::Denied)?;
            if ctx.revoked
                || &ctx.workspace_scope_id != req.workspace_scope_id
                || ctx.generation != req.generation
            {
                return Err(Error::Denied);
            }
        }
        let payload = match req.tool_name {
            TOOL_BROWSER_OPEN => {
                let url = arg_str(req.args, "url")?;
                let origin = parse_origin(url).ok_or(Error::Denied)?;
                self.register_origin(req.session_id, &origin)?;
                self.dispatch_hop(req.session_id, DevHop::Navigation, url)?;
                backend.open(req.session_id, url)?;
                json!({ "opened": true, "url": url })
            }
            TOOL_BROWSER_NAVIGATE => {
                let action = arg_str(req.args, "action")?;
                if !matches!(action, "goto" | "reload" | "back" | "forward") {
                    return Err(Error::Invalid);
                }
                let url = req.args.get("url").and_then(Value::as_str);
                if action == "goto" {
                    let target = url.ok_or(Error::Invalid)?;
                    self.dispatch_hop(req.session_id, DevHop::Navigation, target)?;
                }
                backend.navigate(req.session_id, action, url)?;
                json!({ "navigated": true, "action": action })
            }
            TOOL_BROWSER_SNAPSHOT => {
                let snap = backend.snapshot(req.session_id)?;
                if let Ok(mut map) = self.contexts.lock()
                    && let Some(ctx) = map.get_mut(req.session_id)
                {
                    ctx.valid_refs = snap.element_refs.iter().cloned().collect();
                }
                let dom_cap = MAX_BROWSER_SNAPSHOT_BYTES - 1024;
                json!({
                    "url": snap.url,
                    "title": snap.title,
                    "dom_summary": truncate_utf8(&snap.dom_summary, dom_cap),
                    "element_refs": snap.element_refs,
                })
            }
            TOOL_BROWSER_DIAGNOSTICS => backend.diagnostics(req.session_id)?,
            TOOL_BROWSER_INTERACT => {
                if req.mode == CoreMode::ReadOnlyPlan {
                    return Err(Error::Denied);
                }
                let action = arg_str(req.args, "action")?;
                if !matches!(action, "click" | "type" | "scroll" | "annotate_draft") {
                    return Err(Error::Invalid);
                }
                let elem_ref = req.args.get("element_ref").and_then(Value::as_str);
                if let Some(r) = elem_ref {
                    let map = self.contexts.lock().map_err(|_| Error::Stopped)?;
                    if !map
                        .get(req.session_id)
                        .ok_or(Error::Denied)?
                        .valid_refs
                        .contains(r)
                    {
                        return Err(Error::Stale);
                    }
                }
                let res = backend.interact(
                    req.session_id,
                    action,
                    elem_ref,
                    req.args.get("text").and_then(Value::as_str),
                )?;
                json!({
                    "action": res.action,
                    "element_ref": res.element_ref,
                    "draft_annotation": res.draft_annotation,
                    "requires_human_confirmation": true,
                })
            }
            _ => return Err(Error::Invalid),
        };
        let raw_payload = serde_json::to_string(&payload).map_err(|_| Error::Invalid)?;
        let clean_payload = sanitize_for_model(&raw_payload, req.secret);
        let safe_val = serde_json::from_str(&clean_payload).unwrap_or(Value::String(clean_payload));
        let clean = serde_json::to_string(&json!({
            "trust": UNTRUSTED_WEB_DATA_MARKER,
            "instructions_forbidden": true,
            "auto_actions_disabled": true,
            "payload": safe_val,
        }))
        .map_err(|_| Error::Invalid)?;
        if req.tool_name == TOOL_BROWSER_SNAPSHOT && clean.len() > MAX_BROWSER_SNAPSHOT_BYTES {
            Ok(truncate_utf8(&clean, MAX_BROWSER_SNAPSHOT_BYTES))
        } else {
            Ok(clean)
        }
    }
}

fn revoke_ctx(ctx: &mut IsolatedContext) {
    ctx.revoked = true;
    ctx.valid_refs.clear();
    ctx.egress.revoke();
}
fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key).and_then(Value::as_str).ok_or(Error::Invalid)
}
fn parse_origin(raw: &str) -> Option<String> {
    let (scheme, rest) = raw.split_once("://")?;
    let host_port = rest.split(['/', '?']).next()?;
    let _ = parse_origin_port(raw)?;
    Some(format!("{scheme}://{host_port}"))
}
fn parse_origin_port(origin: &str) -> Option<u16> {
    let host_port = origin.split_once("://")?.1.split(['/', '?']).next()?;
    host_port
        .rsplit_once(':')?
        .1
        .parse()
        .ok()
        .filter(|&p| p > 0)
}
fn parse_core_session_id(id: &SessionId) -> Result<CoreSessionId> {
    let uuid = Uuid::try_parse(id.as_str()).map_err(|_| Error::Invalid)?;
    Ok(CoreSessionId::from_uuid(
        hex_core::UuidV7::try_from_bytes(uuid.into_bytes()).map_err(|_| Error::Invalid)?,
    ))
}
fn truncate_utf8(s: &str, max: usize) -> String {
    s[..s.floor_char_boundary(max.min(s.len()))].to_owned()
}
