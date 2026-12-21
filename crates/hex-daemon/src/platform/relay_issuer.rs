//! Only the trusted launcher can pair a native turn with a verified Vault service.
//! A native login, a shared model name and a fallback slot confer no such permission.
#![forbid(unsafe_code)]

use super::{
    Agent,
    probe_cache::{InferenceLease, InferenceSource, InferenceTarget},
};
use crate::transport::HostServices;
use hex_agent::{
    AgentError::Denied,
    live::{
        NativeBinding, NativeProtocol, TurnCancel,
        inference_relay::{Relay, Scope},
    },
};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// In-memory approval of an exact native request and already enrolled HTTPS service.
/// The endpoint is an equality constraint, never the source of a request URL.
pub struct ServiceGrant {
    pub target: InferenceTarget,
    pub service_backend: String,
    pub endpoint: String,
    pub model: String,
    pub expires: Instant,
    pub revoked: TurnCancel,
    #[cfg(test)]
    pub(crate) fixture: Option<std::net::SocketAddr>,
}

type Authority = Box<dyn Fn(&InferenceTarget) -> Option<ServiceGrant> + Send + Sync>;
thread_local! {
    static GRANTS: Cell<Option<(PathBuf, Authority)>> = const { Cell::new(None) };
}

impl HostServices {
    /// The authorization callback must consult only prior, explicit host approvals in memory.
    pub fn serve_with_relay_authority(
        self,
        root: &Path,
        key: [u8; 32],
        authorize: impl Fn(&InferenceTarget) -> Option<ServiceGrant> + Send + Sync + 'static,
    ) -> crate::Result<()> {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                GRANTS.set(None);
            }
        }
        let _clear = Clear;
        GRANTS.set(Some((root.to_owned(), Box::new(authorize))));
        crate::transport::serve_host(root, key, self)
    }
}

pub(crate) struct RelayPlan {
    pub stamp: String,
    pub model: String,
    pub current: Arc<dyn Fn() -> bool + Send + Sync>,
    pub bind: Box<dyn Fn(Scope) -> hex_agent::Result<Relay> + Send + Sync>,
    pub reached: Arc<AtomicBool>,
    pub started: AtomicBool,
}

pub(crate) fn default_source(
    root: &Path,
    fallback: impl Fn(&InferenceTarget) -> Option<ServiceGrant> + Send + Sync + 'static,
    resolve: impl Fn(&InferenceTarget, &ServiceGrant) -> Option<RelayPlan> + Send + Sync + 'static,
) -> InferenceSource {
    let authorize: Authority = match GRANTS.take() {
        Some((path, authorize)) if path == root => authorize,
        Some(_) => return Arc::new(|_| None),
        None => Box::new(fallback),
    };
    Arc::new(move |target| {
        let grant = authorize(target)?;
        issue(target, grant, &resolve)
    })
}

impl InferenceTarget {
    pub(super) fn accepts_relay(&self, backend: &str, model: &str) -> bool {
        use NativeProtocol::*;
        matches!(
            (self.agent, self.protocol),
            (Agent::Codex, CodexAppServer)
                | (Agent::Claude, ClaudeStream)
                | (Agent::Gemini, GeminiAcp)
        ) && self.root.0 != 0
            && self.root.1 != 0
            && self.binary.as_bytes() != &[0; 32]
            && !self.installation.trim().is_empty()
            && !self.request.trim().is_empty()
            && !self.subject.trim().is_empty()
            && !self.session.trim().is_empty()
            && !self.backend.trim().is_empty()
            && !backend.trim().is_empty()
            && self.backend != backend
            && !model.trim().is_empty()
            && (self.model == "default" || self.model == model)
    }
}

fn issue(
    target: &InferenceTarget,
    grant: ServiceGrant,
    resolve: impl FnOnce(&InferenceTarget, &ServiceGrant) -> Option<RelayPlan>,
) -> Option<InferenceLease> {
    let now = Instant::now();
    if grant.target != *target
        || grant.expires <= now
        || grant.revoked.is_cancelled()
        || !target.accepts_relay(&grant.service_backend, &grant.model)
        || !grant.endpoint.starts_with("https://")
    {
        return None;
    }
    let plan = resolve(target, &grant)?;
    let expires = grant.expires.min(now + Duration::from_secs(60));
    let mut lease = InferenceLease::new(target, expires, grant.revoked);
    lease.relay_plan = Some(Arc::new(plan));
    lease.current().then_some(lease)
}

impl InferenceLease {
    pub(crate) fn reached(&self) -> bool {
        self.relay_plan
            .as_ref()
            .is_none_or(|p| p.reached.load(Ordering::Acquire))
    }

    pub(crate) fn open_relay(
        &self,
        binding: &NativeBinding,
        turn: TurnCancel,
        parent: TurnCancel,
        active: Arc<AtomicBool>,
    ) -> hex_agent::Result<Option<Arc<Relay>>> {
        let Some(plan) = &self.relay_plan else {
            // B1's launcher-attested local peers remain under the zero-network profile.
            return Ok(None);
        };
        let t = &self.target;
        if t.binary != binding.binary
            || t.protocol != binding.protocol
            || t.mode != binding.mode()
            || t.root != binding.identity
            || t.subject != binding.subject.to_string()
            || t.session != binding.session.to_string()
            || !self.current()
            || turn.is_cancelled()
            || parent.is_cancelled()
            || Instant::now() >= binding.expires
            || plan.started.swap(true, Ordering::AcqRel)
        {
            return Err(Denied);
        }
        let current = plan.current.clone();
        let scope = Scope {
            protocol: t.protocol,
            model: plan.model.clone(),
            expires: binding.expires.min(self.expires),
            revoked: self.revoked.clone(),
            turn,
            current: Arc::new(move || !parent.is_cancelled() && current()),
            reached: plan.reached.clone(),
            active,
        };
        let relay = Arc::new((plan.bind)(scope)?);
        #[cfg(all(test, target_os = "macos"))]
        if let Some(hold) = crate::transport::relay_fixture::HOLD.take() {
            hold.send((relay.clone(), self.clone()))
                .map_err(|_| Denied)?;
        }
        Ok(Some(relay))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hex_core::{SessionPermissionMode as Mode, UuidV7};
    use std::sync::atomic::AtomicUsize;

    type Test = Result<(), Box<dyn std::error::Error>>;

    fn binding() -> NativeBinding {
        NativeBinding {
            subject: hex_core::BotId::from_uuid(UuidV7::from_parts(1, 1, [3; 8])),
            session: hex_core::SessionId::from_uuid(UuidV7::from_parts(1, 2, [4; 8])),
            generation: 1,
            root: "/tmp/fixture".into(),
            identity: (2, 3),
            private_home: "/tmp/private".into(),
            protocol: NativeProtocol::CodexAppServer,
            binary: hex_core::sha256(b"binary"),
            requested: Mode::ControlledApproval,
            ancestor: Mode::FullAutonomy,
            organization: Mode::FullAutonomy,
            capability: Mode::FullAutonomy,
            expires: Instant::now() + Duration::from_secs(20),
            ade: None,
        }
    }

    fn target(binding: &NativeBinding) -> InferenceTarget {
        InferenceTarget {
            agent: Agent::Codex,
            backend: "native".into(),
            model: "m".into(),
            session: binding.session.to_string(),
            subject: binding.subject.to_string(),
            request: "request".into(),
            protocol: binding.protocol,
            mode: binding.mode(),
            binary: binding.binary,
            installation: "pin".into(),
            root: binding.identity,
        }
    }

    fn grant(t: &InferenceTarget) -> ServiceGrant {
        ServiceGrant {
            target: t.clone(),
            service_backend: "enrolled".into(),
            endpoint: "https://example.invalid/v1/responses".into(),
            model: t.model.clone(),
            expires: Instant::now() + Duration::from_secs(90),
            revoked: TurnCancel::default(),
            fixture: None,
        }
    }

    #[test]
    fn no_implicit_grant_or_cross_target_reuse() {
        let original = target(&binding());
        let lookups = AtomicUsize::new(0);
        let resolve = |_: &InferenceTarget, _: &ServiceGrant| {
            lookups.fetch_add(1, Ordering::Relaxed);
            None
        };
        let source = default_source(Path::new("/tmp"), |_| None, |_, _| None);
        assert!(source(&original).is_none());
        for change in 0..11 {
            let mut t = original.clone();
            match change {
                0 => t.agent = Agent::Claude,
                1 => t.backend.push('x'),
                2 => t.model.push('x'),
                3 => t.session.push('x'),
                4 => t.subject.push('x'),
                5 => t.request.push('x'),
                6 => t.protocol = NativeProtocol::LegacyCodex,
                7 => t.mode = Mode::WorkspaceAuto,
                8 => t.binary = hex_core::sha256(b"substitute"),
                9 => t.installation.push('x'),
                _ => t.root.1 += 1,
            }
            assert!(issue(&t, grant(&original), resolve).is_none());
        }
        let mut agy = original.clone();
        agy.agent = Agent::Agy;
        agy.protocol = NativeProtocol::AgyAcp;
        assert!(issue(&agy, grant(&agy), resolve).is_none());
        let mut stale = grant(&original);
        stale.expires = Instant::now();
        assert!(issue(&original, stale, resolve).is_none());
        let revoked = grant(&original);
        revoked.revoked.cancel();
        assert!(issue(&original, revoked, resolve).is_none());
        let mut wrong = grant(&original);
        wrong.endpoint = "http://127.0.0.1:1234".into();
        assert!(issue(&original, wrong, resolve).is_none());
        assert_eq!(lookups.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn launcher_denial_never_falls_through_to_persisted_approval() {
        let root = Path::new("/tmp/fixture");
        GRANTS.set(Some((root.into(), Box::new(|_| None))));
        let fallback = Arc::new(AtomicBool::new(false));
        let observed = fallback.clone();
        let source = default_source(
            root,
            move |t| {
                observed.store(true, Ordering::Release);
                Some(grant(t))
            },
            |_, _| None,
        );
        assert!(source(&target(&binding())).is_none());
        assert!(!fallback.load(Ordering::Acquire));
    }

    #[test]
    fn issuance_is_lazy_one_shot_and_never_evidence_of_inference() -> Test {
        let b = binding();
        let t = target(&b);
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let valid = Arc::new(AtomicBool::new(true));
        let alive = valid.clone();
        let revoke = TurnCancel::default();
        let revoked = revoke.clone();
        let root = Path::new("/tmp/fixture");
        GRANTS.set(Some((
            root.into(),
            Box::new(move |t| {
                Some(ServiceGrant {
                    revoked: revoked.clone(),
                    ..grant(t)
                })
            }),
        )));
        let resolve = move |_: &InferenceTarget, g: &ServiceGrant| {
            let endpoint = g.endpoint.clone();
            let count = count.clone();
            let alive = alive.clone();
            Some(RelayPlan {
                stamp: "service-revision".into(),
                model: g.model.clone(),
                current: Arc::new(move || alive.load(Ordering::Acquire)),
                bind: Box::new(move |scope| {
                    count.fetch_add(1, Ordering::Relaxed);
                    let binding = hex_agent::live::HttpBinding::https(
                        hex_agent::Api::OpenAiResponses,
                        &endpoint,
                        "fixture-only-canary".into(),
                    )?;
                    Relay::start(binding, scope)
                }),
                reached: Arc::default(),
                started: AtomicBool::new(false),
            })
        };
        let source = default_source(root, |_| None, resolve);
        let lease = source(&t).ok_or(Denied)?;
        assert!(lease.expires <= Instant::now() + Duration::from_secs(60));
        assert!(!lease.reached());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let open = |b: &NativeBinding| {
            lease.open_relay(
                b,
                TurnCancel::default(),
                TurnCancel::default(),
                Arc::default(),
            )
        };
        let mut other = b.clone();
        other.identity.1 += 1;
        assert!(open(&other).is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        let relay = open(&b)?.ok_or(Denied)?;
        assert!(open(&b).is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(!lease.reached());
        valid.store(false, Ordering::Release);
        assert!(!lease.current());
        revoke.cancel();
        valid.store(true, Ordering::Release);
        assert!(!lease.current() && source(&t).is_none());
        drop(relay);
        Ok(())
    }
}
