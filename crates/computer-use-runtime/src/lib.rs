//! Host-bound Computer Use sessions (C03).
//!
//! The embedding host creates one session per owner, host generation and
//! target. It retains the opaque [Host] key, starts the session, and binds a
//! [Controller] to the connection. Host readiness, observation and mutation
//! are distinct operations. A controller cannot issue readiness or undo a
//! host takeover. The C05 carrier binds one controller to its local pipes.
//!
//! A matching observation is consumed before a mutation can reach the C02
//! lane. Keep polling a started operation through cancellation. On connection
//! replacement, report EOF with the original controller; worker loss retires
//! the entire session. A failed session can be closed, never replayed.
//!
//! The injected probe and ABI methods must return bounded receipts and must
//! not re-enter this session synchronously. Stops fence new dispatch before
//! waiting for a current callback. The adapter checks [Dispatch::is_current]
//! for advisory checks and uses [Dispatch::commit_if_current] at its commit point. The supplied regression backend is entirely synthetic.
pub mod approval;
pub mod facade;
mod target;
pub use target::{Dispatch, Geometry, Observation, Owner, Scope, Target, TargetId, TargetProbe};

use computer_use_worker::lane::{
    ActionAbi, Completion, Error as LaneError, Lane, Operation, Uncertain,
};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Host-selected observation lifetime must be positive and at most this long.
pub const MAX_OBSERVATION_AGE: Duration = Duration::from_secs(30);

static INPUT: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    jsonschema::validator_for(&computer_use_contract::TOOL["inputSchema"]).expect("C01 v1 schema")
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    New,
    WaitingHost,
    WaitingAppApproval,
    Ready,
    Acting,
    Paused,
    Cancelling,
    Ended,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidBinding,
    NeedsUser,
    InvalidTransition(Phase),
    Unauthorized,
    Busy,
    Paused,
    InvalidRequest,
    StaleObservation,
    TargetUnavailable,
    NotExecuted,
    UnknownOperation,
    OutcomeUnknown(Uncertain),
    Closed,
}

#[derive(Debug)]
pub struct Host(Arc<()>);

/// Unserializable connection capability. The visible ID is just a correlation label.
#[derive(Clone, Debug)]
pub struct Controller(Arc<Binding>);

#[derive(Debug)]
struct Binding {
    id: String,
    valid: AtomicBool,
    stopping: AtomicUsize,
    host_stops: Arc<AtomicUsize>,
    carrier: std::sync::OnceLock<Carrier>,
}

#[derive(Clone)]
pub(crate) struct Carrier(Arc<dyn Fn() -> bool + Send + Sync>);
impl std::fmt::Debug for Carrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("private carrier")
    }
}
// C03 review: a stop event used to disappear on try_lock(Busy) while an
// adapter was probing. Register intent before waiting. A count covers
// overlapping stops; a late connection stop fences only its original binding.
struct StopIntent<'a>(&'a AtomicUsize);
impl<'a> StopIntent<'a> {
    fn register(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}
impl Drop for StopIntent<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Controller {
    pub fn id(&self) -> &str {
        &self.0.id
    }
    /// A private host can stop waiting on a superseded prompt without the
    /// session lock. Every action still performs full target and policy checks.
    pub fn is_live(&self) -> bool {
        self.admitted().is_ok()
    }
    fn admitted(&self) -> Result<(), Error> {
        if !self.0.valid.load(Ordering::SeqCst)
            || self.0.carrier.get().is_some_and(|carrier| !(carrier.0)())
        {
            return Err(Error::Unauthorized);
        }
        if self.0.stopping.load(Ordering::SeqCst) != 0
            || self.0.host_stops.load(Ordering::SeqCst) != 0
        {
            return Err(Error::Paused);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterDrain {
    Ready,
    WaitingAppApproval,
    Paused,
    Ended,
}

struct HostActivity {
    host: Arc<dyn approval::Authority>,
    reservation: approval::Reservation,
    op: Option<approval::HostOperation>,
}
impl HostActivity {
    fn finish(&self, receipt: approval::DrainReceipt) -> Option<approval::DrainReceipt> {
        self.host
            .drained(&self.reservation, self.op.as_ref(), receipt)
    }
}

/// Locally owned execution context supplied by the trusted supervisor before binding.
/// EOF, a backend flag or a numeric process identifier cannot prove quiescence.
pub enum OwnedWorker {
    Process(std::process::Child),
    Thread(std::thread::JoinHandle<()>),
}
struct Supervisor {
    // None after a verified exit. Keep that proof if host retirement needs a retry.
    worker: Option<OwnedWorker>,
}
impl Supervisor {
    fn reap(&mut self) -> Result<(), Error> {
        let Some(worker) = self.worker.as_mut() else {
            return Ok(());
        };
        let done = match worker {
            OwnedWorker::Process(child) => child
                .try_wait()
                .map_err(|_| Error::OutcomeUnknown(Uncertain::LostWorker))?
                .is_some(),
            OwnedWorker::Thread(thread) => thread.is_finished(),
        };
        if !done {
            return Err(Error::Busy);
        }
        if let Some(OwnedWorker::Thread(thread)) = self.worker.take() {
            let _ = thread.join();
        }
        Ok(())
    }
}
struct Core<B, P> {
    phase: Phase,
    controller: Option<Controller>,
    observation: Option<Observation>,
    active: Option<Operation>,
    host_activity: Option<HostActivity>,
    supervised_worker: Option<Supervisor>,
    after_drain: AfterDrain,
    lane: Lane<B>,
    probe: P,
    approval: approval::Gate,
}

/// Bound proof for polling the actual mutation and verifying its effect.
pub struct PendingMutation {
    operation: Operation,
    dispatch: Dispatch,
}
impl PendingMutation {
    pub fn operation(&self) -> &Operation {
        &self.operation
    }
}
pub struct PendingWait {
    target: Target,
    controller: Controller,
    args: Value,
    permit: approval::Permit,
    until: Instant,
}
/// One runtime session has one immutable project/owner/host generation and target selection.
pub struct Session<B, P> {
    id: String,
    host: Host,
    stops: Arc<AtomicUsize>,
    owner: Owner,
    selected: TargetId,
    ttl: Duration,
    core: Mutex<Core<B, P>>,
}

impl<B: ActionAbi<Request = Dispatch>, P: TargetProbe> Session<B, P> {
    pub fn new(
        owner: Owner,
        selected: TargetId,
        ttl: Duration,
        abi: B,
        probe: P,
    ) -> Result<(Self, Host), Error> {
        if !target::valid_label(&owner.project)
            || !target::valid_label(&owner.principal)
            || owner.host_generation == 0
            || !selected.valid()
            || ttl.is_zero()
            || ttl > MAX_OBSERVATION_AGE
        {
            return Err(Error::InvalidBinding);
        }
        let key = Arc::new(());
        let core = Core {
            phase: Phase::New,
            controller: None,
            observation: None,
            active: None,
            host_activity: None,
            supervised_worker: None,
            after_drain: AfterDrain::Ready,
            lane: Lane::new(abi),
            probe,
            approval: Default::default(),
        };
        Ok((
            Self {
                id: Uuid::new_v4().to_string(),
                owner,
                selected,
                ttl,
                host: Host(key.clone()),
                stops: Arc::new(AtomicUsize::new(0)),
                core: Mutex::new(core),
            },
            Host(key),
        ))
    }

    /// The embedding host binds the lifetime of this exact adapter, before start.
    pub fn supervise_worker(&self, host: &Host, worker: OwnedWorker) -> Result<(), Error> {
        let mut core = self.host_core(host)?;
        core.require(Phase::New)?;
        if core.supervised_worker.is_some() {
            return Err(Error::InvalidBinding);
        }
        core.supervised_worker = Some(Supervisor {
            worker: Some(worker),
        });
        Ok(())
    }
    /// A lost pipe or a corrupt receipt retires the session but cannot release
    /// a shared desktop. Release only after the originally bound worker exits.
    /// Effects stay unknown and the owner still controls reconciliation.
    pub fn reap_failed_worker(&self, host: &Host) -> Result<(), Error> {
        let mut core = self.host_core(host)?;
        core.require(Phase::Failed)?;
        let worker = core
            .supervised_worker
            .as_mut()
            .ok_or(Error::InvalidBinding)?;
        worker.reap()?;
        // W28: a mismatched ABI token can leave the mailbox active even
        // after the execution context is gone. Retire its numeric generation.
        let _ = core.lane.disconnected();
        let _ = core.retire_activity(Err(Uncertain::LostWorker))?;
        Ok(())
    }
    pub fn id(&self) -> &str {
        &self.id
    }

    // ADR 0101: queuing a mutation on this mutex lets it run in a later
    // control turn. Return busy immediately; the caller must re-evaluate.
    fn lock(&self) -> Result<MutexGuard<'_, Core<B, P>>, Error> {
        self.core.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => Error::Busy,
            TryLockError::Poisoned(_) => Error::Closed,
        })
    }

    fn host_core(&self, host: &Host) -> Result<MutexGuard<'_, Core<B, P>>, Error> {
        if !Arc::ptr_eq(&self.host.0, &host.0) {
            return Err(Error::Unauthorized);
        }
        self.lock()
    }

    fn host_stop<T>(
        &self,
        host: &Host,
        stop: impl FnOnce(&mut Core<B, P>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if !Arc::ptr_eq(&self.host.0, &host.0) {
            return Err(Error::Unauthorized);
        }
        let _intent = StopIntent::register(&self.stops);
        let mut core = self.core.lock().map_err(|_| Error::Closed)?;
        stop(&mut core)
    }

    fn controller_stop<T>(
        &self,
        controller: &Controller,
        stop: impl FnOnce(&mut Core<B, P>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if !Arc::ptr_eq(&self.stops, &controller.0.host_stops)
            || !controller.0.valid.load(Ordering::SeqCst)
        {
            return Err(Error::Unauthorized);
        }
        let _intent = StopIntent::register(&controller.0.stopping);
        let mut core = self.core.lock().map_err(|_| Error::Closed)?;
        core.check_controller(controller)?;
        stop(&mut core)
    }

    fn bound_core(&self, controller: &Controller) -> Result<MutexGuard<'_, Core<B, P>>, Error> {
        let core = self.lock()?;
        core.check_controller(controller)?;
        Ok(core)
    }

    pub fn host_status(&self, host: &Host) -> Result<Phase, Error> {
        Ok(self.host_core(host)?.phase)
    }
    pub fn status(&self, controller: &Controller) -> Result<Phase, Error> {
        Ok(self.bound_core(controller)?.phase)
    }

    pub fn start(&self, host: &Host) -> Result<(), Error> {
        self.host_core(host)?.start()
    }

    pub fn bind(&self, host: &Host) -> Result<Controller, Error> {
        self.host_core(host)?.bind(&self.stops)
    }

    /// C05 starts exactly one supervised carrier. Concurrent queries cannot
    /// leave an unbound WaitingHost session between the two transitions.
    pub fn start_bound(&self, host: &Host) -> Result<Controller, Error> {
        let mut core = self.host_core(host)?;
        core.start()?;
        core.bind(&self.stops)
    }

    /// Install once at construction, before any controller exists. The SDK
    /// default has no authority, credential loader or ambient preference path.
    pub fn attach_authority(
        &self,
        host: &Host,
        authority: Arc<dyn approval::Authority>,
        preferences: Arc<approval::Preferences>,
        domain: String,
        ttl: Duration,
    ) -> Result<(), Error> {
        let mut core = self.host_core(host)?;
        core.require(Phase::New)?;
        if core.approval.trusted.is_some() {
            return Err(Error::Unauthorized);
        }
        core.approval.trusted = Some(approval::Trusted::new(authority, preferences, domain, ttl)?);
        Ok(())
    }

    fn approval_check<T>(
        &self,
        c: &Controller,
        stage: &str,
        check: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        let start = Instant::now();
        let result = check();
        let elapsed_ms = start.elapsed().as_millis();
        match &result {
            Ok(_) => {
                log::debug!(target:"computer_use_runtime","stage={stage} project={} session={} controller={} result=returned elapsed_ms={elapsed_ms}",self.owner.project,self.id,c.id())
            }
            Err(reason) => {
                log::warn!(target:"computer_use_runtime","stage={stage} project={} session={} controller={} result={reason:?} elapsed_ms={elapsed_ms}",self.owner.project,self.id,c.id())
            }
        }
        result
    }

    pub fn preflight(&self, c: &Controller) -> Result<approval::Preflight, Error> {
        self.approval_check(c, "preflight", || {
            self.bound_core(c)?.approval.preflight(
                &self.owner,
                &self.selected,
                &approval::screenshot(&self.id),
            )
        })
    }

    /// A controller can present a request, even when no trusted host exists.
    /// No client-supplied choice can enter a frozen v1 action envelope.
    pub fn request_approval(
        &self,
        c: &Controller,
        args: &Value,
    ) -> Result<Option<approval::Pending>, Error> {
        self.check_request(c, args, false)
    }
    /// C05 distinguishes asking for an approval from attempting a mutation.
    /// A refused attempt spends only the observation named by its own binding.
    pub fn prepare_action(
        &self,
        c: &Controller,
        args: &Value,
    ) -> Result<Option<approval::Pending>, Error> {
        self.check_request(c, args, true)
    }
    fn check_request(
        &self,
        c: &Controller,
        args: &Value,
        attempting: bool,
    ) -> Result<Option<approval::Pending>, Error> {
        self.approval_check(c, "request_approval", || {
            c.admitted()?;
            let mut core = self.bound_core(c)?;
            let result = (|| {
                if !matches!(core.phase, Phase::WaitingAppApproval | Phase::Ready) {
                    core.require(Phase::Ready)?
                }
                if args["session_id"].as_str() != Some(&self.id) || !INPUT.is_valid(args) {
                    return Err(Error::InvalidRequest);
                }
                if !matches!(args["action"]["type"].as_str(), Some("screenshot" | "wait")) {
                    let o = core
                        .observation
                        .as_ref()
                        .filter(|o| {
                            args["observation_id"].as_str() == Some(&o.id)
                                && Instant::now() < o.expires
                                && target::schema_integer(&args["target_generation"])
                                    == Some(o.target.generation)
                        })
                        .ok_or(Error::StaleObservation)?;
                    if !o.target.geometry.permits(&args["action"]) {
                        return Err(Error::InvalidRequest);
                    }
                }
                core.approval
                    .request(&self.owner, &self.selected, &self.id, c.id(), args)
            })();
            if attempting && result.is_err() && args["session_id"] == self.id {
                core.observation
                    .take_if(|o| args["observation_id"].as_str() == Some(&o.id));
            }
            result
        })
    }

    /// Refusing a mutation during a carrier-local wait must spend the
    /// supplied observation, just as a refused action at the ABI does.
    pub fn discard_observation(&self, c: &Controller, id: &str) -> Result<(), Error> {
        let mut core = self.core.lock().map_err(|_| Error::Closed)?;
        core.check_controller(c)?;
        core.observation.take_if(|observation| observation.id == id);
        Ok(())
    }

    pub fn approval_status(
        &self,
        c: &Controller,
        id: &str,
    ) -> Result<Option<approval::Decision>, Error> {
        let core = self.bound_core(c)?;
        core.approval.query(id)
    }

    /// Only the private local host key can present an owner receipt reference.
    pub fn submit_approval(
        &self,
        host: &Host,
        c: &Controller,
        id: &str,
        source: &str,
    ) -> Result<approval::Decision, Error> {
        self.approval_check(c, "submit_approval", || {
            let mut core = self.host_core(host)?;
            core.check_controller(c)?;
            c.admitted()?;
            if !matches!(core.phase, Phase::WaitingAppApproval | Phase::Ready) {
                core.require(Phase::Ready)?
            }
            let expires = match core.approval.waiting_arguments(id) {
                Some(args)
                    if !matches!(args["action"]["type"].as_str(), Some("screenshot" | "wait")) =>
                {
                    Some(
                        core.observation
                            .as_ref()
                            .filter(|o| {
                                args["observation_id"].as_str() == Some(&o.id)
                                    && Instant::now() < o.expires
                            })
                            .ok_or(Error::StaleObservation)?
                            .expires,
                    )
                }
                _ => None,
            };
            let decision = core.approval.submit(c, id, source, expires)?;
            if decision == approval::Decision::Deny {
                core.observation = None;
                core.phase = Phase::WaitingAppApproval;
            }
            Ok(decision)
        })
    }

    pub fn renew_preference(&self, host: &Host, c: &Controller) -> Result<(), Error> {
        self.approval_check(c, "renew_preference", || {
            let mut core = self.host_core(host)?;
            core.require(Phase::WaitingAppApproval)?;
            core.check_controller(c)?;
            c.admitted()?;
            core.approval.renew(
                &self.owner,
                &self.selected,
                &self.id,
                c.id(),
                &approval::screenshot(&self.id),
            )
        })
    }

    pub fn revoke_app(&self, host: &Host) -> Result<(), Error> {
        self.host_stop(host, |core| {
            core.revoke_app(&self.owner, &self.selected, &self.id)
        })
    }
    /// Ordinary controllers may narrow their own binding. Verify the object
    /// capability while applying revocation so a stale peer cannot affect a replacement.
    pub fn revoke_own_app(&self, c: &Controller) -> Result<(), Error> {
        self.controller_stop(c, |core| {
            core.revoke_app(&self.owner, &self.selected, &self.id)
        })
    }

    /// Trusted host readiness for *this* binding. The embedder supplies the
    /// current application lease for this observation. Neither the adapter nor
    /// the controller holds Host.
    pub fn ready(&self, host: &Host, controller: &Controller) -> Result<(), Error> {
        let mut core = self.host_core(host)?;
        core.require(Phase::WaitingAppApproval)?;
        core.check_controller(controller)?;
        controller.admitted()?;
        core.approval.permit(
            &self.owner,
            &self.selected,
            &self.id,
            controller.id(),
            &approval::screenshot(&self.id),
            false,
        )?;
        core.phase = Phase::Ready;
        Ok(())
    }

    pub fn observe(&self, controller: &Controller) -> Result<Observation, Error> {
        self.sample(controller, |probe, permit, args, _| {
            let target = permit
                .read(controller, args, || probe.current())?
                .ok_or(Error::TargetUnavailable)?;
            Ok((target, ()))
        })
        .map(|(observation, ())| observation)
    }
    pub fn observe_image(&self, controller: &Controller) -> Result<(Observation, Vec<u8>), Error> {
        self.sample(controller, |probe, permit, args, deadline| {
            let selected = permit
                .read(controller, args, || probe.current())?
                .filter(|target| target.id == self.selected && target.usable())
                .ok_or(Error::TargetUnavailable)?;
            computer_use_contract::observation_rgba_len(
                selected.geometry.pixel_width,
                selected.geometry.pixel_height,
            )
            .ok_or(Error::TargetUnavailable)?;
            let captured = permit.read(controller, args, || {
                if Instant::now() >= deadline {
                    return Err(Error::StaleObservation);
                }
                probe.capture(&selected).ok_or(Error::TargetUnavailable)
            })??;
            let (target, pixels) = captured;
            if target != selected {
                return Err(Error::TargetUnavailable);
            }
            let png = computer_use_contract::observation_png(
                target.geometry.pixel_width,
                target.geometry.pixel_height,
                &pixels,
            )
            .ok_or(Error::TargetUnavailable)?;
            let current = permit.read(controller, args, || probe.current())?;
            if current.as_ref() != Some(&target) {
                return Err(Error::TargetUnavailable);
            }
            Ok((target, png))
        })
    }
    fn sample<T>(
        &self,
        controller: &Controller,
        sample: impl FnOnce(&mut P, &approval::Permit, &Value, Instant) -> Result<(Target, T), Error>,
    ) -> Result<(Observation, T), Error> {
        controller.admitted()?;
        let mut core = self.bound_core(controller)?;
        if core.phase == Phase::WaitingAppApproval {
            return Err(Error::NeedsUser);
        }
        core.require(Phase::Ready)?;
        // Failure to refresh is itself evidence loss. Do not retain the old observation.
        core.observation = None;
        let args = approval::screenshot(&self.id);
        let permit = core.approval.permit(
            &self.owner,
            &self.selected,
            &self.id,
            controller.id(),
            &args,
            true,
        )?;
        let created = Instant::now();
        let (target, value) = sample(&mut core.probe, &permit, &args, created + self.ttl)?;
        if target.id != self.selected || !target.usable() {
            return Err(Error::TargetUnavailable);
        }
        let observation = Observation {
            id: Uuid::new_v4().to_string(),
            session_id: self.id.clone(),
            controller_id: controller.id().to_owned(),
            owner: self.owner.clone(),
            target,
            stamp: permit.stamp(),
            created,
            expires: created + self.ttl,
        };
        if !permit.current(&args) {
            return Err(Error::NeedsUser);
        }
        controller.admitted()?;
        if Instant::now() >= observation.expires {
            return Err(Error::StaleObservation);
        }
        core.observation = Some(observation.clone());
        Ok((observation, value))
    }

    /// Accepts the frozen C01 mutation envelope. No new protocol or public
    /// lifecycle tool is introduced. Screenshot and wait are not mutations.
    pub fn mutate(&self, controller: &Controller, arguments: &Value) -> Result<Operation, Error> {
        self.begin_mutation(controller, arguments)
            .map(|op| op.operation)
    }
    pub fn begin_mutation(
        &self,
        controller: &Controller,
        arguments: &Value,
    ) -> Result<PendingMutation, Error> {
        let started = Instant::now();
        let result = self.start_mutation(controller, arguments);
        let elapsed_ms = started.elapsed().as_millis();
        match &result {
            Ok(_) => {
                log::debug!(target: "computer_use_runtime", "session={} project={} controller={} mutation started elapsed_ms={elapsed_ms}",self.id,self.owner.project,controller.id())
            }
            Err(reason) => {
                log::warn!(target: "computer_use_runtime", "session={} project={} controller={} mutation result={reason:?} elapsed_ms={elapsed_ms}",self.id,self.owner.project,controller.id())
            }
        }
        result
    }

    fn start_mutation(
        &self,
        controller: &Controller,
        arguments: &Value,
    ) -> Result<PendingMutation, Error> {
        controller.admitted()?;
        let mut core = self.bound_core(controller)?;
        if core.phase == Phase::WaitingAppApproval {
            return Err(Error::NeedsUser);
        }
        core.require(Phase::Ready)?;
        if arguments["session_id"].as_str() != Some(&self.id) {
            return Err(Error::Unauthorized);
        }
        // C03: consuming an authenticated, named observation before validation
        // costs one fresh observation on refusal. Reusing it after uncertain
        // dispatch could repeat an effect. An unrelated ID cannot spend it.
        let observation = core
            .observation
            .take_if(|o| arguments["observation_id"].as_str() == Some(&o.id))
            .ok_or(Error::StaleObservation)?;
        if !INPUT.is_valid(arguments) {
            return Err(Error::InvalidRequest);
        }
        let permit = core.approval.permit(
            &self.owner,
            &self.selected,
            &self.id,
            controller.id(),
            arguments,
            true,
        )?;
        if observation.stamp != permit.stamp() {
            return Err(Error::StaleObservation);
        }
        let current = core.probe.current().ok_or(Error::StaleObservation)?;
        controller.admitted()?;
        if target::schema_integer(&arguments["target_generation"])
            != Some(observation.target.generation)
            || current != observation.target
            || Instant::now() >= observation.expires
        {
            return Err(Error::StaleObservation);
        }
        if !current.geometry.permits(&arguments["action"]) {
            return Err(Error::NotExecuted);
        }
        if !permit.current(arguments) {
            return Err(Error::NeedsUser);
        }
        let authority = permit.authority();
        let reservation = approval::Reservation::new();
        if !authority.reserve(&self.owner, &reservation) {
            return Err(Error::Busy);
        }
        let dispatch = Dispatch {
            reservation: reservation.clone(),
            host_operation: Mutex::new(None),
            committed: AtomicBool::new(false),
            permit,
            observation,
            controller: controller.clone(),
            arguments: arguments.clone(),
        };
        let started = core.lane.start(&dispatch);
        let registered = dispatch
            .host_operation
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        core.host_activity = (authority.requires_registered_enqueue() || registered.is_some())
            .then_some(HostActivity {
                host: authority,
                reservation,
                op: registered,
            });
        match started {
            Ok(operation) => {
                core.active = Some(operation.clone());
                core.phase = Phase::Acting;
                if core
                    .host_activity
                    .as_ref()
                    .and_then(|a| a.op.as_ref())
                    .is_some_and(|o| !core.lane.matches_backend_id(&operation, o.id()))
                {
                    if let Some(o) = core.host_activity.as_ref().and_then(|a| a.op.as_ref()) {
                        let _ = o.cancel();
                    }
                    core.terminate(Phase::Failed);
                    return Err(Error::OutcomeUnknown(Uncertain::InvalidReceipt));
                }
                if !dispatch.committed.load(Ordering::SeqCst) {
                    // C04: a token without a guarded enqueue is an inconsistent
                    // backend receipt. Drain it; its absence of effect is unknown.
                    core.cancel(&operation, AfterDrain::Ended)?;
                    core.revoke();
                    return Err(Error::OutcomeUnknown(Uncertain::InvalidReceipt));
                }
                Ok(PendingMutation {
                    operation,
                    dispatch,
                })
            }
            Err(LaneError::NotExecuted) if dispatch.committed.load(Ordering::SeqCst) => {
                if let Some(o) = core.host_activity.as_ref().and_then(|a| a.op.as_ref()) {
                    let _ = o.cancel();
                }
                // No trustworthy poll token: the host keeps its busy fence.
                core.terminate(Phase::Failed);
                Err(Error::OutcomeUnknown(Uncertain::InvalidReceipt))
            }
            Err(LaneError::NotExecuted) => {
                let _ = core.retire_activity(Ok(Completion::CancelledBeforeDispatch))?;
                if dispatch.permit.current(arguments) {
                    Err(Error::NotExecuted)
                } else {
                    Err(Error::NeedsUser)
                }
            }
            Err(error) => Err(core.lane_error(error)),
        }
    }

    pub fn poll(
        &self,
        controller: &Controller,
        operation: &Operation,
    ) -> Result<Option<Completion>, Error> {
        let mut core = self.bound_core(controller)?;
        core.poll(operation)
    }

    pub fn poll_verified(
        &self,
        c: &Controller,
        pending: &PendingMutation,
    ) -> Result<Option<Completion>, Error> {
        let mut core = self.bound_core(c)?;
        let result = core.poll(pending.operation())?;
        if result != Some(Completion::Returned) {
            return Ok(result);
        }
        let d = &pending.dispatch;
        let selected = &d.observation.target;
        let current = d.permit.read(c, &d.arguments, || core.probe.current());
        if current.is_ok_and(|t| t.as_ref() == Some(selected)) {
            let effect = d.permit.read(c, &d.arguments, || {
                core.probe.verify_effect(&d.observation, &d.arguments)
            });
            if effect == Ok(true)
                && d.permit
                    .read(c, &d.arguments, || core.probe.current())
                    .is_ok_and(|t| t.as_ref() == Some(selected))
            {
                return Ok(result);
            }
        }
        Err(Error::OutcomeUnknown(Uncertain::Unconfirmed))
    }
    pub fn begin_wait(&self, c: &Controller, args: &Value) -> Result<PendingWait, Error> {
        c.admitted()?;
        let mut core = self.bound_core(c)?;
        if core.phase == Phase::WaitingAppApproval {
            return Err(Error::NeedsUser);
        }
        core.require(Phase::Ready)?;
        if args["session_id"] != self.id
            || args["action"]["type"] != "wait"
            || !INPUT.is_valid(args)
        {
            return Err(Error::InvalidRequest);
        }
        let permit =
            core.approval
                .permit(&self.owner, &self.selected, &self.id, c.id(), args, true)?;
        let target = permit
            .read(c, args, || core.probe.current())?
            .filter(|t| t.id == self.selected && t.usable())
            .ok_or(Error::NeedsUser)?;
        let ms = target::schema_integer(&args["action"]["ms"]).ok_or(Error::InvalidRequest)?;
        Ok(PendingWait {
            target,
            controller: c.clone(),
            args: args.clone(),
            permit,
            until: Instant::now() + Duration::from_millis(ms),
        })
    }
    pub fn poll_wait(&self, c: &Controller, wait: &PendingWait) -> Result<bool, Error> {
        c.admitted()?;
        let mut core = self.bound_core(c)?;
        core.require(Phase::Ready)?;
        if !Arc::ptr_eq(&wait.controller.0, &c.0) {
            return Err(Error::Unauthorized);
        }
        if wait
            .permit
            .read(c, &wait.args, || core.probe.current())?
            .as_ref()
            != Some(&wait.target)
        {
            return Err(Error::NeedsUser);
        }
        Ok(Instant::now() >= wait.until)
    }

    pub fn cancel(&self, controller: &Controller, operation: &Operation) -> Result<(), Error> {
        let mut core = self.bound_core(controller)?;
        core.require(Phase::Acting)?;
        core.cancel(operation, AfterDrain::Ready)
    }

    /// Cancel the current connection's work, including a still unsigned
    /// request. Stop intent is registered before the runtime's enqueue lock.
    pub fn cancel_current(&self, c: &Controller) -> Result<(), Error> {
        self.controller_stop(c, |core| {
            core.observation = None;
            core.approval.cancel_request();
            match core.phase {
                Phase::Acting => {
                    let op = core.active.clone().ok_or(Error::UnknownOperation)?;
                    core.cancel(&op, AfterDrain::Ready)
                }
                Phase::Ready | Phase::WaitingAppApproval | Phase::Cancelling | Phase::Paused => {
                    Ok(())
                }
                p => Err(Error::InvalidTransition(p)),
            }
        })
    }
    pub fn pause(&self, controller: &Controller) -> Result<(), Error> {
        self.controller_stop(controller, |core| {
            if core.phase == Phase::WaitingAppApproval {
                core.phase = Phase::Paused;
                core.observation = None;
            } else {
                core.pause_or_end(AfterDrain::Paused)?;
            }
            core.approval.cancel_request();
            Ok(())
        })
    }

    pub fn resume(&self, controller: &Controller) -> Result<Controller, Error> {
        let mut core = self.bound_core(controller)?;
        core.require(Phase::Paused)?;
        controller.admitted()?;
        core.phase = Phase::WaitingAppApproval;
        Ok(core.bind_fresh_controller(&self.stops))
    }

    pub fn takeover(&self, host: &Host) -> Result<(), Error> {
        self.host_stop(host, Core::takeover)
    }

    /// A takeover cannot be resumed by the old controller. Rebinding returns
    /// to the host-readiness barrier and requires another observation.
    pub fn restore(&self, host: &Host) -> Result<Controller, Error> {
        let mut core = self.host_core(host)?;
        core.require(Phase::Paused)?;
        if core.controller.is_some() {
            return Err(Error::InvalidTransition(core.phase));
        }
        core.phase = Phase::WaitingAppApproval;
        Ok(core.bind_fresh_controller(&self.stops))
    }

    pub fn close(&self, controller: &Controller) -> Result<(), Error> {
        self.controller_stop(controller, |core| core.pause_or_end(AfterDrain::Ended))
    }
    pub fn host_close(&self, host: &Host) -> Result<(), Error> {
        self.host_stop(host, |core| core.pause_or_end(AfterDrain::Ended))
    }

    pub fn drain(&self, host: &Host) -> Result<Option<Completion>, Error> {
        let mut core = self.host_core(host)?;
        core.observe_host_cancel()?;
        core.require(Phase::Cancelling)?;
        let operation = core.active.clone().ok_or(Error::UnknownOperation)?;
        core.poll(&operation)
    }

    /// Worker loss retires this entire, non-replaceable adapter. An EOF from
    /// a client must name its particular connection, even after rebind.
    pub fn worker_disconnected(&self, host: &Host) -> Result<(), Error> {
        self.host_stop(host, |core| {
            if matches!(core.phase, Phase::Ended | Phase::Failed) {
                return Err(Error::Closed);
            }
            let result = core.lane.disconnected();
            core.terminate(Phase::Failed);
            result.map_err(|error| core.lane_error(error))
        })
    }

    pub fn connection_disconnected(&self, controller: &Controller) -> Result<(), Error> {
        self.controller_stop(controller, |core| {
            let pending = core.active.is_some();
            core.takeover()?;
            if pending {
                Err(Error::OutcomeUnknown(Uncertain::Unconfirmed))
            } else {
                Ok(())
            }
        })
    }
}

impl<B: ActionAbi, P> Core<B, P> {
    fn start(&mut self) -> Result<(), Error> {
        self.require(Phase::New)?;
        if self.approval.requires_supervisor() && self.supervised_worker.is_none() {
            return Err(Error::InvalidBinding);
        }
        self.phase = Phase::WaitingHost;
        Ok(())
    }

    fn bind(&mut self, stops: &Arc<AtomicUsize>) -> Result<Controller, Error> {
        self.require(Phase::WaitingHost)?;
        self.phase = Phase::WaitingAppApproval;
        Ok(self.bind_fresh_controller(stops))
    }

    fn revoke_app(&mut self, owner: &Owner, selected: &TargetId, id: &str) -> Result<(), Error> {
        let revoked = self
            .approval
            .revoke(owner, selected, &approval::screenshot(id));
        // Clear the current lease and observation even if persistence fails.
        self.observation = None;
        match self.phase {
            Phase::Ready | Phase::WaitingAppApproval => self.phase = Phase::WaitingAppApproval,
            Phase::Acting => {
                let op = self.active.clone().ok_or(Error::UnknownOperation)?;
                self.cancel(&op, AfterDrain::WaitingAppApproval)?;
            }
            Phase::Cancelling if self.after_drain == AfterDrain::Ready => {
                self.after_drain = AfterDrain::WaitingAppApproval
            }
            _ => {}
        }
        revoked
    }
    fn require(&self, expected: Phase) -> Result<(), Error> {
        if self.phase == expected {
            return Ok(());
        }
        let reason = match self.phase {
            Phase::Acting | Phase::Cancelling => Error::Busy,
            Phase::Paused => Error::Paused,
            Phase::Ended | Phase::Failed => Error::Closed,
            p => Error::InvalidTransition(p),
        };
        log::warn!(target:"computer_use_runtime","transition refused phase={:?} expected={expected:?}",self.phase);
        Err(reason)
    }

    fn check_controller(&self, controller: &Controller) -> Result<(), Error> {
        if self
            .controller
            .as_ref()
            .is_some_and(|bound| Arc::ptr_eq(&bound.0, &controller.0))
        {
            Ok(())
        } else {
            Err(Error::Unauthorized)
        }
    }

    fn revoke(&mut self) {
        self.approval.clear();
        if let Some(old) = self.controller.take() {
            self.approval.retire_binding();
            old.0.valid.store(false, Ordering::SeqCst)
        }
        self.observation = None;
    }

    fn bind_fresh_controller(&mut self, host_stops: &Arc<AtomicUsize>) -> Controller {
        self.revoke();
        let controller = Controller(Arc::new(Binding {
            id: Uuid::new_v4().to_string(),
            valid: AtomicBool::new(true),
            stopping: AtomicUsize::new(0),
            host_stops: host_stops.clone(),
            carrier: Default::default(),
        }));
        self.controller = Some(controller.clone());
        controller
    }

    fn takeover(&mut self) -> Result<(), Error> {
        match self.phase {
            Phase::Paused | Phase::WaitingAppApproval => self.phase = Phase::Paused,
            _ => self.pause_or_end(AfterDrain::Paused)?,
        }
        self.revoke();
        Ok(())
    }

    fn terminate(&mut self, phase: Phase) {
        self.phase = phase;
        self.active = None;
        self.revoke();
    }
    fn lane_error(&mut self, error: LaneError) -> Error {
        match error {
            LaneError::Busy => Error::Busy,
            LaneError::UnknownOperation => Error::UnknownOperation,
            LaneError::NotExecuted => Error::NotExecuted,
            LaneError::Closed => {
                self.terminate(Phase::Failed);
                Error::Closed
            }
            LaneError::OutcomeUnknown(reason) => {
                self.terminate(Phase::Failed);
                Error::OutcomeUnknown(reason)
            }
        }
    }
    fn retire_activity(
        &mut self,
        receipt: approval::DrainReceipt,
    ) -> Result<(approval::DrainReceipt, bool), Error> {
        let Some(activity) = self.host_activity.as_ref() else {
            return Ok((receipt, false));
        };
        let Some(finished) = activity.finish(receipt) else {
            self.terminate(Phase::Failed);
            return Err(Error::OutcomeUnknown(Uncertain::Unconfirmed));
        };
        let stopped = activity.op.as_ref().is_some_and(|op| op.host_stopped());
        self.host_activity = None;
        Ok((finished, stopped))
    }
    fn observe_host_cancel(&mut self) -> Result<(), Error> {
        if !self
            .host_activity
            .as_ref()
            .and_then(|a| a.op.as_ref())
            .is_some_and(|o| o.host_stopped())
        {
            return Ok(());
        }
        if self.phase == Phase::Cancelling && self.after_drain == AfterDrain::Ready {
            self.after_drain = AfterDrain::Paused;
        }
        if self.phase == Phase::Acting {
            let op = self.active.clone().ok_or(Error::UnknownOperation)?;
            self.cancel(&op, AfterDrain::Paused)?;
        }
        Ok(())
    }
    fn poll(&mut self, operation: &Operation) -> Result<Option<Completion>, Error> {
        self.observe_host_cancel()?;
        if !matches!(self.phase, Phase::Acting | Phase::Cancelling) {
            return Err(Error::UnknownOperation);
        }
        let receipt = match self.lane.poll(operation) {
            Ok(None) => return Ok(None),
            Ok(Some(done)) => Ok(done),
            Err(LaneError::OutcomeUnknown(
                reason @ (Uncertain::LateResultAfterCancel | Uncertain::Unconfirmed),
            )) => Err(reason),
            Err(e) => return Err(self.lane_error(e)),
        };
        // Retirement and host Pause share a lock. Poll may have been running
        // when Pause cancelled this operation.
        let (receipt, stopped) = self.retire_activity(receipt)?;
        if stopped && (self.phase == Phase::Acting || self.after_drain == AfterDrain::Ready) {
            self.phase = Phase::Cancelling;
            self.after_drain = AfterDrain::Paused;
        }
        let done = receipt.map_err(|reason| self.lane_error(LaneError::OutcomeUnknown(reason)))?;
        self.active = None;
        match (self.phase, self.after_drain) {
            (Phase::Cancelling, AfterDrain::Ended) => {
                self.lane.close().map_err(|error| self.lane_error(error))?;
                self.terminate(Phase::Ended);
            }
            (Phase::Cancelling, AfterDrain::WaitingAppApproval) => {
                self.phase = Phase::WaitingAppApproval
            }
            (Phase::Cancelling, AfterDrain::Paused) => self.phase = Phase::Paused,
            _ => self.phase = Phase::Ready,
        }
        Ok(Some(done))
    }
    fn cancel(&mut self, operation: &Operation, then: AfterDrain) -> Result<(), Error> {
        let cancelled = match self.host_activity.as_ref().and_then(|a| a.op.as_ref()) {
            Some(o) => self.lane.cancel_with(operation, |_, id| {
                if id == o.id() {
                    o.cancel()
                } else {
                    Err(computer_use_worker::lane::Disconnected)
                }
            }),
            None => self.lane.cancel(operation),
        };
        cancelled.map_err(|e| self.lane_error(e))?;
        self.observation = None;
        self.after_drain = then;
        self.phase = Phase::Cancelling;
        Ok(())
    }
    fn pause_or_end(&mut self, then: AfterDrain) -> Result<(), Error> {
        if self.phase == Phase::Ended
            || (self.phase == Phase::Failed && self.host_activity.is_some())
        {
            return Err(Error::Closed);
        }
        if self.phase == Phase::Cancelling {
            if self.after_drain == AfterDrain::Ended && then != AfterDrain::Ended {
                return Err(Error::Busy);
            }
            self.after_drain = then;
        } else if self.phase == Phase::Acting {
            let operation = self.active.clone().ok_or(Error::UnknownOperation)?;
            self.cancel(&operation, then)?;
        } else if then == AfterDrain::Ended {
            self.lane.close().map_err(|error| self.lane_error(error))?;
            self.terminate(Phase::Ended);
        } else {
            self.require(Phase::Ready)?;
            self.phase = Phase::Paused;
        }
        self.observation = None;
        if then == AfterDrain::Ended {
            self.revoke();
        }
        Ok(())
    }
}
