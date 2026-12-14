#![forbid(unsafe_code)]
//! One event-driven session per host-reserved attempt. No process, clock, storage
//! or credential access. Drive on the host's ordered lane, including timer ticks.
mod draft;
mod fault;
mod stream;
mod wire;
pub use draft::*;
pub use fault::*;
use hex_core::{AttemptEpoch, BotId, SecretHandle, SessionId, TurnId};
use serde_json::Value;
pub use stream::*;
pub use wire::*;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TurnDispatch {
    pub session_id: SessionId,
    pub bot_id: BotId,
    pub turn_id: TurnId,
    pub epoch: AttemptEpoch,
    pub slot: u64,
    pub attempt: u64,
    pub request: u64,
    pub membership_revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RunRef(pub u64);
pub struct OpenSpec {
    pub fence: TurnDispatch,
    pub run: RunRef,
    pub credential_ref: Option<SecretHandle>,
    pub deadline_ms: u64,
    pub ready: bool,
    pub prompt: HandoffCapsule,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Auth {
    SignedOut,
    Unknown,
    Configured,
    Authenticated,
    Expired,
    NotRequired,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Ready {
    Ready,
    NotReady,
    Unknown,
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
    Timeout,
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
    Citation(String),
    ToolObserved(String),
    WriteUnknown(u64),
    ReceiptConfirmed(u64),
    Intent {
        call: String,
        name: String,
        args: Value,
    },
    Usage {
        input: Option<u64>,
        output: Option<u64>,
    },
    ContextUsed(u64),
    Terminal(Stop),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Live,
    Reconcile,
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
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Mode {
    HostMediated,
    Opaque,
    EnforcedReadOnly,
}
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Cleanup {
    Confirmed,
    Partial,
    Unknown,
}
pub fn needs_reconciliation(mode: Mode, cleanup: Cleanup, unknown_write: bool) -> bool {
    unknown_write
        || mode == Mode::Opaque
        || (cleanup != Cleanup::Confirmed && mode != Mode::EnforcedReadOnly)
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

pub struct ActionIntent {
    pub action_ref: u64,
    pub tool: String,
    pub args: Value,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Receipt {
    New,
    Committed(u64),
    Dispatching,
    Uncertain,
    ProvenNotApplied,
}
/// Host-minted single-use permit reference. Host must atomically validate binding,
/// parameters, TTL, permission version, fence and pending ledger at consumption.
pub struct ApprovedAction {
    fence: TurnDispatch,
    action: ActionIntent,
    permit: u64,
}
impl ApprovedAction {
    pub fn consume(self) -> (TurnDispatch, ActionIntent, u64) {
        (self.fence, self.action, self.permit)
    }
}
pub trait AgentHostPort: ResourcePort {
    /// Atomically consume a pre-reserved start. One attempt per (lane, slot),
    /// including failed starts. Only bounded same-attempt transport retries
    /// may use another request ID. Never clear the reservation on cancellation.
    fn claim_start(&mut self, fence: &TurnDispatch, run: RunRef) -> Result<()>;
    /// Only the platform-resolved workspace for this already authorized run.
    fn workspace(&self, run: RunRef) -> Result<String>;
    /// Includes membership revision, tombstone and unknown-write checks.
    fn current(&self, fence: &TurnDispatch) -> bool;
    /// Recheck run binding and fence atomically at send. Cancel targets only the old run.
    fn send(
        &mut self,
        run: RunRef,
        fence: &TurnDispatch,
        credential: Option<&SecretHandle>,
        io: Outbound,
    ) -> Result<()>;
    /// Reject stale frames at commit. Reconcile only known costs and existing action refs.
    fn emit(&mut self, event: Event) -> Result<()>;
    fn decide(&mut self, fence: &TurnDispatch, intent: &ActionIntent) -> Result<u64>;
    fn execute(&mut self, permit: ApprovedAction) -> Result<Receipt>;
    /// Resolve stable task/action slot, reject target or argument conflicts.
    fn lookup(&self, fence: &TurnDispatch, intent: &ActionIntent) -> Result<Receipt>;
    /// Read-only registered probe, never a model-supplied command.
    fn reconcile(&mut self, fence: &TurnDispatch, action_ref: u64) -> Result<Receipt>;
}
/// Only for host-mediated calls after schema validation and mapping to a stable slot.
/// Platform-owned tool notifications never enter this path.
pub fn execute_once(
    host: &mut dyn AgentHostPort,
    fence: &TurnDispatch,
    action: ActionIntent,
) -> Result<u64> {
    let mut state = host.lookup(fence, &action)?;
    if matches!(state, Receipt::Dispatching | Receipt::Uncertain) {
        state = host
            .reconcile(fence, action.action_ref)
            .map_err(|_| AgentError::UnknownWrite)?;
        if !matches!(state, Receipt::Committed(_) | Receipt::ProvenNotApplied) {
            return Err(AgentError::UnknownWrite);
        }
    }
    if let Receipt::Committed(id) = state {
        return Ok(id);
    }
    if !host.current(fence) || !action.args.is_object() {
        return Err(AgentError::Denied);
    }
    let permit = host.decide(fence, &action)?;
    if !host.current(fence) {
        return Err(AgentError::Stale);
    }
    match host.execute(ApprovedAction {
        fence: fence.clone(),
        action,
        permit,
    }) {
        Ok(Receipt::Committed(id)) => Ok(id),
        Err(e @ (AgentError::Denied | AgentError::Stale | AgentError::Conflict)) => Err(e),
        _ => Err(AgentError::UnknownWrite),
    }
}

pub trait AgentBackend: Send + Sync {
    fn mode(&self) -> Mode;
    fn open(&self, spec: OpenSpec, host: &mut dyn AgentHostPort) -> Result<Session>;
}
pub use AgentBackend as AgentDriver;

impl std::fmt::Display for AgentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AgentError {}
