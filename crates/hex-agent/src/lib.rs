#![forbid(unsafe_code)]
//! One event-driven session per host-reserved attempt. See live for bounded I/O.
mod attachments;
pub mod cli_selection;
pub use attachments::{Attachment, AuthorizedAttachments};
mod draft;
mod fake;
mod fault;
mod harness;
pub use harness::*;
pub mod live;
mod prompt;
pub use prompt::*;
pub mod prompt_projector;
pub use prompt_projector::*;
mod prompt_rounds;
pub use prompt_rounds::*;
mod provider_catalog;
mod round_capture;
pub use provider_catalog::prior::*;
pub mod provider_loopback;
pub mod provider_presets;
pub mod provider_url;
mod runtime;
pub use runtime::*;
mod schema;
mod stream;
mod wire;
pub use draft::*;
pub use fault::*;
pub use hex_core::{
    ACP_STEER_GRACE_MS, AgentBackend, AuthAxis as Auth, EffectReceipt, ExecutionMode as Mode,
    HandoffCapsule, RunRef, SessionReadyAxis as Ready, SteerCapability, UsageEventOrigin as Origin,
};
use hex_core::{
    ActionKey, AttemptId, BackendId, BackendTransport, FencingToken, LogicalTime, MemberVersion,
    PlatformHandleVerifier, RequestId, SecretHandle, SecretRedactor,
};
use serde_json::Value;
pub use stream::*;
pub use wire::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TurnDispatch {
    pub token: FencingToken,
    pub backend_id: BackendId,
    pub slot: usize,
    pub attempt: AttemptId,
    pub request: RequestId,
    pub membership_revision: MemberVersion,
}
/// Opaque platform capabilities cannot be formatted or serialized.
/// ```compile_fail,E0277
/// fn persist<T: serde::Serialize>() {}
/// persist::<hex_core::SecretHandle>();
/// ```
/// ```compile_fail,E0277
/// fn log<T: std::fmt::Debug>() {}
/// log::<hex_agent::OpenSpec>();
/// ```
/// ```compile_fail,E0277
/// fn print_handle<T: std::fmt::Display>() {}
/// print_handle::<hex_agent::OpenSpec>();
/// ```
/// ```compile_fail,E0277
/// fn persist<T: serde::Serialize>() {}
/// persist::<hex_agent::OpenSpec>();
/// ```
pub struct OpenSpec {
    pub fence: TurnDispatch,
    pub run: RunRef,
    pub credential_ref: Option<SecretHandle>,
    pub deadline_ms: u64,
    pub backend: AgentBackend,
    pub prompt: HandoffCapsule,
}
impl OpenSpec {
    fn verify(&self, host: &dyn AgentHostPort) -> Result<()> {
        let verifier = host.verifier();
        verifier
            .verify_run_ref(&self.run)
            .map_err(|_| AgentError::Denied)?;
        if let Some(handle) = &self.credential_ref {
            verifier
                .verify_secret_handle(handle)
                .map_err(|_| AgentError::Denied)?;
        }
        let m = &self.prompt.manifest;
        let f = self.fence.token;
        if self.backend.id != self.fence.backend_id
            || self.run.host_id() != &self.backend.host_id
            || m.session_id != f.session_id
            || m.bot_id != f.bot_id
            || m.turn_id != f.turn_id
            || (m.source_epoch != f.epoch && m.source_epoch.next() != Some(f.epoch))
            || self.prompt.identity_header.bot_id != f.bot_id
            || !host.current(&self.fence)
        {
            return Err(AgentError::Denied);
        }
        if host.now().as_u64() >= self.deadline_ms {
            return Err(AgentError::Timeout);
        }
        Ok(())
    }
}
pub fn readiness(auth: Auth, session_verified: bool) -> Ready {
    match auth {
        Auth::Expired | Auth::SignedOut => Ready::NotReady,
        Auth::Authenticated | Auth::NotRequired if session_verified => Ready::Ready,
        _ => Ready::Unknown,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentError {
    Unavailable,
    Stale,
    InvalidFrame,
    TooLarge,
    Incompatible,
    UnsupportedAttachment,
    Timeout,
    AuthExpired,
    Denied,
    UnknownWrite,
    Conflict,
    Budget,
}
pub type Result<T> = std::result::Result<T, AgentError>;
pub struct ScopedRead {
    pub resource_ref: u64,
    pub revision: u64,
    pub max_bytes: u32,
}
pub trait ResourcePort {
    /// Resolve the complete authorized set for this exact reservation and destination.
    /// Deny stale, unauthorized, missing or partial sets. Default hosts have no attachments.
    fn attachments(&mut self, _: &TurnDispatch, _model: &str) -> Result<AuthorizedAttachments> {
        Ok(AuthorizedAttachments::default())
    }
    /// Validate resolved workspace, revision and byte limit before returning redacted content.
    fn read(&mut self, fence: &TurnDispatch, read: ScopedRead) -> Result<String>;
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Completed,
    Cancelled,
    Truncated,
    Refused,
    TurnLimit,
    Interrupted,
    Unverified,
    Failed(Fault),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Delta(String, String),
    Snapshot(String, String),
    /// Provider-visible summary or thinking only. Never append to answer text.
    ThinkingDelta(String),
    /// Display progress only. Not a tool intent or authorization.
    ToolArgumentsDelta {
        call: String,
        fragment: String,
    },
    Citation(String),
    ToolObserved(String),
    ToolRichEvent(Box<ToolRichEvent>),
    WriteUnknown(ActionKey),
    ReceiptConfirmed(ActionKey, EffectReceipt),
    Intent {
        call: String,
        name: String,
        args: Value,
    },
    Usage {
        counts: hex_core::TokenCounts,
        basis: hex_core::CounterBasis,
        source: hex_core::MeasurementSource,
    },
    Quota(hex_core::QuotaSnapshot),
    ContextUsed(u64),
    Terminal(Stop),
}
pub struct Event {
    pub fence: TurnDispatch,
    pub seq: u64,
    pub origin: Origin,
    pub payload: Payload,
}
pub enum Outbound {
    Rpc(Vec<u8>),
    Cli { profile: CliVersion, stdin: String },
    Http(HttpRequest),
    Cancel,
}
pub fn read_scoped(
    host: &mut dyn AgentHostPort,
    fence: &TurnDispatch,
    read: ScopedRead,
) -> Result<String> {
    let limit = read.max_bytes as usize;
    if !host.current(fence) || limit == 0 || limit > FRAME {
        return Err(AgentError::Denied);
    }
    let text = host.read(fence, read)?;
    if text.len() > limit {
        return Err(AgentError::TooLarge);
    }
    if !host.current(fence) {
        return Err(AgentError::Stale);
    }
    Ok(text)
}

pub trait AgentHostPort: ResourcePort {
    fn verifier(&self) -> &PlatformHandleVerifier;
    fn redactor(&self) -> &SecretRedactor;
    fn now(&self) -> LogicalTime;
    /// Atomically consume a pre-reserved start. One attempt per (lane, slot),
    /// including failed starts. Only bounded same-attempt transport retries
    /// may use another request ID. Never clear the reservation on cancellation.
    /// Check capsule policy, visibility, watermark, budget, backend binding and
    /// exact platform run/credential reservation in the same transaction.
    fn claim_start(&mut self, spec: &OpenSpec) -> Result<()>;
    /// Only the platform-resolved workspace for this already authorized run.
    fn workspace(&self, run: &RunRef) -> Result<String>;
    /// Includes membership revision, tombstone and unknown-write checks.
    fn current(&self, fence: &TurnDispatch) -> bool;
    /// Recheck run binding and fence atomically at send. Cancel targets only the old run.
    fn send(
        &mut self,
        run: &RunRef,
        fence: &TurnDispatch,
        credential: Option<&SecretHandle>,
        io: Outbound,
    ) -> Result<()>;
    /// Reject stale frames at commit. Reconcile only known costs and existing action refs.
    fn emit(&mut self, event: Event) -> Result<()>;
}

pub trait AgentDriver: Send + Sync {
    fn model(&self) -> Option<&str> {
        None
    }
    fn mode(&self) -> Mode;
    fn open(&self, spec: OpenSpec, host: &mut dyn AgentHostPort) -> Result<Session>;
}

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AgentError {}
