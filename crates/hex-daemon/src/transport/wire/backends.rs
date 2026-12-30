//! Inspect binaries only. Finding a signed file establishes neither vendor
//! identity, credentials nor protocol negotiation.
use super::*;
use crate::platform::{self, Agent, Installation, Pin, TrustTier};
use platform::{
    probe,
    probe_cache::{self, InferenceLease, InferenceSource, InferenceTarget, Live},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use std::{ffi::OsString, path::PathBuf};

type ProbeRound<'a> = (u64, probe::ProbeEvent, Option<&'a probe::ProbeObserver>);

fn local_probe_error(error: &Error) -> bool {
    matches!(
        error,
        Error::Stale | Error::Timeout | Error::Io(_) | Error::Rpc(ErrorCode::BackendUnavailable)
    )
}

fn probe_outcome(result: Result<()>, refreshed: bool) -> Result<()> {
    if refreshed && result.as_ref().is_err_and(local_probe_error) {
        Ok(())
    } else {
        result
    }
}

// Never hide a storage, authorization or worker failure behind a stale sibling.
fn merge_probe(previous: Result<()>, next: Result<()>) -> Result<()> {
    if next.as_ref().is_err_and(|e| !local_probe_error(e)) {
        next
    } else {
        previous.and(next)
    }
}

// One synchronous serve_host launch consumes the source on the binding thread.
// Neither another daemon nor a socket request can install or inherit it.
type Launch = (PathBuf, InferenceSource, Option<probe::ProbeObserver>);
thread_local! {
    static LAUNCH: std::cell::Cell<Option<Launch>> = const { std::cell::Cell::new(None) };
}

impl HostServices {
    /// Supply verified, revocable evidence for a host-authorized foreground session.
    /// The callback reads host state only. It must never launch a probe or perform I/O.
    pub fn serve_with_native_inference(
        self,
        root: &std::path::Path,
        key: [u8; 32],
        issue: impl Fn(&InferenceTarget) -> Option<InferenceLease> + Send + Sync + 'static,
    ) -> Result<()> {
        self.serve_with_observed_probes(root, key, issue, None)
    }

    /// Optional read-only diagnostics belong to this launch, never to a wire request.
    pub fn serve_with_observed_probes(
        self,
        root: &std::path::Path,
        key: [u8; 32],
        issue: impl Fn(&InferenceTarget) -> Option<InferenceLease> + Send + Sync + 'static,
        observer: Option<probe::ProbeObserver>,
    ) -> Result<()> {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                LAUNCH.set(None);
            }
        }
        let _clear = Clear;
        LAUNCH.set(Some((root.to_owned(), Arc::new(issue), observer)));
        crate::transport::serve_host(root, key, self)
    }
}

#[derive(Default)]
pub(in crate::transport) struct Plans(
    std::sync::Mutex<std::collections::HashMap<String, (BackendId, Instant)>>,
);
impl Plans {
    // The desktop proves the same app secret on a fresh socket for each
    // command. Plans are single-use and confined to this boot and release.
    const TTL: Duration = Duration::from_secs(30);
    fn issue(&self, id: &BackendId) -> Result<String> {
        let mut plans = self.0.lock().map_err(|_| Error::Stopped)?;
        plans.retain(|_, (_, at)| at.elapsed() < Self::TTL);
        require(plans.len() < 32)?;
        let key = fresh();
        plans.insert(key.clone(), (id.clone(), Instant::now()));
        Ok(key)
    }
    fn consume(&self, key: &str, id: &BackendId) -> Result<()> {
        let mut plans = self.0.lock().map_err(|_| Error::Stopped)?;
        let (backend, at) = plans.remove(key).ok_or(Error::Denied)?;
        if backend != *id || at.elapsed() >= Self::TTL {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
const AGENTS: [Agent; 6] = [
    Agent::Codex,
    Agent::Claude,
    Agent::OpenCode,
    Agent::Devin,
    Agent::Agy,
    Agent::Gemini,
];
#[derive(Serialize, Deserialize)]
struct Selection {
    id: BackendId,
    pin: Pin,
    #[serde(default)]
    host_search: bool,
    #[serde(default)]
    display: Option<(PathBuf, String)>,
}

impl Selection {
    // A pinned direct executable can be displayed across restart without
    // rehashing. No session, route, or executable handle comes from this row.
    fn installation(&self) -> Option<InstallationState> {
        let (path, stamp) = self.display.as_ref()?;
        let digest = self.pin.display_digest(path, stamp)?;
        Some(InstallationState::Available {
            resolved_path: Some(path.to_str()?.to_owned()),
            version: None,
            binary_fingerprint: Some(Sha256Hex::new(digest)),
        })
    }
}

struct Refresh {
    search: bool,
    inspected: std::sync::atomic::AtomicUsize,
    refreshed: Arc<AtomicBool>,
    done: mpsc::SyncSender<Result<bool>>,
}

pub(in crate::transport) struct ProbeGuard {
    signal: Arc<mpsc::SyncSender<()>>,
    stop: Arc<AtomicBool>,
    interrupt: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl Drop for ProbeGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.interrupt.store(true, Ordering::Release);
        let _ = self.signal.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct InspectedAgent {
    status: AgentBackendStatus,
    selected: Option<platform::AgentRef>,
    candidates: Vec<(PathBuf, Pin, bool)>,
}

#[derive(Default)]
pub(in crate::transport) struct DiscoveryCache {
    list: Vec<AgentBackendStatus>,
    live: HashMap<BackendId, Arc<Live>>,
    snapshots: HashMap<BackendId, Arc<Live>>,
    candidates: HashMap<BackendId, Vec<(PathBuf, Pin, bool)>>,
    refresh: Option<mpsc::SyncSender<Refresh>>,
    signal: Option<Arc<mpsc::SyncSender<()>>>,
    sessions: HashMap<BackendId, turns::providers::NativeEvidence>,
    inspected: Arc<std::sync::Condvar>,
    interrupt: Arc<AtomicBool>,
}
record!(Selection, BackendId, id);
pub(super) fn init(db: &Connection) -> Result<()> {
    probe_cache::ensure_schema(db)?;
    for a in AGENTS {
        db.execute(
            "INSERT OR IGNORE INTO wire_drivers VALUES(?,?)",
            [a.binary(), &fresh()],
        )?;
    }
    Ok(())
}
pub(super) fn brand(name: &str) -> &str {
    match name {
        "codex" => "openai",
        "claude" => "anthropic",
        "gemini" | "agy" => "google",
        "offline" | "backup" | "Direct LLM" => "neutral",
        other => other,
    }
}
fn status(
    id: BackendId,
    name: &str,
    installation: InstallationState,
    ts: SafeU64,
    demo: bool,
) -> AgentBackendStatus {
    let orthogonal = BackendOrthogonalState {
        installation,
        auth: if demo {
            AuthState::NotRequired
        } else {
            AuthState::Unknown
        },
        protocol: if demo {
            ProtocolState::Cli
        } else {
            ProtocolState::Unknown
        },
        profile_name: None,
        driver_version: env!("CARGO_PKG_VERSION").into(),
        privilege_boundary: ExecutionPrivilegeBoundary::LocalUserPrivilege,
        inspected_at_ms: ts,
    };
    let ui_status = derive_backend_ui_status(&orthogonal, None, false, None);
    let mut backend = AgentBackendStatus {
        backend_id: id,
        host_id: ExecutionHostId::local(),
        display_name: if demo {
            format!("Offline demo · {name}")
        } else {
            name.into()
        },
        kind: if matches!(name, "agy" | "devin" | "opencode") {
            BackendKind::Acp
        } else {
            BackendKind::Cli
        },
        capabilities: CapabilityMask {
            streaming: demo,
            native_tools: false,
            mcp_injection: false,
            session_resume: false,
            multimodal_vision: false,
            exact_usage_tokens: false,
            quota_probe: false,
            cua_compatible: false,
            cancel_inflight: demo,
        },
        orthogonal,
        ui_status,
        available_models: if demo {
            vec![format!("demo-{name}")]
        } else {
            vec![]
        },
        quota: None,
        credential_handle_id: None,
        brand_key: Some(brand(name).into()),
        product_icon_key: Some(
            if demo || name == "Direct LLM" {
                "neutral"
            } else {
                name
            }
            .into(),
        ),
        model_descriptors: Vec::new(),
        steer_capability: SteerCapability::default(),
        dispatch_readiness: None,
        execution_readiness: None,
    };
    apply_driver_support_projection(&mut backend);
    backend
}
impl Drop for DiscoveryCache {
    fn drop(&mut self) {
        self.interrupt.store(true, Ordering::Release);
        if let Some(signal) = &self.signal {
            let _ = signal.try_send(());
        }
        for proof in self.live.values() {
            proof.revoke_direct();
        }
    }
}

impl DiscoveryCache {
    pub(super) fn invalidate(&mut self) {
        self.list.retain(|b| {
            AGENTS.iter().any(|a| a.binary() == b.display_name)
                || b.display_name.starts_with("Offline demo")
        });
    }
}

fn map_auth(auth: &platform::Auth) -> AuthState {
    match auth {
        platform::Auth::Unknown => AuthState::Unknown,
        platform::Auth::SignedOut => AuthState::SignedOut,
        platform::Auth::Configured => AuthState::Configured,
        platform::Auth::Authenticated => AuthState::Authenticated,
        platform::Auth::Expired => AuthState::Expired,
        platform::Auth::NotRequired => AuthState::NotRequired,
    }
}

fn map_protocol(protocol: &platform::Protocol) -> ProtocolState {
    match protocol {
        platform::Protocol::Unknown => ProtocolState::Unknown,
        platform::Protocol::Cli => ProtocolState::Cli,
        platform::Protocol::Acp => ProtocolState::Acp,
        platform::Protocol::Incompatible => ProtocolState::Incompatible {
            detail: "Incompatible protocol".into(),
        },
    }
}

fn project_descriptors(report: &probe::ProbeReport) -> (Vec<String>, Vec<ModelDescriptor>) {
    if report.model_catalog.is_empty() {
        let ids = report.available_models.clone();
        let descriptors = ids
            .iter()
            .cloned()
            .map(turns::selection::descriptor)
            .collect();
        return (ids, descriptors);
    }
    let mut ids = Vec::with_capacity(
        report
            .model_catalog
            .len()
            .max(report.available_models.len()),
    );
    let mut descriptors = Vec::with_capacity(ids.capacity());
    for model in &report.model_catalog {
        let mut desc = turns::selection::descriptor(model.id.clone());
        desc.display_name = model.display_name.clone();
        desc.effort_spec = model.effort_spec.clone();
        ids.push(model.id.clone());
        descriptors.push(desc);
    }
    for id in &report.available_models {
        if !ids.iter().any(|existing| existing == id) {
            ids.push(id.clone());
            descriptors.push(turns::selection::descriptor(id.clone()));
        }
    }
    (ids, descriptors)
}

fn apply_driver_support_projection(b: &mut AgentBackendStatus) {
    if b.display_name.starts_with("Offline demo · ") {
        b.execution_readiness = Some(BackendExecutionReadiness::Ready);
        return;
    }
    if b.display_name == Agent::Devin.binary() {
        let missing = matches!(b.orthogonal.installation, InstallationState::Missing);
        if !missing {
            b.orthogonal.protocol = ProtocolState::Incompatible {
                detail: hex_agent::live::devin_acp::DEVIN_UNSUPPORTED_REASON.into(),
            };
        }
        b.capabilities.streaming = false;
        b.capabilities.cancel_inflight = false;
        b.ui_status = derive_backend_ui_status(&b.orthogonal, None, false, None);
        b.execution_readiness = Some(if missing {
            BackendExecutionReadiness::InstallRequired
        } else {
            BackendExecutionReadiness::UnsupportedUpstream {
                reason: hex_agent::live::devin_acp::DEVIN_UNSUPPORTED_REASON.into(),
            }
        });
        return;
    }
    if b.kind == BackendKind::DirectLlm {
        b.execution_readiness = Some(match b.orthogonal.auth {
            AuthState::Authenticated | AuthState::NotRequired => BackendExecutionReadiness::Ready,
            _ => BackendExecutionReadiness::AuthRequired {
                login_hint: "Configure provider API key in Settings".into(),
            },
        });
        return;
    }
    let agent = AGENTS.into_iter().find(|a| a.binary() == b.display_name);
    let readiness = match &b.orthogonal.installation {
        InstallationState::Missing
        | InstallationState::Blocked { .. }
        | InstallationState::Ambiguous {
            pinned_path: None, ..
        } => BackendExecutionReadiness::InstallRequired,
        InstallationState::Ambiguous {
            pinned_path: Some(_),
            ..
        }
        | InstallationState::Available { .. } => {
            if let ProtocolState::Incompatible { detail } = &b.orthogonal.protocol {
                BackendExecutionReadiness::UnsupportedUpstream {
                    reason: detail.clone(),
                }
            } else if matches!(
                b.orthogonal.auth,
                AuthState::SignedOut | AuthState::Expired | AuthState::Unknown
            ) {
                let hint = if agent == Some(Agent::Gemini) {
                    "Use Antigravity (agy), a paid Gemini API key, or Vertex AI"
                } else {
                    agent.map_or("Authenticate backend", platform::login_hint)
                };
                BackendExecutionReadiness::AuthRequired {
                    login_hint: hint.into(),
                }
            } else {
                BackendExecutionReadiness::Ready
            }
        }
    };
    b.execution_readiness = Some(readiness);
}

fn verified_direct(live: &Live, installation: &platform::AgentRef) -> bool {
    live.direct()
        && live.report.auth == platform::Auth::Authenticated
        && live.installation.pin() == installation.pin()
        && live.installation.path() == installation.path()
        && live.installation.current_identity()
        && installation.current_identity()
}

fn should_retain_tier2_route_on_transient_unknown(
    existing_route: Option<&Arc<turns::providers::Route>>,
    new_live: Option<&Live>,
) -> bool {
    let Some(next) = new_live else {
        return false;
    };
    if next.report.auth != platform::Auth::Unknown
        || !next.direct()
        || !next.installation.current_identity()
    {
        return false;
    }
    let Some(old) = existing_route.and_then(|r| r.live_probe()) else {
        return false;
    };
    old.current() && verified_direct(old, &next.installation)
}

fn project(b: &mut AgentBackendStatus, report: &probe::ProbeReport) {
    if let InstallationState::Available { version, .. } = &mut b.orthogonal.installation {
        *version = report.version.clone();
    }
    b.orthogonal.auth = map_auth(&report.auth);
    b.orthogonal.protocol = map_protocol(&report.protocol);
    (b.available_models, b.model_descriptors) = project_descriptors(report);
    b.ui_status = derive_backend_ui_status(&b.orthogonal, None, false, None);
    apply_driver_support_projection(b);
}

fn build_dynamic_native_route(
    id: &BackendId,
    live: &Arc<Live>,
    home: PathBuf,
    pin_home: bool,
) -> Option<Arc<turns::providers::Route>> {
    let agent_ref = &live.installation;
    let report = &live.report;
    let agent = agent_ref.agent();
    if !matches!(
        agent,
        Agent::Codex | Agent::Claude | Agent::Gemini | Agent::Agy | Agent::OpenCode
    ) || !agent_ref.in_controlled_root()
        || agent_ref.trust_tier() == TrustTier::UserLocalUnsigned
        || report.auth != platform::Auth::Authenticated
    {
        return None;
    }
    let version = report.version.clone()?;
    let uuid = uuid::Uuid::try_parse(id.as_str()).ok()?;
    let pin = agent_ref.pin();
    let evidence = live.clone();
    let expected_protocol = if matches!(agent, Agent::Agy | Agent::OpenCode) {
        hex_core::ProtocolAxis::Acp
    } else {
        hex_core::ProtocolAxis::Cli
    };
    let probe_version = version.clone();
    let probe = Arc::new(move || {
        require(evidence.current())?;
        Ok(turns::providers::NativeEvidence {
            pin,
            version: probe_version.clone(),
            observed: evidence.observed()?,
            auth: hex_agent::Auth::Authenticated,
            session_ready: hex_agent::Ready::Ready,
            protocol: expected_protocol,
        })
    });
    let profile = turns::providers::NativeProfile {
        approved_version: version,
        probe,
        id: uuid,
        agent,
        pin,
    };
    let dynamic = turns::providers::DynamicNative {
        live: live.clone(),
        canonical_path: agent_ref.path().to_path_buf(),
        binary_sha256: agent_ref.binary_sha256(),
        verified_node: agent_ref
            .verified_node()
            .map(|n| (n.path.clone(), n.sha256)),
        available_models: report.available_models.clone(),
        model_catalog: report.model_catalog.clone(),
        home: pin_home.then_some(home),
    };
    turns::providers::Route::native_dynamic(profile, dynamic)
        .ok()
        .map(Arc::new)
}

impl Kernel {
    pub(in crate::transport) fn home(&self) -> Result<PathBuf> {
        if let Some(home) = &self.host.home_dir_override {
            return Ok(home.clone());
        }
        let root = self.store.root.canonicalize()?;
        if root.ends_with(".hexagon/v2/run") {
            return root
                .ancestors()
                .nth(3)
                .map(PathBuf::from)
                .ok_or(Error::Denied);
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or(Error::Denied)
    }
    fn inspect_agent(
        &self,
        a: Agent,
        id: &BackendId,
        pin: Option<Pin>,
        host_search: bool,
    ) -> Result<platform::Inspection> {
        let profile = uuid::Uuid::try_parse(id.as_str())
            .map_err(|_| Error::Invalid)?
            .try_into()?;
        // Only the trusted launching host may supply additional search roots.
        // Never launch a shell or source a user profile to obtain them.
        let mut path = if host_search {
            std::env::var_os("PATH").unwrap_or_default()
        } else {
            OsString::new()
        };
        if self.host.home_dir_override.is_none() {
            path.push(OsString::from(
                ":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
            ));
        }
        platform::inspect(a, &self.home()?, &path, profile, 1, pin)
    }
    fn project_steer_capability(&self, route: &turns::providers::Route) -> SteerCapability {
        match route.native() {
            None => SteerCapability::ActiveToolBoundary,
            Some(Agent::Agy) if route.live_probe().is_none() => self
                .turns
                .acp_steer_capability(&route.id)
                .unwrap_or(SteerCapability::CancelAndRequeue),
            Some(_) => SteerCapability::CancelAndRequeue,
        }
    }
    pub(super) fn quota_for(
        &self,
        route: &turns::providers::Route,
    ) -> Result<Option<QuotaSnapshot>> {
        let pool = uuid::Uuid::parse_str(&route.pool).map_err(|_| Error::Invalid)?;
        // Subscription writers can live in another process. Read their
        // committed snapshot for explicit usage queries and service routes.
        self.telemetry.refresh_subscription(pool)?;
        self.cached_quota(route, pool)
    }

    fn cached_quota(
        &self,
        route: &turns::providers::Route,
        pool: uuid::Uuid,
    ) -> Result<Option<QuotaSnapshot>> {
        if let Some(sample) = self.telemetry.fresh_subscription(pool)? {
            let reset_at_ms = sample.reset_ms.map(safe).transpose()?;
            return Ok(Some(QuotaSnapshot {
                backend_id: route.id.clone(),
                host_id: ExecutionHostId::local(),
                status: if sample.hard_skip {
                    QuotaStatus::Exhausted { reset_at_ms }
                } else if sample.remaining_bps < 1000 {
                    QuotaStatus::Low
                } else {
                    QuotaStatus::Available
                },
                remaining_percent: Some(f32::from(sample.remaining_bps) / 100.),
                remaining_units: None,
                reset_at_ms,
                source: MeasurementSource::Exact,
                authoritative: true,
                freshness_at_ms: safe(sample.observed_ms)?,
            }));
        }
        Ok(None)
    }
    pub(in crate::transport) fn start_probes(self: &Arc<Self>) -> Result<ProbeGuard> {
        use probe::ProbeEvent;
        let (inference, observer) = match LAUNCH.take() {
            Some((root, source, observer)) if root == self.store.root => (Some(source), observer),
            _ => (None, None),
        };
        let (tx, mut rx) = mpsc::sync_channel::<Refresh>(1);
        let drivers = self.store.db.call(|db| {
            let mut stmt = db.prepare("SELECT name,id FROM wire_drivers ORDER BY rowid")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    BackendId::new(r.get::<_, String>(1)?),
                ))
            })?;
            rows.map(|row| {
                let (name, id) = row?;
                let selection = Selection::find(db, &id)?;
                Ok((name, id, selection))
            })
            .collect::<Result<Vec<_>>>()
        })?;
        let mut jobs = Vec::new();
        let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
        let (signal, events) = mpsc::sync_channel(1);
        let signal = Arc::new(signal);
        probe::watch(&signal)?;
        cache.signal = Some(signal.clone());
        cache.refresh = Some(tx);
        for (name, id, selection) in drivers {
            if name.starts_with("live/") {
                continue;
            }
            let installation = if let Some(a) = AGENTS.into_iter().find(|a| a.binary() == name) {
                jobs.push((a, id.clone()));
                selection
                    .and_then(|s| s.installation())
                    .unwrap_or(InstallationState::Missing)
            } else {
                valid(matches!(name.as_str(), "offline" | "backup"))?;
                InstallationState::Available {
                    resolved_path: None,
                    version: Some(env!("CARGO_PKG_VERSION").into()),
                    binary_fingerprint: None,
                }
            };
            let demo = matches!(name.as_str(), "offline" | "backup");
            cache
                .list
                .push(status(id, &name, installation, self.epoch, demo));
        }
        let mut template = cache.list.clone();
        for row in &mut template {
            if !row.display_name.starts_with("Offline demo") {
                *row = status(
                    row.backend_id.clone(),
                    &row.display_name,
                    InstallationState::Missing,
                    self.epoch,
                    false,
                );
            }
        }
        let interrupt = cache.interrupt.clone();
        drop(cache);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let kernel = self.clone();
            let signal = signal.clone();
            let stop = stop.clone();
            let interrupt = interrupt.clone();
            std::thread::Builder::new()
                .name("backend-probes".into())
                .spawn(move || {
                    let mut request: Option<Refresh> = None;
                    let mut targets = Vec::new();
                    let mut wake = ProbeEvent::Startup;
                    while !stop.load(Ordering::Acquire) {
                        // A committed managed update replaces DiscoveryCache.
                        // Reattach this same worker and retire its pre-update batch.
                        {
                            let Ok(mut cache) = kernel.backends.lock() else {
                                return;
                            };
                            if cache.refresh.is_none() {
                                wake = ProbeEvent::CacheInvalidated;
                                let (tx, next) = mpsc::sync_channel(1);
                                rx = next;
                                request = None;
                                cache.refresh = Some(tx);
                                cache.signal = Some(signal.clone());
                                cache.interrupt = interrupt.clone();
                                cache.list.clone_from(&template);
                            }
                            if request.is_none() {
                                request = rx.try_recv().ok();
                            }
                            interrupt.store(false, Ordering::Release);
                            if stop.load(Ordering::Acquire) {
                                return;
                            }
                        }
                        let explicit = request.as_ref();
                        if explicit.is_some() {
                            targets.clear();
                            wake = ProbeEvent::ExplicitRequest;
                        }
                        for route in kernel
                            .providers
                            .all()
                            .into_iter()
                            .filter(|r| targets.is_empty() && r.explicit_native())
                        {
                            let sample = route.native_installation().and_then(|agent| {
                                agent.recheck()?;
                                let value = route.session_sample()?;
                                require(agent.current_identity())?;
                                Ok(value)
                            });
                            if let Ok(mut cache) = kernel.backends.lock() {
                                cache.sessions.remove(&route.id);
                                if let Ok(value) = sample {
                                    cache.sessions.insert(route.id.clone(), value);
                                }
                            }
                            kernel.changes.notify();
                        }
                        let epoch = probe::cache_epoch();
                        // Reuse this worker for the first shard. A cold scan needs just one helper.
                        let selected: Vec<_> = jobs
                            .iter()
                            .filter(|(_, id)| targets.is_empty() || targets.contains(id))
                            .collect();
                        let outcome = std::thread::scope(|scope| {
                            let kernel = kernel.as_ref();
                            let stop = interrupt.as_ref();
                            let inference = inference.as_ref();
                            let round = (epoch, wake, observer.as_ref());
                            let size = if wake == ProbeEvent::Startup {
                                selected.len().div_ceil(2).max(1)
                            } else {
                                1
                            };
                            let run = move |batch: &[&(Agent, BackendId)]| {
                                // Publish every path decision in this shard before a slow CLI
                                // can delay another engine's installation or recovery status.
                                let inspected = batch
                                    .iter()
                                    .map(|(agent, id)| {
                                        (
                                            *agent,
                                            kernel.inspect_for_refresh(
                                                *agent, id, explicit, round, stop,
                                            ),
                                        )
                                    })
                                    .collect::<Vec<_>>();
                                let mut result = Ok(());
                                for (agent, inspection) in inspected {
                                    let refreshed = inspection.and_then(|item| {
                                        kernel.refresh_agent(
                                            agent, item, explicit, round, stop, inference,
                                        )
                                    });
                                    if refreshed.is_ok()
                                        && let Some(request) = explicit
                                    {
                                        request.refreshed.store(true, Ordering::Release);
                                    }
                                    result = merge_probe(result, refreshed);
                                }
                                result
                            };
                            let mut batches = selected.chunks(size);
                            let first = batches.next().unwrap_or_default();
                            let handles: Vec<_> = batches
                                .map(|batch| scope.spawn(move || run(batch)))
                                .collect();
                            let mut result = run(first);
                            for handle in handles {
                                result = merge_probe(
                                    result,
                                    handle.join().unwrap_or(Err(Error::Stopped)),
                                );
                            }
                            result
                        });
                        if let Some(request) = request.take() {
                            let outcome =
                                probe_outcome(outcome, request.refreshed.load(Ordering::Acquire));
                            let _ = request.done.send(outcome.map(|_| true));
                        }
                        if wake == ProbeEvent::Startup {
                            let _ = kernel
                                .store
                                .db
                                .call(|db| Ok(db.execute_batch("PRAGMA shrink_memory;")?));
                        }
                        // The notification is coalesced. The request queue, epoch and per-engine
                        // flags are authoritative even when an event races a running batch.
                        targets.clear();
                        while !stop.load(Ordering::Acquire) {
                            if events.recv().is_err() {
                                return;
                            }
                            if stop.load(Ordering::Acquire) {
                                return;
                            }
                            let Ok(cache) = kernel.backends.lock() else {
                                return;
                            };
                            if let Ok(next) = rx.try_recv() {
                                request = Some(next);
                                break;
                            }
                            if cache.refresh.is_none() || epoch != probe::cache_epoch() {
                                wake = ProbeEvent::CacheInvalidated;
                                break;
                            }
                            for (id, v) in cache.live.iter().chain(&cache.snapshots) {
                                if v.refresh_requested.swap(false, Ordering::AcqRel)
                                    || !v.installation.current_identity()
                                {
                                    targets.push(id.clone());
                                }
                            }
                            if !targets.is_empty() {
                                wake = ProbeEvent::IdentityDrift;
                                break;
                            }
                        }
                    }
                })?
        };
        Ok(ProbeGuard {
            signal,
            stop,
            interrupt,
            worker: Some(worker),
        })
    }

    pub(super) fn backends(&self, snapshot: bool) -> Result<Vec<AgentBackendStatus>> {
        let (mut list, live, sessions) = {
            let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
            // Rollback restores the original inode but changes its ctime.
            // Re-inspect on the worker before classifying a managed release.
            if !snapshot && self.host.update_release.is_some() {
                let installs = cache
                    .live
                    .iter()
                    .chain(&cache.snapshots)
                    .map(|(id, v)| (id.clone(), v.clone()))
                    .collect::<Vec<_>>();
                drop(cache);
                let stale = installs
                    .into_iter()
                    .filter(|(_, v)| !v.installation.current_identity())
                    .collect::<Vec<_>>();
                cache = self.backends.lock().map_err(|_| Error::Stopped)?;
                for (id, v) in stale {
                    if cache
                        .live
                        .get(&id)
                        .or_else(|| cache.snapshots.get(&id))
                        .is_some_and(|r| Arc::ptr_eq(r, &v))
                    {
                        v.revoke_direct();
                        cache.candidates.remove(&id);
                        v.request_refresh();
                    }
                }
            }
            // Update checks need inspected installations, never a CLI response.
            // ListBackends and the initial stream always have an immediate snapshot.
            if !snapshot && cache.candidates.len() < AGENTS.len() {
                cache = cache
                    .inspected
                    .clone()
                    .wait_timeout_while(cache, Duration::from_secs(2), |v| {
                        v.candidates.len() < AGENTS.len()
                    })
                    .map_err(|_| Error::Stopped)?
                    .0;
            }
            let mut live = cache.snapshots.clone();
            live.extend(cache.live.clone());
            (cache.list.clone(), live, cache.sessions.clone())
        };
        for b in &mut list {
            if let Some(observed) = live.get(&b.backend_id) {
                let identity_ok = observed.installation.current_identity();
                let alive = observed.current() || observed.direct_live();
                if !identity_ok || !alive {
                    observed.request_refresh();
                    if identity_ok
                        && observed.direct()
                        && observed.report.auth == platform::Auth::Authenticated
                    {
                        observed.retire();
                    } else {
                        observed.revoke_direct();
                    }
                    *b = status(
                        b.backend_id.clone(),
                        &b.display_name,
                        InstallationState::Missing,
                        self.epoch,
                        false,
                    );
                }
            }
        }
        for route in self.providers.all() {
            let id = &route.id;
            let engine = route.native();
            let b = if let Some(b) = list.iter_mut().find(|b| b.backend_id == *id) {
                if !live.get(id).is_some_and(|v| {
                    (v.current() || v.direct_live())
                        && v.installation.current_identity()
                        && route.live_probe().is_some_and(|r| Arc::ptr_eq(r, v))
                }) {
                    continue;
                }
                b
            } else {
                if route.live_probe().is_some() {
                    continue;
                }
                let mut b = status(
                    id.clone(),
                    engine.map_or("Direct LLM", Agent::binary),
                    InstallationState::Available {
                        resolved_path: None,
                        version: None,
                        binary_fingerprint: None,
                    },
                    self.epoch,
                    false,
                );
                if let Some(engine) = engine {
                    b.orthogonal.protocol = if engine == Agent::Agy {
                        ProtocolState::Acp
                    } else {
                        ProtocolState::Cli
                    };
                } else {
                    b.kind = BackendKind::DirectLlm;
                }
                b.available_models = vec![route.model.clone()];
                list.push(b);
                list.last_mut().ok_or(Error::Stale)?
            };
            let (auth, version) = if route.explicit_native() {
                sessions
                    .get(id)
                    .filter(|e| e.observed.elapsed() < probe::CACHE_TTL)
                    .map_or((AuthState::Unknown, None), |e| {
                        (AuthState::Authenticated, Some(e.version.clone()))
                    })
            } else if route.is_tier2_direct_native_ready() {
                (
                    AuthState::Authenticated,
                    route.live_probe().and_then(|v| v.report.version.clone()),
                )
            } else {
                route.status()
            };
            b.orthogonal.auth = auth;
            if let InstallationState::Available { version: v, .. } = &mut b.orthogonal.installation
            {
                *v = version;
            }
            b.ui_status = derive_backend_ui_status(&b.orthogonal, None, false, None);
            // An explicitly installed L2 transport supports streaming even
            // before its first auth sample. No execution rights follow from it.
            let ready = route.live_probe().is_none() || auth == AuthState::Authenticated;
            b.capabilities.multimodal_vision = ready
                && self.providers.vision_at(&route, now()?).unwrap_or(false)
                && route.accepts_images(&self.store, &self.home()?, None);
            b.capabilities.streaming = ready;
            b.capabilities.cancel_inflight = ready;
            b.quota = if engine.is_some() {
                self.cached_quota(&route, route.pool.parse().map_err(|_| Error::Invalid)?)?
            } else {
                self.quota_for(&route)?
            };
            b.steer_capability = if ready {
                self.project_steer_capability(&route)
            } else {
                SteerCapability::Unsupported
            };
            if ready && let Some(proof) = route.live_probe().and_then(|v| v.handshake().ok()) {
                b.capabilities.native_tools = proof.tools;
                b.capabilities.mcp_injection = proof.mcp;
                b.capabilities.session_resume = proof.resume;
                if proof.acp {
                    b.kind = BackendKind::Acp;
                    b.orthogonal.protocol = ProtocolState::Acp;
                }
                if proof.steer && engine == Some(Agent::Codex) {
                    b.steer_capability = SteerCapability::ActiveToolBoundary;
                }
            }
            route.describe(b);
            if let Some(proof) = route.live_probe()
                && !proof.report.model_catalog.is_empty()
            {
                (b.available_models, b.model_descriptors) = project_descriptors(&proof.report);
            }
        }
        for b in &mut list {
            apply_driver_support_projection(b);
            use BackendDispatchReadiness as D;
            use BackendUiPrimaryState as U;
            b.dispatch_readiness = Some(if b.display_name == Agent::Devin.binary() {
                D::NotInstalled
            } else {
                match b.ui_status.primary {
                    _ if b.display_name.starts_with("Offline demo · ") => D::ReadyDemo,
                    _ if b
                        .quota
                        .as_ref()
                        .is_some_and(|q| matches!(q.status, QuotaStatus::Exhausted { .. })) =>
                    {
                        D::QuotaExhausted
                    }
                    U::NotInstalled => D::NotInstalled,
                    U::Unauthenticated => D::NeedsLogin,
                    U::QuotaExhausted => D::QuotaExhausted,
                    U::Ready if b.kind == BackendKind::DirectLlm => D::ReadyRelay,
                    U::Ready => D::ReadyDirect,
                }
            });
        }
        Ok(list)
    }

    // Only an explicit user request waits for a new search scope.
    pub(super) fn scan(&self, probe: Option<bool>) -> Result<Vec<AgentBackendStatus>> {
        self.scan_bounded(probe, false)
    }
    pub(super) fn scan_bounded(
        &self,
        probe: Option<bool>,
        require_complete: bool,
    ) -> Result<Vec<AgentBackendStatus>> {
        if let Some(search) = probe {
            let (done, reply) = mpsc::sync_channel(2);
            let refreshed = Arc::new(AtomicBool::new(false));
            {
                let cache = self.backends.lock().map_err(|_| Error::Stopped)?;
                cache
                    .refresh
                    .as_ref()
                    .ok_or(Error::Stopped)?
                    .try_send(Refresh {
                        search,
                        inspected: Default::default(),
                        refreshed: refreshed.clone(),
                        done,
                    })
                    .map_err(|_| Error::Exhausted)?;
                if require_complete {
                    probe::bump_epoch_quiet();
                }
                cache.interrupt.store(true, Ordering::Release);
                if let Some(signal) = &cache.signal {
                    let _ = signal.try_send(());
                }
            }
            // Wait for all path decisions. Slow auth/model probes keep their
            // full budgets and publish later on BackendStatus.
            if !reply
                .recv_timeout(Duration::from_secs(if require_complete { 5 } else { 2 }))
                .map_err(|_| Error::Timeout)??
            {
                let budget = if require_complete {
                    Duration::from_secs(8)
                } else {
                    Duration::from_millis(1500)
                };
                match reply.recv_timeout(budget) {
                    Ok(result) => {
                        result?;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Error::Stopped),
                    Err(mpsc::RecvTimeoutError::Timeout)
                        if require_complete && !refreshed.load(Ordering::Acquire) =>
                    {
                        return Err(Error::Timeout);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        }
        self.backends(false)
    }

    fn inspect_for_refresh(
        &self,
        a: Agent,
        id: &BackendId,
        explicit: Option<&Refresh>,
        (epoch, wake, _): ProbeRound<'_>,
        stop: &AtomicBool,
    ) -> Result<InspectedAgent> {
        let driver = id.clone();
        let selection = self.store.db.call(move |db| Selection::find(db, &driver))?;
        let search =
            explicit.is_some_and(|v| v.search) || selection.as_ref().is_some_and(|s| s.host_search);
        let inspection = self.inspect_agent(a, id, selection.map(|s| s.pin), search)?;
        let rows = (0..inspection.count())
            .filter_map(|i| {
                let r = inspection.candidate(i)?;
                Some((r.path().to_owned(), r.pin(), search))
            })
            .collect::<Vec<_>>();
        let ts = safe(inspection.observed_at)?;
        let mut selected = None;
        let installation = match inspection.installation {
            Installation::Missing => InstallationState::Missing,
            Installation::Blocked => InstallationState::Blocked {
                reason: "Signature or permissions check failed".into(),
            },
            Installation::Ambiguous => InstallationState::Ambiguous {
                candidate_paths: rows
                    .iter()
                    .map(|(p, _, _)| p.display().to_string())
                    .collect(),
                pinned_path: None,
            },
            Installation::Available => {
                let agent = inspection.selected()?;
                let state = InstallationState::Available {
                    resolved_path: Some(agent.path().display().to_string()),
                    version: None,
                    binary_fingerprint: Some(Sha256Hex::new(agent.fingerprint())),
                };
                selected = Some(agent);
                state
            }
        };
        let b = status(id.clone(), a.binary(), installation, ts, false);
        {
            let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
            require(epoch == probe::cache_epoch() && !stop.load(Ordering::Acquire))?;
            if explicit.is_some()
                || wake == probe::ProbeEvent::IdentityDrift
                || !cache.candidates.contains_key(id)
            {
                let keep_live = cache.live.get(id).is_some_and(|old| {
                    selected.as_ref().is_some_and(|a| {
                        if verified_direct(old, a) {
                            // Retain the previous proof for revocation until the new probe settles.
                            if !old.direct_live() {
                                old.retire();
                            }
                            true
                        } else {
                            (explicit.is_some() || wake == probe::ProbeEvent::IdentityDrift)
                                && !old.direct()
                                && old.current()
                                && old.installation.pin() == a.pin()
                                && old.installation.path() == a.path()
                                && old.installation.current_identity()
                        }
                    })
                });
                if !keep_live {
                    if let Some(old) = cache.live.remove(id) {
                        old.revoke_direct();
                    }
                    cache.snapshots.remove(id);
                    if let Some(agent) = &selected {
                        cache.snapshots.insert(
                            id.clone(),
                            Arc::new(Live::new(agent.clone(), probe::unknown(), epoch)),
                        );
                    }
                    if let Some(row) = cache.list.iter_mut().find(|row| row.backend_id == *id) {
                        *row = b.clone();
                    }
                }
                cache.candidates.insert(id.clone(), rows.clone());
                cache.inspected.notify_all();
                self.changes.notify();
            }
            if let Some(r) = explicit
                && r.inspected.fetch_add(1, Ordering::AcqRel) + 1 == AGENTS.len()
            {
                let _ = r.done.send(Ok(false));
            }
        }
        Ok(InspectedAgent {
            status: b,
            selected,
            candidates: rows,
        })
    }

    fn refresh_agent(
        &self,
        a: Agent,
        inspected: InspectedAgent,
        explicit: Option<&Refresh>,
        (epoch, wake, observer): ProbeRound<'_>,
        stop: &AtomicBool,
        inference: Option<&InferenceSource>,
    ) -> Result<()> {
        require(epoch == probe::cache_epoch() && !stop.load(Ordering::Acquire))?;
        let InspectedAgent {
            status: mut b,
            selected,
            candidates: rows,
        } = inspected;
        let id = &b.backend_id.clone();
        let ts = b.orthogonal.inspected_at_ms;
        let mut live = None;
        let mut route = None;
        if let Some(agent) = selected {
            let retire_live = || {
                if let Ok(mut cache) = self.backends.lock()
                    && let Some(old) = cache.live.remove(id)
                {
                    old.revoke_direct();
                }
            };
            let key = match probe_cache::Key::verified(&agent) {
                Ok(key) => key,
                Err(err) => {
                    retire_live();
                    return Err(err);
                }
            };
            let observer = observer.filter(|o| o.key == key);
            if let Some(o) = observer {
                o.record(wake);
            }
            let lookup = key.clone();
            let direct = inference.is_none();
            let (snapshot, generation) = self.store.db.write(move |db| {
                Ok((
                    lookup.load_snapshot(db, direct)?,
                    probe_cache::reserve(db, a)?,
                ))
            })?;
            if let Some(mut snapshot) = snapshot.filter(|_| explicit.is_none()) {
                // Cached models are useful during startup, but cannot authorize a turn
                // until the matching live route is installed.
                if snapshot.auth == platform::Auth::Authenticated {
                    snapshot.auth = platform::Auth::Unknown;
                }
                let mut projected = b.clone();
                project(&mut projected, &snapshot);
                if epoch == probe::cache_epoch() {
                    let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
                    if !cache.live.contains_key(id) {
                        cache.snapshots.insert(
                            id.clone(),
                            Arc::new(Live::new(agent.clone(), snapshot, epoch)),
                        );
                        if let Some(row) = cache.list.iter_mut().find(|row| row.backend_id == *id) {
                            *row = projected;
                        }
                    }
                    drop(cache);
                    self.changes.notify();
                }
            }
            let age = if explicit.is_some() || direct {
                Duration::ZERO
            } else {
                probe::refresh_interval(a)
            };
            let report = if a != Agent::Devin && (explicit.is_some() || self.providers.dynamic()) {
                probe::refresh(
                    &agent,
                    &self.home()?,
                    stop,
                    key.clone(),
                    age,
                    observer.map(|o| (o, generation)),
                )
            } else {
                probe::unknown()
            };
            if !agent.current_identity() {
                retire_live();
                return Err(Error::Stale);
            }
            require(epoch == probe::cache_epoch() && !stop.load(Ordering::Acquire))?;
            let save = report.clone();
            require(
                self.store
                    .db
                    .write(move |db| key.publish(db, generation, &save))?,
            )?;
            project(&mut b, &report);
            let mut current = Live::new(agent, report, epoch);
            current.inference = inference.cloned();
            current.execution = Some(platform::direct_launch::Execution { home: self.home()? });
            let proof = Arc::new(current);
            let previous = self
                .backends
                .lock()
                .map_err(|_| Error::Stopped)?
                .live
                .get(id)
                .cloned();
            if let Some(old) = previous
                && old.renew(&proof)?
            {
                if let Ok(mut cache) = self.backends.lock()
                    && let Some(row) = cache.list.iter_mut().find(|row| row.backend_id == *id)
                {
                    row.orthogonal.inspected_at_ms = ts;
                }
                self.changes.notify();
                return Ok(());
            }
            if self.providers.dynamic() {
                route = build_dynamic_native_route(
                    id,
                    &proof,
                    self.home()?,
                    self.host.home_dir_override.is_some(),
                );
            }
            live = Some(proof);
        } else {
            self.store.db.write(move |db| probe_cache::reserve(db, a))?;
        }
        let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
        require(epoch == probe::cache_epoch() && !stop.load(Ordering::Acquire))?;
        let existing_route = self.providers.route(id);
        let retain_on_transient_unknown = should_retain_tier2_route_on_transient_unknown(
            existing_route.as_ref(),
            live.as_deref(),
        );
        cache.snapshots.remove(id);
        if retain_on_transient_unknown {
            if let Some(row) = cache.list.iter_mut().find(|row| row.backend_id == *id) {
                row.orthogonal.inspected_at_ms = ts;
            }
            cache.candidates.insert(id.clone(), rows);
            drop(cache);
            self.changes.notify();
            return Ok(());
        }
        if let Some(old) = cache.live.remove(id) {
            let same_pin_direct = live.as_deref().is_some_and(|next| {
                next.direct()
                    && next.report.auth == platform::Auth::Authenticated
                    && verified_direct(&old, &next.installation)
            });
            if same_pin_direct {
                old.retire();
            } else {
                old.revoke_direct();
            }
        }
        if let Some(proof) = live {
            cache.live.insert(id.clone(), proof);
        }
        cache.candidates.insert(id.clone(), rows);
        let row = cache
            .list
            .iter_mut()
            .find(|b| b.backend_id == *id)
            .ok_or(Error::Stale)?;
        *row = b;
        if self.providers.dynamic() {
            let mut routes = self.providers.all();
            routes.retain(|r| r.native().is_some() && r.id != *id);
            routes.extend(route);
            self.providers.sync_native(routes)?;
        }
        drop(cache);
        self.changes.notify();
        Ok(())
    }
    pub(super) fn guide(
        &self,
        runtime: &mut super::super::Runtime<'_>,
        backend_id: BackendId,
        action: GuideAction,
    ) -> Result<A> {
        require(
            self.providers
                .route(&backend_id)
                .is_none_or(|r| r.native().is_some()),
        )?;
        let known = self
            .backends(!matches!(action, GuideAction::PinBinaryPath { .. }))?
            .into_iter()
            .find(|b| b.backend_id == backend_id)
            .ok_or(Error::Rpc(ErrorCode::NotFound))?;
        let a = AGENTS
            .into_iter()
            .find(|a| a.binary() == known.display_name)
            .ok_or(Error::Rpc(ErrorCode::Unsupported))?;
        let result = match action {
            GuideAction::PinBinaryPath { binary_path } => {
                let cache = self.backends.lock().map_err(|_| Error::Stopped)?;
                let (_, pin, host_search) = cache
                    .candidates
                    .get(&backend_id)
                    .and_then(|rows| {
                        rows.iter()
                            .find(|(path, _, _)| path.to_str() == Some(binary_path.as_str()))
                    })
                    .cloned()
                    .ok_or(Error::Denied)?;
                drop(cache);
                let selected = self
                    .inspect_agent(a, &backend_id, Some(pin), host_search)?
                    .selected()?;
                let selection = Selection {
                    id: backend_id.clone(),
                    pin: selected.pin(),
                    host_search,
                    display: Some((selected.path().to_owned(), selected.identity_stamp())),
                };
                self.store.db.write(move |db| selection.save(db))?;
                let current = self
                    .scan(Some(false))?
                    .into_iter()
                    .find(|b| b.backend_id == backend_id)
                    .ok_or(Error::Stale)?;
                let InstallationState::Available {
                    binary_fingerprint: Some(digest),
                    ..
                } = current.orthogonal.installation
                else {
                    return Err(Error::Stale);
                };
                require(digest.as_str() == selected.fingerprint())?;
                GuideResult::BinaryPathPinned {
                    backend_id,
                    resolved_path: binary_path,
                }
            }
            GuideAction::RequestInstallPlan if a == Agent::Codex => {
                let install = self.installer.as_ref().ok_or(Error::Exhausted)?;
                install.verify().map_err(|_| Error::Exhausted)?;
                GuideResult::InstallPlanReady {
                    plan: InstallGuidePlan {
                        plan_id: self.plans.issue(&backend_id)?,
                        backend_id,
                        official_source_url: install.source(),
                        expected_version: Some(install.version().into()),
                        target_dir: install
                            .destination()
                            .parent()
                            .ok_or(Error::Invalid)?
                            .display()
                            .to_string(),
                        display_command: "Install a host-staged Codex release".into(),
                        signature_verification_hint:
                            "Requires a staged release with matching digest and signature".into(),
                        requires_user_confirmation: true,
                    },
                }
            }
            GuideAction::ConfirmInstall { plan_id } if a == Agent::Codex => {
                self.plans.consume(&plan_id, &backend_id)?;
                let install = self.installer.as_ref().ok_or(Error::Exhausted)?;
                let permit = self.gate.issue(
                    runtime.session,
                    install.id(),
                    Op::Install,
                    Duration::from_secs(5),
                )?;
                platform::Host::new(&self.gate, runtime.session).publish(install, permit)?;
                probe::invalidate_cache();
                self.changes.notify();
                GuideResult::InstallStarted {
                    backend_id,
                    run_ref_id: plan_id,
                }
            }
            GuideAction::StartPtyLogin if a == Agent::Devin => {
                return Err(Error::Public(
                    ErrorCode::Unsupported,
                    hex_agent::live::devin_acp::DEVIN_UNSUPPORTED_REASON,
                ));
            }
            GuideAction::StartPtyLogin
                if matches!(
                    a,
                    Agent::Codex | Agent::Claude | Agent::OpenCode | Agent::Agy | Agent::Gemini
                ) =>
            {
                let profile = match self.profile(runtime, &known) {
                    Ok(profile) => profile,
                    Err(_) if a == Agent::Agy => return Err(Error::Rpc(ErrorCode::Unsupported)),
                    Err(err) => return Err(err),
                };
                platform::probe::invalidate_cache();
                runtime.login(profile)?;
                GuideResult::PtyLoginOpened {
                    backend_id,
                    pty_session_id: fresh(),
                }
            }
            GuideAction::OpenKeychainPrompt { service_label: _ } => {
                GuideResult::KeychainEnrollmentRequired {
                    backend_id,
                    keychain_service: "Hexagon".into(),
                    account_hint: a.binary().into(),
                }
            }
            _ => return Err(Error::Rpc(ErrorCode::Unsupported)),
        };
        Ok(A::BackendGuideResult { result })
    }
}

impl Kernel {
    fn profile(
        &self,
        runtime: &super::super::Runtime<'_>,
        backend: &AgentBackendStatus,
    ) -> Result<crate::ids::BackendId> {
        let profile = uuid::Uuid::try_parse(backend.backend_id.as_str())
            .map_err(|_| Error::Denied)?
            .try_into()?;
        let selected = runtime.bindings.get(&profile).ok_or(Error::Denied)?;
        let InstallationState::Available {
            binary_fingerprint: Some(digest),
            ..
        } = &backend.orthogonal.installation
        else {
            return Err(Error::Denied);
        };
        if selected.agent().binary() != backend.display_name
            || digest.as_str() != selected.fingerprint()
        {
            return Err(Error::Denied);
        }
        Ok(profile)
    }
    pub(super) fn bind_reference(
        &self,
        runtime: &mut super::super::Runtime<'_>,
        backend_id: BackendId,
        credential_handle_id: CredentialHandleId,
        redacted_fingerprint: String,
    ) -> Result<A> {
        let backend = self
            .backends(false)?
            .into_iter()
            .find(|b| b.backend_id == backend_id)
            .ok_or(Error::Denied)?;
        let profile = self.profile(runtime, &backend)?;
        let super::super::Reply::Enrollment(reference, label) = runtime.enrollment(profile)? else {
            return Err(Error::Denied);
        };
        if reference.to_string() != credential_handle_id.as_str() || label != redacted_fingerprint {
            return Err(Error::Denied);
        }
        runtime.references.insert(profile, reference);
        Ok(A::BackendCredentialBound {
            backend_id,
            credential_handle_id,
        })
    }
    pub(super) fn project_reference(
        &self,
        runtime: &super::super::Runtime<'_>,
        b: &mut AgentBackendStatus,
    ) {
        if let Ok(profile) = self.profile(runtime, b)
            && let Some(id) = runtime.references.get(&profile)
            && let Ok(super::super::Reply::Enrollment(reference, _)) = runtime.enrollment(profile)
            && reference == *id
        {
            b.credential_handle_id = Some(reference.to_string().into());
            b.orthogonal.auth = AuthState::Configured;
            b.ui_status = derive_backend_ui_status(&b.orthogonal, None, false, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv_v48_sec7_01_unavailable_is_not_internal() {
        assert_eq!(code(Error::Timeout), ErrorCode::BackendUnavailable);
        assert!(probe_outcome(Err(Error::Timeout), false).is_err());
        assert!(probe_outcome(Err(Error::Stale), true).is_ok());
        for fatal in [Error::Stopped, Error::Denied, Error::Invalid] {
            let outcome = merge_probe(Err(Error::Timeout), Err(fatal));
            assert!(probe_outcome(outcome, true).is_err());
        }
    }

    fn test_backend() -> AgentBackendStatus {
        status(
            BackendId::new(fresh()),
            "claude",
            InstallationState::Available {
                resolved_path: Some("/opt/homebrew/bin/claude".into()),
                version: None,
                binary_fingerprint: None,
            },
            SafeU64::new(1).unwrap_or_default(),
            false,
        )
    }

    #[test]
    fn project_preserves_model_catalog_for_unauthenticated_backends() {
        let mut backend = test_backend();
        let spec = EffortSpec::Levels {
            values: ["low", "medium", "high", "xhigh", "max"]
                .map(String::from)
                .to_vec(),
            default_value: Some("medium".into()),
        };
        let report = probe::ProbeReport {
            legacy_codex: false,
            version: Some("2.1.346".into()),
            auth: platform::Auth::SignedOut,
            protocol: platform::Protocol::Cli,
            model_catalog: vec![
                platform::model_probe::ProbedModel {
                    id: "default".into(),
                    display_name: Some("Default".into()),
                    effort_spec: spec.clone(),
                    wire_variants: vec![],
                },
                platform::model_probe::ProbedModel {
                    id: "sonnet".into(),
                    display_name: Some("Claude Sonnet".into()),
                    effort_spec: spec.clone(),
                    wire_variants: vec![],
                },
            ],
            available_models: vec!["default".into(), "sonnet".into(), "legacy-extra".into()],
            observed: Instant::now(),
        };

        project(&mut backend, &report);

        assert_eq!(backend.orthogonal.auth, AuthState::SignedOut);
        assert_eq!(
            backend.ui_status.primary,
            BackendUiPrimaryState::Unauthenticated
        );
        assert_eq!(
            backend.available_models,
            vec!["default", "sonnet", "legacy-extra"]
        );
        assert_eq!(backend.model_descriptors.len(), 3);
        assert_eq!(backend.model_descriptors[0].id, "default");
        assert_eq!(
            backend.model_descriptors[0].display_name.as_deref(),
            Some("Default")
        );
        assert_eq!(backend.model_descriptors[0].effort_spec, spec);
        assert_eq!(backend.model_descriptors[1].id, "sonnet");
        assert_eq!(
            backend.model_descriptors[1].display_name.as_deref(),
            Some("Claude Sonnet")
        );
        assert_eq!(backend.model_descriptors[1].effort_spec, spec);
        assert_eq!(backend.model_descriptors[2].id, "legacy-extra");
        assert_eq!(backend.model_descriptors[2].display_name, None);
        assert_eq!(
            backend.model_descriptors[2].effort_spec,
            EffortSpec::Unknown
        );
    }

    #[test]
    fn project_falls_back_to_available_models_when_catalog_empty() {
        let mut backend = test_backend();
        let report = probe::ProbeReport {
            legacy_codex: false,
            version: Some("2.1.346".into()),
            auth: platform::Auth::SignedOut,
            protocol: platform::Protocol::Cli,
            model_catalog: vec![],
            available_models: vec!["default".into(), "sonnet".into()],
            observed: Instant::now(),
        };

        project(&mut backend, &report);

        assert_eq!(backend.available_models, vec!["default", "sonnet"]);
        assert_eq!(backend.model_descriptors.len(), 2);
        assert!(
            backend
                .model_descriptors
                .iter()
                .all(|m| m.display_name.is_none() && m.effort_spec == EffortSpec::Unknown)
        );
    }

    #[test]
    fn d72_4a_explicit_reprobe_keeps_models_and_route_and_retires_on_change() -> Result<()> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let tmp = tempfile::Builder::new()
            .prefix("hx-d72-4a-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        for rel in [
            "",
            ".local",
            ".local/bin",
            ".hexagon",
            ".hexagon/v2",
            ".hexagon/v2/run",
        ] {
            let p = if rel.is_empty() {
                home.clone()
            } else {
                home.join(rel)
            };
            std::fs::create_dir_all(&p)?;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700))?;
        }
        let models_file = home.join("agy-models.txt");
        let gate_file = home.join("agy-gate");
        let entered_file = home.join("agy-entered");
        std::fs::write(&models_file, "gemini-4-neon\tGemini 4 Neon\n")?;
        let agy_bin = home.join(".local/bin/agy");
        let agy_script = format!(
            r#"#!/bin/bash
case "$1" in
--version) echo 1.6.3; exit 0;;
models)
  if [ -f "{gate}" ]; then
    printf 'in' > "{entered}"
    i=0
    while [ -f "{gate}" ] && [ "$i" -lt 200 ]; do
      /bin/sleep 0.02
      i=$((i + 1))
    done
  fi
  if [ -f "{models}" ]; then
    cat "{models}"
    exit 0
  fi
  exit 1
  ;;
esac
"#,
            gate = gate_file.display(),
            entered = entered_file.display(),
            models = models_file.display()
        );
        std::fs::write(&agy_bin, &agy_script)?;
        std::fs::set_permissions(&agy_bin, std::fs::Permissions::from_mode(0o700))?;

        let run = home.join(".hexagon/v2/run");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW)
            .open(run.join("daemon.lock"))?;
        lock.try_lock().map_err(|_| Error::Denied)?;
        let crate::upgrade::Boot {
            store: main,
            epoch,
            enabled,
            telemetry,
        } = crate::upgrade::locked(&run, lock, &crate::upgrade::System)?;
        let data_root = crate::upgrade::data_root(&run).canonicalize()?;
        let assets = Arc::new(crate::assets::AssetStore::open(&data_root)?);
        let spool = Arc::new(crate::spool::SpoolStore::open(&data_root)?);
        struct NoopStore;
        impl crate::platform::SecretStore for NoopStore {
            fn put(&self, _: uuid::Uuid, _: &[u8]) -> Result<()> {
                Ok(())
            }
            fn read(&self, _: uuid::Uuid) -> Result<zeroize::Zeroizing<Vec<u8>>> {
                Err(Error::Denied)
            }
            fn remove(&self, _: uuid::Uuid) -> Result<()> {
                Ok(())
            }
        }
        let logs = crate::transport::logs::Logs::new(&run, enabled, main.clone())?;
        let changes = super::Changes::default();
        let vault = Arc::new(crate::platform::Vault::new(
            Box::new(NoopStore) as crate::platform::LocalStore
        ));
        let key = [72u8; 32];
        let providers = super::Providers::stored(key, &main, vault.clone(), Default::default())?;
        providers.install(&main)?;
        let runtime_state = super::w3_runtime::State::load(&main)?;
        let host = HostServices::default().with_home_dir(home.clone());
        let quota_collector = crate::telemetry_store::collectors::ReadOnlyQuotaCollector::new(
            host.quota_source_factory.clone(),
        );
        let kernel = Arc::new(Kernel {
            turn_host: Default::default(),
            assets,
            hiring: Arc::new(crate::hiring::HiringRuntime::default()),
            voice: Arc::new(crate::voice::VoiceRuntime::new()),
            receipts: Default::default(),
            drafts: Default::default(),
            resources: super::Resources::default(),
            app_update: Default::default(),
            quota_collector,
            host,
            epoch,
            backends: Default::default(),
            cua: Default::default(),
            logs: logs.clone(),
            turns: super::Engine::new(
                main.clone(),
                changes.clone(),
                logs,
                telemetry.clone(),
                providers.clone(),
                runtime_state.clone(),
                Some(spool),
            )?,
            runtime_state,
            online: super::Online::new(
                main.clone(),
                changes.clone(),
                telemetry.clone(),
                providers.clone(),
            )?,
            providers,
            changes,
            cleanup_check: || true,
            vault,
            accounts: Default::default(),
            plans: Default::default(),
            composer: None,
            installer: None,
            owners: Default::default(),
            native: Default::default(),
            gate: crate::auth::AuthGate::new(key),
            store: main,
            telemetry,
        });
        let _guard = kernel.start_probes()?;

        // Wait for startup probe to mount agy with gemini-4-neon.
        let deadline = Instant::now() + Duration::from_secs(8);
        let agy_id = loop {
            let list = kernel.backends(true)?;
            if let Some(b) = list
                .iter()
                .find(|b| b.display_name == "agy" && b.available_models == ["gemini-4-neon"])
                && kernel.providers.route(&b.backend_id).is_some()
            {
                break b.backend_id.clone();
            }
            assert!(Instant::now() < deadline, "agy startup probe timed out");
            std::thread::sleep(Duration::from_millis(15));
        };
        let route_before = kernel.providers.route(&agy_id).ok_or(Error::Stale)?;
        let live_before = kernel
            .backends
            .lock()
            .map_err(|_| Error::Stopped)?
            .live
            .get(&agy_id)
            .cloned()
            .ok_or(Error::Stale)?;
        let route_ptr_before = Arc::as_ptr(&route_before);
        let live_ptr_before = Arc::as_ptr(&live_before);

        // 1. Explicit re-probe on unchanged binary (gated so we inspect MID-PROBE too!):
        //    available_models MUST NEVER clear, changes MUST notify, Arc::as_ptr MUST stay identical!
        std::fs::write(&gate_file, "hold")?;
        let mut listener = kernel.changes.listen()?;
        let (dummy_a, _dummy_b) = std::os::unix::net::UnixStream::pair()?;
        dummy_a.set_nonblocking(true)?;
        let k_scan = kernel.clone();
        let scan_thread = std::thread::spawn(move || k_scan.scan(Some(false)));

        let enter_deadline = Instant::now() + Duration::from_secs(5);
        while !entered_file.exists() && Instant::now() < enter_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            entered_file.exists(),
            "explicit probe must re-run agy models"
        );

        // Mid-probe snapshot check: available_models must STILL be ["gemini-4-neon"]!
        let mid_list = kernel.backends(true)?;
        let mid_agy = mid_list
            .iter()
            .find(|b| b.backend_id == agy_id)
            .ok_or(Error::Stale)?;
        assert_eq!(mid_agy.available_models, vec!["gemini-4-neon"]);
        assert!(live_before.current());

        // Drain any earlier startup/other-agent wakes before releasing the agy probe.
        listener.wait(
            &dummy_a,
            &mut super::Streams::default(),
            Some(Duration::ZERO),
        )?;

        // Release the probe and wait for scan() to finish.
        std::fs::remove_file(&gate_file)?;
        let after_list = scan_thread.join().map_err(|_| Error::Stopped)??;
        let after_agy = after_list
            .iter()
            .find(|b| b.backend_id == agy_id)
            .ok_or(Error::Stale)?;
        assert_eq!(after_agy.available_models, vec!["gemini-4-neon"]);

        let wait_start = Instant::now();
        listener.wait(
            &dummy_a,
            &mut super::Streams::default(),
            Some(Duration::from_millis(800)),
        )?;
        assert!(
            wait_start.elapsed() < Duration::from_millis(300),
            "changes must notify after renew fast-path completes"
        );

        let route_after = kernel.providers.route(&agy_id).ok_or(Error::Stale)?;
        let live_after = kernel
            .backends
            .lock()
            .map_err(|_| Error::Stopped)?
            .live
            .get(&agy_id)
            .cloned()
            .ok_or(Error::Stale)?;
        assert_eq!(
            Arc::as_ptr(&route_after),
            route_ptr_before,
            "unchanged explicit re-probe must keep identical Arc<Route> pointer"
        );
        assert_eq!(
            Arc::as_ptr(&live_after),
            live_ptr_before,
            "unchanged explicit re-probe must keep identical Arc<Live> pointer"
        );

        // 2. Negative control A: model catalog changes -> old Live retired & Arc<Route> replaced.
        std::fs::write(
            &models_file,
            "gemini-4-neon\tGemini 4 Neon\ngemini-4-pro\tGemini 4 Pro\n",
        )?;
        let changed_list = kernel.scan(Some(false))?;
        let changed_agy = changed_list
            .iter()
            .find(|b| b.backend_id == agy_id)
            .ok_or(Error::Stale)?;
        assert_eq!(
            changed_agy.available_models,
            vec!["gemini-4-neon", "gemini-4-pro"]
        );
        assert!(
            !live_before.current(),
            "old Live must be retired on model change"
        );
        let route_changed = kernel.providers.route(&agy_id).ok_or(Error::Stale)?;
        assert_ne!(
            Arc::as_ptr(&route_changed),
            route_ptr_before,
            "model change must install a new Arc<Route>"
        );
        let live_changed = kernel
            .backends
            .lock()
            .map_err(|_| Error::Stopped)?
            .live
            .get(&agy_id)
            .cloned()
            .ok_or(Error::Stale)?;

        // 3. Negative control B: auth sign-out -> old Live retired & Route unmounted.
        std::fs::remove_file(&models_file)?;
        let signed_out = kernel.scan(Some(false))?;
        let agy_out = signed_out
            .iter()
            .find(|b| b.backend_id == agy_id)
            .ok_or(Error::Stale)?;
        assert_eq!(agy_out.orthogonal.auth, AuthState::SignedOut);
        assert!(
            !live_changed.current(),
            "old Live must be retired on sign-out"
        );
        assert!(
            kernel.providers.route(&agy_id).is_none(),
            "route must be unmounted on sign-out"
        );
        Ok(())
    }

    #[test]
    fn d77_transient_unknown_retains_tier2_route_while_auth_loss_and_tier1_fail_closed()
    -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("hx-d77-unk-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(home.join(".local"), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))?;
        let codex_bin = bin.join("codex");
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.4\n")?;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o700))?;

        let id = uuid::Uuid::now_v7();
        let backend_id = BackendId::new(id.to_string());
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let mk_live = |auth: platform::Auth, direct: bool| -> Arc<Live> {
            let report = probe::ProbeReport {
                legacy_codex: false,
                version: Some("0.177.4".into()),
                auth,
                protocol: platform::Protocol::Cli,
                available_models: vec!["gpt-5.4".into()],
                model_catalog: vec![],
                observed: Instant::now(),
            };
            let mut l = Live::new(inst.clone(), report, probe::cache_epoch());
            if direct {
                l.execution = Some(platform::direct_launch::Execution { home: home.clone() });
            }
            Arc::new(l)
        };
        let live_ok = mk_live(platform::Auth::Authenticated, true);
        let existing_route = build_dynamic_native_route(&backend_id, &live_ok, home.clone(), true)
            .ok_or(Error::Invalid)?;

        // Positive: transient Auth::Unknown with same pin/path & direct retains live Tier 2 Route.
        let live_unknown = mk_live(platform::Auth::Unknown, true);
        assert!(should_retain_tier2_route_on_transient_unknown(
            Some(&existing_route),
            Some(&live_unknown)
        ));

        // Negatives: SignedOut, Expired, missing live, or Tier 1 downgrade MUST fail closed!
        assert!(!should_retain_tier2_route_on_transient_unknown(
            Some(&existing_route),
            Some(&mk_live(platform::Auth::SignedOut, true))
        ));
        assert!(!should_retain_tier2_route_on_transient_unknown(
            Some(&existing_route),
            Some(&mk_live(platform::Auth::Expired, true))
        ));
        assert!(!should_retain_tier2_route_on_transient_unknown(
            Some(&existing_route),
            Some(&mk_live(platform::Auth::Unknown, false))
        ));
        assert!(!should_retain_tier2_route_on_transient_unknown(
            Some(&existing_route),
            None
        ));

        // Revocation check: non-same-pin removal / Tier 2 -> Tier 1 calls `revoke_direct()`,
        // immediately cancelling both active direct leases.
        let eph = live_ok.direct_lease(
            &platform::probe_cache::InferenceTarget {
                agent: Agent::Codex,
                backend: backend_id.to_string(),
                model: "gpt-5.4".into(),
                session: "s-eph".into(),
                subject: "b-eph".into(),
                request: "r-eph".into(),
                protocol: hex_agent::live::NativeProtocol::CodexAppServer,
                mode: hex_core::SessionPermissionMode::ReadOnlyPlan,
                binary: inst.binary_sha256(),
                installation: inst.identity_stamp(),
                root: (1, 1),
            },
            1,
        )?;
        assert!(eph.current());
        live_ok.revoke_direct();
        assert!(!eph.current(), "revoke_direct must cancel active lease");
        assert!(
            eph.direct_revocation()
                .is_some_and(hex_agent::live::TurnCancel::is_cancelled)
        );
        Ok(())
    }

    #[test]
    fn d81_tier2_live_survives_cache_ttl_and_revokes_on_binary_drift() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::Builder::new()
            .prefix("hx-d81-ttl-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin = home.join(".local/bin");
        std::fs::create_dir_all(&bin)?;
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(home.join(".local"), std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700))?;
        let codex_bin = bin.join("codex");
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.4\n")?;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o700))?;

        let id = uuid::Uuid::now_v7();
        let backend_id = BackendId::new(id.to_string());
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let aged_observed = Instant::now()
            .checked_sub(probe::CACHE_TTL + Duration::from_secs(5))
            .ok_or(Error::Stale)?;
        let mk_report = |observed: Instant| probe::ProbeReport {
            legacy_codex: false,
            version: Some("0.177.4".into()),
            auth: platform::Auth::Authenticated,
            protocol: platform::Protocol::Cli,
            available_models: vec!["gpt-5.4".into()],
            model_catalog: vec![],
            observed,
        };

        // Tier 2 (>25s CACHE_TTL): !current(), direct_live(), renew() succeeds, is_tier2_direct_native_ready() true!
        let mut tier2_aged =
            Live::new(inst.clone(), mk_report(aged_observed), probe::cache_epoch());
        tier2_aged.execution = Some(platform::direct_launch::Execution { home: home.clone() });
        let tier2_aged = Arc::new(tier2_aged);
        assert!(!tier2_aged.current());
        assert!(tier2_aged.direct_live());
        let route_t2 = build_dynamic_native_route(&backend_id, &tier2_aged, home.clone(), true)
            .ok_or(Error::Invalid)?;
        assert!(route_t2.is_tier2_direct_native_ready());

        // Tier 1 (>25s CACHE_TTL): stays expired & renew() returns false!
        let tier1_aged = Arc::new(Live::new(
            inst.clone(),
            mk_report(aged_observed),
            probe::cache_epoch(),
        ));
        let fresh_next = Live::new(
            inst.clone(),
            mk_report(Instant::now()),
            probe::cache_epoch(),
        );
        assert!(!tier1_aged.current());
        assert!(!tier1_aged.direct_live());
        assert!(!tier1_aged.renew(&fresh_next)?);
        let route_t1 = build_dynamic_native_route(&backend_id, &tier1_aged, home.clone(), true)
            .ok_or(Error::Invalid)?;
        assert!(!route_t1.is_tier2_direct_native_ready());

        // Tier 2 renew() past 25s succeeds without revoking active lease.
        let eph = tier2_aged.direct_lease(
            &platform::probe_cache::InferenceTarget {
                agent: Agent::Codex,
                backend: backend_id.to_string(),
                model: "gpt-5.4".into(),
                session: "s-d81".into(),
                subject: "b-d81".into(),
                request: "r-d81".into(),
                protocol: hex_agent::live::NativeProtocol::CodexAppServer,
                mode: hex_core::SessionPermissionMode::ReadOnlyPlan,
                binary: inst.binary_sha256(),
                installation: inst.identity_stamp(),
                root: (1, 1),
            },
            1,
        )?;
        assert!(eph.current());
        assert!(tier2_aged.renew(&fresh_next)?);
        assert!(eph.current());

        // Negative control: binary identity drift on disk immediately fails closed!
        std::fs::write(&codex_bin, "#!/bin/sh\necho tampered-binary\n")?;
        assert!(!tier2_aged.installation.current_identity());
        assert!(!route_t2.is_tier2_direct_native_ready());
        assert!(!tier2_aged.renew(&fresh_next)?);
        tier2_aged.revoke_direct();
        assert!(!eph.current());
        Ok(())
    }
}
