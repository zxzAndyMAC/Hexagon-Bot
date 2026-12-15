//! Inspect binaries only. Finding a signed file establishes neither vendor
//! identity, credentials nor protocol negotiation.
use super::*;
use crate::platform::{self, Agent, Installation, Pin};
use serde::{Deserialize, Serialize};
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
impl Kernel {
    pub(in crate::transport) fn home(&self) -> Result<PathBuf> {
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
        let mut cache = self.backends.lock().map_err(|_| Error::Stopped)?;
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
        let mut list = vec![];
        let mut candidates = cache.candidates.clone();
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
                && let Some(old) = previous
            {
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
            let report = self.inspect_agent(a, &id, selection.map(|s| s.pin), host_search)?;
            candidates.insert(
                id.clone(),
                (0..report.count())
                    .filter_map(|i| {
                        let r = report.candidate(i)?;
                        Some((r.path().to_owned(), r.pin(), host_search))
                    })
                    .collect(),
            );
            let ts = safe(report.observed_at)?;
            let installation = match report.installation {
                Installation::Missing => InstallationState::Missing,
                Installation::Blocked => InstallationState::Blocked {
                    reason: "Signature or permissions check failed".into(),
                },
                Installation::Ambiguous => InstallationState::Ambiguous {
                    candidate_paths: (0..report.count())
                        .filter_map(|i| report.candidate(i).map(|r| r.path().display().to_string()))
                        .collect(),
                    pinned_path: None,
                },
                Installation::Available => {
                    let agent = report.selected()?;
                    InstallationState::Available {
                        resolved_path: Some(agent.path().display().to_string()),
                        version: None,
                        binary_fingerprint: Some(Sha256Hex::new(agent.fingerprint())),
                    }
                }
            };
            if probe.is_none()
                && let Some(old) = previous
                && old.orthogonal.installation == installation
            {
                list.push(old.clone());
            } else {
                list.push(status(id, &name, installation, ts, false));
            }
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
        require(self.providers.route(&backend_id).is_none())?;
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
                    Agent::Codex | Agent::Claude | Agent::OpenCode | Agent::Devin
                ) =>
            {
                let profile = self.profile(runtime, &known)?;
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
