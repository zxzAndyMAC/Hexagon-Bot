//! Inspect binaries only. Finding a signed file establishes neither vendor
//! identity, credentials nor protocol negotiation.
use super::*;
use crate::platform::{self, Agent, Installation, Pin, TrustTier};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::{ffi::OsString, path::PathBuf};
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
}

#[derive(Default)]
pub(in crate::transport) struct DiscoveryCache {
    list: Vec<AgentBackendStatus>,
    probe_epoch: u64,
    // Keep the exact observed fingerprints, including in the ambiguous case
    // where the public report only lists paths. Never resolve a supplied path.
    candidates: std::collections::HashMap<BackendId, Vec<(PathBuf, Pin, bool)>>,
}
record!(Selection, BackendId, id);
pub(super) fn init(db: &Connection) -> Result<()> {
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
    AgentBackendStatus {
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
    }
}
impl DiscoveryCache {
    pub(super) fn invalidate(&mut self) {
        self.list.clear();
    }
}
struct PendingAgent {
    idx: usize,
    agent: Agent,
    name: String,
    id: BackendId,
    selection: Option<Selection>,
    host_search: bool,
    previous: Option<AgentBackendStatus>,
}

struct InspectedAgent {
    idx: usize,
    name: String,
    id: BackendId,
    cand_rows: Vec<(PathBuf, Pin, bool)>,
    ts: SafeU64,
    installation: InstallationState,
    selected_agent: Option<platform::AgentRef>,
    probe_report: Option<platform::probe::ProbeReport>,
    previous: Option<AgentBackendStatus>,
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

fn build_dynamic_native_route(
    id: &BackendId,
    agent_ref: &platform::AgentRef,
    report: &platform::probe::ProbeReport,
    home: PathBuf,
    pin_home: bool,
) -> Option<Arc<turns::providers::Route>> {
    let agent = agent_ref.agent();
    if !matches!(
        agent,
        Agent::Codex | Agent::Claude | Agent::Gemini | Agent::Agy
    ) || !agent_ref.in_controlled_root()
        || agent_ref.trust_tier() == TrustTier::UserLocalUnsigned
        || report.auth != platform::Auth::Authenticated
    {
        return None;
    }
    let version = report.version.clone()?;
    let uuid = uuid::Uuid::try_parse(id.as_str()).ok()?;
    let pin = agent_ref.pin();
    let probe_agent_ref = agent_ref.clone();
    let probe_home = home.clone();
    let expected_protocol = if agent == Agent::Agy {
        hex_core::ProtocolAxis::Acp
    } else {
        hex_core::ProtocolAxis::Cli
    };
    let probe_version = version.clone();
    let probe = Arc::new(move || {
        let live = platform::probe::probe_agent(&probe_agent_ref, &probe_home);
        if live.auth != platform::Auth::Authenticated
            || live.version.as_deref() != Some(probe_version.as_str())
        {
            return Err(Error::Denied);
        }
        Ok(turns::providers::NativeEvidence {
            pin,
            version: probe_version.clone(),
            observed: live.observed,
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
        canonical_path: agent_ref.path().to_path_buf(),
        binary_sha256: agent_ref.binary_sha256(),
        verified_node: agent_ref
            .verified_node()
            .map(|n| (n.path.clone(), n.sha256)),
        available_models: report.available_models.clone(),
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
        path.push(OsString::from(
            ":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
        ));
        platform::inspect(a, &self.home()?, &path, profile, 1, pin)
    }
    fn project_steer_capability(&self, route: &turns::providers::Route) -> SteerCapability {
        match route.native() {
            None => SteerCapability::ActiveToolBoundary,
            Some(Agent::Agy) => self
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
        self.telemetry.refresh_subscription(pool)?;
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
    pub(super) fn backends(&self, refresh: bool) -> Result<Vec<AgentBackendStatus>> {
        if !refresh {
            let cache = self.backends.lock().map_err(|_| Error::Stopped)?;
            if !cache.list.is_empty() {
                let mut list = cache.list.clone();
                drop(cache);
                for backend in &mut list {
                    if let Some(route) = self.providers.route(&backend.backend_id) {
                        let (auth, version) = route.status();
                        backend.orthogonal.auth = auth;
                        if let InstallationState::Available { version: v, .. } =
                            &mut backend.orthogonal.installation
                        {
                            *v = version
                        }
                        backend.ui_status =
                            derive_backend_ui_status(&backend.orthogonal, None, false, None);
                        backend.quota = self.quota_for(&route)?;
                        backend.steer_capability = self.project_steer_capability(&route);
                    }
                }
                return Ok(list);
            }
        }
        self.scan(None)
    }
    // Only explicit probes change search scope. List and first snapshots
    // revalidate pins, without rescanning unrelated programs on each wake.
    pub(super) fn scan(&self, probe: Option<bool>) -> Result<Vec<AgentBackendStatus>> {
        if probe.is_some() {
            platform::probe::invalidate_cache();
        }
        let current_epoch = platform::probe::cache_epoch();
        let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
        let cache_stale = cache.probe_epoch != current_epoch;
        let drivers = self.store.db.call(|db| {
            let mut stmt = db.prepare("SELECT name,id FROM wire_drivers ORDER BY rowid")?;
            stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    BackendId::new(r.get::<_, String>(1)?),
                ))
            })?
            .map(|r| {
                let (name, id) = r?;
                let pin = Selection::find(db, &id)?;
                Ok((name, id, pin))
            })
            .collect::<Result<Vec<_>>>()
        })?;
        let home = self.home()?;
        let pin_home = self.host.home_dir_override.is_some();
        let mut list = vec![];
        let mut candidates = cache.candidates.clone();
        let dynamic_enabled = self.providers.dynamic();
        let mut pending_agents: Vec<PendingAgent> = Vec::new();
        let mut retained_native: Vec<Arc<turns::providers::Route>> = Vec::new();
        for (name, id, selection) in drivers {
            if name.starts_with("live/") {
                if let Some(route) = self.providers.route(&id) {
                    let mut b = status(
                        id,
                        "Direct LLM",
                        InstallationState::Available {
                            resolved_path: None,
                            version: None,
                            binary_fingerprint: None,
                        },
                        self.epoch,
                        false,
                    );
                    b.kind = BackendKind::DirectLlm;
                    let (auth, version) = route.status();
                    b.orthogonal.auth = auth;
                    if let InstallationState::Available { version: v, .. } =
                        &mut b.orthogonal.installation
                    {
                        *v = version
                    }
                    if let Some(engine) = route.native() {
                        b.display_name = engine.binary().into();
                        let acp = engine == Agent::Agy;
                        b.kind = if acp {
                            BackendKind::Acp
                        } else {
                            BackendKind::Cli
                        };
                        b.orthogonal.protocol = if acp {
                            ProtocolState::Acp
                        } else {
                            ProtocolState::Cli
                        };
                    }
                    b.quota = self.quota_for(&route)?;
                    b.ui_status = derive_backend_ui_status(&b.orthogonal, None, false, None);
                    b.capabilities.streaming = true;
                    b.capabilities.cancel_inflight = true;
                    b.steer_capability = self.project_steer_capability(&route);
                    b.available_models = vec![route.model.clone()];
                    route.describe(&mut b);
                    list.push(b);
                }
                continue;
            }
            let previous = cache.list.iter().find(|b| b.backend_id == id);
            if probe.is_none()
                && selection.is_none()
                && !cache_stale
                && let Some(old) = previous
            {
                if let Some(route) = self.providers.route(&id)
                    && route.native().is_some()
                {
                    retained_native.push(route);
                }
                list.push(old.clone());
                continue;
            }
            let Some(a) = AGENTS.into_iter().find(|a| a.binary() == name) else {
                valid(matches!(name.as_str(), "offline" | "backup"))?;
                list.push(status(
                    id,
                    &name,
                    InstallationState::Available {
                        resolved_path: None,
                        version: Some(env!("CARGO_PKG_VERSION").into()),
                        binary_fingerprint: None,
                    },
                    self.epoch,
                    true,
                ));
                continue;
            };
            let host_search =
                probe.unwrap_or(false) || selection.as_ref().is_some_and(|s| s.host_search);
            let idx = list.len();
            list.push(status(
                id.clone(),
                &name,
                InstallationState::Missing,
                self.epoch,
                false,
            ));
            pending_agents.push(PendingAgent {
                idx,
                agent: a,
                name,
                id,
                selection,
                host_search,
                previous: previous.cloned(),
            });
        }
        let inspected: Vec<Result<InspectedAgent>> = std::thread::scope(|scope| {
            let handles: Vec<_> = pending_agents
                .into_iter()
                .map(|pending| {
                    let PendingAgent {
                        idx,
                        agent: a,
                        name,
                        id,
                        selection,
                        host_search,
                        previous,
                    } = pending;
                    let probe_home = home.as_path();
                    scope.spawn(move || -> Result<InspectedAgent> {
                        let report =
                            self.inspect_agent(a, &id, selection.map(|s| s.pin), host_search)?;
                        let cand_rows: Vec<_> = (0..report.count())
                            .filter_map(|i| {
                                let r = report.candidate(i)?;
                                Some((r.path().to_owned(), r.pin(), host_search))
                            })
                            .collect();
                        let ts = safe(report.observed_at)?;
                        let mut selected_agent = None;
                        let installation = match report.installation {
                            Installation::Missing => InstallationState::Missing,
                            Installation::Blocked => InstallationState::Blocked {
                                reason: "Signature or permissions check failed".into(),
                            },
                            Installation::Ambiguous => InstallationState::Ambiguous {
                                candidate_paths: (0..report.count())
                                    .filter_map(|i| {
                                        report.candidate(i).map(|r| r.path().display().to_string())
                                    })
                                    .collect(),
                                pinned_path: None,
                            },
                            Installation::Available => {
                                let agent = report.selected()?;
                                let state = InstallationState::Available {
                                    resolved_path: Some(agent.path().display().to_string()),
                                    version: None,
                                    binary_fingerprint: Some(Sha256Hex::new(agent.fingerprint())),
                                };
                                selected_agent = Some(agent);
                                state
                            }
                        };
                        let probe_report = match &selected_agent {
                            Some(agent_ref)
                                if a != Agent::Devin && (probe.is_some() || dynamic_enabled) =>
                            {
                                Some(platform::probe::probe_agent(agent_ref, probe_home))
                            }
                            _ => None,
                        };
                        Ok(InspectedAgent {
                            idx,
                            name,
                            id,
                            cand_rows,
                            ts,
                            installation,
                            selected_agent,
                            probe_report,
                            previous,
                        })
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().map_err(|_| Error::Stopped)?)
                .collect()
        });
        for item in inspected {
            let InspectedAgent {
                idx,
                name,
                id,
                cand_rows,
                ts,
                installation,
                selected_agent,
                probe_report,
                previous,
            } = item?;
            candidates.insert(id.clone(), cand_rows);
            let mut b = if selected_agent.is_none()
                && probe.is_none()
                && !cache_stale
                && let Some(old) = previous
                && old.orthogonal.installation == installation
            {
                old
            } else {
                status(id.clone(), &name, installation, ts, false)
            };
            if let (Some(agent_ref), Some(report)) = (selected_agent, probe_report) {
                if let InstallationState::Available { version, .. } = &mut b.orthogonal.installation
                {
                    *version = report.version.clone();
                }
                b.orthogonal.auth = map_auth(&report.auth);
                b.orthogonal.protocol = map_protocol(&report.protocol);
                b.available_models = report.available_models.clone();
                if dynamic_enabled
                    && let Some(route) =
                        build_dynamic_native_route(&id, &agent_ref, &report, home.clone(), pin_home)
                {
                    b.capabilities.streaming = true;
                    b.capabilities.cancel_inflight = true;
                    b.steer_capability = self.project_steer_capability(&route);
                    b.quota = self.quota_for(&route)?;
                    route.describe(&mut b);
                    retained_native.push(route);
                }
                b.ui_status = derive_backend_ui_status(&b.orthogonal, None, false, None);
            }
            list[idx] = b;
        }
        if dynamic_enabled {
            self.providers.sync_native(retained_native)?;
        }
        for b in &mut list {
            if b.model_descriptors.is_empty() {
                b.model_descriptors = b
                    .available_models
                    .iter()
                    .cloned()
                    .map(turns::selection::descriptor)
                    .collect();
            }
        }
        cache.candidates = candidates;
        cache.probe_epoch = current_epoch;
        if cache.list != list {
            cache.list = list.clone();
            drop(cache);
            self.changes.notify();
        }
        Ok(list)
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
                    .ok_or(Error::Denied)?;
                let selected = self
                    .inspect_agent(a, &backend_id, Some(*pin), *host_search)?
                    .selected()?;
                let selection = Selection {
                    id: backend_id.clone(),
                    pin: selected.pin(),
                    host_search: *host_search,
                };
                self.store.db.write(move |db| selection.save(db))?;
                drop(cache);
                platform::probe::invalidate_cache();
                let current = self
                    .backends(true)?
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
                *self.backends.lock().map_err(|_| Error::Stopped)? = DiscoveryCache::default();
                self.changes.notify();
                GuideResult::InstallStarted {
                    backend_id,
                    run_ref_id: plan_id,
                }
            }
            GuideAction::StartPtyLogin
                if matches!(
                    a,
                    Agent::Codex
                        | Agent::Claude
                        | Agent::OpenCode
                        | Agent::Devin
                        | Agent::Agy
                        | Agent::Gemini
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
            .backends(true)?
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
