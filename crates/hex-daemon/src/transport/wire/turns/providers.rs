//! The launcher owns native installations. Service routes become visible
//! only after the single writer commits their approved endpoint and key reference.
use super::*;
mod evidence;
mod native;
use crate::platform::Agent;
use crate::{
    auth::{AuthGate, Session},
    platform::{Protected, SecretStore},
};
use hex_agent::{
    Api,
    live::{HttpBinding, Transport},
};
pub(in crate::transport::wire) use native::DynamicNative;
use native::NativeModel;
pub use native::{NativeEvidence, NativeProfile};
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
    dynamic_native: Option<Box<DynamicNative>>,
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
#[derive(Default)]
struct Registry {
    admission: admission::Registry,
    cooldowns: std::sync::Mutex<std::collections::HashMap<BackendId, u64>>,
}
struct Policy {
    evidence: Arc<Evidence>,
    registry: Registry,
    controls: Option<LoopbackControls>,
    gate: AuthGate,
    session: Session,
    routes: std::sync::RwLock<Vec<Arc<Route>>>,
    vault: Option<Arc<crate::platform::Vault<crate::platform::LocalStore>>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InternalRoutePolicy {
    HttpOnly,
}

#[derive(Clone, Default)]
pub(in crate::transport) struct Providers(Option<Arc<Policy>>, Option<Dispatch>);
#[derive(Clone)]
enum Dispatch {
    Account(Store, SessionId, BotId),
    Internal(hex_agent::live::TurnCancel),
}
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
                    dynamic_native: None,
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
                    dynamic_native: None,
                });
            }
        }
        let mut seen = std::collections::HashSet::new();
        valid(routes.len() <= 32)?;
        for r in &routes {
            clean_model_id(&r.model)?;
            valid(seen.insert(&r.id))?;
            parse::<core::BackendId>(r.id.as_str())?;
        }
        Ok(Self(
            Some(Arc::new(Policy {
                registry: Default::default(),
                controls: None,
                gate,
                session,
                routes: std::sync::RwLock::new(routes.into_iter().map(Arc::new).collect()),
                vault: None,
                evidence: Default::default(),
            })),
            None,
        ))
    }
    #[cfg(test)]
    pub(in crate::transport::wire) fn with_test_routes(
        key: [u8; 32],
        next: Vec<Arc<Route>>,
    ) -> Result<Self> {
        let p = Self::load(key, Some(b"[]"))?;
        {
            let mut routes =
                p.0.as_ref()
                    .ok_or(Error::Denied)?
                    .routes
                    .write()
                    .map_err(|_| Error::Denied)?;
            *routes = next;
        }
        Ok(p)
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
    /// Composer services come first. Explicit selections never fall through.
    pub(crate) fn internal_route_candidates(
        &self,
        preferred: Option<&BackendId>,
        _policy: InternalRoutePolicy,
        require_composer_http: bool,
    ) -> Vec<Arc<Route>> {
        let http_ready = |r: &Arc<Route>| {
            (!require_composer_http || r.composer)
                && r.native().is_none()
                && self.valid_now(&r.id).is_ok()
                && self.check_cooldown(&r.id).is_ok()
                && (r.local_service()
                    || matches!(r.readiness(), Ok((_, hex_agent::Ready::Ready, _))))
        };
        if let Some(pref) = preferred {
            return self.route(pref).filter(http_ready).into_iter().collect();
        }
        let all = self.all();
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for r in all.iter().filter(|r| http_ready(r) && r.composer) {
            if seen.insert(r.id.clone()) {
                out.push(r.clone());
            }
        }
        if !require_composer_http {
            for r in all.iter().filter(|r| http_ready(r) && !r.composer) {
                if seen.insert(r.id.clone()) {
                    out.push(r.clone());
                }
            }
        }
        out
    }

    /// Unified internal AI route selector.
    /// - `HttpOnly`: strictly selects a ready DirectLlm HTTP route (never native, never offline demo).
    pub(crate) fn pick_internal_route(
        &self,
        preferred: Option<&BackendId>,
        policy: InternalRoutePolicy,
    ) -> Option<Arc<Route>> {
        self.internal_route_candidates(preferred, policy, false)
            .into_iter()
            .next()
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
    pub(super) fn for_account(&mut self, store: &Store, sid: &SessionId, bid: &BotId) {
        self.1 = Some(Dispatch::Account(store.clone(), sid.clone(), bid.clone()));
    }
    pub(in crate::transport::wire) fn guard_failover(
        &mut self,
        cancel: &hex_agent::live::TurnCancel,
    ) {
        self.1 = Some(Dispatch::Internal(cancel.clone()));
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
        self.bind_model(id, None, guard, effort)
    }
    pub(super) fn bind_model(
        &self,
        id: &BackendId,
        model_id: Option<&str>,
        guard: &mut zeroize::Zeroizing<Vec<u8>>,
        effort: Option<&str>,
    ) -> Result<Transport> {
        self.bind_model_for_turn(id, model_id, guard, effort, true)
    }
    pub(super) fn bind_model_for_turn(
        &self,
        id: &BackendId,
        model_id: Option<&str>,
        guard: &mut zeroize::Zeroizing<Vec<u8>>,
        effort: Option<&str>,
        background: bool,
    ) -> Result<Transport> {
        let policy = self.0.as_ref().ok_or(Error::Denied)?;
        let scope = parse(id.as_str())?;
        let gate = &policy.gate;
        let session = &policy.session;
        let permit = |op| gate.issue(session, scope, op, Duration::from_secs(15));
        let run = permit(Op::Run)?;
        let r = self.route(id).ok_or(Error::Denied)?;
        self.check_cooldown(id)?;
        r.service_access_for_turn(background)?;
        let account = match &self.1 {
            Some(Dispatch::Account(store, sid, bid)) if !background => Some((store, sid, bid)),
            _ => None,
        };
        let endpoint = match &r.binding {
            Binding::Service(v, _, Some(_), _) => Some(v.endpoint_display.as_str()),
            Binding::Https(url, _, until) => {
                require(now()?.get() < *until)?;
                Some(url.as_str())
            }
            _ => None,
        };
        let selected = if let Some((store, sid, bid)) = account {
            let provider = match (endpoint, r.api, &r.binding) {
                (Some(url), Api::AnthropicMessages, _)
                    if url.starts_with("https://api.anthropic.com/") =>
                {
                    Some("anthropic")
                }
                (Some(url), Api::OpenAiChat | Api::OpenAiResponses, _)
                    if url.starts_with("https://api.openai.com/") =>
                {
                    Some("openai")
                }
                (_, _, Binding::Loopback(..)) => Some("fixture"),
                (_, _, Binding::Native(p, _)) => match p.agent {
                    Agent::Codex => Some("openai"),
                    Agent::Claude => Some("anthropic"),
                    _ => None,
                },
                _ => None,
            };
            if let Some(name) = provider {
                p2::accounts_drafts::bind(store, sid, bid, name)?
            } else {
                None
            }
        } else {
            None
        };
        let binding = match &r.binding {
            Binding::Service(_, _, Some(_), _) | Binding::Https(..) if selected.is_some() => {
                let (store, _, _) = account.ok_or(Error::Denied)?;
                let (_, uri, _) = selected.as_ref().ok_or(Error::Denied)?;
                *guard = store.p2.secrets.get().ok_or(Error::Stopped)?.resolve(uri)?;
                let value = std::str::from_utf8(guard).map_err(|_| Error::Denied)?;
                HttpBinding::https(r.api, endpoint.ok_or(Error::Denied)?, value.into())
            }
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
                let selected_model = model_id.unwrap_or(&r.model);
                let requested = match r.effort_for_model(selected_model, effort)? {
                    Some(hex_agent::Effort::Level(l)) => Some(l),
                    None => None,
                    _ => return Err(Error::Invalid),
                };
                let install = p.bind(
                    model.as_deref(),
                    r.dynamic_native.as_deref(),
                    selected_model,
                    requested,
                )?;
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
        let mut profile = selected.zip(account.map(|(s, _, _)| s.clone()));
        let fixture = matches!(r.binding, Binding::Loopback(..));
        let credential_bound = profile.is_some() || r.cache_key_endpoint().is_some();
        let stop = match &self.1 {
            Some(Dispatch::Internal(c)) => Some(c.clone()),
            _ => None,
        };
        let policy = policy.clone();
        let id = id.clone();
        let binding = binding
            .with_effort(requested, confirmed)
            .with_account_router(move |status, headers| {
                use hex_agent::AgentError::Denied;
                if (status == 429 || !headers.is_empty())
                    && let Some(((router, _, anchor), store)) = &mut profile
                {
                    p2::accounts_drafts::response(store, router, *anchor, status, headers, fixture)
                        .map_err(|_| Denied)?;
                }
                if status != 429 {
                    return Ok(None);
                }
                if profile.is_none() {
                    let at = now().map_err(|_| Denied)?.get();
                    let until = crate::p2::account_router::retry_until(headers, at);
                    let mut limits = policy.registry.cooldowns.lock().map_err(|_| Denied)?;
                    limits.retain(|_, t| *t > at);
                    let prior = limits.entry(id.clone()).or_default();
                    *prior = (*prior).max(until);
                }
                // A service key need not have an account profile. Only an independent
                // unkeyed HTTP pool (or one fixed loopback fixture) may keep routing.
                let guarded = credential_bound
                    || policy
                        .routes
                        .read()
                        .map_err(|_| Denied)?
                        .iter()
                        .any(|route| {
                            route.cache_key_endpoint().is_some()
                                || (!background && route.native().is_some())
                                || (route.native().is_none()
                                    && matches!(route.binding, Binding::Loopback(..)) != fixture)
                        });
                if guarded {
                    if let Some(cancel) = &stop {
                        cancel.cancel();
                    }
                    return Err(Denied);
                }
                Ok(None)
            });
        Ok(Transport::Http(binding))
    }
}

impl Route {
    fn verified_at(&self, at: SafeU64) -> bool {
        matches!(
            &self.binding,
            Binding::Service(v, _, Some(_), _)
                if v.enabled
                    && matches!(
                        &v.test_state,
                        ServiceTestState::Verified { checked_at_ms, .. }
                            if *checked_at_ms <= at
                    )
        )
    }
    pub(in crate::transport::wire) fn local_service(&self) -> bool {
        matches!(self.binding, Binding::Service(_, _, None, _))
    }
    pub(super) fn service_id(&self) -> Option<&ServiceId> {
        match &self.binding {
            Binding::Service(v, _, Some(_), _) => Some(&v.id),
            _ => None,
        }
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
    pub(super) fn service_access_for_turn(&self, background: bool) -> Result<()> {
        self.service_access_for_turn_at(background, now()?)
    }
    pub(super) fn service_access_for_turn_at(&self, background: bool, at: SafeU64) -> Result<()> {
        if background {
            return self.service_access_at(at);
        }
        match &self.binding {
            Binding::Service(v, _, Some(_), _) => {
                if !v.enabled || !matches!(v.key_state, ServiceKeyState::Stored { .. }) {
                    return Err(Error::Denied);
                }
                if matches!(
                    v.test_state,
                    ServiceTestState::Failed {
                        code: ErrorCode::Unauthorized,
                        ..
                    }
                ) {
                    return Err(Error::Rpc(ErrorCode::Unauthorized));
                }
                Ok(())
            }
            _ => self.service_access_at(at),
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
            self.service_access_for_turn_at(background, at)?;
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
    pub(in crate::transport::wire) fn readiness(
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
        match &self.binding {
            Binding::Service(_, _, None, _) | Binding::Loopback(..) => Ok(DraftSource::Fixture),
            Binding::Service(_, _, Some(_), _) | Binding::Https(..) => {
                Ok(DraftSource::Https(self.api))
            }
            Binding::Native(p, _) if self.is_tier2_direct_native_ready() => Ok(match p.agent {
                Agent::Agy => DraftSource::Agy,
                _ => DraftSource::Codex,
            }),
            Binding::Native(..) => Err(Error::Denied),
        }
    }
    pub(in crate::transport::wire) fn is_tier2_direct_native_ready(&self) -> bool {
        matches!(
            self.native(),
            Some(Agent::Codex | Agent::Claude | Agent::Gemini | Agent::Agy | Agent::OpenCode)
        ) && self.live_probe().is_some_and(|live| {
            live.direct()
                && live.direct_live()
                && live.report.auth == crate::platform::Auth::Authenticated
                && live.installation.in_controlled_root()
                && live.installation.trust_tier() != crate::platform::TrustTier::UserLocalUnsigned
                && live.installation.current_identity()
        })
    }
    pub(in crate::transport) fn native(&self) -> Option<Agent> {
        if let Binding::Native(p, _) = &self.binding {
            Some(p.agent)
        } else {
            None
        }
    }
    pub(in crate::transport::wire) fn cache_key_endpoint(&self) -> Option<&str> {
        match &self.binding {
            Binding::Service(v, _, Some(_), _) => Some(v.endpoint_display.as_str()),
            Binding::Https(url, _, _) => Some(url.as_str()),
            Binding::Service(_, _, None, _) | Binding::Loopback(..) | Binding::Native(..) => None,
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
        self.0.as_ref().map(|p| &p.registry.admission)
    }
    pub(super) fn binding_stamp(&self, id: &BackendId) -> Result<String> {
        let r = self.route(id).ok_or(Error::Denied)?;
        let descriptor = match &r.binding {
            Binding::Service(v, _, key, _) => {
                json(&("service", &v.id, v.rev, &v.endpoint_display, key))?
            }
            Binding::Https(url, key, until) => json(&("https", url, key, until))?,
            Binding::Loopback(addr, until, rate) => json(&("fixture", addr, until, rate))?,
            Binding::Native(p, model) => json(&(
                "native",
                p.agent,
                p.pin,
                &p.approved_version,
                model.as_deref().map(NativeModel::binary_hex),
                r.dynamic_native.as_deref().map(|d| {
                    (
                        &d.canonical_path,
                        d.binary_sha256.to_hex(),
                        d.verified_node.as_ref().map(|(path, h)| (path, h.to_hex())),
                    )
                }),
            ))?,
        };
        let data = json(&(descriptor, &r.model, &r.pool, r.composer, r.api as u8))?;
        Ok(core::sha256(data.as_bytes()).to_hex())
    }
    fn check_cooldown(&self, id: &BackendId) -> Result<()> {
        let policy = self.0.as_ref().ok_or(Error::Denied)?;
        if let Some(until) = policy
            .registry
            .cooldowns
            .lock()
            .map_err(|_| Error::Stopped)?
            .get(id)
            && now()?.get() < *until
        {
            return Err(Error::Rpc(ErrorCode::RateLimited));
        }
        Ok(())
    }
    pub(in crate::transport::wire) fn valid_now(&self, id: &BackendId) -> Result<()> {
        // Reading committed quota windows does not dispatch a request.
        self.valid_now_for_turn(id, true)
    }
    pub(in crate::transport::wire) fn valid_now_for_turn(
        &self,
        id: &BackendId,
        background: bool,
    ) -> Result<()> {
        let r = self.route(id).ok_or(Error::Denied)?;
        // Cooldown gates new bindings. The request that reported it must
        // still be able to publish its terminal headers and settle its grant.
        match &r.binding {
            Binding::Service(..) => r.service_access_for_turn(background),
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
        Ok(Self(
            Some(Arc::new(Policy {
                evidence,
                registry: Default::default(),
                controls: None,
                gate,
                session,
                routes: std::sync::RwLock::new(routes),
                vault: Some(vault),
            })),
            None,
        ))
    }
    pub(in crate::transport::wire) fn dynamic(&self) -> bool {
        self.0.as_ref().is_some_and(|p| p.vault.is_some())
    }
    pub(in crate::transport::wire) fn sync_native(
        &self,
        next_native: Vec<Arc<Route>>,
    ) -> Result<()> {
        let Some(policy) = self.0.as_ref().filter(|p| p.vault.is_some()) else {
            return Ok(());
        };
        let mut seen = std::collections::HashSet::new();
        for r in &next_native {
            require(r.native().is_some())?;
            require(r.native() != Some(Agent::Devin))?;
            require(seen.insert(r.id.clone()))?;
        }
        let mut routes = policy.routes.write().map_err(|_| Error::Denied)?;
        routes.retain(|r| r.native().is_none());
        routes.extend(next_native);
        Ok(())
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
        let mut retained_native = Vec::new();
        for old in routes.iter() {
            if old.native().is_some() {
                retained_native.push(old.clone());
                continue;
            }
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
        next.extend(retained_native);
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
            dynamic_native: None,
        })
    }
    pub(in crate::transport::wire) fn matches_model(&self, model_id: &str) -> bool {
        if self.model == model_id {
            return true;
        }
        if let (Binding::Native(_, None), Some(dyn_spec)) =
            (&self.binding, self.dynamic_native.as_deref())
        {
            return model_id == "default"
                || dyn_spec.entry(model_id).is_some()
                || dyn_spec.available_models.iter().any(|m| m == model_id);
        }
        false
    }
    fn spec(&self) -> &EffortSpec {
        match &self.binding {
            Binding::Service(_, m, _, _) => &m.effort_spec,
            Binding::Native(_, Some(m)) => &m.spec,
            _ => &EffortSpec::Unknown,
        }
    }
    pub(in crate::transport::wire) fn spec_for_model(&self, id: &str) -> &EffortSpec {
        self.dynamic_native
            .as_ref()
            .and_then(|d| d.entry(id))
            .map_or_else(|| self.spec(), |m| &m.effort_spec)
    }
    pub(in crate::transport::wire) fn effort_for_model(
        &self,
        id: &str,
        raw: Option<&str>,
    ) -> Result<Option<hex_agent::Effort>> {
        require(self.matches_model(id))?;
        let result = selection::resolve(self.spec_for_model(id), raw)?;
        if self.native() == Some(Agent::Agy)
            && let Some(m) = self.dynamic_native.as_ref().and_then(|d| d.entry(id))
        {
            require(
                m.resolve(id, raw.and_then(core::EffortLevel::parse_wire))
                    .is_some(),
            )?;
        }
        Ok(result)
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
            if let Some(dyn_spec) = &self.dynamic_native
                && !dyn_spec.available_models.is_empty()
            {
                b.model_descriptors = dyn_spec
                    .available_models
                    .iter()
                    .cloned()
                    .map(|id| {
                        let mut desc = selection::descriptor(id);
                        if let Some(m) = dyn_spec.entry(&desc.id) {
                            desc.display_name = m.display_name.clone();
                            desc.effort_spec = m.effort_spec.clone();
                        }
                        desc
                    })
                    .collect();
            }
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
    fn cooldown_keeps_quota_readable_and_blocks_every_new_binding() -> Result<()> {
        let fixture = serde_json::json!([{
            "id":fresh(), "model":"sample", "api":"chat",
            "address":"127.0.0.1:9", "composer":true
        }]);
        let providers = Providers::load([42; 32], Some(fixture.to_string().as_bytes()))?;
        let route = providers
            .pick_internal_route(None, InternalRoutePolicy::HttpOnly)
            .ok_or(Error::Invalid)?;
        let id = &route.id;
        let mut secret = zeroize::Zeroizing::new(Vec::new());
        providers
            .0
            .as_ref()
            .ok_or(Error::Invalid)?
            .registry
            .cooldowns
            .lock()
            .map_err(|_| Error::Stopped)?
            .insert(id.clone(), now()?.get() + 60_000);
        // Quota projections still validate the route without using its credentials.
        providers.valid_now(id)?;
        for preferred in [None, Some(id)] {
            assert!(
                providers
                    .internal_route_candidates(preferred, InternalRoutePolicy::HttpOnly, true)
                    .is_empty()
            );
        }
        for background in [false, true] {
            assert!(matches!(
                providers.bind_model_for_turn(id, Some("sample"), &mut secret, None, background),
                Err(Error::Rpc(ErrorCode::RateLimited))
            ));
            assert!(secret.is_empty());
        }
        Ok(())
    }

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

    #[test]
    fn pick_internal_route_honors_http_only_and_tier1_isolation() -> Result<()> {
        use crate::platform::{
            Auth as PlatformAuth, Protocol as PlatformProtocol,
            probe::{ProbeReport, cache_epoch},
            probe_cache::Live,
        };
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::Builder::new()
            .prefix("hx-d77-prov-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = base.join("home");
        let bin_dir = home.join(".local/bin");
        for dir in [&home, &home.join(".local"), &bin_dir] {
            std::fs::create_dir_all(dir)?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let codex_bin = bin_dir.join("codex");
        std::fs::write(&codex_bin, "#!/bin/sh\necho 0.177.4\n")?;
        std::fs::set_permissions(&codex_bin, std::fs::Permissions::from_mode(0o700))?;
        let id = Uuid::now_v7();
        let inst = crate::platform::inspect(
            Agent::Codex,
            &home,
            std::ffi::OsStr::new(""),
            id.try_into()?,
            1,
            None,
        )?
        .selected()?;
        let make_native = |tier2: bool| -> Result<Arc<Route>> {
            let report = ProbeReport {
                legacy_codex: false,
                version: Some("0.177.4".into()),
                auth: PlatformAuth::Authenticated,
                protocol: PlatformProtocol::Cli,
                available_models: vec!["gpt-5.4".into()],
                model_catalog: vec![],
                observed: Instant::now(),
            };
            let mut live = Live::new(inst.clone(), report, cache_epoch());
            if tier2 {
                live.execution =
                    Some(crate::platform::direct_launch::Execution { home: home.clone() });
            }
            let live = Arc::new(live);
            let ev = live.clone();
            let pin = inst.pin();
            let profile = NativeProfile {
                approved_version: "0.177.4".into(),
                probe: Arc::new(move || {
                    require(ev.current())?;
                    Ok(NativeEvidence {
                        pin,
                        version: "0.177.4".into(),
                        observed: ev.observed()?,
                        auth: hex_agent::Auth::Authenticated,
                        session_ready: hex_agent::Ready::Ready,
                        protocol: core::ProtocolAxis::Cli,
                    })
                }),
                id,
                agent: Agent::Codex,
                pin,
            };
            let dyn_spec = DynamicNative {
                live,
                canonical_path: inst.path().to_path_buf(),
                binary_sha256: inst.binary_sha256(),
                verified_node: None,
                available_models: vec!["gpt-5.4".into()],
                model_catalog: vec![],
                home: Some(home.clone()),
            };
            Ok(Arc::new(Route::native_dynamic(profile, dyn_spec)?))
        };

        // Tier 1 (!live.direct()): NEVER selected (INV-TIER1)!
        let providers = Providers::load([7u8; 32], Some(b"[]"))?;
        let tier1_route = make_native(false)?;
        {
            let mut routes = providers
                .0
                .as_ref()
                .ok_or(Error::Denied)?
                .routes
                .write()
                .map_err(|_| Error::Denied)?;
            routes.clear();
            routes.push(tier1_route.clone());
        }
        assert!(
            providers
                .pick_internal_route(None, InternalRoutePolicy::HttpOnly)
                .is_none()
        );
        assert!(
            providers
                .pick_internal_route(Some(&tier1_route.id), InternalRoutePolicy::HttpOnly)
                .is_none()
        );

        let tier2_route = make_native(true)?;
        {
            let mut routes = providers
                .0
                .as_ref()
                .ok_or(Error::Denied)?
                .routes
                .write()
                .map_err(|_| Error::Denied)?;
            routes.clear();
            routes.push(tier2_route.clone());
        }
        assert!(
            providers
                .pick_internal_route(None, InternalRoutePolicy::HttpOnly)
                .is_none(),
            "HttpOnly (Guardian/SmartRoute) MUST reject Tier 2 native"
        );
        assert!(
            providers
                .pick_internal_route(Some(&tier2_route.id), InternalRoutePolicy::HttpOnly)
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn d82_failover_classifier_and_executor_enforce_failover_and_fail_fast() -> Result<()> {
        use super::live::internal_failover::{
            MAX_FAILOVER_CANDIDATES, infer_with_failover, is_failover_eligible,
        };
        use hex_agent::live::TurnCancel;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let make_route = |name: &str, composer: bool| -> Result<Arc<Route>> {
            let v = ServiceView {
                id: fresh().into(),
                rev: safe(1)?,
                preset_id: None,
                brand_key: None,
                name: name.into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                endpoint_display: "http://127.0.0.1:9/v1/chat/completions".into(),
                enabled: true,
                key_state: ServiceKeyState::LocalNoKey,
                test_state: ServiceTestState::Untested,
                model_count: 1,
                is_background_utility: composer,
                is_image_generation: false,
            };
            Ok(Arc::new(Route::service(
                fresh().into(),
                v,
                selection::descriptor("m1".into()),
                None,
                composer,
            )?))
        };

        let r1 = make_route("svc-1", true)?;
        let r2 = make_route("svc-2", false)?;
        let r3 = make_route("svc-3", true)?;
        let r4 = make_route("svc-4", true)?;
        let r5 = make_route("svc-5", true)?;

        // Candidate ordering: require_composer_http filters out non-composer; preferred never switches.
        let providers =
            Providers::with_test_routes([82u8; 32], vec![r2.clone(), r1.clone(), r3.clone()])?;
        let compose_pool =
            providers.internal_route_candidates(None, InternalRoutePolicy::HttpOnly, true);
        assert_eq!(
            compose_pool.iter().map(|r| &r.id).collect::<Vec<_>>(),
            vec![&r1.id, &r3.id]
        );
        let hiring_pool =
            providers.internal_route_candidates(None, InternalRoutePolicy::HttpOnly, false);
        assert_eq!(
            hiring_pool.iter().map(|r| &r.id).collect::<Vec<_>>(),
            vec![&r1.id, &r3.id, &r2.id]
        );
        assert!(
            providers
                .internal_route_candidates(Some(&r2.id), InternalRoutePolicy::HttpOnly, true,)
                .is_empty(),
            "explicit non-composer preferred route must NOT silently switch on require_composer_http"
        );

        let active = TurnCancel::default();
        let cancelled = TurnCancel::default();
        cancelled.cancel();

        // Eligible availability errors failover when not cancelled.
        for err in [
            Error::Rpc(ErrorCode::BackendUnavailable),
            Error::Rpc(ErrorCode::QuotaExhausted),
            Error::Rpc(ErrorCode::RateLimited),
            Error::Timeout,
            Error::Exhausted,
            Error::Denied,
            Error::Protocol(Box::new(ProtocolError::new(
                ErrorCode::QuotaExhausted,
                "quota",
            ))),
        ] {
            assert!(is_failover_eligible(&err, &active, false));
            assert!(!is_failover_eligible(&err, &cancelled, true));
        }
        assert!(is_failover_eligible(&Error::Invalid, &active, true));
        assert!(!is_failover_eligible(&Error::Invalid, &active, false));

        // Non-availability errors strictly fail fast (0 calls to candidate 2).
        for err in [
            Error::Stopped,
            Error::Rpc(ErrorCode::SecretRedactionBlocked),
            Error::Rpc(ErrorCode::PolicyHardRefusal),
            Error::Rpc(ErrorCode::ValidationFailed),
            Error::Rpc(ErrorCode::Unauthorized),
            Error::Rpc(ErrorCode::AuthExpired),
            Error::Rpc(ErrorCode::ContextOverflow),
            Error::Rpc(ErrorCode::Unsupported),
            Error::Rpc(ErrorCode::InvalidFrame),
        ] {
            assert!(!is_failover_eligible(&err, &active, true));
        }

        // Failover succeeds on candidate 2 across all eligible errors.
        for fail_err in [
            || Err(Error::Rpc(ErrorCode::BackendUnavailable)),
            || Err(Error::Rpc(ErrorCode::QuotaExhausted)),
            || Err(Error::Rpc(ErrorCode::RateLimited)),
            || Err(Error::Timeout),
            || Ok(None),
        ] {
            let calls = AtomicUsize::new(0);
            let (win, val) = infer_with_failover(
                &[r1.clone(), r2.clone()],
                &active,
                Duration::from_secs(5),
                false,
                |route, _| {
                    let n = calls.fetch_add(1, Ordering::AcqRel);
                    if n == 0 {
                        assert_eq!(route.id, r1.id);
                        fail_err()
                    } else {
                        assert_eq!(route.id, r2.id);
                        Ok(Some("ok-from-r2"))
                    }
                },
            )?;
            assert_eq!(win.id, r2.id);
            assert_eq!(val, "ok-from-r2");
            assert_eq!(calls.load(Ordering::Acquire), 2);
        }

        // Fail-fast stops after candidate 1 (0 calls to candidate 2).
        for ff in [
            ErrorCode::SecretRedactionBlocked,
            ErrorCode::ValidationFailed,
            ErrorCode::Unauthorized,
        ] {
            let calls = AtomicUsize::new(0);
            let res: Result<(Arc<Route>, &str)> = infer_with_failover(
                &[r1.clone(), r2.clone()],
                &active,
                Duration::from_secs(5),
                true,
                |_, _| {
                    calls.fetch_add(1, Ordering::AcqRel);
                    Err(Error::Rpc(ff))
                },
            );
            assert!(matches!(res, Err(Error::Rpc(c)) if c == ff));
            assert_eq!(calls.load(Ordering::Acquire), 1);
        }

        // Cancelled token returns Stopped with 0 candidate calls.
        let calls = AtomicUsize::new(0);
        let res: Result<(Arc<Route>, &str)> = infer_with_failover(
            &[r1.clone(), r2.clone()],
            &cancelled,
            Duration::from_secs(5),
            true,
            |_, _| {
                calls.fetch_add(1, Ordering::AcqRel);
                Ok(Some("unreachable"))
            },
        );
        assert!(matches!(res, Err(Error::Stopped)));
        assert_eq!(calls.load(Ordering::Acquire), 0);

        // Candidate attempt count is capped at MAX_FAILOVER_CANDIDATES (4) and candidate #1
        // receives the full remaining total_budget (never starved by 1/N division).
        let calls = AtomicUsize::new(0);
        let mut first_budget = Duration::ZERO;
        let res: Result<(Arc<Route>, &str)> = infer_with_failover(
            &[r1.clone(), r2.clone(), r3, r4, r5],
            &active,
            Duration::from_secs(60),
            false,
            |_, budget| {
                if calls.fetch_add(1, Ordering::AcqRel) == 0 {
                    first_budget = budget;
                }
                Err(Error::Rpc(ErrorCode::BackendUnavailable))
            },
        );
        assert!(matches!(
            res,
            Err(Error::Rpc(ErrorCode::BackendUnavailable))
        ));
        assert_eq!(calls.load(Ordering::Acquire), MAX_FAILOVER_CANDIDATES);
        assert!(
            first_budget >= Duration::from_secs(55),
            "candidate #1 must receive full remaining budget without 1/N starvation; got {first_budget:?}"
        );

        // Once candidate #1 exhausts total_budget, candidate #2 is NOT invoked and last_err is returned.
        let calls = AtomicUsize::new(0);
        let res: Result<(Arc<Route>, &str)> = infer_with_failover(
            &[r1, r2],
            &active,
            Duration::from_millis(25),
            false,
            |_, _| {
                calls.fetch_add(1, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(35));
                Err(Error::Timeout)
            },
        );
        assert!(matches!(res, Err(Error::Timeout)));
        assert_eq!(
            calls.load(Ordering::Acquire),
            1,
            "candidate #2 must not run once total_budget is exhausted"
        );
        Ok(())
    }
}
