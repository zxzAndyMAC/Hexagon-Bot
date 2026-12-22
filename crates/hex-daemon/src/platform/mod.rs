use hex_agent::AgentError;
use hex_browser::BrowserError;
use hex_cua::CuaError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformError {
    Agent(AgentError),
    Browser(BrowserError),
    Cua(CuaError),
}

pub(crate) mod direct_launch;
mod discovery;
pub use discovery::*;
pub mod model_probe;
pub mod probe;
pub mod probe_cache;
mod process;
pub(crate) mod relay_authority;
pub mod relay_issuer;
pub mod secure_temp_dir;
mod startup;
use crate::auth::{AuthGate, Authorized, Op, Session};
pub use process::*;
pub(crate) use startup::{Phase, Startup};
use uuid::Uuid;
pub struct Host<'a> {
    pub(crate) startup: Option<&'a Startup>,
    gate: &'a AuthGate,
    session: &'a Session,
}
impl<'a> Host<'a> {
    pub fn new(gate: &'a AuthGate, session: &'a Session) -> Self {
        Self {
            gate,
            session,
            startup: None,
        }
    }
}
pub type Permit = Authorized<Uuid, Op>;
mod guide;
pub use guide::*;
mod secrets;
pub(crate) mod w3_power;
pub use secrets::*;

// Exercise the authenticated host path with a mock service only in the library
// test binary. The public integration binary has no mock grant field or resolver.
#[cfg(all(test, target_os = "macos"))]
mod relay_contract {
    use crate as hex_daemon;
    include!("../../tests/ade_p0_inference_relay.rs");

    mod tier1 {
        use crate as hex_daemon;
        include!("../../tests/ade_p0_tier1_grant_wire.rs");
        tier1!(host);
    }

    impl ServiceGrant {
        pub(crate) fn offline_plan(
            &self,
            probe: std::sync::Weak<super::probe_cache::Live>,
        ) -> Option<super::relay_issuer::RelayPlan> {
            let addr = self.fixture?;
            if self.service_backend != "enrolled"
                || self.endpoint != "https://approved.invalid/v1/responses"
                || !self.target.protocol.supports_relay(
                    Api::OpenAiResponses,
                    &self.endpoint,
                    &self.model,
                )
            {
                return None;
            }
            Some(super::relay_issuer::RelayPlan {
                stamp: "fixture".into(),
                model: self.model.clone(),
                current: Arc::new(move || probe.upgrade().is_some_and(|v| v.current())),
                bind: Box::new(move |scope| Relay::loopback(Api::OpenAiResponses, addr, scope)),
                reached: Arc::default(),
                started: AtomicBool::new(false),
            })
        }
    }

    fn granted_roundtrip(case: HostCase) -> Test {
        host_roundtrip(case, |target, addr| {
            Some(ServiceGrant {
                target: target.clone(),
                service_backend: "enrolled".into(),
                endpoint: "https://approved.invalid/v1/responses".into(),
                model: "m".into(),
                expires: Instant::now() + Duration::from_secs(20),
                revoked: TurnCancel::default(),
                fixture: Some(addr),
            })
        })
    }

    #[test]
    fn explicit_service_grant_delivers_one_inference() -> Test {
        granted_roundtrip(HostCase::Reply)
    }

    #[test]
    fn cancel_turn_stops_inflight_host_relay_before_shutdown() -> Test {
        granted_roundtrip(HostCase::Cancel)
    }
}
