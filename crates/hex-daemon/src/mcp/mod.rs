//! One pool per daemon writer, shared across all of its host connections.
//! The host supplies the policy, server executable and grant. Model arguments
//! can address an indexed tool, never a command, authority or credential.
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
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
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
pub struct Server {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub workspace: Option<WorkspaceScopeId>,
    pub policy: AutonomyPolicy,
    pub rss_limit: u64,
    pub credential: Option<Arc<Credential>>,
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
pub trait Metrics: Send + Sync {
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
struct Slot {
    lifetime: std::sync::Weak<Mutex<Option<u64>>>,
    generation: u64,
    fsm: McpServerFsm,
    worker: Option<stdio::Worker>,
}
impl Slot {
    fn stop(&mut self, now: LogicalTime) {
        self.worker.take();
        self.fsm.step(McpEvent::ProcessExited, now);
    }
}
struct Pool {
    slots: BTreeMap<String, Slot>,
    metrics: Arc<dyn Metrics>,
    cap: usize,
}
impl Pool {
    fn now(&self) -> LogicalTime {
        LogicalTime::new(self.metrics.now_ms())
    }
    fn sample(&mut self) {
        let now = self.now();
        for slot in self.slots.values_mut() {
            let Some(w) = &slot.worker else { continue };
            // A closed or rotated principal may no longer keep its process
            // (and the credential in that process) alive until idle expiry.
            let live = slot
                .lifetime
                .upgrade()
                .is_some_and(|g| g.lock().is_ok_and(|v| *v == Some(slot.generation)));
            if !live {
                slot.stop(now);
                continue;
            }
            if w.finished() {
                slot.stop(now);
                continue;
            }
            let Ok(rss_bytes) = self.metrics.rss(w.pid()) else {
                slot.stop(now);
                continue;
            };
            if !slot
                .fsm
                .step(McpEvent::RssObserved { rss_bytes }, now)
                .is_empty()
                || !slot.fsm.step(McpEvent::Tick, now).is_empty()
            {
                slot.stop(now)
            }
        }
    }
}
type Monitor = (mpsc::Sender<()>, thread::JoinHandle<()>);
pub(crate) struct Hub {
    pool: Arc<Mutex<Pool>>,
    monitor: Mutex<Option<Monitor>>,
}
impl Default for Hub {
    fn default() -> Self {
        Self {
            pool: Arc::new(Mutex::new(Pool {
                slots: BTreeMap::new(),
                metrics: Arc::new(Real(Instant::now())),
                cap: 8,
            })),
            monitor: Mutex::new(None),
        }
    }
}
impl Hub {
    fn watch(&self) -> Result<()> {
        let mut watch = self.monitor.lock().map_err(|_| Error::Stopped)?;
        if watch.is_none() {
            let pool = self.pool.clone();
            let (tx, rx) = mpsc::channel();
            let h = thread::Builder::new()
                .name("mcp-monitor".into())
                .spawn(move || {
                    while matches!(
                        rx.recv_timeout(Duration::from_secs(1)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        let Ok(mut p) = pool.lock() else { break };
                        p.sample();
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
pub struct Client<'a> {
    store: &'a Store,
    gate: &'a AuthGate,
    s: &'a Session,
    generation: u64,
    key: String,
    server: &'a Server,
    mux: McpMultiplexKey,
}
impl Store {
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
        self.mcp.pool.lock().map_err(|_| Error::Stopped)?.sample();
        Ok(())
    }
    pub fn mcp<'a>(
        &'a self,
        gate: &'a AuthGate,
        s: &'a Session,
        server: &'a Server,
    ) -> Result<Client<'a>> {
        let generation = gate.local_generation(s)?;
        if !server.program.is_absolute() || server.rss_limit == 0 {
            return Err(Error::Invalid);
        }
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
                s.subject(),
                generation,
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
            store: self,
            gate,
            s,
            generation,
            key,
            server,
            mux,
        })
    }
}
impl Client<'_> {
    fn check(&self) -> Result<()> {
        if self.gate.local_generation(self.s)? != self.generation {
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
        self.store.db.write(move |db| {
            db.execute("INSERT OR REPLACE INTO mcp_index VALUES(?,?)", [key, body])?;
            Ok(())
        })
    }
    pub fn tools(&self) -> Result<Vec<Tool>> {
        self.check()?;
        let key = self.key.clone();
        let body: String = self.store.db.call(move |db| {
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
    pub fn pid(&self) -> Result<Option<u32>> {
        self.check()?;
        Ok(self
            .store
            .mcp
            .pool
            .lock()
            .map_err(|_| Error::Stopped)?
            .slots
            .get(&self.key)
            .and_then(|s| s.worker.as_ref().map(stdio::Worker::pid)))
    }
    pub fn state(&self) -> Result<McpServerState> {
        self.check()?;
        Ok(self
            .store
            .mcp
            .pool
            .lock()
            .map_err(|_| Error::Stopped)?
            .slots
            .get(&self.key)
            .map_or(McpServerState::Dormant, |s| s.fsm.state()))
    }
    pub fn call(&self, name: &str, args: Value) -> Result<Value> {
        let tools = self.tools()?;
        if !tools.iter().any(|t| t.name == name) {
            return Err(Error::Denied);
        }
        let hub = &self.store.mcp;
        hub.watch()?;
        let (rx, serial) = {
            let mut p = hub.pool.lock().map_err(|_| Error::Stopped)?;
            self.check()?;
            let now = p.now();
            let full = p.slots.values().filter(|s| s.worker.is_some()).count() >= p.cap;
            let spec = McpServerSpec {
                name: "stdio".into(),
                multiplex_key: self.mux,
                idle_timeout_ms: DEFAULT_MCP_IDLE_TIMEOUT_MS,
                max_rss_bytes: self.server.rss_limit,
                trip_cooldown_ms: 30000,
                cached_tool_index: tools.iter().map(Tool::summary).collect::<Result<_>>()?,
            };
            let slot = p.slots.entry(self.key.clone()).or_insert_with(|| Slot {
                lifetime: self.s.lifetime(),
                generation: self.generation,
                fsm: McpServerFsm::new(spec),
                worker: None,
            });
            if (full && slot.worker.is_none())
                || matches!(
                    slot.fsm.state(),
                    McpServerState::Warm {
                        active_calls: 16..,
                        ..
                    }
                )
            {
                return Err(Error::Exhausted);
            }
            let effects = slot.fsm.step(McpEvent::ToolCallRequested, now);
            match effects.first() {
                Some(McpEffect::SpawnServer { .. }) => match stdio::Worker::spawn(self.server) {
                    Ok(worker) => {
                        slot.worker = Some(worker);
                        slot.fsm.step(McpEvent::ServerReady, now);
                    }
                    Err(e) => {
                        slot.stop(now);
                        return Err(e);
                    }
                },
                Some(McpEffect::DispatchCall) => (),
                _ => return Err(Error::Denied),
            }
            let worker = slot.worker.as_ref().ok_or(Error::Stopped)?;
            match worker.send(name, args) {
                Ok(rx) => (rx, slot.fsm.spawn_count()),
                Err(e) => {
                    slot.fsm.step(McpEvent::ToolCallCompleted, now);
                    return Err(e);
                }
            }
        };
        // Waiting outside the pool mutex permits out-of-order replies. An old
        // timeout must never decrement a replacement process's active-call count.
        let reply = rx.recv_timeout(Duration::from_secs(15));
        let mut p = hub.pool.lock().map_err(|_| Error::Stopped)?;
        let now = p.now();
        let slot = p.slots.get_mut(&self.key).ok_or(Error::Stopped)?;
        if slot.fsm.spawn_count() != serial || slot.worker.is_none() {
            return Err(Error::Stopped);
        }
        slot.fsm.step(McpEvent::ToolCallCompleted, now);
        self.check()?;
        match reply {
            Ok(result) => result,
            Err(e) => {
                slot.stop(now);
                Err(match e {
                    mpsc::RecvTimeoutError::Timeout => Error::Timeout,
                    _ => Error::Stopped,
                })
            }
        }
    }
}
