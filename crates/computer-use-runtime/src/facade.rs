//! One stdio connection to one host-selected Session. No desktop, target
//! discovery, policy file, or native backend is opened by the transport.
use super::{
    approval::{Decision, Pending},
    Controller, Dispatch, Error, Host, PendingMutation, PendingWait, Phase, Scope, Session,
    TargetProbe,
};
use computer_use_contract::{
    lifecycle::{Lifecycle, Tool},
    Computer, NoRuntime, Reply,
};
use computer_use_worker::lane::{ActionAbi, Completion};
use serde_json::{json, Value};
use std::sync::Arc;

/// Only the embedder receives these callbacks. An owner decision still has
/// to pass Session::submit_approval on the authenticated host side.
pub trait HostEvents {
    fn bound(&mut self, controller: Controller);
    fn requested(&mut self, pending: Pending);
    fn disconnected(&mut self, outcome: Disconnect);
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disconnect {
    Idle,
    PossiblyDispatched,
}

#[derive(Clone, Copy)]
enum Status {
    Done,
    Pending,
    NeedsUser,
    Paused,
    Cancelled,
    Unsupported,
    Denied,
    Stale,
    Session,
    Unknown,
}
impl Status {
    fn metadata(self, id: &Value) -> Value {
        let (status, dispatch, error, next) = match self {
            Self::Done => ("completed", "confirmed", None, "none"),
            Self::Pending => ("in_progress", "dispatched", None, "poll"),
            Self::NeedsUser => (
                "needs_user",
                "not_executed",
                Some("approval_required"),
                "await_user",
            ),
            Self::Paused => ("paused", "not_executed", Some("paused"), "await_user"),
            Self::Cancelled => ("cancelled", "not_executed", Some("cancelled"), "reobserve"),
            Self::Unsupported => ("failed", "not_executed", Some("unsupported"), "none"),
            Self::Denied => (
                "failed",
                "not_executed",
                Some("permission_denied"),
                "reobserve",
            ),
            Self::Stale => (
                "failed",
                "not_executed",
                Some("stale_observation"),
                "reobserve",
            ),
            Self::Session => ("failed", "not_executed", Some("stale_session"), "none"),
            Self::Unknown => (
                "unknown",
                "possibly_dispatched",
                Some("outcome_unknown"),
                "reobserve",
            ),
        };
        json!({"protocol_version":1,"session_id":id,"status":status,"dispatch":dispatch,"error_code":error,"outcome_unknown":matches!(self,Self::Unknown),"next_step":next})
    }
}
fn failure(e: Error) -> Status {
    match e {
        Error::NeedsUser | Error::InvalidTransition(Phase::WaitingAppApproval) => Status::NeedsUser,
        Error::Busy | Error::Paused => Status::Paused,
        Error::Unauthorized | Error::Closed | Error::InvalidBinding => Status::Session,
        Error::StaleObservation | Error::TargetUnavailable => Status::Stale,
        Error::OutcomeUnknown(_) => Status::Unknown,
        Error::NotExecuted | Error::InvalidRequest => Status::Denied,
        _ => Status::Unsupported,
    }
}
fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::New => "new",
        Phase::WaitingHost => "waiting_host",
        Phase::WaitingAppApproval => "waiting_app_approval",
        Phase::Ready => "ready",
        Phase::Acting => "acting",
        Phase::Paused => "paused",
        Phase::Cancelling => "cancelling",
        Phase::Ended => "ended",
        Phase::Failed => "failed",
    }
}
fn decision_name(decision: Decision) -> &'static str {
    match decision {
        Decision::Deny => "deny",
        Decision::AllowOnce => "allow_once",
        Decision::AllowSession => "allow_session",
        Decision::AlwaysAllowApp => "always_allow_app",
    }
}

#[derive(Default)]
struct RpcWindow {
    current: std::sync::Mutex<Option<Arc<Rpc>>>,
}
struct Rpc {
    id: Value,
    session: Value,
    state: std::sync::atomic::AtomicU8,
}
impl RpcWindow {
    fn cancelled(&self) -> bool {
        self.current
            .lock()
            .map(|v| {
                v.as_ref()
                    .is_some_and(|rpc| rpc.state.load(std::sync::atomic::Ordering::SeqCst) == 1)
            })
            .unwrap_or(true)
    }
    fn finish(&self) -> bool {
        self.current
            .lock()
            .map(|v| {
                v.as_ref()
                    .is_some_and(|rpc| rpc.state.swap(2, std::sync::atomic::Ordering::SeqCst) == 1)
            })
            .unwrap_or(true)
    }
}
enum Active {
    Mutation(Box<PendingMutation>),
    Wait(Box<PendingWait>),
}

struct Facade<B: ActionAbi<Request = Dispatch>, P: TargetProbe, E: HostEvents> {
    session: Arc<Session<B, P>>,
    host: Arc<Host>,
    events: E,
    controller: Option<Controller>,
    rpc: Arc<RpcWindow>,
    carrier: super::Carrier,
    active: Option<Active>,
    ending: bool,
    disconnected: bool,
    last: Option<Status>,
}
impl<B: ActionAbi<Request = Dispatch>, P: TargetProbe, E: HostEvents> Facade<B, P, E> {
    fn new(
        session: Arc<Session<B, P>>,
        host: Arc<Host>,
        events: E,
        carrier: super::Carrier,
        rpc: Arc<RpcWindow>,
    ) -> Self {
        Self {
            session,
            host,
            events,
            carrier,
            rpc,
            controller: None,
            active: None,
            ending: false,
            disconnected: false,
            last: None,
        }
    }
    fn bind(&mut self, c: Controller) -> Result<(), Error> {
        c.0.carrier
            .set(self.carrier.clone())
            .map_err(|_| Error::InvalidBinding)?;
        self.controller = Some(c.clone());
        c.admitted()?;
        self.events.bound(c);
        Ok(())
    }
    fn bound(&self, id: &Value) -> Result<Controller, Error> {
        if self.disconnected || id.as_str() != Some(self.session.id()) {
            return Err(Error::Unauthorized);
        }
        self.controller.clone().ok_or(Error::Unauthorized)
    }
    fn approval(
        &mut self,
        c: &Controller,
        request: &Value,
        attempting: bool,
    ) -> Result<Option<Value>, Error> {
        let pending = if attempting {
            self.session.prepare_action(c, request)?
        } else {
            self.session.request_approval(c, request)?
        };
        let Some(pending) = pending else {
            return Ok(None);
        };
        let mut reply = Status::NeedsUser.metadata(&request["session_id"]);
        reply["approval_id"] = json!(pending.id);
        self.events.requested(pending);
        Ok(Some(reply))
    }
    fn action(&mut self, args: &Value) -> Result<Reply, Error> {
        let id = &args["session_id"];
        let c = self.bound(id)?;
        if self.active.is_some() {
            if let Some(id) = args["observation_id"].as_str() {
                self.session.discard_observation(&c, id)?;
            } else {
                self.session.status(&c)?;
            }
            return Err(Error::Busy);
        }
        self.session.status(&c)?;
        if let Some(metadata) = self.approval(&c, args, true)? {
            return Ok(Reply {
                metadata,
                png: None,
            });
        }
        let mut png = None;
        let metadata = match args["action"]["type"].as_str() {
            Some("screenshot") => {
                let (obs, image) = self.session.observe_image(&c)?;
                let mut meta = Status::Done.metadata(id);
                meta["observation_id"] = json!(obs.id);
                meta["target_generation"] = json!(obs.target.generation);
                meta["controller_id"] = json!(obs.controller_id);
                meta["target"] = json!({"kind":match obs.target.id.scope {Scope::Window=>"window",Scope::IsolatedTab{..}=>"tab"},
                    "width":obs.target.geometry.pixel_width,"height":obs.target.geometry.pixel_height});
                png = Some(image);
                meta
            }
            Some("wait") => {
                self.active = Some(Active::Wait(Box::new(self.session.begin_wait(&c, args)?)));
                Status::Pending.metadata(id)
            }
            _ => {
                self.active = Some(Active::Mutation(Box::new(
                    self.session.begin_mutation(&c, args)?,
                )));
                Status::Pending.metadata(id)
            }
        };
        self.last = None;
        Ok(Reply { metadata, png })
    }
    fn phase(&self, c: &Controller) -> Result<Phase, Error> {
        if self.ending {
            // End revoked this controller. Only its terminal drain remains;
            // C03 forbids reuse or restore of an ending session.
            self.session.host_status(&self.host)
        } else {
            self.session.status(c)
        }
    }
    fn status(&mut self, c: &Controller, phase: Phase) -> Result<Status, Error> {
        let Some(active) = &self.active else {
            return Ok(self.last.unwrap_or(match phase {
                Phase::WaitingAppApproval => Status::NeedsUser,
                Phase::Paused => Status::Paused,
                _ => Status::Done,
            }));
        };
        if self.rpc.cancelled() {
            return Ok(match active {
                Active::Mutation(_) => Status::Unknown,
                Active::Wait(_) => Status::Cancelled,
            });
        }
        let result = match active {
            Active::Wait(wait) => self
                .session
                .poll_wait(c, wait)
                .map(|done| done.then_some(Completion::Returned)),
            Active::Mutation(_) if self.ending => self.session.drain(&self.host),
            Active::Mutation(pending) => self.session.poll_verified(c, pending),
        };
        // Cancelling a status RPC interrupts that query. A separate,
        // authenticated session stop owns cancellation of the pending wait.
        if matches!(active, Active::Wait(_)) && self.rpc.cancelled() {
            return Ok(Status::Cancelled);
        }
        let settled = match result {
            Ok(None) => {
                return Ok(if phase == Phase::Cancelling {
                    Status::Unknown
                } else {
                    Status::Pending
                })
            }
            Ok(Some(Completion::CancelledBeforeDispatch)) => Status::Cancelled,
            Ok(Some(Completion::Returned)) => Status::Done,
            Ok(Some(Completion::Failed)) => Status::Unknown,
            Err(Error::Busy) if matches!(active, Active::Mutation(_)) => {
                return Ok(Status::Unknown)
            }
            Err(Error::Busy) => return Err(Error::Busy),
            Err(error) => {
                if matches!(active, Active::Mutation(_)) {
                    Status::Unknown
                } else {
                    failure(error)
                }
            }
        };
        self.active = None;
        self.last = Some(settled);
        Ok(settled)
    }
    fn control(&mut self, tool: Tool, args: &Value) -> Result<Value, Error> {
        if self.disconnected {
            return Err(Error::Unauthorized);
        }
        let id = json!(self.session.id());
        if tool == Tool::Start {
            if self.controller.is_some() {
                return Err(Error::Busy);
            }
            let c = self.session.start_bound(&self.host)?;
            self.bind(c)?;
            let mut out = Status::NeedsUser.metadata(&id);
            out["phase"] = json!("waiting_app_approval");
            return Ok(out);
        }
        let c = self.bound(&args["session_id"])?;
        let phase = match self.phase(&c) {
            Ok(p) => p,
            Err(_)
                if tool == Tool::Status
                    && (matches!(self.active, Some(Active::Mutation(_)))
                        || matches!(self.last, Some(Status::Unknown))) =>
            {
                // A lost binding cannot turn this carrier's already issued operation
                // into a pre-dispatch refusal or expose a replacement binding's state.
                return Ok(Status::Unknown.metadata(&id));
            }
            Err(e) => return Err(e),
        };
        if self.ending && tool != Tool::Status {
            return Err(Error::Closed);
        }
        let mut status = Status::Done;
        match tool {
            Tool::Start => unreachable!(),
            Tool::Takeover => status = Status::Denied,
            Tool::Status => status = self.status(&c, phase)?,
            Tool::Approval => {
                if let Some(request) = args.get("request") {
                    if let Some(reply) = self.approval(&c, request, false)? {
                        return Ok(reply);
                    }
                } else {
                    let choice = self.session.approval_status(
                        &c,
                        args["approval_id"].as_str().ok_or(Error::InvalidRequest)?,
                    )?;
                    let mut out = match choice {
                        None => Status::NeedsUser,
                        Some(Decision::Deny) => Status::Denied,
                        _ => Status::Done,
                    }
                    .metadata(&id);
                    out["approval_id"] = args["approval_id"].clone();
                    if let Some(choice) = choice {
                        out["decision"] = json!(decision_name(choice));
                    }
                    return Ok(out);
                }
            }
            Tool::Resume => {
                let fresh = self.session.resume(&c)?;
                self.bind(fresh)?;
                self.last = None;
                status = Status::NeedsUser;
            }
            Tool::Pause | Tool::Cancel | Tool::End | Tool::Revoke => {
                match tool {
                    Tool::Pause => self.session.pause(&c)?,
                    Tool::Cancel => self.session.cancel_current(&c)?,
                    Tool::End => {
                        self.session.close(&c)?;
                        self.ending = true;
                    }
                    Tool::Revoke => self.session.revoke_own_app(&c)?,
                    _ => unreachable!(),
                }
                status = match &self.active {
                    Some(Active::Mutation(_)) => Status::Unknown,
                    Some(Active::Wait(_)) => {
                        self.active = None;
                        Status::Cancelled
                    }
                    None if matches!(self.last, Some(Status::Unknown)) => Status::Unknown,
                    None => match tool {
                        Tool::Pause => Status::Paused,
                        Tool::Cancel => Status::Cancelled,
                        Tool::Revoke => Status::NeedsUser,
                        _ => Status::Done,
                    },
                };
                self.last = Some(status);
            }
        }
        let mut out = status.metadata(&id);
        let now = self
            .controller
            .as_ref()
            .and_then(|bound| self.phase(bound).ok());
        if let Some(current) = now {
            out["phase"] = json!(phase_name(current));
        } else if matches!(status, Status::Unknown) {
            out["phase"] = json!(phase_name(phase));
        }
        Ok(out)
    }
    fn close_connection(&mut self) {
        if self.disconnected {
            return;
        }
        self.disconnected = true;
        let mut unknown = matches!(&self.active, Some(Active::Mutation(_)))
            || matches!(self.last, Some(Status::Unknown));
        if let Some(c) = &self.controller {
            let result = self.session.connection_disconnected(c);
            unknown |= matches!(result, Err(Error::OutcomeUnknown(_)));
        }
        self.events.disconnected(if unknown {
            Disconnect::PossiblyDispatched
        } else {
            Disconnect::Idle
        });
    }
}
impl<B: ActionAbi<Request = Dispatch>, P: TargetProbe, E: HostEvents> Drop for Facade<B, P, E> {
    fn drop(&mut self) {
        self.close_connection();
    }
}
impl<B: ActionAbi<Request = Dispatch>, P: TargetProbe, E: HostEvents> Computer for Facade<B, P, E> {
    fn call(&mut self, args: &Value) -> Reply {
        let prior = self.active.is_some();
        let matches = self.bound(&args["session_id"]).is_ok();
        let result = if self.rpc.cancelled() {
            Err(Error::NotExecuted)
        } else {
            self.action(args)
        };
        if self.rpc.finish() && matches {
            if prior {
                // This queued call never owned the pending operation. Spend
                // only its named observation and leave that operation running.
                let c = self.controller.as_ref().expect("bound carrier");
                let checked = match args["observation_id"].as_str() {
                    Some(id) => self.session.discard_observation(c, id),
                    None => self.session.status(c).map(|_| ()),
                };
                let status = checked.map_or_else(failure, |()| Status::Cancelled);
                return Reply {
                    metadata: status.metadata(&args["session_id"]),
                    png: None,
                };
            }
            // C05: once the final guard ran, cancellation is not evidence of
            // non-dispatch. Keep the opaque operation for status and drain.
            if let Some(c) = &self.controller {
                let _ = self.session.cancel_current(c);
            }
            let possible = matches!(self.active, Some(Active::Mutation(_)))
                || matches!(result, Err(Error::OutcomeUnknown(_)));
            if matches!(self.active, Some(Active::Wait(_))) {
                self.active = None;
            }
            let status = if possible {
                Status::Unknown
            } else {
                Status::Cancelled
            };
            self.last = Some(status);
            return Reply {
                metadata: status.metadata(&args["session_id"]),
                png: None,
            };
        }
        result.unwrap_or_else(|e| {
            let status = failure(e);
            if matches!(status, Status::Unknown) {
                self.last = Some(status);
            }
            Reply {
                metadata: status.metadata(&args["session_id"]),
                png: None,
            }
        })
    }
}
impl<B: ActionAbi<Request = Dispatch>, P: TargetProbe, E: HostEvents> Lifecycle
    for Facade<B, P, E>
{
    fn disconnected(&mut self) {
        self.close_connection();
    }
    fn lifecycle(&mut self, tool: Tool, args: &Value) -> Value {
        let own_status = tool == Tool::Status && self.bound(&args["session_id"]).is_ok();
        let issued = matches!(self.active, Some(Active::Mutation(_)))
            || matches!(self.last, Some(Status::Unknown));
        let reply = self
            .control(tool, args)
            .unwrap_or_else(|e| failure(e).metadata(&args["session_id"]));
        if own_status && self.rpc.finish() {
            let status = if issued {
                Status::Unknown
            } else {
                Status::Cancelled
            };
            self.last = Some(status);
            return status.metadata(&args["session_id"]);
        }
        reply
    }
}
/// The shipping executable has no authority source, worker discovery, test
/// flags or configuration-driven fallback (ADR 0101).
pub struct Unconfigured;
impl Computer for Unconfigured {
    fn call(&mut self, args: &Value) -> Reply {
        NoRuntime.call(args)
    }
}
impl Lifecycle for Unconfigured {
    fn lifecycle(&mut self, tool: Tool, args: &Value) -> Value {
        match tool {
            Tool::Start | Tool::Approval => Status::NeedsUser,
            Tool::Takeover => Status::Denied,
            _ => Status::Session,
        }
        .metadata(&args["session_id"])
    }
}

#[cfg(unix)]
mod stdio;
#[cfg(unix)]
pub use stdio::{serve_session, BindingMode};
