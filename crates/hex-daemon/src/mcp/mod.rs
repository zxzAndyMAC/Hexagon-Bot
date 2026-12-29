//! One pool per daemon writer, shared across all of its host connections.
//! The host supplies the policy, server executable and grant. Model arguments
//! can address an indexed tool, never a command, authority or credential.
pub mod ade_server;
pub use ade_server::{
    AdeToolSurface, SESSION_CONTROL_MCP_TOOLS, TOOL_HEX_SESSION_POLICY_SET, TOOL_HEX_SESSION_ROTATE,
};
mod ade_socket;
mod cred_free_bridge;
pub mod exposure;
pub(crate) mod registry;
mod stdio;
use crate::{
    Error, Result,
    auth::{AuthGate, EntropySource, Session},
    store::Store,
};
use hex_core::{
    AutonomyPolicy, LogicalTime, SecretRedactor, WorkspaceScopeId, harness_primitives::*, sha256,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroizing;
pub(crate) fn init(db: &rusqlite::Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS mcp_index(identity TEXT PRIMARY KEY,tools TEXT NOT NULL)",
    )?;
    Ok(())
}
type Resolve = dyn Fn(ResolvedSecretSlot) -> Result<Zeroizing<String>> + Send + Sync;
pub struct Credential {
    id: Uuid,
    reference: SecretRef,
    gate: SecretRefResolverGate,
    resolve: Box<Resolve>,
}
impl Credential {
    /// Rotating the binding creates a new identity even if the redacted
    /// label is reused. No secret material is read until spawn.
    pub fn bind(
        scheme: SecretRefScheme,
        label: &str,
        resolve: impl Fn(ResolvedSecretSlot) -> Result<Zeroizing<String>> + Send + Sync + 'static,
    ) -> Result<Self> {
        let mut source = EntropySource(true);
        let (issuer, gate) = SecretRefPair::bootstrap(&mut source);
        if !source.0 {
            return Err(Error::Stopped);
        }
        let reference = issuer.mint(scheme, label).map_err(|_| Error::Denied)?;
        Ok(Self {
            id: Uuid::now_v7(),
            reference,
            gate,
            resolve: Box::new(resolve),
        })
    }
}
#[derive(Clone)]
pub struct Server {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub workspace: Option<WorkspaceScopeId>,
    pub policy: AutonomyPolicy,
    pub rss_limit: u64,
    pub credential: Option<Arc<Credential>>,
}
impl Server {
    // Include the final path component and its target. Replacing a symlink
    // during a secret callback must invalidate that launch, even when the
    // replacement still names the same interpreter.
    fn executable(&self) -> Result<[(u64, u64, i64, i64); 2]> {
        use std::os::unix::fs::MetadataExt;
        let path = self.program.symlink_metadata()?;
        let target = self.program.metadata()?;
        if !target.is_file() {
            return Err(Error::Denied);
        }
        Ok([path, target].map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec())))
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema_sha256: String,
    pub minimum_tier: u8,
}
impl Tool {
    fn summary(&self) -> Result<McpToolSummary> {
        if self.name.is_empty()
            || self.name.len() > 128
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
            || self.description.len() > 512
            || self.description.chars().any(char::is_control)
            || self.minimum_tier > 3
        {
            return Err(Error::Denied);
        }
        SecretRedactor::new()
            .inspect(&format!("{} {}", self.name, self.description))
            .map_err(|_| Error::Denied)?;
        Ok(McpToolSummary {
            name: self.name.clone(),
            description: self.description.clone(),
            schema_digest: self.schema_sha256.parse().map_err(|_| Error::Invalid)?,
        })
    }
}
#[cfg(test)]
mod write_tests;
pub trait Metrics: Send + Sync {
    #[cfg(test)]
    fn checked(&self) {}
    #[cfg(test)]
    fn write_ready(&self, _offset: usize) -> bool {
        true
    }
    fn now_ms(&self) -> u64;
    fn rss(&self, pid: u32) -> Result<u64>;
}
struct Real(Instant);
impl Metrics for Real {
    fn now_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
    fn rss(&self, pid: u32) -> Result<u64> {
        process_rss(pid)
    }
}
pub fn process_rss(pid: u32) -> Result<u64> {
    if pid < 2 {
        return Err(Error::Invalid);
    }
    let out = std::process::Command::new("/bin/ps")
        .env_clear()
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()?;
    if !out.status.success() {
        return Err(Error::Stopped);
    }
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(1024))
        .filter(|n| *n > 0)
        .ok_or(Error::Invalid)
}
#[derive(Clone)]
struct Grant {
    lifetime: std::sync::Weak<Mutex<Option<u64>>>,
    generation: u64,
}
impl Grant {
    fn live(&self) -> bool {
        self.lifetime
            .upgrade()
            .is_some_and(|g| g.lock().is_ok_and(|v| *v == Some(self.generation)))
    }
}
// Only the final atomic pipe write can move Pending to Delivered. A
// timeout seals the call against a late write even if a monitor has
// already taken the Worker and is still joining its stdio thread.
enum Delivery {
    Pending,
    Delivered,
    Closed,
}
#[derive(Clone)]
struct Dispatch {
    boundary: Arc<std::sync::RwLock<()>>,
    workspace: Option<(crate::store::actor::Actor, WorkspaceGrant)>,
    grant: Grant,
    revision: Arc<Mutex<u64>>,
    delivery: Arc<Mutex<Delivery>>,
    expected: u64,
    binding: Option<Binding>,
    #[cfg(test)]
    pressure: Arc<dyn Metrics>,
}
#[derive(Clone)]
struct Binding {
    actor: crate::store::actor::Actor,
    business: crate::ids::SessionId,
    workspace: Option<WorkspaceScopeId>,
    generation: Option<String>,
}
impl Dispatch {
    fn allowed(&self) -> bool {
        let current = self.binding.as_ref().is_none_or(|b| {
            Store::binding(&b.actor, b.business, b.workspace).is_ok_and(|v| v == b.generation)
        });
        current
            && self.workspace.as_ref().is_none_or(|(actor, g)| {
                let g = g.clone();
                actor.call(move |db| g.check(db)).is_ok()
            })
            && self.live()
    }
    fn live(&self) -> bool {
        self.grant.live() && self.revision.lock().is_ok_and(|v| *v == self.expected)
    }
}

// A reservation lasts through child termination. A resolver that ignores
// cancellation retains its reservation until it returns, bounding detached
// callbacks even when all callers have timed out.
struct Permit(Arc<AtomicUsize>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
struct Running {
    worker: stdio::Worker,
    _permit: Arc<Permit>,
}
struct Slot {
    grants: BTreeMap<Uuid, Grant>,
    fsm: McpServerFsm,
    running: Option<Running>,
    stopping: bool,
    requested_drain: Option<LogicalTime>,
}
impl Slot {
    fn stop(&mut self, now: LogicalTime) -> Option<Running> {
        self.fsm.step(McpEvent::ProcessExited, now);
        self.grants.clear();
        self.stopping = self.running.is_some();
        self.running.take()
    }
}
struct Entry {
    workspace: Option<WorkspaceGrant>,
    // One launcher per identity. Neither the monitor nor configuration
    // invalidation needs this mutex, even during a slow keychain callback.
    launch: Mutex<()>,
    slot: Mutex<Slot>,
    revision: Arc<Mutex<u64>>,
}
impl Entry {
    fn slot(&self) -> Result<std::sync::MutexGuard<'_, Slot>> {
        self.slot.lock().map_err(|_| Error::Stopped)
    }
    fn retire(&self, retired: Option<Running>) -> Result<()> {
        if let Some(running) = retired {
            // Maintain single-instance ownership until the old child has
            // actually been reaped, including across a concurrent idle tick.
            drop(running);
            self.slot()?.stopping = false;
        }
        Ok(())
    }
    fn complete(&self, serial: u64, now: LogicalTime, lost: bool) -> Result<()> {
        let mut slot = self.slot()?;
        // A reaped generation owes no more credits. Never debit or stop
        // its replacement, even when the old receiver timed out.
        if slot.fsm.spawn_count() != serial || slot.running.is_none() {
            return Ok(());
        }
        slot.fsm.step(McpEvent::ToolCallCompleted, now);
        let retired = if lost { slot.stop(now) } else { None };
        drop(slot);
        self.retire(retired)
    }
    fn sample(&self, metrics: &dyn Metrics) -> Result<()> {
        let (pid, serial) = {
            let slot = self.slot()?;
            let Some(w) = &slot.running else {
                return Ok(());
            };
            (w.worker.pid(), slot.fsm.spawn_count())
        };
        // ps, process-group teardown and thread join can all block. Recheck
        // the generation before applying a sample from outside the lock.
        let rss = metrics.rss(pid);
        let now = LogicalTime::new(metrics.now_ms());
        let retired = {
            let mut slot = self.slot()?;
            if slot.fsm.spawn_count() != serial || slot.running.is_none() {
                return Ok(());
            }
            slot.grants.retain(|_, g| g.live());
            let stop = slot.grants.is_empty()
                || slot.running.as_ref().is_some_and(|w| w.worker.finished())
                || match rss {
                    Ok(rss_bytes) => {
                        !slot
                            .fsm
                            .step(McpEvent::RssObserved { rss_bytes }, now)
                            .is_empty()
                            || !slot.fsm.step(McpEvent::Tick, now).is_empty()
                    }
                    Err(_) => true,
                };
            if stop { slot.stop(now) } else { None }
        };
        self.retire(retired)
    }
}
struct Pool {
    slots: BTreeMap<String, Arc<Entry>>,
    metrics: Arc<dyn Metrics>,
    cap: usize,
    reserved: Arc<AtomicUsize>,
}
impl Pool {
    fn reserve(&self) -> Result<Arc<Permit>> {
        self.reserved
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < self.cap).then_some(n + 1)
            })
            .map_err(|_| Error::Exhausted)?;
        Ok(Arc::new(Permit(self.reserved.clone())))
    }
    fn sample(pool: &Mutex<Self>) -> Result<()> {
        let (metrics, entries) = {
            let p = pool.lock().map_err(|_| Error::Stopped)?;
            (
                p.metrics.clone(),
                p.slots.values().cloned().collect::<Vec<_>>(),
            )
        };
        for entry in entries {
            entry.sample(metrics.as_ref())?;
        }
        Ok(())
    }
}
#[derive(Clone)]
pub(crate) enum OwnedClient {
    Registered(Box<RegisteredClient>),
    External(Box<ExternalCall>),
}
#[derive(Clone)]
pub(crate) struct RegisteredClient {
    idle_timeout_ms: u64,
    workspace: Option<WorkspaceGrant>,
    store: Store,
    subject: Uuid,
    grant: Grant,
    key: String,
    server: Server,
    mux: McpMultiplexKey,
    business: Option<(crate::ids::SessionId, Option<String>)>,
}

#[derive(Clone)]
pub(crate) struct LiveServerHandle {
    pub(crate) server_id: String,
    pub(crate) enabled: Arc<Mutex<Option<hex_protocol::McpServerId>>>,
    pub(crate) client: OwnedClient,
}

impl LiveServerHandle {
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
            .lock()
            .is_ok_and(|g| g.as_ref().is_some_and(|id| id.as_str() == self.server_id))
    }
}

pub(crate) fn model_safe_server_id(server_id: &str) -> String {
    if SecretRedactor::new().inspect(server_id).is_ok() {
        server_id.to_owned()
    } else {
        let prefix: String = server_id.chars().take(16).collect();
        format!("mcp-{prefix}")
    }
}

struct LiveMcpSession {
    exposure: exposure::SessionMcpExposure,
    globals: Vec<hex_core::GlobalCapabilityEntry>,
    invokers: HashMap<String, LiveServerHandle>,
    aliases: HashMap<String, String>,
}

fn build_server_aliases(invokers: &HashMap<String, LiveServerHandle>) -> HashMap<String, String> {
    let mut aliases = HashMap::new();
    for canonical in invokers.keys() {
        let safe = model_safe_server_id(canonical);
        aliases.insert(safe, canonical.clone());
        if canonical.len() >= 16 {
            let short: String = canonical.chars().take(16).collect();
            aliases.insert(format!("mcp-{short}"), canonical.clone());
        }
    }
    aliases
}

type Catalogs = Mutex<HashMap<registry::Route, exposure::ExternalCatalog>>;
type Monitor = (mpsc::Sender<()>, thread::JoinHandle<()>);
pub(crate) struct Hub {
    pub(crate) boundary: Arc<std::sync::RwLock<()>>,
    pub(crate) definitions: Arc<exposure::SharedMcpDefinitions>,
    live_sessions: Mutex<HashMap<String, LiveMcpSession>>,
    external: Arc<Catalogs>,
    accounts: cred_free_bridge::Accounts,
    pub(crate) secrets: Arc<dyn crate::platform::SecretStore + Send + Sync>,
    mcp_db: std::sync::OnceLock<crate::store::actor::Actor>,
    pool: Arc<Mutex<Pool>>,
    monitor: Mutex<Option<Monitor>>,
}
impl Default for Hub {
    fn default() -> Self {
        Self {
            boundary: Default::default(),
            definitions: Arc::new(exposure::SharedMcpDefinitions::default()),
            live_sessions: Mutex::new(HashMap::new()),
            external: Default::default(),
            accounts: Default::default(),
            secrets: Arc::new(crate::platform::Protected),
            mcp_db: Default::default(),
            pool: Arc::new(Mutex::new(Pool {
                slots: BTreeMap::new(),
                metrics: Arc::new(Real(Instant::now())),
                cap: 8,
                reserved: Arc::new(AtomicUsize::new(0)),
            })),
            monitor: Mutex::new(None),
        }
    }
}
impl Hub {
    fn prune_routes(
        db: &crate::store::actor::Actor,
        routes: &Catalogs,
        threshold: usize,
    ) -> Result<()> {
        let keys = {
            let map = routes.lock().map_err(|_| Error::Stopped)?;
            if map.len() < threshold {
                return Ok(());
            }
            map.keys().cloned().collect::<Vec<_>>()
        };
        let retired = db.call(move |db| {
            Ok(keys
                .into_iter()
                .filter(|r| r.check(db).is_err())
                .collect::<Vec<_>>())
        })?;
        let mut map = routes.lock().map_err(|_| Error::Stopped)?;
        for retired in retired {
            map.remove(&retired);
        }
        Ok(())
    }
    fn watch(&self, db: &crate::store::actor::Actor) -> Result<()> {
        let mut watch = self.monitor.lock().map_err(|_| Error::Stopped)?;
        if watch.is_none() {
            let pool = self.pool.clone();
            let routes = self.external.clone();
            let actor = db.clone();
            let (tx, rx) = mpsc::channel();
            let h = thread::Builder::new()
                .name("mcp-monitor".into())
                .spawn(move || {
                    while matches!(
                        rx.recv_timeout(Duration::from_secs(1)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        if Self::prune_routes(&actor, &routes, 1).is_err()
                            || Pool::sample(&pool).is_err()
                        {
                            break;
                        }
                    }
                })?;
            *watch = Some((tx, h));
        }
        Ok(())
    }
}
impl Drop for Hub {
    fn drop(&mut self) {
        if let Some((tx, h)) = self
            .monitor
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = tx.send(());
            let _ = h.join();
        }
    }
}
#[derive(Clone, serde::Serialize)]
struct WorkspaceGrant {
    #[serde(skip)]
    external: Option<Arc<ExternalGrant>>,
    scope: String,
    generation: String,
}
impl WorkspaceGrant {
    fn check(&self, db: &rusqlite::Connection) -> Result<()> {
        if let Some(g) = &self.external {
            g.check(db)?;
        }
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_bindings WHERE scope=? AND generation=?)",
            [&self.scope, &self.generation],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
impl Hub {
    pub(crate) fn evict_workspace(&self, scope: &str, generation: &str) -> Result<()> {
        self.external
            .lock()
            .map_err(|_| Error::Stopped)?
            .retain(|r, _| r.scope.as_str() != scope || r.generation != generation);
        let (entries, metrics) = {
            let mut pool = self.pool.lock().map_err(|_| Error::Stopped)?;
            let keys = pool
                .slots
                .iter()
                .filter(|(_, e)| {
                    e.workspace
                        .as_ref()
                        .is_some_and(|g| g.scope == scope && g.generation == generation)
                })
                .map(|(k, _)| k.clone())
                .collect::<Vec<_>>();
            (
                keys.iter()
                    .filter_map(|k| pool.slots.remove(k))
                    .collect::<Vec<_>>(),
                pool.metrics.clone(),
            )
        };
        // No pool lock while invalidating a worker or waiting for its group.
        let mut result = self.drain_retired();
        for entry in entries {
            result = result.and(entry.invalidate(LogicalTime::new(metrics.now_ms())));
        }
        result
    }
}
impl Entry {
    fn invalidate(&self, now: LogicalTime) -> Result<()> {
        let mut rev = self.revision.lock().map_err(|_| Error::Stopped)?;
        *rev = rev.checked_add(1).ok_or(Error::Exhausted)?;
        drop(rev);
        let retired = self.slot()?.stop(now);
        self.retire(retired)
    }
}
pub struct Client<'a> {
    idle_timeout_ms: u64,
    workspace: Option<WorkspaceGrant>,
    store: &'a Store,
    gate: &'a AuthGate,
    s: &'a Session,
    generation: u64,
    key: String,
    server: &'a Server,
    mux: McpMultiplexKey,
    business: Option<(crate::ids::SessionId, Option<String>)>,
}
impl Store {
    pub fn shared_mcp_definitions(&self) -> Arc<exposure::SharedMcpDefinitions> {
        Arc::clone(&self.mcp.definitions)
    }
    pub(crate) fn update_live_mcp_session(
        &self,
        session_id: &str,
        catalog: Vec<exposure::CatalogToolEntry>,
        globals: Vec<hex_core::GlobalCapabilityEntry>,
        invokers: HashMap<String, LiveServerHandle>,
    ) {
        let mut map = self
            .mcp
            .live_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if catalog.is_empty() {
            map.remove(session_id);
            return;
        }
        let aliases = build_server_aliases(&invokers);
        if let Some(existing) = map.get_mut(session_id) {
            existing.exposure.refresh_catalog(catalog);
            existing.globals = globals;
            existing.invokers = invokers;
            existing.aliases = aliases;
        } else {
            map.insert(
                session_id.to_owned(),
                LiveMcpSession {
                    exposure: exposure::SessionMcpExposure::from_catalog(catalog),
                    globals,
                    invokers,
                    aliases,
                },
            );
        }
    }
    pub(crate) fn mcp_session_is_lazy(&self, session_id: &str) -> bool {
        if self
            .external_route(session_id, None)
            .and_then(|r| self.external_rows(&r))
            .is_ok_and(|rows| !rows.is_empty())
        {
            return true;
        }
        self.mcp
            .live_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(session_id)
            .is_some_and(|s| s.exposure.is_lazy_search_active())
    }
    pub(crate) fn mcp_session_search(
        &self,
        session_id: &str,
        query: &str,
        limit: Option<usize>,
    ) -> Result<String> {
        let mut hits = match self.external_route(session_id, None) {
            Ok(route) => self.external_search(&route, query, limit)?,
            Err(_) => Vec::new(),
        };
        let mut map = self.mcp.live_sessions.lock().map_err(|_| Error::Stopped)?;
        if let Some(session) = map.get_mut(session_id) {
            hits.extend(session.exposure.search(query, limit));
        }
        hits.truncate(limit.unwrap_or(5).min(5));
        Ok(exposure::SessionMcpExposure::format_search_result_json(
            &hits,
        ))
    }
    pub(crate) fn mcp_session_authorize_invoke(
        &self,
        session_id: &str,
        server_id: &str,
        tool_name: &str,
        args: &Value,
        overrides: &BTreeMap<hex_core::CapabilityTarget, hex_core::CapabilityOverride>,
    ) -> Result<(exposure::InvokeAuthorization, LiveServerHandle)> {
        if server_id.starts_with("ext-") || server_id.starts_with("ws-") {
            let route = self.external_route(session_id, None)?;
            return self.external_authorize(&route, server_id, tool_name, args, overrides);
        }
        let map = self
            .mcp
            .live_sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let session = map.get(session_id).ok_or(Error::Denied)?;
        let canonical = session
            .aliases
            .get(server_id)
            .map_or(server_id, String::as_str);
        let auth = session.exposure.authorize_invoke(
            canonical,
            tool_name,
            args,
            &session.globals,
            overrides,
        )?;
        let handle = session
            .invokers
            .get(canonical)
            .cloned()
            .ok_or(Error::Denied)?;
        if !handle.is_enabled() {
            return Err(Error::Denied);
        }
        Ok((auth, handle))
    }
    pub fn mcp_metrics(&self, metrics: Arc<dyn Metrics>, cap: usize) -> Result<()> {
        let mut p = self.mcp.pool.lock().map_err(|_| Error::Stopped)?;
        if !p.slots.is_empty() || !(1..=8).contains(&cap) {
            return Err(Error::Denied);
        }
        p.cap = cap;
        p.metrics = metrics;
        Ok(())
    }
    pub fn sample_mcp(&self) -> Result<()> {
        Pool::sample(&self.mcp.pool)
    }
    pub fn mcp<'a>(
        &'a self,
        gate: &'a AuthGate,
        s: &'a Session,
        server: &'a Server,
    ) -> Result<Client<'a>> {
        self.client(gate, s, server, None)
    }
    /// Host opt-in only for stateless, credential-free services. A launch
    /// gate authenticates one app, not every app with the same key bytes.
    pub fn shared_mcp<'a>(
        &'a self,
        gate: &'a AuthGate,
        s: &'a Session,
        business: crate::ids::SessionId,
        server: &'a Server,
    ) -> Result<Client<'a>> {
        gate.local_generation(s)?;
        if server.credential.is_some() {
            return Err(Error::Denied);
        }
        let binding = Self::binding(&self.db, business, server.workspace)?;
        self.client(gate, s, server, Some((business, binding)))
    }
    fn binding(
        actor: &crate::store::actor::Actor,
        id: crate::ids::SessionId,
        workspace: Option<WorkspaceScopeId>,
    ) -> Result<Option<String>> {
        let scope = crate::auth::workspace::native_db(actor, id)?;
        let (Some(expected), Some(actual)) = (workspace, scope.as_ref()) else {
            return if workspace.is_none() && scope.is_none() {
                Ok(None)
            } else {
                Err(Error::Denied)
            };
        };
        let digest = expected.digest().to_hex();
        if *actual != format!("git-{digest}") && *actual != format!("dir-{digest}") {
            return Err(Error::Denied);
        }
        actor.call(move |db| {
            let generation = db.query_row(
                "SELECT n.generation || ':' || n.directory FROM workspace_native n
                 JOIN workspace_bindings b USING(generation) WHERE n.session=? AND b.scope=?",
                rusqlite::params![id, scope],
                |r| r.get(0),
            )?;
            Ok(Some(generation))
        })
    }
    fn client<'a>(
        &'a self,
        gate: &'a AuthGate,
        s: &'a Session,
        server: &'a Server,
        business: Option<(crate::ids::SessionId, Option<String>)>,
    ) -> Result<Client<'a>> {
        let generation = gate.local_generation(s)?;
        if !server.program.is_absolute() || server.rss_limit == 0 {
            return Err(Error::Invalid);
        }
        let workspace = server
            .workspace
            .map(|w| {
                let digest = w.digest().to_hex();
                self.db.call(move |db| {
                    let mut q = db.prepare(
                        "SELECT scope,generation FROM workspace_bindings WHERE scope IN (?,?)",
                    )?;
                    let mut rows = q.query([format!("git-{digest}"), format!("dir-{digest}")])?;
                    let row = rows.next()?.ok_or(Error::Denied)?;
                    let g = WorkspaceGrant {
                        external: None,
                        scope: row.get(0)?,
                        generation: row.get(1)?,
                    };
                    if rows.next()?.is_some() {
                        return Err(Error::Denied);
                    }
                    Ok(g)
                })
            })
            .transpose()?;
        let server_fingerprint = sha256(
            &serde_json::to_vec(&(&server.program, &server.args, server.rss_limit))
                .map_err(|_| Error::Invalid)?,
        );
        let mux = McpMultiplexKey {
            server_fingerprint,
            workspace_scope_id: server.workspace,
        };
        let auth = sha256(
            &serde_json::to_vec(&(
                if business.is_some() {
                    gate.application(s)?
                } else {
                    s.subject()
                },
                &workspace,
                business.is_none().then_some(generation),
                business.as_ref().map(|(_, binding)| binding),
                server.policy.effective_level() as u8,
                server.credential.as_ref().map(|c| c.id),
            ))
            .map_err(|_| Error::Invalid)?,
        );
        let key = sha256(
            format!(
                "{}:{:?}:{}",
                server_fingerprint.to_hex(),
                server.workspace,
                auth.to_hex()
            )
            .as_bytes(),
        )
        .to_hex();
        Ok(Client {
            idle_timeout_ms: DEFAULT_MCP_IDLE_TIMEOUT_MS,
            workspace,
            store: self,
            gate,
            s,
            generation,
            key,
            server,
            mux,
            business,
        })
    }
}
impl Client<'_> {
    // Two approvals for the same native launcher must never share a process or tool index.
    pub(crate) fn for_registration(
        mut self,
        id: &str,
        generation: Option<&str>,
        idle_timeout_ms: u64,
    ) -> Result<Self> {
        if self.workspace.as_ref().map(|g| g.generation.as_str()) != generation
            || idle_timeout_ms == 0
        {
            return Err(Error::Denied);
        }
        self.key = sha256(format!("approved:{}:{id}", self.key).as_bytes()).to_hex();
        self.idle_timeout_ms = idle_timeout_ms;
        Ok(self)
    }
    pub(crate) fn idle_timeout_ms(&self) -> u64 {
        self.idle_timeout_ms
    }
    fn check(&self) -> Result<()> {
        if let Some(g) = self.workspace.clone() {
            self.store.db.call(move |db| g.check(db))?;
        }
        if self.gate.local_generation(self.s)? != self.generation
            || match &self.business {
                Some((id, binding)) => {
                    Store::binding(&self.store.db, *id, self.server.workspace)? != *binding
                }
                None => false,
            }
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub fn cache(&self, mut tools: Vec<Tool>) -> Result<()> {
        self.check()?;
        if tools.len() > 128 {
            return Err(Error::Exhausted);
        }
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        if tools.windows(2).any(|w| w[0].name == w[1].name) {
            return Err(Error::Invalid);
        }
        for t in &tools {
            t.summary()?;
        }
        let key = self.key.clone();
        let body = serde_json::to_string(&tools).map_err(|_| Error::Invalid)?;
        let pool = self.store.mcp.pool.clone();
        let grant = self.grant();
        let scope = self.workspace.clone();
        self.store.db.write(move |db| {
            if let Some(g) = scope {
                g.check(db)?;
            }
            if !grant.live() {
                return Err(Error::Denied);
            }
            db.execute(
                "INSERT OR REPLACE INTO mcp_index VALUES(?,?)",
                [&key, &body],
            )?;
            // Release the map before acquiring the per-entry publication
            // lock. The SQLite actor serializes readers until this commits.
            let entry = pool
                .lock()
                .map_err(|_| Error::Stopped)?
                .slots
                .get(&key)
                .cloned();
            if let Some(e) = entry {
                let mut rev = e.revision.lock().map_err(|_| Error::Stopped)?;
                *rev = rev.checked_add(1).ok_or(Error::Exhausted)?;
            }
            Ok(())
        })
    }
    pub fn tools(&self) -> Result<Vec<Tool>> {
        let verify = || self.check();
        self.call_ctx(&verify).tools()
    }
    pub(crate) fn owned(&self) -> OwnedClient {
        OwnedClient::Registered(Box::new(RegisteredClient {
            idle_timeout_ms: self.idle_timeout_ms,
            workspace: self.workspace.clone(),
            store: self.store.clone(),
            subject: self.s.subject(),
            grant: self.grant(),
            key: self.key.clone(),
            server: self.server.clone(),
            mux: self.mux,
            business: self.business.clone(),
        }))
    }
    fn call_ctx<'b>(&'b self, verify: &'b dyn Fn() -> Result<()>) -> CallContext<'b> {
        CallContext {
            idle_timeout_ms: self.idle_timeout_ms,
            workspace: &self.workspace,
            store: self.store,
            subject: self.s.subject(),
            grant: self.grant(),
            key: &self.key,
            server: self.server,
            mux: self.mux,
            business: &self.business,
            verify,
        }
    }
    fn grant(&self) -> Grant {
        Grant {
            lifetime: self.s.lifetime(),
            generation: self.generation,
        }
    }
    fn entry(&self) -> Result<Option<Arc<Entry>>> {
        self.check()?;
        Ok(self
            .store
            .mcp
            .pool
            .lock()
            .map_err(|_| Error::Stopped)?
            .slots
            .get(&self.key)
            .cloned())
    }
    pub fn pid(&self) -> Result<Option<u32>> {
        let Some(entry) = self.entry()? else {
            return Ok(None);
        };
        Ok(entry.slot()?.running.as_ref().map(|r| r.worker.pid()))
    }
    pub fn state(&self) -> Result<McpServerState> {
        let Some(entry) = self.entry()? else {
            return Ok(McpServerState::Dormant);
        };
        Ok(entry.slot()?.fsm.state())
    }
    pub fn call(&self, name: &str, args: Value) -> Result<Value> {
        self.execute(Some(name), args)
    }
    /// MCP discovery is the only wake probe. Never synthesize a tool invocation.
    pub(crate) fn wake(&self) -> Result<()> {
        let result = self.execute(None, Value::Null)?;
        if !result["tools"].is_array() {
            self.reclaim()?;
            return Err(Error::Invalid);
        }
        if let Some(e) = self.entry()? {
            let metrics = self.metrics()?;
            e.sample(metrics.as_ref())?;
        }
        Ok(())
    }
    fn metrics(&self) -> Result<Arc<dyn Metrics>> {
        Ok(self
            .store
            .mcp
            .pool
            .lock()
            .map_err(|_| Error::Stopped)?
            .metrics
            .clone())
    }
    pub(crate) fn snapshot(&self) -> Result<(McpServerState, u64, u64)> {
        let now = self.metrics()?.now_ms();
        let Some(entry) = self.entry()? else {
            return Ok((McpServerState::Dormant, 0, now));
        };
        let slot = entry.slot()?;
        let state = slot.requested_drain.map_or_else(
            || slot.fsm.state(),
            |drain_started_at| McpServerState::Draining { drain_started_at },
        );
        Ok((state, slot.fsm.spawn_count(), now))
    }
    pub(crate) fn scope(&self) -> Option<&str> {
        self.workspace.as_ref().map(|g| g.scope.as_str())
    }
    pub(crate) fn identity(&self) -> (&str, String) {
        (&self.key, self.mux.server_fingerprint.to_hex())
    }
    pub(crate) fn reclaim(&self) -> Result<()> {
        let Some(entry) = self.entry()? else {
            return Ok(());
        };
        let metrics = self.metrics()?;
        let retired = {
            let mut slot = entry.slot()?;
            if slot.stopping {
                return Err(Error::Stale);
            }
            match slot.fsm.state() {
                McpServerState::Dormant | McpServerState::Tripped { .. } => return Ok(()),
                McpServerState::Warm {
                    active_calls: 0,
                    last_active_at,
                    ..
                } => {
                    // The core exposes only Tick for graceful scale-down.
                    // Advance that transition locally, projecting the actual
                    // request time until the worker has been reaped.
                    slot.requested_drain = Some(LogicalTime::new(metrics.now_ms()));
                    let deadline = last_active_at.saturating_add(self.idle_timeout_ms);
                    slot.fsm.step(McpEvent::Tick, deadline);
                }
                _ => return Err(Error::Stale),
            }
            slot.stopping = true;
            slot.grants.clear();
            slot.running.take()
        };
        drop(retired);
        let mut slot = entry.slot()?;
        slot.fsm
            .step(McpEvent::ProcessExited, LogicalTime::new(metrics.now_ms()));
        slot.stopping = false;
        slot.requested_drain = None;
        Ok(())
    }
    fn execute(&self, name: Option<&str>, args: Value) -> Result<Value> {
        let verify = || self.check();
        self.call_ctx(&verify).execute(name, args)
    }
}

impl OwnedClient {
    pub(crate) fn call(&self, name: &str, args: Value) -> Result<Value> {
        match self {
            Self::Registered(client) => client.call(name, args),
            Self::External(call) => call.invoke(name, args),
        }
    }
}
impl RegisteredClient {
    fn check(&self) -> Result<()> {
        if let Some(g) = self.workspace.clone() {
            self.store.db.call(move |db| g.check(db))?;
        }
        if !self.grant.live()
            || match &self.business {
                Some((id, binding)) => {
                    Store::binding(&self.store.db, *id, self.server.workspace)? != *binding
                }
                None => false,
            }
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub(crate) fn call(&self, name: &str, args: Value) -> Result<Value> {
        let verify = || self.check();
        let ctx = CallContext {
            idle_timeout_ms: self.idle_timeout_ms,
            workspace: &self.workspace,
            store: &self.store,
            subject: self.subject,
            grant: self.grant.clone(),
            key: &self.key,
            server: &self.server,
            mux: self.mux,
            business: &self.business,
            verify: &verify,
        };
        ctx.execute(Some(name), args)
    }
}

struct CallContext<'a> {
    idle_timeout_ms: u64,
    workspace: &'a Option<WorkspaceGrant>,
    store: &'a Store,
    subject: Uuid,
    grant: Grant,
    key: &'a str,
    server: &'a Server,
    mux: McpMultiplexKey,
    business: &'a Option<(crate::ids::SessionId, Option<String>)>,
    verify: &'a dyn Fn() -> Result<()>,
}

impl CallContext<'_> {
    fn tools(&self) -> Result<Vec<Tool>> {
        (self.verify)()?;
        if let Some(g) = self.workspace.as_ref().and_then(|w| w.external.as_ref()) {
            return Ok(g.tool.iter().cloned().collect());
        }
        let key = self.key.to_owned();
        let scope = self.workspace.clone();
        let body: String = self.store.db.call(move |db| {
            if let Some(g) = scope {
                g.check(db)?;
            }
            Ok(db.query_row(
                "SELECT coalesce((SELECT tools FROM mcp_index WHERE identity=?),'[]')",
                [key],
                |r| r.get(0),
            )?)
        })?;
        let mut tools: Vec<Tool> = serde_json::from_str(&body).map_err(|_| Error::Invalid)?;
        for t in &tools {
            t.summary()?;
        }
        tools.retain(|t| t.minimum_tier <= self.server.policy.effective_level() as u8);
        Ok(tools)
    }

    fn authorize(&self, name: Option<&str>, dispatch: &Dispatch) -> Result<()> {
        let tools = self.tools()?;
        if name.is_some_and(|n| !tools.iter().any(|t| t.name == n)) || !dispatch.live() {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn start(
        &self,
        name: Option<&str>,
        dispatch: &Dispatch,
        permit: Arc<Permit>,
    ) -> Result<Running> {
        let executable = self.server.executable()?;
        let secret = if let Some(credential) = self.server.credential.clone() {
            let slot = credential
                .gate
                .verify_for_last_hop(&credential.reference)
                .map_err(|_| Error::Denied)?;
            let (tx, rx) = mpsc::sync_channel(1);
            let reservation = permit.clone();
            let grant = dispatch.clone();
            thread::Builder::new()
                .name("mcp-resolve".into())
                .spawn(move || {
                    let _reservation = reservation;
                    if grant.allowed() {
                        let value = (credential.resolve)(slot).map_err(|_| Error::Denied);
                        let _ = tx.send(value);
                    } else {
                        let _ = tx.send(Err(Error::Denied));
                    }
                })?;
            Some(
                rx.recv_timeout(Duration::from_secs(5))
                    .map_err(|e| match e {
                        mpsc::RecvTimeoutError::Timeout => Error::Timeout,
                        _ => Error::Stopped,
                    })??,
            )
        } else {
            None
        };
        let boundary = dispatch.boundary.read().map_err(|_| Error::Denied)?;
        self.authorize(name, dispatch)?;
        if self.server.executable()? != executable || !dispatch.live() {
            return Err(Error::Denied);
        }
        let running = Running {
            worker: stdio::Worker::spawn(self.server, secret)?,
            _permit: permit,
        };
        drop(boundary);
        self.authorize(name, dispatch)?;
        Ok(running)
    }

    fn execute(&self, name: Option<&str>, args: Value) -> Result<Value> {
        let tools = self.tools()?;
        if name.is_some_and(|n| !tools.iter().any(|t| t.name == n)) {
            return Err(Error::Denied);
        }
        let hub = &self.store.mcp;
        hub.watch(&self.store.db)?;
        let spec = McpServerSpec {
            name: "stdio".into(),
            multiplex_key: self.mux,
            idle_timeout_ms: self.idle_timeout_ms,
            max_rss_bytes: self.server.rss_limit,
            trip_cooldown_ms: 30000,
            cached_tool_index: tools.iter().map(Tool::summary).collect::<Result<_>>()?,
        };
        let (entry, metrics) = {
            let mut p = hub.pool.lock().map_err(|_| Error::Stopped)?;
            let entry = p
                .slots
                .entry(self.key.to_owned())
                .or_insert_with(|| {
                    Arc::new(Entry {
                        workspace: self.workspace.clone(),
                        launch: Mutex::new(()),
                        revision: Arc::new(Mutex::new(0)),
                        slot: Mutex::new(Slot {
                            grants: BTreeMap::new(),
                            fsm: McpServerFsm::new(spec),
                            running: None,
                            stopping: false,
                            requested_drain: None,
                        }),
                    })
                })
                .clone();
            (entry, p.metrics.clone())
        };
        let now = || LogicalTime::new(metrics.now_ms());
        let (rx, serial, receipt) = {
            let _launch = entry.launch.lock().map_err(|_| Error::Stopped)?;
            let dispatch = Dispatch {
                boundary: hub.boundary.clone(),
                workspace: self.workspace.clone().map(|g| (self.store.db.clone(), g)),
                grant: self.grant.clone(),
                #[cfg(test)]
                pressure: metrics.clone(),
                revision: entry.revision.clone(),
                expected: *entry.revision.lock().map_err(|_| Error::Stopped)?,
                delivery: Arc::new(Mutex::new(Delivery::Pending)),
                binding: self.business.as_ref().map(|(id, b)| Binding {
                    actor: self.store.db.clone(),
                    business: *id,
                    workspace: self.server.workspace,
                    generation: b.clone(),
                }),
            };
            self.authorize(name, &dispatch)?;
            let time = now();
            let mut slot = entry.slot()?;
            if slot.stopping {
                return Err(Error::Exhausted);
            }
            if matches!(
                slot.fsm.state(),
                McpServerState::Warm {
                    active_calls: 16..,
                    ..
                }
            ) {
                return Err(Error::Exhausted);
            }
            let permit = if slot.running.is_none() {
                Some(hub.pool.lock().map_err(|_| Error::Stopped)?.reserve()?)
            } else {
                None
            };
            let effects = slot.fsm.step(McpEvent::ToolCallRequested, time);
            let serial = slot.fsm.spawn_count();
            match effects.first() {
                Some(McpEffect::SpawnServer { .. }) => {
                    drop(slot);
                    let result = self.start(name, &dispatch, permit.ok_or(Error::Stopped)?);
                    let ready = now();
                    slot = entry.slot()?;
                    if slot.fsm.spawn_count() != serial
                        || !matches!(slot.fsm.state(), McpServerState::Starting { .. })
                    {
                        drop(slot);
                        return Err(Error::Stopped);
                    }
                    match result {
                        Ok(running) if dispatch.live() => {
                            slot.running = Some(running);
                            slot.fsm.step(McpEvent::ServerReady, ready);
                        }
                        result => {
                            slot.fsm.step(McpEvent::ProcessExited, ready);
                            drop(slot);
                            return Err(result.err().unwrap_or(Error::Denied));
                        }
                    }
                }
                Some(McpEffect::DispatchCall) => (),
                _ => return Err(Error::Denied),
            }
            slot.grants.insert(self.subject, dispatch.grant.clone());
            let worker = &slot.running.as_ref().ok_or(Error::Stopped)?.worker;
            match worker.send(name, args, dispatch.clone()) {
                Ok(rx) => (rx, serial, dispatch),
                Err(e) => {
                    slot.fsm.step(McpEvent::ToolCallCompleted, time);
                    return Err(e);
                }
            }
        };
        let reply = rx.recv_timeout(Duration::from_secs(15));
        let delivered = {
            let mut state = receipt.delivery.lock().unwrap_or_else(|e| e.into_inner());
            matches!(
                std::mem::replace(&mut *state, Delivery::Closed),
                Delivery::Delivered
            )
        };
        let cleanup = entry.complete(serial, now(), reply.is_err());
        let authorized = (self.verify)().is_ok() && receipt.live();
        if delivered && (reply.is_err() || !authorized || cleanup.is_err()) {
            return Err(Error::OutcomeUnknown);
        }
        if !authorized {
            return Err(Error::Denied);
        }
        cleanup?;
        reply.map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => Error::Timeout,
            _ => Error::Stopped,
        })?
    }
}

impl Credential {
    pub(crate) fn reference(&self) -> &SecretRef {
        &self.reference
    }
}

const SESSION_CONTROL_LAUNCHER_PREFIX: &str = ".hx-sc-";
const SESSION_CONTROL_LAUNCHER_LEAF: &str = "session-mcp";
const ENV_ADE_MCP_SOCKET: &str = "HEX_ADE_MCP_SOCKET";
const ENV_ADE_MCP_TOKEN: &str = "HEX_ADE_MCP_TOKEN";
const ADE_MCP_PYTHON_BRIDGE: &str = r#"import json,os,socket,sys;exec("M=65536\ns=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM)\ns.connect(os.environ['HEX_ADE_MCP_SOCKET'])\nt=os.environ['HEX_ADE_MCP_TOKEN']\nf=s.makefile('rwb',buffering=0)\nwhile True:\n l=sys.stdin.buffer.readline(M+2)\n if not l: break\n if len(l)>M: sys.exit(1)\n notify=False\n try:\n  r=json.loads(l)\n  if isinstance(r,dict):\n   notify='id' not in r\n   p=r.setdefault('params',{})\n   if p is None: p=r['params']={}\n   if isinstance(p,dict):\n    m=p.setdefault('_meta',{})\n    if m is None: m=p['_meta']={}\n    if isinstance(m,dict): m['auth_token']=t\n   l=(json.dumps(r)+chr(10)).encode()\n except Exception:\n  pass\n if len(l)>M: sys.exit(1)\n f.write(l)\n if notify: continue\n o=f.readline(M+2)\n if not o or len(o)>M: break\n sys.stdout.buffer.write(o)\n sys.stdout.buffer.flush()\n")"#;

fn verified_session_launchers() -> &'static Mutex<HashMap<PathBuf, hex_core::ContentDigest>> {
    static REGISTRY: std::sync::OnceLock<Mutex<HashMap<PathBuf, hex_core::ContentDigest>>> =
        std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn shell_single_quote(raw: &str) -> Result<String> {
    if raw.is_empty() || raw.bytes().any(|b| matches!(b, 0 | b'\n' | b'\r')) {
        return Err(Error::Invalid);
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    Ok(out)
}

fn verify_bridge_executable(path: &std::path::Path, euid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let canon = path.canonicalize().ok()?;
    let meta = canon.symlink_metadata().ok()?;
    let ok = meta.is_file()
        && (meta.mode() & 0o111) != 0
        && (meta.uid() == 0 || meta.uid() == euid)
        && (meta.mode() & 0o002) == 0
        && canon.canonicalize().ok().as_deref() == Some(canon.as_path());
    if !ok {
        return None;
    }
    let text = canon.to_str()?;
    shell_single_quote(text).ok()?;
    Some(canon)
}

fn resolve_hex_daemon_bridge_exe(euid: u32) -> Option<PathBuf> {
    let cur = std::env::current_exe().ok()?;
    if cur.file_name().is_some_and(|n| n == "hex-daemon")
        && let Some(exe) = verify_bridge_executable(&cur, euid)
    {
        return Some(exe);
    }
    let dir = cur.parent()?;
    if let Some(exe) = verify_bridge_executable(&dir.join("hex-daemon"), euid) {
        return Some(exe);
    }
    let parent_dir = dir.parent()?;
    verify_bridge_executable(&parent_dir.join("hex-daemon"), euid)
}

fn ensure_verified_subdir(
    parent_fd: &std::fs::File,
    name: &str,
    euid: u32,
) -> Result<std::fs::File> {
    use nix::{
        errno::Errno,
        fcntl::{AtFlags, OFlag, openat},
        sys::stat::{Mode, fstatat, mkdirat},
    };
    use std::os::unix::fs::MetadataExt;

    match mkdirat(parent_fd, name, Mode::S_IRWXU) {
        Ok(()) | Err(Errno::EEXIST) => {}
        Err(_) => return Err(Error::Denied),
    }
    let flags = OFlag::O_RDONLY | crate::platform::secure_temp_dir::DIR_OPEN_FLAGS;
    let fd = openat(parent_fd, name, flags, Mode::empty()).map_err(|_| Error::Denied)?;
    let dir_file = std::fs::File::from(fd);
    let meta = dir_file.metadata().map_err(|_| Error::Denied)?;
    let entry =
        fstatat(parent_fd, name, AtFlags::AT_SYMLINK_NOFOLLOW).map_err(|_| Error::Denied)?;
    if !meta.is_dir()
        || meta.uid() != euid
        || (meta.mode() & 0o022) != 0
        || (meta.dev(), meta.ino()) != (entry.st_dev as u64, entry.st_ino)
    {
        return Err(Error::Denied);
    }
    Ok(dir_file)
}

fn open_verified_local_bin(
    direct_home: &std::path::Path,
    euid: u32,
) -> Result<(std::fs::File, PathBuf, PathBuf)> {
    use nix::{
        fcntl::{OFlag, open},
        sys::stat::Mode,
    };
    use std::os::unix::fs::MetadataExt;

    let canonical_home = direct_home.canonicalize().map_err(|_| Error::Denied)?;
    let flags = OFlag::O_RDONLY | crate::platform::secure_temp_dir::DIR_OPEN_FLAGS;
    let home_fd = std::fs::File::from(
        open(&canonical_home, flags, Mode::empty()).map_err(|_| Error::Denied)?,
    );
    let home_meta = home_fd.metadata().map_err(|_| Error::Denied)?;
    let home_live = canonical_home
        .symlink_metadata()
        .map_err(|_| Error::Denied)?;
    if !home_meta.is_dir()
        || home_meta.uid() != euid
        || (home_meta.mode() & 0o022) != 0
        || (home_meta.dev(), home_meta.ino()) != (home_live.dev(), home_live.ino())
        || canonical_home.canonicalize().map_err(|_| Error::Denied)? != canonical_home
    {
        return Err(Error::Denied);
    }
    let local_fd = ensure_verified_subdir(&home_fd, ".local", euid)?;
    let bin_fd = ensure_verified_subdir(&local_fd, "bin", euid)?;
    let bin_path = canonical_home.join(".local").join("bin");
    let bin_meta = bin_fd.metadata().map_err(|_| Error::Denied)?;
    let bin_live = bin_path.symlink_metadata().map_err(|_| Error::Denied)?;
    if bin_path.canonicalize().map_err(|_| Error::Denied)? != bin_path
        || (bin_meta.dev(), bin_meta.ino()) != (bin_live.dev(), bin_live.ino())
    {
        return Err(Error::Denied);
    }
    Ok((bin_fd, bin_path, canonical_home))
}

fn build_session_control_wrapper(sock: &str, token: &str, euid: u32) -> Result<Zeroizing<String>> {
    let quoted_sock = shell_single_quote(sock)?;
    let quoted_token = Zeroizing::new(shell_single_quote(token)?);
    let body = if let Some(daemon_exe) = resolve_hex_daemon_bridge_exe(euid) {
        let daemon_str = daemon_exe.to_str().ok_or(Error::Denied)?;
        let quoted_daemon = shell_single_quote(daemon_str)?;
        format!(
            "#!/bin/sh\n{ENV_ADE_MCP_SOCKET}={quoted_sock} \\\n{ENV_ADE_MCP_TOKEN}={} \\\nexec {quoted_daemon} --ade-mcp-stdio\n",
            quoted_token.as_str()
        )
    } else {
        let py_exe = verify_bridge_executable(std::path::Path::new("/usr/bin/python3"), euid)
            .ok_or(Error::Denied)?;
        let py_str = py_exe.to_str().ok_or(Error::Denied)?;
        let quoted_py = shell_single_quote(py_str)?;
        let quoted_code = shell_single_quote(ADE_MCP_PYTHON_BRIDGE)?;
        format!(
            "#!/bin/sh\n{ENV_ADE_MCP_SOCKET}={quoted_sock} \\\n{ENV_ADE_MCP_TOKEN}={} \\\nexec {quoted_py} -I -c {quoted_code}\n",
            quoted_token.as_str()
        )
    };
    Ok(Zeroizing::new(body))
}

fn inject_ade_auth_token(trimmed: &str, token: &str) -> Result<Zeroizing<String>> {
    if trimmed.bytes().any(|b| matches!(b, 0 | b'\n' | b'\r')) {
        return Err(Error::Invalid);
    }
    let out = match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(mut req)) => {
            let params = req
                .entry("params".to_owned())
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
            if params.is_null() {
                *params = Value::Object(serde_json::Map::new());
            }
            if let Value::Object(params_map) = params {
                let meta = params_map
                    .entry("_meta".to_owned())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                if meta.is_null() {
                    *meta = Value::Object(serde_json::Map::new());
                }
                if let Value::Object(meta_map) = meta {
                    meta_map.insert("auth_token".to_owned(), Value::String(token.to_owned()));
                }
            }
            serde_json::to_string(&Value::Object(req)).map_err(|_| Error::Invalid)?
        }
        _ => trimmed.to_owned(),
    };
    let out = Zeroizing::new(out);
    if out.len() > ade_server::MAX_ADE_MCP_LINE_BYTES {
        return Err(Error::Invalid);
    }
    Ok(out)
}

/// Native stdio-to-UDS bridge invoked by `hex-daemon --ade-mcp-stdio` (`INV-V38-D05`).
pub fn run_ade_mcp_stdio_bridge() -> Result<()> {
    use nix::unistd::{geteuid, getpeereid};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;

    let sock = std::env::var(ENV_ADE_MCP_SOCKET).map_err(|_| Error::Invalid)?;
    let token = Zeroizing::new(std::env::var(ENV_ADE_MCP_TOKEN).map_err(|_| Error::Invalid)?);
    let valid = |s: &str| !s.is_empty() && !s.bytes().any(|b| matches!(b, 0 | b'\n' | b'\r'));
    if !valid(&sock) || !valid(&token) {
        return Err(Error::Invalid);
    }
    // read_until and write_all already retry Interrupted with their progress intact.
    fn flush(writer: &mut impl Write) -> std::io::Result<()> {
        loop {
            match writer.flush() {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }
    let stream = UnixStream::connect(&sock).map_err(|_| Error::Denied)?;
    if !getpeereid(&stream).is_ok_and(|(uid, _)| uid == geteuid()) {
        return Err(Error::Denied);
    }
    let mut sock_reader = BufReader::new(stream.try_clone().map_err(|_| Error::Denied)?);
    let mut sock_writer = stream;
    let mut stdin = std::io::stdin().lock();
    let mut stdout = std::io::stdout().lock();
    let limit = ade_server::MAX_ADE_MCP_LINE_BYTES;

    loop {
        let mut in_buf = Vec::new();
        let n = stdin
            .by_ref()
            .take((limit + 2) as u64)
            .read_until(b'\n', &mut in_buf)?;
        if n == 0 {
            break;
        }
        if in_buf.len() > limit {
            return Err(Error::Invalid);
        }
        let line = String::from_utf8(in_buf).map_err(|_| Error::Invalid)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let outbound = inject_ade_auth_token(trimmed, &token)?;
        sock_writer
            .write_all(outbound.as_bytes())
            .map_err(|_| Error::Eof)?;
        sock_writer.write_all(b"\n").map_err(|_| Error::Eof)?;
        flush(&mut sock_writer).map_err(|_| Error::Eof)?;

        if serde_json::from_str::<Value>(&outbound).is_ok_and(|v| v.get("id").is_none()) {
            continue;
        }
        let mut resp_buf = Vec::new();
        let rn = sock_reader
            .by_ref()
            .take((limit + 2) as u64)
            .read_until(b'\n', &mut resp_buf)
            .map_err(|_| Error::Eof)?;
        if rn == 0 {
            // The host may already have committed the request. Never reconnect and replay.
            return Err(Error::Eof);
        }
        if resp_buf.len() > limit || !resp_buf.ends_with(b"\n") {
            return Err(Error::Invalid);
        }
        stdout.write_all(&resp_buf)?;
        flush(&mut stdout)?;
    }
    Ok(())
}

/// Verifies that `(path, digest)` is an active host-pinned `SessionControlOnly` launcher whose
/// on-disk bytes match the registered SHA-256 digest (`INV-V38-D05`).
pub fn is_verified_session_control_launcher(
    path: &std::path::Path,
    expected: &hex_core::ContentDigest,
) -> bool {
    let Ok(canon) = path.canonicalize() else {
        return false;
    };
    let registered = verified_session_launchers()
        .lock()
        .ok()
        .and_then(|map| map.get(&canon).copied());
    registered.as_ref() == Some(expected)
        && std::fs::read(&canon)
            .ok()
            .is_some_and(|bytes| sha256(&bytes) == *expected)
}

/// Owns a host-pinned ADE UDS server and its verified stdio bridge launcher.
pub struct AdeMcpLauncherGuard {
    launcher_path: PathBuf,
    digest: hex_core::ContentDigest,
    launcher_dir: crate::platform::secure_temp_dir::SecureTempDir,
    launcher_file_id: (u64, u64),
    _listener: ade_server::AdeMcpUdsListener,
}

pub use AdeMcpLauncherGuard as SessionControlLauncherGuard;
impl AdeMcpLauncherGuard {
    pub fn start(
        store: Store,
        session_id: hex_protocol::SessionId,
        bot_id: Option<hex_protocol::BotId>,
        direct_home: &std::path::Path,
    ) -> Result<Self> {
        Self::bind(
            ade_server::AdeMcpServer::new_session_control(store, session_id, bot_id)?,
            direct_home,
            None,
            None,
        )
    }
    pub(crate) fn bind(
        mut server: ade_server::AdeMcpServer,
        direct_home: &std::path::Path,
        notify: Option<crate::transport::wire::ask_wizard::Notify>,
        lease: Option<crate::platform::probe_cache::InferenceLease>,
    ) -> Result<Self> {
        server.notify = notify;
        server.lease = lease;
        use crate::platform::secure_temp_dir::{
            MAX_COLLISION_RETRIES, SecureTempDir, format_dir_name, lstat_entry, random_bytes,
        };
        use nix::{
            fcntl::{OFlag, openat},
            sys::stat::{Mode, SFlag},
            unistd::{UnlinkatFlags, geteuid, unlinkat},
        };
        use std::io::Write;
        use std::os::unix::fs::MetadataExt;

        let euid = geteuid().as_raw();
        let (bin_fd, bin_path, canonical_home) = open_verified_local_bin(direct_home, euid)?;
        let listener = Arc::new(server).bind_uds(&canonical_home)?;
        let sock = listener.socket_path().to_str().ok_or(Error::Invalid)?;
        let script = build_session_control_wrapper(sock, listener.auth_token(), euid)?;

        let mut launcher_dir = SecureTempDir::mkdir_unique_in(
            bin_fd,
            &bin_path,
            "SESSION-MCP",
            MAX_COLLISION_RETRIES,
            |_| {
                Ok(format_dir_name(
                    SESSION_CONTROL_LAUNCHER_PREFIX,
                    random_bytes()?,
                ))
            },
        )
        .map_err(|_| Error::Denied)?
        .ok_or(Error::Exhausted)?;
        launcher_dir.pin().map_err(|_| Error::Denied)?;
        launcher_dir.open().map_err(|_| Error::Denied)?;

        let dir_fd = launcher_dir.dir_fd().map_err(|_| Error::Denied)?;
        let create_flags =
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let script_fd = openat(
            dir_fd,
            SESSION_CONTROL_LAUNCHER_LEAF,
            create_flags,
            Mode::S_IRWXU,
        )
        .map_err(|_| Error::Denied)?;

        let write_result = (|| -> Result<(PathBuf, hex_core::ContentDigest, (u64, u64))> {
            let mut file = std::fs::File::from(script_fd);
            file.write_all(script.as_bytes())?;
            file.flush()?;
            let meta = file.metadata().map_err(|_| Error::Denied)?;
            if !meta.is_file() || meta.uid() != euid || (meta.mode() & 0o7777) != 0o700 {
                return Err(Error::Denied);
            }
            let file_id = (meta.dev(), meta.ino());
            drop(file);

            lstat_entry(
                dir_fd,
                SESSION_CONTROL_LAUNCHER_LEAF,
                SFlag::S_IFREG,
                Some(file_id),
                Some(0o700),
            )
            .map_err(|_| Error::Denied)?;
            let expected_path = launcher_dir.path().join(SESSION_CONTROL_LAUNCHER_LEAF);
            let canon = expected_path.canonicalize().map_err(|_| Error::Denied)?;
            if canon != expected_path {
                return Err(Error::Denied);
            }
            let digest = sha256(script.as_bytes());
            Ok((canon, digest, file_id))
        })();

        let (canon, digest, launcher_file_id) = match write_result {
            Ok(v) => v,
            Err(err) => {
                let _ = unlinkat(
                    dir_fd,
                    SESSION_CONTROL_LAUNCHER_LEAF,
                    UnlinkatFlags::NoRemoveDir,
                );
                return Err(err);
            }
        };

        if let Ok(mut map) = verified_session_launchers().lock() {
            map.insert(canon.clone(), digest);
        }
        Ok(Self {
            launcher_path: canon,
            digest,
            launcher_dir,
            launcher_file_id,
            _listener: listener,
        })
    }

    pub(crate) fn tool_observed(&self) -> Arc<std::sync::atomic::AtomicBool> {
        self._listener.server.observed.clone()
    }

    pub fn binding_pair(&self) -> (PathBuf, hex_core::ContentDigest) {
        (self.launcher_path.clone(), self.digest)
    }
}

impl Drop for AdeMcpLauncherGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = verified_session_launchers().lock() {
            map.remove(&self.launcher_path);
        }
        if !self.launcher_dir.is_removed() {
            let cleanup = (|| -> std::io::Result<()> {
                self.launcher_dir.verify()?;
                let dir_fd = self.launcher_dir.dir_fd()?;
                crate::platform::secure_temp_dir::lstat_entry(
                    dir_fd,
                    SESSION_CONTROL_LAUNCHER_LEAF,
                    nix::sys::stat::SFlag::S_IFREG,
                    Some(self.launcher_file_id),
                    None,
                )?;
                nix::unistd::unlinkat(
                    dir_fd,
                    SESSION_CONTROL_LAUNCHER_LEAF,
                    nix::unistd::UnlinkatFlags::NoRemoveDir,
                )?;
                self.launcher_dir.remove_dir()
            })();
            if let Err(err) = cleanup {
                self.launcher_dir.disarm(false);
                crate::platform::secure_temp_dir::report_stderr(
                    "SESSION-MCP",
                    "drop-failed",
                    format_args!("{:?}", err.kind()),
                );
            }
        }
    }
}

pub(super) fn scrub_ade_output(token: &str, raw: &str) -> String {
    fn is_sha256_hex(s: &str) -> bool {
        s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    }
    fn scrub_val(r: &SecretRedactor, val: &mut Value, key: Option<&str>) {
        match val {
            Value::String(s)
                if key == Some("plan_digest")
                    && is_sha256_hex(s)
                    && r.inspect_canaries(s).is_ok() => {}
            Value::String(s) => *s = r.redact_for_diagnostic(s),
            Value::Array(arr) => arr.iter_mut().for_each(|v| scrub_val(r, v, None)),
            Value::Object(m) => m.iter_mut().for_each(|(k, v)| scrub_val(r, v, Some(k))),
            _ => {}
        }
    }
    let mut r = SecretRedactor::new();
    r.register_canary(token);
    let pre = raw.replace(token, "[REDACTED]");
    let out = serde_json::from_str::<Value>(&pre).map_or_else(
        |_| r.redact_for_diagnostic(&pre),
        |mut v| {
            scrub_val(&r, &mut v, None);
            v.to_string()
        },
    );
    if out.contains(token) {
        "[REDACTED]".into()
    } else {
        out
    }
}

pub(super) fn ade_accept_loop(
    listener: std::os::unix::net::UnixListener,
    server: Arc<ade_server::AdeMcpServer>,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use nix::unistd::{geteuid, getpeereid};
    use std::io::BufReader;
    use std::net::Shutdown;
    use std::os::fd::AsFd;
    use std::sync::atomic::Ordering;
    let mut workers: Vec<(std::os::unix::net::UnixStream, thread::JoinHandle<()>)> = Vec::new();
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
        if workers.len() >= 8 || !getpeereid(&stream).is_ok_and(|(u, _)| u == geteuid()) {
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        if stream.set_nonblocking(false).is_err()
            || stream
                .set_read_timeout(Some(Duration::from_millis(250)))
                .is_err()
            || stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .is_err()
        {
            continue;
        }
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

pub(super) fn dispatch_session_control_mcp(
    store: &Store,
    session_id: &hex_protocol::SessionId,
    bot_id: Option<&hex_protocol::BotId>,
    name: &str,
    args: &Value,
) -> std::result::Result<String, (i32, String)> {
    if !SESSION_CONTROL_MCP_TOOLS.contains(&name) {
        return Err((
            -32003,
            "Denied: tool not permitted on SessionControlOnly surface".into(),
        ));
    }
    match name {
        TOOL_HEX_SESSION_ROTATE => crate::transport::wire::turns::invoke_session_rotate_tool(
            store, session_id, bot_id, args,
        ),
        TOOL_HEX_SESSION_POLICY_SET => {
            crate::transport::wire::turns::invoke_session_policy_set_tool(store, session_id, args)
        }
        _ => Err((-32003, "Denied".into())),
    }
}

#[derive(Clone)]
struct ExternalGrant {
    route: registry::Route,
    config: hex_protocol::McpServerConfig,
    tool: Option<Tool>,
}
impl ExternalGrant {
    fn check(&self, db: &rusqlite::Connection) -> Result<()> {
        self.route.allows(
            db,
            &self.config,
            self.tool.as_ref().map(|t| t.name.as_str()),
        )
    }
}

#[derive(Clone)]
pub(crate) struct ExternalCall {
    store: Store,
    route: registry::Route,
    row: registry::Row,
    tool: Tool,
    args: Arc<Mutex<Option<Value>>>,
}
impl ExternalCall {
    fn invoke(&self, name: &str, args: Value) -> Result<Value> {
        let bound = self.args.lock().map_err(|_| Error::Stopped)?.take();
        if name != self.tool.name || bound.as_ref() != Some(&args) {
            return Err(Error::Denied);
        }
        self.store
            .recheck_anchor(&self.route, &self.row, name, &args)?;
        self.store
            .external_execute(&self.route, &self.row, Some(self.tool.clone()), args)
    }
}

impl Hub {
    fn drain_retired(&self) -> Result<()> {
        let Some(db) = self.mcp_db.get() else {
            return Ok(());
        };
        let vault = self.secrets.clone();
        db.call(move |db| {
            let keys = db
                .prepare("SELECT key FROM mcp_retired")?
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for key in keys {
                vault.remove(Uuid::parse_str(&key).map_err(|_| Error::Invalid)?)?;
                db.execute("DELETE FROM mcp_retired WHERE key=?", [key])?;
            }
            Ok(())
        })
    }
    pub(crate) fn invalidate_external(&self, id: &str) -> Result<()> {
        self.external
            .lock()
            .map_err(|_| Error::Stopped)?
            .retain(|_, catalog| !catalog.contains(id));
        let prefix = format!("{id}:");
        let (entries, now) = {
            let mut p = self.pool.lock().map_err(|_| Error::Stopped)?;
            let mut entries = vec![];
            p.slots.retain(|key, e| {
                if key.starts_with(&prefix) {
                    entries.push(e.clone());
                    false
                } else {
                    true
                }
            });
            (entries, LogicalTime::new(p.metrics.now_ms()))
        };
        for e in entries {
            e.invalidate(now)?;
        }
        Ok(())
    }
}
impl Store {
    pub(crate) fn drain_mcp_keys(&self) -> Result<()> {
        self.mcp.mcp_db.get_or_init(|| self.db.clone());
        self.mcp.drain_retired()
    }
    fn external_rows(&self, route: &registry::Route) -> Result<Vec<registry::Row>> {
        let r = route.clone();
        let rows = self.db.write(move |db| {
            let bot = r.check(db)?;
            registry::discover(db, &r.scope, &r.path, None)?;
            let mut rows = registry::rows(db, Some(r.scope.as_str()))?;
            rows.retain(|row| {
                row.config.enabled
                    && registry::Route::permitted(&bot, &row.config.server_id, None)
                    && matches!(
                        row.config.oauth_status,
                        hex_protocol::McpOAuthStatus::NotRequired
                            | hex_protocol::McpOAuthStatus::Authorized { .. }
                    )
            });
            Ok(rows)
        })?;
        self.drain_mcp_keys()?;
        Ok(rows)
    }
    fn external_search(
        &self,
        route: &registry::Route,
        query: &str,
        limit: Option<usize>,
    ) -> Result<Vec<Arc<hex_core::CompactedMcpToolSpec>>> {
        if query.trim().is_empty() || query.len() > 1024 {
            return Err(Error::Invalid);
        }
        Hub::prune_routes(&self.db, &self.mcp.external, 128)?;
        let mut results = vec![];
        let mut failure = None;
        for mut row in self.external_rows(route)? {
            if row.config.transport_kind == hex_protocol::McpTransportKind::StreamableHttp {
                self.mcp.watch(&self.db)?;
                let c = &row.config;
                let prior = self
                    .mcp
                    .external
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .get(route)
                    .and_then(|catalog| {
                        catalog.connection(c.server_id.as_str(), c.revocation_epoch)
                    });
                row.link = Some(match prior {
                    Some(link) => link,
                    None => Arc::new(
                        hex_agent::live::mcp_http::Http::default()
                            .connect(&c.endpoint_or_cmd)
                            .map_err(|_| Error::Denied)?,
                    ),
                });
            }
            match self.external_execute(route, &row, None, Value::Null) {
                Ok(value) => results.push((row, value)),
                Err(e) => failure = Some(e),
            }
        }
        if results.is_empty()
            && let Some(e) = failure
        {
            self.mcp
                .external
                .lock()
                .map_err(|_| Error::Stopped)?
                .remove(route);
            return Err(e);
        }
        let r = route.clone();
        let bot = self.db.call(move |db| r.check(db))?;
        let mut catalog = exposure::ExternalCatalog::build(&self.mcp.definitions, results, &bot)?;
        let mut map = self.mcp.external.lock().map_err(|_| Error::Stopped)?;
        let hits = catalog.search(map.get(route), query, limit);
        if !map.contains_key(route) && map.len() >= 128 {
            return Err(Error::Exhausted);
        }
        map.insert(route.clone(), catalog);
        Ok(hits)
    }
    fn recheck_anchor(
        &self,
        route: &registry::Route,
        row: &registry::Row,
        name: &str,
        args: &Value,
    ) -> Result<()> {
        let (_, current) = self
            .mcp
            .external
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(route)
            .ok_or(Error::Stale)?
            .authorize(
                row.config.server_id.as_str(),
                name,
                args,
                &Default::default(),
            )?;
        if !Arc::ptr_eq(&row.lease, &current.lease) {
            return Err(Error::Stale);
        }
        Ok(())
    }
    fn external_authorize(
        &self,
        route: &registry::Route,
        id: &str,
        name: &str,
        args: &Value,
        overrides: &BTreeMap<hex_core::CapabilityTarget, hex_core::CapabilityOverride>,
    ) -> Result<(exposure::InvokeAuthorization, LiveServerHandle)> {
        SecretRedactor::new()
            .inspect_workspace_source(&args.to_string())
            .map_err(|_| Error::Denied)?;
        let (auth, row) = self
            .mcp
            .external
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(route)
            .ok_or(Error::Denied)?
            .authorize(id, name, args, overrides)?;
        let tool = Tool {
            name: name.to_owned(),
            description: auth.spec.description.clone(),
            schema_sha256: auth.spec.schema_sha256.to_hex(),
            minimum_tier: 2,
        };
        let g = ExternalGrant {
            route: route.clone(),
            config: row.config.clone(),
            tool: Some(tool.clone()),
        };
        self.db.call(move |db| g.check(db))?;
        let enabled = Arc::new(Mutex::new(Some(row.config.server_id.clone())));
        let client = OwnedClient::External(Box::new(ExternalCall {
            store: self.clone(),
            route: route.clone(),
            row,
            tool,
            args: Arc::new(Mutex::new(Some(args.clone()))),
        }));
        Ok((
            auth,
            LiveServerHandle {
                server_id: id.into(),
                enabled,
                client,
            },
        ))
    }
    fn external_execute(
        &self,
        route: &registry::Route,
        row: &registry::Row,
        tool: Option<Tool>,
        args: Value,
    ) -> Result<Value> {
        let c = &row.config;
        let grant = Arc::new(ExternalGrant {
            route: route.clone(),
            config: c.clone(),
            tool: tool.clone(),
        });
        let verify = || {
            let grant = grant.clone();
            self.db.call(move |db| grant.check(db))
        };
        verify()?;
        let name = tool.as_ref().map(|t| t.name.as_str());
        if c.transport_kind == hex_protocol::McpTransportKind::StreamableHttp {
            let db = self.db.clone();
            let check = grant.clone();
            let result =
                self.mcp
                    .account(row)?
                    .remote(self, row, name.map(|n| (n, args)), move || {
                        let check = check.clone();
                        db.call(move |db| check.check(db)).is_ok()
                    })?;
            verify()?;
            return Ok(result);
        }
        let scope = route.scope.as_str().split_once('-').ok_or(Error::Denied)?.1;
        let ws = WorkspaceScopeId::from_digest(scope.parse().map_err(|_| Error::Invalid)?);
        let server = Server {
            program: PathBuf::from(&c.endpoint_or_cmd),
            args: c.args.clone(),
            workspace: Some(ws),
            policy: AutonomyPolicy::new(hex_core::AutonomyLevel::L2, hex_core::AutonomyLevel::L2),
            rss_limit: 256 * 1024 * 1024,
            credential: None,
        };
        // Only the credential-free child is multiplexed. Each pipe delivery
        // revalidates its own session, principal, generation and approved file.
        let key = format!(
            "{}:{}:{}:{}:{}",
            c.server_id,
            route.scope,
            route.generation,
            route.principal,
            c.revocation_epoch.get()
        );
        let workspace = Some(WorkspaceGrant {
            scope: route.scope.to_string(),
            generation: route.generation.clone(),
            external: Some(grant.clone()),
        });
        let ctx = CallContext {
            idle_timeout_ms: DEFAULT_MCP_IDLE_TIMEOUT_MS,
            workspace: &workspace,
            store: self,
            subject: Uuid::now_v7(),
            grant: Grant {
                lifetime: Arc::downgrade(&row.lease),
                generation: 0,
            },
            key: &key,
            server: &server,
            mux: McpMultiplexKey {
                server_fingerprint: sha256(key.as_bytes()),
                workspace_scope_id: Some(ws),
            },
            business: &None,
            verify: &verify,
        };
        ctx.execute(name, args)
    }
}

// Matches the live broker's McpTarget wire format. The card never carries argument plaintext.
fn approval_target(
    auth: &exposure::InvokeAuthorization,
    arguments: &Value,
    hook_review: bool,
) -> Result<String> {
    #[derive(Serialize)]
    struct McpTarget<'a> {
        server_id: &'a str,
        tool_name: &'a str,
        schema_sha256: String,
        arguments_sha256: String,
        minimum_autonomy: hex_protocol::AutonomyTier,
        hook_review: bool,
    }
    let target = registry::encode(&McpTarget {
        server_id: &auth.spec.server_id,
        tool_name: &auth.spec.tool_name,
        schema_sha256: auth.spec.schema_sha256.to_hex(),
        arguments_sha256: sha256(registry::encode(arguments)?.as_bytes()).to_hex(),
        minimum_autonomy: auth.minimum_autonomy,
        hook_review,
    })?;
    if target.len() > 512 {
        return Err(Error::Denied);
    }
    Ok(target)
}
impl registry::Route {
    fn external_tool(
        &self,
        store: &Store,
        name: &str,
        (original, args): (&Value, &Value),
        mode: hex_core::SessionPermissionMode,
        approve: Option<&ade_server::ApproveMcp>,
        revoked: &std::sync::atomic::AtomicBool,
    ) -> Result<String> {
        if !exposure::lazy_meta_tools()
            .iter()
            .any(|t| t.name == name && hex_agent::live::mcp_http::valid_arguments(&t.schema, args))
        {
            return Err(Error::Denied);
        }
        if name == exposure::TOOL_SEARCH_NAME {
            let query = args["query"].as_str().ok_or(Error::Invalid)?;
            let limit = args["limit"].as_u64().map(|n| n.clamp(1, 5) as usize);
            let hits = store.external_search(self, query, limit)?;
            return Ok(exposure::SessionMcpExposure::format_search_result_json(
                &hits,
            ));
        }
        let id = args["server_id"].as_str().ok_or(Error::Invalid)?;
        let tool = args["tool_name"].as_str().ok_or(Error::Invalid)?;
        let input = &args["arguments"];
        if args["server_id"] != original["server_id"] || args["tool_name"] != original["tool_name"]
        {
            return Err(Error::Denied);
        }
        let (auth, handle) =
            store.external_authorize(self, id, tool, input, &Default::default())?;
        let review = args != original;
        let target = approval_target(&auth, input, review)?;
        let approve = approve.ok_or(Error::Denied)?;
        approve(&target, review, mode, revoked)?;
        if revoked.load(Ordering::Acquire) {
            return Err(Error::Denied);
        }
        Ok(handle.client.call(tool, input.clone())?.to_string())
    }
}

pub struct AdeMcpUdsListener {
    guard: ade_socket::SocketDirGuard,
    stop: Arc<std::sync::atomic::AtomicBool>,
    server: Arc<ade_server::AdeMcpServer>,
    accept_thread: Option<thread::JoinHandle<()>>,
}

impl AdeMcpUdsListener {
    pub fn socket_path(&self) -> &std::path::Path {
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
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "ade-mcp-uds cleanup failed: {err}");
        }
    }
}

impl ade_server::AdeMcpSessionBinding {
    fn scope_ok(&self, surface: exposure::AdeToolSurface, obj: &Value) -> bool {
        let eq = |k: &str, want: &str| obj.get(k).is_none_or(|v| v.as_str() == Some(want));
        let scope = self.workspace_scope_id.as_str();
        eq("session_id", self.session_id.as_str())
            && (surface == exposure::AdeToolSurface::SessionControlOnly
                || eq("workspace_scope_id", scope))
    }

    fn verify(mut self, store: &Store) -> Result<(Self, crate::transport::wire::AdeWorkRoot)> {
        self.workspace_path = self.workspace_path.canonicalize()?;
        let root = crate::transport::wire::AdeWorkRoot::from_verified(
            self.session_id.clone(),
            self.workspace_scope_id.clone(),
            self.generation.clone(),
            crate::auth::workspace::fingerprint(&self.workspace_path)?,
            self.workspace_path.clone(),
        )?;
        let check = root.clone();
        store.db.call(move |db| check.check(db))?;
        Ok((self, root))
    }

    fn external(&self, store: &Store, bot: Option<hex_protocol::BotId>) -> Result<registry::Route> {
        let route = store.external_route(self.session_id.as_str(), bot)?;
        if route.scope != self.workspace_scope_id
            || route.generation != self.generation
            || route.path != self.workspace_path
        {
            return Err(Error::Denied);
        }
        Ok(route)
    }
}

impl ade_server::AdeMcpServer {
    pub fn handle_jsonrpc_line(&self, line: &str) -> Option<String> {
        if line.len() > ade_server::MAX_ADE_MCP_LINE_BYTES {
            return Some(ade_server::rpc_err(
                Value::Null,
                -32600,
                "Request exceeds 64 KiB bound",
            ));
        }
        let Ok(req) = serde_json::from_str::<Value>(line) else {
            return Some(ade_server::rpc_err(Value::Null, -32700, "Malformed JSON"));
        };
        // Notifications carry no authority, including a notification named tools/call.
        let id = req.get("id")?.clone();
        Some(self.respond(&req, id))
    }

    /// Binds a private `0o700` short-root dir + `0o600` Unix domain socket on demand.
    pub fn bind_uds(self: Arc<Self>, _base_dir: &std::path::Path) -> Result<AdeMcpUdsListener> {
        let (listener, guard) = ade_socket::bind_ade_mcp_socket()?;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (stop_bg, srv_bg) = (Arc::clone(&stop), Arc::clone(&self));
        let accept_thread = thread::Builder::new()
            .name("ade-mcp-uds".into())
            .spawn(move || ade_accept_loop(listener, srv_bg, stop_bg))?;
        Ok(AdeMcpUdsListener {
            guard,
            stop,
            server: self,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn serve_stdio<R: std::io::BufRead, W: std::io::Write>(
        &self,
        mut reader: R,
        mut writer: W,
    ) -> Result<()> {
        use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
        let limit = ade_server::MAX_ADE_MCP_LINE_BYTES;
        let mut buf = Vec::new();
        let mut started: Option<Instant> = None;
        while !self.is_revoked() {
            // A successful read (even the newline) or EINTR must not extend a partial frame.
            let chunk = reader.fill_buf();
            if self.is_revoked() {
                break;
            }
            if started.is_some_and(|t| t.elapsed() >= Duration::from_secs(5)) {
                return Err(Error::Timeout);
            }
            let chunk = match chunk {
                Ok([]) => break,
                Ok(bytes) => bytes,
                Err(e) if matches!(e.kind(), WouldBlock | TimedOut | Interrupted) => continue,
                Err(e) => return Err(e.into()),
            };
            started.get_or_insert_with(Instant::now);
            let remaining = (limit + 2).saturating_sub(buf.len());
            let chunk = &chunk[..chunk.len().min(remaining)];
            let n = chunk
                .iter()
                .position(|&b| b == b'\n')
                .map_or(chunk.len(), |i| i + 1);
            buf.extend_from_slice(&chunk[..n]);
            reader.consume(n);
            if buf.len() <= limit && !buf.ends_with(b"\n") {
                continue;
            }
            let line = match (buf.len() <= limit, std::str::from_utf8(&buf)) {
                (true, Ok(s)) => s,
                _ => {
                    writeln!(
                        writer,
                        "{}",
                        ade_server::rpc_err(Value::Null, -32600, "Invalid frame")
                    )?;
                    writer.flush()?;
                    break;
                }
            };
            let trimmed = line.trim();
            if !trimmed.is_empty()
                && let Some(reply) = self.handle_jsonrpc_line(trimmed)
            {
                writeln!(writer, "{reply}")?;
                writer.flush()?;
            }
            buf.clear();
            started = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod p1b_r2 {
    use super::*;
    use crate::{
        auth::{AppKey, workspace},
        platform::SecretStore,
    };
    use hex_protocol::{McpOAuthStatus as Status, SafeU64, WorkspaceScope};
    use serde_json::json;
    use std::{collections::HashSet, fs, path::Path};

    #[derive(Default)]
    struct FakeKeys {
        puts: AtomicUsize,
        ids: Mutex<HashSet<Uuid>>,
    }
    impl SecretStore for FakeKeys {
        fn read(&self, _: Uuid) -> Result<Zeroizing<Vec<u8>>> {
            Err(Error::Denied)
        }
        fn put(&self, id: Uuid, bytes: &[u8]) -> Result<()> {
            assert_eq!(bytes, b"isolated-fixture");
            self.puts.fetch_add(1, Ordering::SeqCst);
            assert!(self.ids.lock().map_err(|_| Error::Stopped)?.insert(id));
            Ok(())
        }
        fn remove(&self, id: Uuid) -> Result<()> {
            assert!(self.ids.lock().map_err(|_| Error::Stopped)?.remove(&id));
            Ok(())
        }
    }
    fn setup(root: &Path, keys: Arc<FakeKeys>) -> Result<(Store, WorkspaceScope)> {
        let data = tempfile::tempdir_in(root)?;
        let mut store = Store::open(data.keep().as_path())?;
        Arc::get_mut(&mut store.mcp).ok_or(Error::Stopped)?.secrets = keys;
        let gate = AuthGate::new([5; 32]);
        let challenge = gate.challenge()?;
        let proof = AppKey::new([5; 32]).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;
        let repo = root.join("project");
        fs::create_dir(&repo)?;
        let scope = store.bind_directory(&gate, &session, &repo)?;
        Ok((store, scope))
    }
    fn inspect(
        store: &Store,
        ws: &WorkspaceScope,
        root: &Path,
        approve: bool,
    ) -> Result<Option<registry::Row>> {
        let path = root.join("project").canonicalize()?;
        let scope = ws.scope_id().ok_or(Error::Invalid)?.clone();
        let row = store.db.write(move |db| {
            let pin = registry::discover(db, &scope, &path, None)?.ok_or(Error::Invalid)?;
            if !approve {
                return Ok(None);
            }
            registry::discover(
                db,
                &scope,
                &path,
                Some((pin.sha256.as_str(), 1, Uuid::now_v7().to_string().into())),
            )?;
            Ok(registry::rows(db, Some(scope.as_str()))?.pop())
        })?;
        store.drain_mcp_keys()?;
        Ok(row)
    }

    #[test]
    fn direct_authorized_handle_binds_once_to_final_arguments_and_live_route() -> Result<()> {
        let root = tempfile::tempdir_in("/private/tmp")?;
        let dir = root.path();
        let (store, scope) = setup(dir, Default::default())?;
        let log = dir.join("calls");
        let script = dir.join("offline.py");
        fs::write(
            &script,
            r#"import json,sys
for line in sys.stdin:
 q=json.loads(line)
 if "id" not in q: continue
 if q["method"]=="tools/call":
  with open(sys.argv[1],"a") as f: print(q["params"]["arguments"]["n"],file=f)
 result={"initialize":{"capabilities":{}},"tools/list":{"tools":[{"name":"count","description":"Count","inputSchema":{"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}}}]},"tools/call":{"content":[{"type":"text","text":"ok"}]}}[q["method"]]
 print(json.dumps({"jsonrpc":"2.0","id":q["id"],"result":result}),flush=True)
"#,
        )?;
        let config = dir.join("project/.mcp.json");
        let doc=json!({"mcpServers":{"offline":{"command":"/usr/bin/python3","args":["-I",script,log]}}}).to_string();
        fs::write(&config, &doc)?;
        let row = inspect(&store, &scope, dir, true)?.ok_or(Error::Invalid)?;
        let id = row.config.server_id.as_str();
        let sid = store.offline_mcp_session(scope.clone())?;
        let final_args = json!({"n":2});
        let resolve = || {
            store
                .mcp_session_authorize_invoke(
                    sid.as_str(),
                    id,
                    "count",
                    &final_args,
                    &Default::default(),
                )
                .map(|(_, handle)| handle.client)
        };
        assert!(resolve().is_err());
        assert!(store.mcp_session_is_lazy(sid.as_str()));
        assert!(
            store
                .mcp_session_search(sid.as_str(), "count", None)?
                .contains("count")
        );
        let (auth, handle) = store.mcp_session_authorize_invoke(
            sid.as_str(),
            id,
            "count",
            &final_args,
            &Default::default(),
        )?;
        assert!(handle.is_enabled() && !auth.spec.truncated);
        assert_eq!(handle.server_id, auth.spec.server_id);
        assert_eq!(auth.minimum_autonomy, hex_protocol::AutonomyTier::L2);
        assert_eq!(
            hex_core::SessionPermissionMode::FullAutonomy
                .evaluate_tool_risk(hex_core::ToolRiskClass::ExternalSideEffect, false),
            hex_core::ToolPermissionVerdict::RequireScopedApproval
        );
        let card = approval_target(&auth, &final_args, true)?;
        let expected = json!({"server_id":id,"tool_name":"count","schema_sha256":auth.spec.schema_sha256.to_hex(),"arguments_sha256":sha256(br#"{"n":2}"#).to_hex(),"minimum_autonomy":auth.minimum_autonomy,"hook_review":true});
        assert_eq!(registry::decode::<Value>(&card)?, expected);
        assert_ne!(approval_target(&auth, &json!({"n":1}), true)?, card);
        drop(handle); // broker declined
        let changed = resolve()?;
        assert!(changed.call("count", json!({"n":1})).is_err());
        assert!(changed.call("count", final_args.clone()).is_err());
        assert!(!log.exists());
        let accepted = resolve()?;
        let clone = accepted.clone();
        assert!(
            accepted
                .call("count", final_args.clone())?
                .to_string()
                .contains("ok")
        );
        assert!(clone.call("count", final_args.clone()).is_err());
        let late = resolve()?;
        fs::write(&config, format!("{doc} "))?;
        assert!(late.call("count", final_args).is_err());
        assert_eq!(fs::read_to_string(log)?, "2\n");
        Ok(())
    }

    #[test]
    fn pending_scopes_survive_discard_and_stale_refresh_never_publishes() -> Result<()> {
        let root = tempfile::tempdir_in("/private/tmp")?;
        let dir = root.path();
        let keys = Arc::new(FakeKeys::default());
        let (store, scope) = setup(dir, keys.clone())?;
        let config = dir.join("project/.mcp.json");
        let doc = json!({"mcpServers":{"offline":{"url":"https://example.test/mcp"}}}).to_string();
        fs::write(&config, &doc)?;
        let mut row = inspect(&store, &scope, dir, true)?.ok_or(Error::Invalid)?;
        let stale = |row: &registry::Row| {
            store.publish_mcp(
                row,
                Status::Authorized {
                    granted_scopes: vec!["read".into()],
                    expires_at_ms: None,
                    revocation_epoch: SafeU64::ZERO,
                },
                Zeroizing::new(b"isolated-fixture".to_vec()),
            )
        };
        stale(&row)?;
        let server = row.config.server_id.clone();
        let get = || {
            let id = server.clone();
            store.db.call(move |db| registry::find(db, id.as_str()))
        };
        row = get()?;
        assert_eq!(row.requested(vec!["write".into()])?, ["read", "write"]);
        row.config.oauth_status = Status::StepUpRequired {
            required_scopes: vec!["read".into(), "write".into()],
            revocation_epoch: SafeU64::ZERO,
        };
        for _ in 0..2 {
            let scopes = row.requested(vec![])?;
            assert_eq!(scopes, ["read", "write"]);
            row.pending_browser(&store, scopes)?;
            row = get()?;
            assert_eq!(row.config.oauth_status, Status::PendingBrowser);
            let account = store.mcp.account(&row)?;
            assert!(
                account
                    .complete(&store, &row, ("expired", "issuer", "redirect", "code"))
                    .is_err()
            );
            row = get()?;
            assert_eq!(row.requested(vec![])?, ["read", "write"]);
        }
        assert_eq!(keys.puts.load(Ordering::SeqCst), 1);
        let race = |row: &registry::Row, revoke: &dyn Fn() -> Result<()>| {
            thread::scope(|threads| -> Result<()> {
                let (tx, rx) = mpsc::channel();
                let (sent, seen) = mpsc::channel();
                let store = &store;
                let worker = threads.spawn(move || {
                    let account = store.mcp.account(row)?;
                    let _flight = account
                        .refresh_lock
                        .single_flight()
                        .map_err(|_| Error::Stopped)?;
                    sent.send(()).map_err(|_| Error::Stopped)?;
                    rx.recv().map_err(|_| Error::Stopped)?;
                    stale(row)
                });
                seen.recv().map_err(|_| Error::Stopped)?;
                revoke()?;
                tx.send(()).map_err(|_| Error::Stopped)?;
                assert!(worker.join().map_err(|_| Error::Stopped)?.is_err());
                Ok(())
            })
        };
        race(&row, &|| {
            fs::write(&config, format!("{doc} "))?;
            inspect(&store, &scope, dir, false)?;
            Ok(())
        })?;
        assert!(keys.ids.lock().map_err(|_| Error::Stopped)?.is_empty());
        let fresh = inspect(&store, &scope, dir, true)?.ok_or(Error::Invalid)?;
        assert_ne!(fresh.config.server_id, server);
        assert!(get().is_err());
        stale(&fresh)?;
        let scope = scope.scope_id().ok_or(Error::Invalid)?.clone();
        race(&fresh, &|| {
            let sc = scope.clone();
            let generation = store.db.write(move |db| {
                let g = workspace::generation(db, &sc)?;
                workspace::revoke(db, &sc)?;
                Ok(g)
            })?;
            store.mcp.evict_workspace(scope.as_str(), &generation)
        })?;
        assert_eq!(keys.puts.load(Ordering::SeqCst), 2);
        assert!(keys.ids.lock().map_err(|_| Error::Stopped)?.is_empty());
        Ok(())
    }
}

#[test]
fn inv_d57_frame_boundaries_and_interrupts() -> Result<()> {
    use std::io::{BufReader, ErrorKind, Read};
    struct Fragmented<'a> {
        data: &'a [u8],
        step: usize,
    }
    impl Read for Fragmented<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.step += 1;
            match self.step {
                1 => Err(ErrorKind::WouldBlock.into()),
                2 => self.data.read(&mut buf[..1]),
                3 => Err(ErrorKind::Interrupted.into()),
                4 => Err(ErrorKind::TimedOut.into()),
                _ => self.data.read(buf),
            }
        }
    }
    let temp = tempfile::tempdir()?;
    let server = ade_server::AdeMcpServer::new_session_control(
        Store::open(temp.path())?,
        Uuid::now_v7().to_string().into(),
        None,
    )?;
    let mut bytes = br#"{"jsonrpc":"2.0","id":8,"method":"tools/list"}"#.to_vec();
    bytes.resize(ade_server::MAX_ADE_MCP_LINE_BYTES - 1, b' ');
    bytes.push(b'\n');
    for expected in [-32001, -32600] {
        let mut out = Vec::new();
        let reader = BufReader::new(Fragmented {
            data: &bytes,
            step: 0,
        });
        server.serve_stdio(reader, &mut out)?;
        let reply: Value = serde_json::from_slice(&out).map_err(|_| Error::Invalid)?;
        assert_eq!(reply["error"]["code"], expected);
        bytes.insert(0, b' ');
    }
    Ok(())
}

#[test]
fn inv_d57_02_uds_half_frames_and_idle_revocation() -> Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::net::UnixStream;
    let temp = tempfile::tempdir()?;
    let server = Arc::new(ade_server::AdeMcpServer::new_session_control(
        Store::open(temp.path())?,
        Uuid::now_v7().to_string().into(),
        None,
    )?);
    let mut listener = server.bind_uds(temp.path())?;
    let mut idle = UnixStream::connect(listener.socket_path())?;
    idle.set_read_timeout(Some(Duration::from_secs(2)))?;
    let frame = serde_json::json!({"jsonrpc":"2.0","method":"tools/list","id":42,
        "params":{"_meta":{"auth_token":listener.auth_token()}}});
    let line = format!("{frame}\n");
    idle.write_all(&line.as_bytes()[..2])?;
    thread::sleep(Duration::from_millis(350));
    idle.write_all(&line.as_bytes()[2..])?;
    idle.write_all(line.as_bytes())?;
    let mut reader = BufReader::new(idle);
    for _ in 0..2 {
        let mut reply = String::new();
        reader.read_line(&mut reply)?;
        assert!(serde_json::from_str::<Value>(&reply).is_ok_and(|v| v["id"] == 42));
    }
    let mut silent = UnixStream::connect(listener.socket_path())?;
    let mut drip = UnixStream::connect(listener.socket_path())?;
    silent.set_read_timeout(Some(Duration::from_millis(5500)))?;
    drip.set_read_timeout(Some(Duration::from_millis(100)))?;
    let start = Instant::now();
    silent.write_all(b"{")?;
    drip.write_all(b"{")?;
    let slow = thread::spawn(move || silent.read(&mut [0]).map(|n| (n, start.elapsed())));
    loop {
        match drip.read(&mut [0]) {
            Ok(n) => {
                assert_eq!(n, 0);
                break;
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                assert!(start.elapsed() < Duration::from_millis(5500));
                let _ = drip.write_all(b" ");
            }
            Err(e) => return Err(e.into()),
        }
    }
    let elapsed = start.elapsed();
    let (n, silent_elapsed) = slow.join().map_err(|_| Error::Stopped)??;
    assert_eq!(n, 0);
    for duration in [silent_elapsed, elapsed] {
        assert!((Duration::from_secs(5)..=Duration::from_millis(5500)).contains(&duration));
    }
    reader.get_mut().set_nonblocking(true)?;
    assert_eq!(
        reader.read(&mut [0]).err().map(|e| e.kind()),
        Some(std::io::ErrorKind::WouldBlock)
    );
    reader.get_mut().set_nonblocking(false)?;
    let start = Instant::now();
    listener.revoke();
    assert_eq!(reader.read(&mut [0])?, 0);
    listener.shutdown()?;
    assert!(start.elapsed() <= Duration::from_millis(500));
    Ok(())
}

#[test]
fn v44_agy_notifications_never_reply_or_dispatch() -> Result<()> {
    use ade_server::AdeMcpServer;
    use serde_json::json;
    let temp = tempfile::tempdir_in("/private/tmp")?;
    let server = AdeMcpServer::new_session_control(
        Store::open(temp.path())?,
        uuid::Uuid::now_v7().to_string().into(),
        None,
    )?;
    let fake = temp.path().join("session-mcp");
    std::fs::write(&fake, b"unregistered")?;
    assert!(!is_verified_session_control_launcher(
        &fake,
        &sha256(b"unregistered")
    ));
    let bad = json!({"jsonrpc":"2.0","method":"tools/call","id":9,
        "params":{"name":"group_create_task","arguments":{"title":"untrusted"}}});
    let denied = server
        .handle_jsonrpc_line(&bad.to_string())
        .ok_or(Error::Invalid)?;
    let denied: Value = serde_json::from_str(&denied).map_err(|_| Error::Invalid)?;
    assert_eq!(denied["error"]["code"], -32001);
    let mut out = Vec::new();
    let frames = ["notifications/initialized","notifications/cancelled","tools/call","tools/list"].into_iter().map(|method|{
        let mut frame=json!({"jsonrpc":"2.0","method":method,"params":{"_meta":{"auth_token":server.auth_token()}}});
        if method=="tools/list"{frame["id"]=json!(17);}
        format!("{frame}\n")
    }).collect::<String>();
    server.serve_stdio(frames.as_bytes(), &mut out)?;
    let reply: Value = serde_json::from_slice(&out).map_err(|_| Error::Invalid)?;
    assert!(!server.observed.load(Ordering::Acquire));
    assert_eq!(reply["id"], 17);
    assert!(reply["result"]["tools"].is_array());
    Ok(())
}
