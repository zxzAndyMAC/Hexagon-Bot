//! The launcher owns native installations. Service routes become visible
//! only after the single writer commits their approved endpoint and key reference.
use super::*;
mod evidence;
use crate::{
    auth::{AuthGate, Session},
    platform::{Protected, SecretStore},
};
use hex_agent::{
    Api,
    live::{HttpBinding, Transport},
};
use std::{net::SocketAddr, sync::Arc};
use uuid::Uuid;

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Protocol {
    Chat,
    Responses,
    Anthropic,
}
impl Protocol {
    fn api(self) -> Api {
        match self {
            Self::Chat => Api::OpenAiChat,
            Self::Responses => Api::OpenAiResponses,
            Self::Anthropic => Api::AnthropicMessages,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mock {
    id: Uuid,
    model: String,
    api: Protocol,
    address: SocketAddr,
    verified_until_ms: Option<u64>,
    output_micro_usd_per_1m: Option<u64>,
    composer: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    id: Uuid,
    model: String,
    api: Protocol,
    verified_until_ms: u64,
    endpoint: String,
    key: Uuid,
    pool: Uuid,
    composer: bool,
}
enum Binding {
    Service(
        Box<ServiceView>,
        ModelDescriptor,
        Option<Uuid>,
        std::sync::atomic::AtomicBool,
    ),
    Native(NativeProfile, Option<Box<NativeModel>>),
    Loopback(SocketAddr, Option<u64>, Option<u64>),
    Https(String, Uuid, u64),
}
pub(in crate::transport) struct Route {
    pub id: BackendId,
    pub model: String,
    pub pool: String,
    pub composer: bool,
    pub api: Api,
    binding: Binding,
}
#[derive(Clone, Copy, Debug)]
pub enum LoopbackStage {
    Claimed,
    Dequeued,
    Admitted,
    Closing,
    Stopping,
    Manual,
}
pub struct LoopbackControls {
    pub clock: Arc<std::sync::atomic::AtomicU64>,
    pub hook: Arc<dyn Fn(LoopbackStage) -> Result<()> + Send + Sync>,
}
use services::Evidence;
struct Policy {
    evidence: Arc<Evidence>,
    registry: admission::Registry,
    controls: Option<LoopbackControls>,
    gate: AuthGate,
    session: Session,
    routes: std::sync::RwLock<Vec<Arc<Route>>>,
    vault: Option<Arc<crate::platform::Vault<crate::platform::LocalStore>>>,
}
#[derive(Clone, Default)]
pub(in crate::transport) struct Providers(Option<Arc<Policy>>);
impl Providers {
    pub(in crate::transport) fn load(key: [u8; 32], synthetic: Option<&[u8]>) -> Result<Self> {
        let gate = AuthGate::new(key);
        let challenge = gate.challenge()?;
        let proof = crate::auth::AppKey::new(key).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;
        let mut routes = vec![];
        if let Some(data) = synthetic {
            for m in serde_json::from_slice::<Vec<Mock>>(data).map_err(|_| Error::Invalid)? {
                valid(m.address.ip().is_loopback())?;
                routes.push(Route {
                    id: BackendId::new(m.id.to_string()),
                    model: m.model,
                    pool: m.id.to_string(),
                    composer: m.composer,
                    api: m.api.api(),
                    binding: Binding::Loopback(
                        m.address,
                        m.verified_until_ms,
                        m.output_micro_usd_per_1m,
                    ),
                });
            }
        } else {
            // Dedicated, pre-provisioned Data Protection Keychain policy. The
            // launching client cannot substitute its own key/endpoint mapping.
            let scope = Uuid::from_u128(0x920aff59_94aa_7de3_8340_c91e057fd913);
            let p = gate.issue(&session, scope, Op::Keychain, Duration::from_secs(15))?;
            gate.consume(&session, scope, Op::Keychain, p)?;
            let Ok(data) = Protected.read(scope) else {
                return Ok(Self::default());
            };
            for g in serde_json::from_slice::<Vec<Grant>>(&data).map_err(|_| Error::Denied)? {
                valid(g.key != scope && g.endpoint.starts_with("https://"))?;
                routes.push(Route {
                    id: BackendId::new(g.id.to_string()),
                    model: g.model,
                    pool: g.pool.to_string(),
                    composer: g.composer,
                    api: g.api.api(),
                    binding: Binding::Https(g.endpoint, g.key, g.verified_until_ms),
                });
            }
        }
        let mut seen = std::collections::HashSet::new();
        valid(routes.len() <= 32)?;
        for r in &routes {
            clean(&r.model)?;
            valid(r.model.len() <= 128 && seen.insert(&r.id))?;
            parse::<core::BackendId>(r.id.as_str())?;
        }
        Ok(Self(Some(Arc::new(Policy {
            registry: Default::default(),
            controls: None,
            gate,
            session,
            routes: std::sync::RwLock::new(routes.into_iter().map(Arc::new).collect()),
            vault: None,
            evidence: Default::default(),
        }))))
    }
    pub(in crate::transport) fn all(&self) -> Vec<Arc<Route>> {
        self.0
            .as_ref()
            .and_then(|p| p.routes.read().ok().map(|r| r.clone()))
            .unwrap_or_default()
    }
    pub(in crate::transport) fn route(&self, id: &BackendId) -> Option<Arc<Route>> {
        self.0
            .as_ref()?
            .routes
            .read()
            .ok()?
            .iter()
            .find(|r| r.id == *id)
            .cloned()
    }
    pub(in crate::transport) fn install(&self, store: &Store) -> Result<()> {
        let providers = self.clone();
        store.db.write(move |db| {
            let routes = providers.all();
            context::install_tools(db, &routes)?;
            if providers.dynamic() {
                selection::revalidate_efforts(db, &routes)?;
            }
            for r in routes {
                let name = format!("live/{}", r.id);
                db.execute(
                    "INSERT INTO wire_drivers VALUES(?,?) ON CONFLICT(name) DO NOTHING",
                    [&name, r.id.as_str()],
                )?;
                require(db.query_row(
                    "SELECT id=? FROM wire_drivers WHERE name=?",
                    [r.id.as_str(), &name],
                    |row| row.get(0),
                )?)?;
            }
            Ok(())
        })
    }
    pub(super) fn policy_id(&self) -> Result<Uuid> {
        Ok(self.0.as_ref().ok_or(Error::Denied)?.session.subject())
    }
    pub(super) fn bind(
        &self,
        id: &BackendId,
        guard: &mut zeroize::Zeroizing<Vec<u8>>,
        effort: Option<&str>,
    ) -> Result<Transport> {
        let policy = self.0.as_ref().ok_or(Error::Denied)?;
        let scope = parse(id.as_str())?;
        let gate = &policy.gate;
        let session = &policy.session;
        let permit = |op| gate.issue(session, scope, op, Duration::from_secs(15));
        let run = permit(Op::Run)?;
        let r = self.route(id).ok_or(Error::Denied)?;
        r.service_access()?;
        let binding = match &r.binding {
            Binding::Service(v, _, Some(key), _) => {
                *guard = policy
                    .vault
                    .as_ref()
                    .ok_or(Error::Denied)?
                    .read_at(&crate::platform::Host::new(gate, session), *key)?;
                let value = std::str::from_utf8(guard).map_err(|_| Error::Denied)?;
                HttpBinding::https(r.api, &v.endpoint_display, value.into())
            }
            Binding::Service(v, _, None, _) => {
                HttpBinding::local_no_key(r.api, &v.endpoint_display)
            }
            Binding::Native(p, model) => {
                let mut install = p.verify()?;
                if let Some(model) = model {
                    let requested = match r.effort(effort)? {
                        Some(hex_agent::Effort::Level(l)) => Some(l),
                        None => None,
                        _ => return Err(Error::Invalid),
                    };
                    let proof = model.evidence(p, &r.model);
                    install = install
                        .with_selection(proof.target, requested, Some(&proof))
                        .map_err(|_| Error::Denied)?;
                } else if effort.is_some() {
                    return Err(Error::Denied);
                }
                gate.consume(session, scope, Op::Run, run)?;
                return Ok(Transport::Native(install));
            }
            Binding::Loopback(address, ..) => {
                guard.extend_from_slice(b"fixture-only-canary");
                HttpBinding::loopback(r.api, *address)
            }
            Binding::Https(url, key, until) => {
                require(now()?.get() < *until)?;
                let p = gate.issue(session, *key, Op::Keychain, Duration::from_secs(15))?;
                gate.consume(session, *key, Op::Keychain, p)?;
                *guard = Protected.read(*key)?;
                let value = std::str::from_utf8(guard).map_err(|_| Error::Denied)?;
                HttpBinding::https(r.api, url, value.into())
            }
        }
        .map_err(|_| Error::Denied)?;
        gate.consume(session, scope, Op::Run, run)?;
        let requested = r.effort(effort)?;
        let confirmed = if requested.is_some() {
            Some(selection::confirmation(r.api, &r.model, r.spec())?)
        } else {
            None
        };
        Ok(Transport::Http(binding.with_effort(requested, confirmed)))
    }
}

use crate::platform::{Agent, Pin};
/// Fresh result from the authorized L2 provider-specific session probe.
/// A successful launch or ACP initialize is not session evidence.
pub struct NativeEvidence {
    pub pin: Pin,
    pub version: String,
    pub observed: Instant,
    pub auth: hex_agent::Auth,
    pub session_ready: hex_agent::Ready,
    pub protocol: core::ProtocolAxis,
}
use hex_agent::cli_selection::{Evidence as CliEvidence, Product, Target};
struct NativeModel {
    binary: core::ContentDigest,
    levels: Vec<hex_agent::EffortLevel>,
    spec: EffortSpec,
}
impl NativeModel {
    fn evidence<'a>(&'a self, profile: &'a NativeProfile, model: &'a str) -> CliEvidence<'a> {
        CliEvidence {
            target: Target {
                product: Product::Codex,
                version: &profile.approved_version,
                binary: self.binary,
                model,
            },
            levels: &self.levels,
        }
    }
}
pub struct NativeProfile {
    pub approved_version: String,
    pub probe: Arc<dyn Fn() -> Result<NativeEvidence> + Send + Sync>,
    pub id: Uuid,
    pub agent: Agent,
    pub pin: Pin,
}
impl NativeProfile {
    fn evidence(&self) -> Result<NativeEvidence> {
        let e = (self.probe)()?;
        let expected = match self.agent {
            Agent::Agy => core::ProtocolAxis::Acp,
            Agent::Codex => core::ProtocolAxis::Cli,
            _ => return Err(Error::Denied),
        };
        require(
            e.version == self.approved_version
                && e.pin == self.pin
                && e.protocol == expected
                && e.auth == hex_agent::Auth::Authenticated
                && e.session_ready == hex_agent::Ready::Ready
                && Instant::now()
                    .checked_duration_since(e.observed)
                    .is_some_and(|d| d < Duration::from_secs(30)),
        )?;
        Ok(e)
    }
    fn verify(&self) -> Result<hex_agent::live::Installation> {
        let home = std::env::home_dir().ok_or(Error::Denied)?;
        let frozen = match self.agent {
            Agent::Codex => hex_agent::live::Installation::codex(),
            Agent::Agy => hex_agent::live::Installation::agy(),
            Agent::Claude | Agent::Gemini => return Err(Error::Rpc(ErrorCode::Unsupported)),
            _ => return Err(Error::Denied),
        }
        .map_err(|_| Error::Denied)?;
        let inspected = crate::platform::inspect(
            self.agent,
            &home,
            std::ffi::OsStr::new(""),
            self.id.try_into()?,
            1,
            Some(self.pin),
        )?
        .selected()?;
        require(
            home.join(".local/bin")
                .join(self.agent.binary())
                .canonicalize()?
                == inspected.path(),
        )?;
        Ok(frozen)
    }
}
impl Providers {
    pub(in crate::transport) fn native(
        key: [u8; 32],
        profile: NativeProfile,
        proof: Option<&CliEvidence<'_>>,
        evidence: Evidence,
    ) -> Result<Self> {
        let install = profile.verify()?;
        let (model, selection) = if let Some(proof) = proof {
            require(
                profile.agent == Agent::Codex
                    && proof.target.version == profile.approved_version
                    && proof.target.product == Product::Codex,
            )?;
            install
                .with_selection(proof.target, None, Some(proof))
                .map_err(|_| Error::Denied)?;
            let spec = selection::levels(proof.levels);
            (
                proof.target.model.to_owned(),
                Some(Box::new(NativeModel {
                    levels: proof.levels.to_vec(),
                    binary: proof.target.binary,
                    spec,
                })),
            )
        } else {
            ("native".to_owned(), None)
        };
        let v = &profile.approved_version;
        require(
            v.len() <= 64
                && v.split('.').count() == 3
                && v.split('.').all(|x| x.parse::<u32>().is_ok()),
        )?;
        let gate = AuthGate::new(key);
        let challenge = gate.challenge()?;
        let proof = crate::auth::AppKey::new(key).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;
        Ok(Self(Some(Arc::new(Policy {
            registry: Default::default(),
            controls: None,
            gate,
            session,
            vault: None,
            evidence: Arc::new(evidence),
            routes: std::sync::RwLock::new(vec![Arc::new(Route {
                id: BackendId::new(profile.id.to_string()),
                model,
                pool: profile.id.to_string(),
                composer: false,
                api: Api::OpenAiChat,
                binding: Binding::Native(profile, selection),
            })]),
        }))))
    }
}
impl Route {
    fn verified_at(&self, at: SafeU64) -> bool {
        matches!(&self.binding,Binding::Service(v,_,Some(_),_) if v.enabled && matches!(&v.test_state,
            ServiceTestState::Verified{checked_at_ms,model_id,verified_until_ms,..}
            if model_id==&self.model && *checked_at_ms<=at && at<*verified_until_ms
                && verified_until_ms.get()-checked_at_ms.get()<=300_000))
    }
    pub(super) fn local_service(&self) -> bool {
        matches!(self.binding, Binding::Service(_, _, None, _))
    }
    pub(super) fn service_access(&self) -> Result<()> {
        self.service_access_at(now()?)
    }
    fn service_access_at(&self, at: SafeU64) -> Result<()> {
        match &self.binding {
            Binding::Service(v, _, None, _) => {
                HttpBinding::local_no_key(self.api, &v.endpoint_display)
                    .map_err(|_| Error::Denied)?;
                Ok(())
            }
            Binding::Service(_, _, Some(_), _) => require(self.verified_at(at)),
            _ => Ok(()),
        }
    }
    pub(super) fn verify_service(
        &self,
        db: &Connection,
        model: &str,
        background: bool,
        at: SafeU64,
    ) -> Result<()> {
        if let Binding::Service(v, _, key, _) = &self.binding {
            self.service_access_at(at)?;
            require(self.model == model && (!background || self.composer))?;
            services::verify_service(db, v, &self.id, model, background, *key, at)?;
        }
        Ok(())
    }
    pub(super) fn observed(&self, completed: bool) {
        if let Binding::Service(_, _, None, ok) = &self.binding {
            ok.store(completed, std::sync::atomic::Ordering::Release);
        }
    }
    pub(super) fn readiness(
        &self,
    ) -> Result<(hex_agent::Auth, hex_agent::Ready, core::ProtocolAxis)> {
        use hex_agent::{Auth, Ready};
        match &self.binding {
            Binding::Native(profile, _) => {
                let e = profile.evidence()?;
                Ok((e.auth, e.session_ready, e.protocol))
            }
            Binding::Https(_, _, until) if now()?.get() < *until => Ok((
                Auth::Authenticated,
                Ready::Ready,
                core::ProtocolAxis::Unknown,
            )),
            Binding::Service(_, _, Some(_), _) if now().is_ok_and(|at| self.verified_at(at)) => {
                Ok((
                    Auth::Authenticated,
                    Ready::Ready,
                    core::ProtocolAxis::Unknown,
                ))
            }
            Binding::Service(v, _, Some(_), _) => {
                let auth = match v.test_state {
                    // A public catalog is not evidence of inference access.
                    ServiceTestState::Failed {
                        code: ErrorCode::Unauthorized,
                        ..
                    } => Auth::SignedOut,
                    _ => Auth::Configured,
                };
                Ok((
                    auth,
                    hex_agent::readiness(auth, false),
                    core::ProtocolAxis::Unknown,
                ))
            }
            Binding::Service(_, _, None, _) => Ok((
                Auth::NotRequired,
                Ready::Unknown,
                core::ProtocolAxis::Unknown,
            )),
            Binding::Loopback(..) => {
                Ok((Auth::NotRequired, Ready::Ready, core::ProtocolAxis::Unknown))
            }
            _ => Err(Error::Denied),
        }
    }
    pub(in crate::transport) fn status(&self) -> (AuthState, Option<String>) {
        match &self.binding {
            Binding::Native(p, _) => match p.evidence() {
                Ok(e) => (AuthState::Authenticated, Some(e.version)),
                Err(_) => (AuthState::Unknown, None),
            },
            Binding::Service(_, _, Some(_), _) => (
                match self.readiness().map(|v| v.0) {
                    Ok(hex_agent::Auth::Authenticated) => AuthState::Authenticated,
                    Ok(hex_agent::Auth::SignedOut) => AuthState::SignedOut,
                    _ => AuthState::Unknown,
                },
                None,
            ),
            Binding::Service(_, _, None, ok) => (
                if ok.load(std::sync::atomic::Ordering::Acquire) {
                    AuthState::NotRequired
                } else {
                    AuthState::Unknown
                },
                None,
            ),
            Binding::Loopback(..) => (AuthState::NotRequired, None),
            Binding::Https(..) if self.readiness().is_ok() => (AuthState::Authenticated, None),
            _ => (AuthState::Unknown, None),
        }
    }
    pub(super) fn draft_source(&self) -> Result<hex_agent::live::DraftSource> {
        use hex_agent::live::DraftSource;
        match self.binding {
            Binding::Service(_, _, None, _) | Binding::Loopback(..) => Ok(DraftSource::Fixture),
            Binding::Service(_, _, Some(_), _) | Binding::Https(..) => {
                Ok(DraftSource::Https(self.api))
            }
            Binding::Native(..) => Err(Error::Denied),
        }
    }
    pub(in crate::transport) fn native(&self) -> Option<Agent> {
        if let Binding::Native(p, _) = &self.binding {
            Some(p.agent)
        } else {
            None
        }
    }
}
impl Providers {
    pub(super) fn allow_count(&self, backend: &BackendId) -> Result<()> {
        let scope = parse(backend.as_str())?;
        let p = self.0.as_ref().ok_or(Error::Denied)?;
        require(self.route(backend).is_some_and(|r| r.native().is_none()))?;
        let token = p
            .gate
            .issue(&p.session, scope, Op::Read, Duration::from_secs(1))?;
        p.gate.consume(&p.session, scope, Op::Read, token)
    }
}

impl Providers {
    pub(in crate::transport) fn observed(
        key: [u8; 32],
        data: &[u8],
        controls: LoopbackControls,
    ) -> Result<Self> {
        let mut p = Self::load(key, Some(data))?;
        Arc::get_mut(p.0.as_mut().ok_or(Error::Denied)?)
            .ok_or(Error::Denied)?
            .controls = Some(controls);
        Ok(p)
    }
    pub(in crate::transport::wire) fn observe(&self, stage: LoopbackStage) -> Result<()> {
        if let Some(c) = self.0.as_ref().and_then(|p| p.controls.as_ref()) {
            (c.hook)(stage)?;
        }
        Ok(())
    }
}

impl Providers {
    pub(in crate::transport::wire) fn evidence(&self) -> Option<&Evidence> {
        self.0.as_ref().map(|p| p.evidence.as_ref())
    }
    pub(super) fn registry(&self) -> Option<&admission::Registry> {
        self.0.as_ref().map(|p| &p.registry)
    }
    pub(super) fn binding_stamp(&self, id: &BackendId) -> Result<String> {
        let r = self.route(id).ok_or(Error::Denied)?;
        let descriptor = match &r.binding {
            Binding::Service(v, _, key, _) => {
                json(&("service", &v.id, v.rev, &v.endpoint_display, key))?
            }
            Binding::Https(url, key, until) => json(&("https", url, key, until))?,
            Binding::Loopback(addr, until, rate) => json(&("fixture", addr, until, rate))?,
            Binding::Native(p, _) => json(&("native", p.pin, &p.approved_version))?,
        };
        let data = json(&(descriptor, &r.model, &r.pool, r.composer, r.api as u8))?;
        Ok(core::sha256(data.as_bytes()).to_hex())
    }
    pub(in crate::transport::wire) fn valid_now(&self, id: &BackendId) -> Result<()> {
        let r = self.route(id).ok_or(Error::Denied)?;
        match &r.binding {
            Binding::Service(..) => r.service_access(),
            Binding::Https(_, _, until) => require(now()?.get() < *until),
            Binding::Loopback(_, Some(until), _) => {
                let current = match self.0.as_ref().and_then(|p| p.controls.as_ref()) {
                    Some(c) => c.clock.load(std::sync::atomic::Ordering::SeqCst),
                    None => now()?.get(),
                };
                require(current < *until)
            }
            _ => Ok(()),
        }
    }
}

impl Providers {
    pub(in crate::transport) fn stored(
        key: [u8; 32],
        store: &Store,
        vault: Arc<crate::platform::Vault<crate::platform::LocalStore>>,
        evidence: Evidence,
    ) -> Result<Self> {
        let gate = AuthGate::new(key);
        let challenge = gate.challenge()?;
        let proof = crate::auth::AppKey::new(key).prove(challenge.bytes());
        let session = gate.accept(challenge, &proof)?;
        let evidence = Arc::new(evidence);
        let initial = evidence.clone();
        let routes = store.db.call(move |db| services::routes(db, &initial))?;
        Ok(Self(Some(Arc::new(Policy {
            evidence,
            registry: Default::default(),
            controls: None,
            gate,
            session,
            routes: std::sync::RwLock::new(routes),
            vault: Some(vault),
        }))))
    }
    pub(in crate::transport::wire) fn dynamic(&self) -> bool {
        self.0.as_ref().is_some_and(|p| p.vault.is_some())
    }
    pub(in crate::transport::wire) fn commit(&self, tx: rusqlite::Transaction<'_>) -> Result<()> {
        let policy = self
            .0
            .as_ref()
            .filter(|p| p.vault.is_some())
            .ok_or(Error::Denied)?;
        let mut next = services::routes(&tx, &policy.evidence)?;
        context::install_tools(&tx, &next)?;
        let mut routes = policy.routes.write().map_err(|_| Error::Denied)?;
        for old in routes.iter() {
            if let Some(new) = next
                .iter_mut()
                .find(|new| new.id == old.id && new.pool == old.pool && new.model == old.model)
            {
                // Unrelated service writes must not discard a concurrent terminal observation.
                if let (Binding::Service(a, m, k, _), Binding::Service(b, n, j, _)) =
                    (&old.binding, &new.binding)
                    && a == b
                    && m == n
                    && k == j
                    && old.composer == new.composer
                {
                    *new = old.clone();
                } else if old.spec() != new.spec() {
                    selection::revalidate_efforts(&tx, std::slice::from_ref(new))?;
                }
            } else {
                selection::revoke(&tx, &old.id)?;
            }
        }
        // No dispatcher can acquire the new binding until SQLite has committed it.
        tx.commit()?;
        *routes = next;
        Ok(())
    }
}
impl Route {
    pub(in crate::transport::wire) fn service(
        id: BackendId,
        v: ServiceView,
        m: ModelDescriptor,
        key: Option<Uuid>,
        composer: bool,
    ) -> Result<Self> {
        let api = services::api(v.protocol)?;
        let urls = hex_agent::provider_url::preview(api, &v.endpoint_display)
            .map_err(|_| Error::Invalid)?;
        let local = hex_agent::provider_loopback::is_loopback(&v.endpoint_display);
        if urls.inference != v.endpoint_display
            || local != key.is_none()
            || local != (v.key_state == ServiceKeyState::LocalNoKey)
            || !v.enabled
        {
            return Err(Error::Denied);
        }
        Ok(Self {
            pool: id.to_string(),
            id,
            model: m.id.clone(),
            composer,
            api,
            binding: Binding::Service(Box::new(v), m, key, Default::default()),
        })
    }
    fn spec(&self) -> &EffortSpec {
        match &self.binding {
            Binding::Service(_, m, _, _) => &m.effort_spec,
            Binding::Native(_, Some(m)) => &m.spec,
            _ => &EffortSpec::Unknown,
        }
    }
    pub(in crate::transport::wire) fn effort(
        &self,
        raw: Option<&str>,
    ) -> Result<Option<hex_agent::Effort>> {
        selection::resolve(self.spec(), raw)
    }
    pub(in crate::transport::wire) fn describe(&self, b: &mut AgentBackendStatus) {
        let mut descriptor = selection::descriptor(self.model.clone());
        descriptor.effort_spec = self.spec().clone();
        b.model_descriptors = vec![descriptor];
        if let Binding::Native(profile, _) = &self.binding {
            b.brand_key = Some(backends::brand(profile.agent.binary()).into());
            b.product_icon_key = Some(profile.agent.binary().into());
        }
        if let Binding::Service(v, m, _, _) = &self.binding {
            b.display_name = v.name.clone();
            b.brand_key = v.brand_key.clone();
            b.product_icon_key = v.brand_key.clone();
            b.model_descriptors = vec![m.clone()];
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn untested_service_key_is_only_configured() -> Result<()> {
        let mut v = ServiceView {
            id: fresh().into(),
            rev: safe(1)?,
            preset_id: None,
            brand_key: None,
            name: "Synthetic".into(),
            protocol: ModelServiceProtocol::OpenAiChat,
            endpoint_display: "https://example.invalid/v1/chat/completions".into(),
            enabled: true,
            key_state: ServiceKeyState::Stored {
                fingerprint_redacted: "ref-synthetic".into(),
            },
            test_state: ServiceTestState::Untested,
            model_count: 1,
            is_background_utility: false,
            is_image_generation: false,
        };
        let key = Uuid::now_v7();
        let route = |view| {
            Route::service(
                fresh().into(),
                view,
                selection::descriptor("sample".into()),
                Some(key),
                false,
            )
        };
        let r = route(v.clone())?;
        assert_eq!(
            r.readiness()?,
            (
                hex_agent::Auth::Configured,
                hex_agent::Ready::Unknown,
                core::ProtocolAxis::Unknown
            )
        );
        v.test_state = ServiceTestState::Reachable {
            checked_at_ms: now()?,
            latency_ms: safe(1)?,
            model_count: 1,
        };
        let r = route(v)?;
        // A public models endpoint does not verify inference credentials.
        assert_eq!(r.status().0, AuthState::Unknown);
        assert!(r.service_access().is_err());
        assert_eq!(r.readiness()?.1, hex_agent::Ready::Unknown);
        Ok(())
    }
}
