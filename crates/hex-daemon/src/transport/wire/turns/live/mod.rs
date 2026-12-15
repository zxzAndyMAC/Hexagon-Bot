pub(super) mod journal;
use super::*;
use agent::live::{
    DraftBackend, DraftKind, DraftOutcome, DraftRequest, GeneratedDraft, compose_blocking,
};
use hex_agent::{
    self as agent,
    AgentError::Denied,
    AgentHostPort,
    live::{LiveHost, Observation, Transport},
};
use hex_telemetry::{timing::Generation, usage::UsageProjector};
use std::collections::VecDeque;
use uuid::Uuid;
mod background;
use background::background_host;
pub(in crate::transport::wire) use background::generate;
mod grant;
mod manual;
mod observed;
mod port;
mod project;
mod tool;
#[path = "../../context/utility.rs"]
pub(in crate::transport::wire) mod utility;

#[derive(Clone)]
pub(in crate::transport::wire) struct Runtime {
    pub store: Store,
    pub changes: Changes,
    pub ledger: crate::telemetry_store::Telemetry,
    pub providers: Providers,
}
#[derive(Clone, Default)]
struct Control(
    std::sync::Arc<std::sync::Mutex<TurnCancel>>,
    manual::Mailbox,
);
impl Control {
    fn cancel(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).cancel()
    }
    fn renew(&self) -> Result<TurnCancel> {
        let mut token = self.0.lock().map_err(|_| Error::Stopped)?;
        require(!token.is_cancelled())?;
        *token = TurnCancel::default();
        Ok(token.clone())
    }
}
#[derive(Default)]
pub(super) struct Workers(HashMap<TurnId, (Control, thread::JoinHandle<()>)>);
impl Drop for Workers {
    fn drop(&mut self) {
        for (token, _) in self.0.values() {
            token.cancel()
        }
        for (_, (_, h)) in self.0.drain() {
            let _ = h.join();
        }
    }
}
impl Workers {
    pub(super) fn interrupt(&self, id: &TurnId) {
        if let Some((token, _)) = self.0.get(id) {
            token.cancel()
        }
    }
    pub(super) fn collect(&mut self) {
        self.0.retain(|_, (_, worker)| !worker.is_finished())
    }
    pub(super) fn cancel(&mut self, rt: &Runtime, session: &SessionId, id: &TurnId) -> Result<A> {
        let session_id = session.clone();
        let turn_id = id.clone();
        let ack = rt.store.db.write(move |db| {
            let mut active = Active::get(db, &turn_id)?;
            require(
                active.online
                    && active.session_id == session_id
                    && active.summary.state != TurnState::PausedUnknownSideEffect,
            )?;
            if active.preserve_terminal(db)? {
                return Ok(None);
            }
            active.cancelled(db)?;
            Ok(Some(A::TurnCancelAck {
                session_id,
                turn_id,
                cleanup: ProcessCleanupStatus::Unknown,
            }))
        })?;
        if let Some((token, _)) = self.0.get(id) {
            token.cancel()
        }
        rt.changes.notify();
        ack.ok_or(Error::OutcomeUnknown)
    }
    pub(super) fn start(&mut self, rt: Runtime, lane: Lane, relay: Relay) {
        let id = lane.active.turn_id.clone();
        let token = Control::default();
        let stop = token.clone();
        let worker = rt.clone();
        let initial = lane.clone();
        // Registration and cancellation are serialized on the scheduler. The
        // response cannot become visible before this token is installed.
        let result = thread::Builder::new()
            .name("live-turn".into())
            .spawn(move || {
                let mut host = Host::new(worker.clone(), initial, stop);
                if let Err(error) = host.execute() {
                    let code = match error {
                        Error::Rpc(ErrorCode::ContextOverflow) => ErrorCode::ContextOverflow,
                        _ => ErrorCode::BackendUnavailable,
                    };
                    worker.fail(host.lane, code)
                } else if let Some(next) = host.lane.next.take() {
                    if next.check_relay(&worker.store).is_ok()
                        && let Some(sender) = relay.upgrade()
                    {
                        if let Err(
                            mpsc::TrySendError::Full(Job::Relay(lane))
                            | mpsc::TrySendError::Disconnected(Job::Relay(lane)),
                        ) = sender.try_send(Job::Relay(next))
                        {
                            worker.fail(*lane, ErrorCode::BackendUnavailable);
                        }
                    } else {
                        worker.fail(*next, ErrorCode::BackendUnavailable);
                    }
                }
            });
        match result {
            Ok(handle) => {
                self.0.insert(id, (token, handle));
            }
            Err(_) => rt.fail(lane, ErrorCode::BackendUnavailable),
        }
    }
}
impl Runtime {
    fn fail(&self, mut lane: Lane, code: ErrorCode) {
        let _ = self.store.db.write(move |db| {
            let saved = Active::get(db, &lane.active.turn_id)?;
            require(saved.summary.state != TurnState::PausedUnknownSideEffect)?;
            // The revoker owns the cancellation terminal once Closing wins.
            admission::open(db, &admission::owner_key(&saved.turn_id, false))?;
            let session = SessionSummary::get(db, &saved.session_id)?;
            if let Some(id) = session.workspace.scope_id() {
                admission::check_bind(db, id)?;
            }
            lane.active = saved;
            if lane.active.preserve_terminal(db)? {
                return Ok(());
            }
            lane.failed(
                db,
                if lane.halted {
                    ErrorCode::QuotaExhausted
                } else {
                    code
                },
            )
        });
        self.changes.notify();
    }
}
enum NativeDirectory {
    Bound(input::CheckedRoot),
    Private(tempfile::TempDir),
}
struct Host {
    rt: Runtime,
    lane: Lane,
    control: Control,
    token: TurnCancel,
    queue: VecDeque<agent::Outbound>,
    bound: Option<agent::TurnDispatch>,
    run: core::UuidV7,
    request_id: core::RequestId,
    dispatched: bool,
    lease: Option<admission::Lease>,
    through: SafeU64,
    verifier: core::PlatformHandleVerifier,
    issuer: core::PlatformHandleIssuer,
    redactor: core::SecretRedactor,
    secret: zeroize::Zeroizing<Vec<u8>>,
    output: String,
    reasoning: String,
    meter: Generation,
    projector: UsageProjector,
    cwd: Option<NativeDirectory>,
    images: Option<port::StagedImages>,
    counts: core::TokenCounts,
    completed: bool,
    price: Option<hex_telemetry::ModelPriceEntry>,
    actual: Option<u64>,
    imported: Option<core::HandoffCapsule>,
}
struct Entropy([u8; 32]);
impl core::Entropy for Entropy {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        dest.copy_from_slice(&self.0)
    }
}
pub(super) fn uid() -> core::UuidV7 {
    core::UuidV7::try_from_bytes(*Uuid::now_v7().as_bytes()).unwrap_or_else(|_| unreachable!())
}
impl Host {
    fn new(rt: Runtime, lane: Lane, control: Control) -> Self {
        let token = control.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        use ring::rand::SecureRandom;
        let mut seed = Entropy([0; 32]);
        if ring::rand::SystemRandom::new().fill(&mut seed.0).is_err() {
            token.cancel()
        }
        let (issuer, verifier) = core::PlatformHandlePair::bootstrap(&mut seed);
        Self {
            cwd: None,
            images: None,
            rt,
            lane,
            control,
            token,
            queue: Default::default(),
            bound: None,
            run: uid(),
            request_id: core::RequestId::from_uuid(uid()),
            dispatched: false,
            lease: None,
            through: SafeU64::ZERO,
            issuer,
            verifier,
            redactor: core::SecretRedactor::new(),
            secret: Default::default(),
            output: String::new(),
            reasoning: String::new(),
            meter: Generation::new(0),
            projector: Default::default(),
            counts: Default::default(),
            completed: false,
            price: None,
            actual: None,
            imported: None,
        }
    }
    fn execute(&mut self) -> Result<()> {
        let mut runtime = agent::TurnRuntime::new(self.lane.state.clone());
        runtime
            .control(self, Input::Start)
            .map_err(|_| Error::Denied)?;
        let mut prompt = self.prompt(None)?;
        loop {
            let stop = self.request(&mut runtime, prompt.clone());
            let manual = self.manual(&mut runtime)?;
            if manual.is_none() && stop? == agent::Stop::Completed {
                // A transport return cannot authorize completion. Require the
                // reducer's committed outcome and, for native, the exit proof.
                require(self.completed)?;
                return self.complete();
            }
            require(self.output.is_empty() && !self.lane.has_tool())?;
            self.token = self.control.renew()?;
            self.cwd = None;
            self.images = None;
            self.bound = None;
            self.queue.clear();
            self.run = uid();
            self.request_id = core::RequestId::from_uuid(uid());
            self.dispatched = false;
            self.price = None;
            self.actual = None;
            self.secret = Default::default();
            self.reasoning.clear();
            self.counts = Default::default();
            if let core::RunState::Cooling(deadline) = runtime.state().run_state() {
                // Only the reducer can schedule a retry. The same attempt
                // retains its epoch and receives a fresh transport request.
                while self.now() < *deadline {
                    require(!self.token.is_cancelled())?;
                    thread::sleep(Duration::from_millis(
                        deadline.saturating_sub(self.now()).min(10),
                    ));
                }
                runtime
                    .control(self, Input::Tick)
                    .map_err(|_| Error::Stale)?;
                continue;
            }
            require(
                matches!(runtime.state().run_state(), core::RunState::Draining)
                    && self.lane.pending.is_some(),
            )?;
            runtime
                .control(
                    self,
                    Input::CleanupConfirmed {
                        partial_opaque_cleanup: false,
                    },
                )
                .map_err(|_| Error::Stale)?;
            self.rt
                .providers
                .route(&self.lane.active.summary.backend_id)
                .ok_or(Error::Denied)?
                .readiness()?;
            // Activate commits the import, watermark and next Start together.
            runtime
                .control(self, Input::Activate)
                .map_err(|_| Error::Stale)?;
            prompt = self.imported.take().ok_or(Error::Stale)?;
            if let Some(reply) = manual {
                self.acknowledge_switch(reply);
            }
        }
    }
    fn prompt(&self, kind: Option<DraftKind>) -> Result<core::HandoffCapsule> {
        let (through, timeline_digest, instruction) = if let Some(kind) = kind {
            (0, String::new(), kind.instruction())
        } else if self.lane.utility.is_some() {
            (0, String::new(), "No tools or file access.")
        } else {
            let a = self.lane.active.clone();
            self.rt.store.db.call(move |db| {
                let s = SessionSummary::get(db, &a.session_id)?;
                Ok((
                    s.last_seq.get(),
                    context::history(db, &s, &a.summary.bot_id)?,
                    handoff::instruction(db, &s)?,
                ))
            })?
        };
        Ok(self.lane.prompt(through, timeline_digest, instruction))
    }
    fn max_tokens(&self) -> Result<u32> {
        let t = self.lane.active.summary.clone();
        self.rt
            .store
            .db
            .call(move |db| context::reserve(db, &t.backend_id, &t.model_id))
    }
    fn prepare(
        &mut self,
        runtime: &agent::TurnRuntime,
        prompt: core::HandoffCapsule,
    ) -> Result<Prepared> {
        let state = runtime.state();
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Error::Denied)?;
        self.lane.resources.check(&self.rt.providers, &route.id)?;
        let regular = self.lane.draft.is_none() && self.lane.utility.is_none();
        let mut declarations = 0;
        let (driver, transport): (Box<dyn agent::AgentDriver>, _) = match route.native() {
            Some(crate::platform::Agent::Codex) => (
                Box::new(agent::CliBackend(agent::CliVersion::CodexExecV1)),
                core::BackendTransport::Cli,
            ),
            Some(crate::platform::Agent::Agy) => (
                Box::new(agent::AcpBackend {
                    initialize_id: 1,
                    load_session: None,
                }),
                core::BackendTransport::Acp,
            ),
            Some(_) => return Err(Error::Denied),
            None => {
                let driver = direct(&route, self.max_tokens()?, regular);
                declarations = context::declarations(&driver)?;
                (Box::new(driver), core::BackendTransport::DirectLlm)
            }
        };
        if regular {
            let a = self.lane.active.clone();
            let attached = !self.lane.resources.items.is_empty();
            let bytes = self.lane.rendered_len(&prompt, &self.redactor)?;
            self.rt.store.db.call(move |db| {
                context::check_rendered(
                    db,
                    &a.session_id,
                    &a.summary,
                    bytes,
                    attached,
                    Some(declarations),
                )
            })?;
        }
        let native = route.native().is_some();
        if native {
            self.cwd = Some(if let Some(root) = &self.lane.resources.root {
                NativeDirectory::Bound(root.prepare(&self.rt.store, &self.lane.active.session_id)?)
            } else {
                NativeDirectory::Private(tempfile::tempdir()?)
            });
            self.stage_images()?;
        }
        let host = core::ExecutionHostId::local_host();
        let fence = agent::TurnDispatch {
            token: core::FencingToken::new(
                state.session_id(),
                state.bot_id(),
                state.turn_id(),
                state.epoch(),
            ),
            backend_id: state.active_backend_id().ok_or(Error::Stale)?,
            slot: state.active_slot_index().ok_or(Error::Stale)?,
            request: self.request_id,
            attempt: parse(&self.lane.attempt)?,
            membership_revision: core::MemberVersion::initial(),
        };
        let slot = state.chain().slot(fence.slot).ok_or(Error::Stale)?;
        let mut backend = agent::AgentBackend::new(
            fence.backend_id,
            host.clone(),
            "Approved provider",
            transport,
            slot.capabilities,
            driver.mode(),
            slot.context_window_tokens,
        );
        self.rt
            .ledger
            .refresh_subscription(route.pool.parse().map_err(|_| Error::Invalid)?)?;
        let (auth, mut ready, protocol) = route.readiness()?;
        if route.local_service() {
            // This stateless transport is authorized for this reservation only.
            let lane = self.lane.clone();
            let grant = self.grant()?;
            self.rt
                .store
                .db
                .write(move |db| grant.advance(db, &lane, "reserved", "reserved"))?;
            if self
                .rt
                .ledger
                .fresh_subscription(route.pool.parse().map_err(|_| Error::Invalid)?)?
                .is_some_and(|sample| sample.hard_skip)
            {
                return Err(Error::Denied);
            }
            ready = agent::Ready::Ready;
        }
        backend.installation = core::InstallationAxis::Available;
        backend.auth = auth;
        backend.session_ready = ready;
        backend.protocol = protocol;
        self.through = safe(prompt.manifest.high_watermark.get())?;
        let spec = agent::OpenSpec {
            fence,
            backend,
            run: self.issuer.mint_run_ref(self.run, host),
            credential_ref: (!native).then(|| self.issuer.mint_secret_handle(&route.pool)),
            deadline_ms: self.now().as_u64() + 60000,
            prompt,
        };
        let attr = agent::Attribution {
            record_id: core::UsageRecordId::from_uuid(uid()),
            account: None,
            workspace: None,
            domain: if self.lane.draft.is_some() {
                "draft".into()
            } else {
                "turn".into()
            },
            billing: core::BillingMode::UnknownPricing,
        };
        self.meter = Generation::new(self.now().as_u64());
        Ok(Prepared {
            spec,
            driver,
            attr,
            native,
        })
    }
    fn refund_unsent(&self, native: bool, observed: &Observation) -> Result<()> {
        if self.dispatched && !native && !observed.submitted {
            let request = self.request_id.to_string();
            self.rt
                .store
                .db
                .write(move |db| spend::settle(db, &request, Some(0)))?;
            self.rt.changes.notify();
        }
        Ok(())
    }
    fn request(
        &mut self,
        runtime: &mut agent::TurnRuntime,
        prompt: core::HandoffCapsule,
    ) -> Result<agent::Stop> {
        let Prepared {
            spec,
            driver,
            attr,
            native,
        } = self.prepare(runtime, prompt)?;
        let token = self.token.clone();
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Error::Denied)?;
        let mut observed = Observation::default();
        let result = runtime
            .open_live(self, driver.as_ref(), spec, attr, token)
            .map_err(|_| Error::Denied)?
            .run_blocking(&mut observed);
        self.lease.take();
        self.refund_unsent(native, &observed)?;
        if route.local_service() && !matches!(&result, Ok(agent::Stop::Completed)) {
            route.observed(false);
            self.rt.changes.notify();
        }
        if let Some(audit) = observed.effort {
            require(audit.requested == audit.encoded)?;
        }
        if native {
            let group = self.token.group_exit().ok_or(Error::OutcomeUnknown)?;
            require(
                group.leader_reaped
                    && group.group == agent::live::Cleanup::Confirmed
                    && group.code == Some(0),
            )?;
        }
        result.map_err(|_| Error::Stopped)
    }
}

pub(in crate::transport::wire) fn direct(
    route: &providers::Route,
    max_tokens: u32,
    with_tools: bool,
) -> agent::DirectLlmBackend {
    agent::DirectLlmBackend {
        api: route.api,
        model: route.model.clone(),
        max_tokens,
        tools: if with_tools {
            vec![
                agent::ToolDefinition {
                    name: "count".into(),
                    schema: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
                },
                tool::question_tool(),
                tool::approval_tool(),
            ]
        } else {
            vec![]
        },
    }
}

struct Prepared {
    spec: agent::OpenSpec,
    driver: Box<dyn agent::AgentDriver>,
    attr: agent::Attribution,
    native: bool,
}
