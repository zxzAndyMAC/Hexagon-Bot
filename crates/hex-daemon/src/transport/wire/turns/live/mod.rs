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
mod grant;
mod manual;
mod port;
mod project;
mod tool;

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
    pub(super) fn start(&mut self, rt: Runtime, lane: Lane) {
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
                if host.execute().is_err() {
                    worker.fail(host.lane)
                }
            });
        match result {
            Ok(handle) => {
                self.0.insert(id, (token, handle));
            }
            Err(_) => rt.fail(lane),
        }
    }
}
impl Runtime {
    fn fail(&self, mut lane: Lane) {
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
            lane.failed(db, ErrorCode::BackendUnavailable)
        });
        self.changes.notify();
    }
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
    cwd: Option<tempfile::TempDir>,
    counts: core::TokenCounts,
    completed: bool,
    imported: Option<core::HandoffCapsule>,
}
struct Entropy([u8; 32]);
impl core::Entropy for Entropy {
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        dest.copy_from_slice(&self.0)
    }
}
fn uid() -> core::UuidV7 {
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
            require(self.output.is_empty() && self.lane.receipt.is_none())?;
            self.token = self.control.renew()?;
            self.cwd = None;
            self.bound = None;
            self.queue.clear();
            self.run = uid();
            self.request_id = core::RequestId::from_uuid(uid());
            self.dispatched = false;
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
        let state = &self.lane.state;
        let (through, timeline_digest) = if kind.is_none() {
            let lane = self.lane.clone();
            self.rt
                .store
                .db
                .call(move |db| handoff::history(db, &lane))?
        } else {
            (0, String::new())
        };
        Ok(core::HandoffCapsule::build(core::HandoffCapsuleInput {
            capsule_id: core::CapsuleId::from_uuid(uid()),
            session_id: state.session_id(),
            bot_id: state.bot_id(),
            turn_id: state.turn_id(),
            source_epoch: state.epoch(),
            group_id: None,
            high_watermark: core::Seq::new(through),
            policy_revision: core::Revision::initial(),
            goal: self.lane.text.clone(),
            constraints: vec![kind.map_or("Read only", DraftKind::instruction).into()],
            reply_slot: "assistant".into(),
            workspace_snapshot: core::WorkspaceSnapshot {
                scope: core::WorkspaceScope::Unbound,
                git_branch: None,
                git_head: None,
                dirty_files: vec![],
            },
            decisions: vec![],
            completed_tool_receipts: vec![],
            pending_effects: vec![],
            timeline_digest,
            identity_header: self.lane.identity.clone(),
            payload_bytes: vec![],
        }))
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
            None => (
                Box::new(agent::DirectLlmBackend {
                    api: route.api,
                    model: route.model.clone(),
                    max_tokens: 2048,
                    tools: if self.lane.draft.is_some() {
                        vec![]
                    } else {
                        vec![
                            agent::ToolDefinition {
                                name: "count".into(),
                                schema: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
                            },
                            tool::question_tool(),
                        ]
                    },
                }),
                core::BackendTransport::DirectLlm,
            ),
        };
        let native = route.native().is_some();
        if native {
            self.cwd = Some(tempfile::tempdir()?);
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
        let mut backend = agent::AgentBackend::new(
            fence.backend_id,
            host.clone(),
            "Approved provider",
            transport,
            core::CapabilityMask::STREAMING,
            driver.mode(),
            128000,
        );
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

struct Prepared {
    spec: agent::OpenSpec,
    driver: Box<dyn agent::AgentDriver>,
    attr: agent::Attribution,
    native: bool,
}
pub(in crate::transport::wire) fn generate(
    rt: Runtime,
    id: DraftId,
    slot: FallbackSlot,
    attempt: Uuid,
    token: TurnCancel,
    goal: String,
    kind: ComposeDraftKind,
) -> Result<Box<GeneratedDraft>> {
    let bot_id = parse(id.as_str())?;
    let start = Instant::now();
    let state = core::SwitchoverState::new(
        parse(id.as_str())?,
        bot_id,
        parse(id.as_str())?,
        core::ExecutionEpoch::initial(),
        core::FallbackChain::new(
            parse(id.as_str())?,
            core::Revision::initial(),
            vec![core::FallbackSlot {
                backend_id: parse(slot.backend_id.as_str())?,
                model_id: slot.model_id.clone(),
                pool_id: core::PoolId::new(
                    &rt.providers
                        .route(&slot.backend_id)
                        .ok_or(Error::Denied)?
                        .pool,
                ),
                effort: None,
                permission_profile: None,
                context_window_tokens: 128000,
                allowed_data_egress: core::DataEgressScope::Unrestricted,
                capabilities: core::CapabilityMask::STREAMING,
            }],
            Default::default(),
        ),
        agent::Mode::HostMediated,
    );
    let turn_id = TurnId::new(id.as_str());
    let active = Active {
        sent_effort: None,
        online: true,
        turn_id: turn_id.clone(),
        session_id: SessionId::new(id.as_str()),
        summary: TurnSummary {
            turn_id,
            bot_id: BotId::new(id.as_str()),
            attempt_epoch: safe(state.epoch().get())?,
            backend_id: slot.backend_id,
            model_id: slot.model_id,
            state: TurnState::Streaming,
            started_at_ms: now()?,
            finished_at_ms: None,
        },
    };
    let lane = Lane {
        power: None,
        manual_effort: None,
        draft: Some(id),
        online: true,
        sent: None,
        attempt: attempt.to_string(),
        state,
        active,
        text: goal,
        due: start,
        start,
        meter: core::SpeedMeter::new(LogicalTime::new(0)),
        receipt: None,
        identity: core::CapsuleIdentityHeader {
            bot_id,
            soul_rev: core::SoulRev::initial(),
            soul_markdown: String::new(),
            memory_snippets: vec![],
        },
        fault: false,
        pending: None,
    };
    let mut host = Host::new(
        rt,
        lane,
        Control(
            std::sync::Arc::new(std::sync::Mutex::new(token)),
            Default::default(),
        ),
    );
    let mut runtime = agent::TurnRuntime::new(host.lane.state.clone());
    runtime
        .control(&mut host, Input::Start)
        .map_err(|_| Error::Denied)?;
    let kind = if kind == ComposeDraftKind::Bot {
        DraftKind::Bot
    } else {
        DraftKind::Group
    };
    let prompt = host.prompt(Some(kind))?;
    let Prepared { spec, attr, .. } = host.prepare(&runtime, prompt)?;
    let r = host
        .rt
        .providers
        .route(&host.lane.active.summary.backend_id)
        .ok_or(Error::Denied)?;
    require(r.composer)?;
    let backend = DraftBackend::Direct {
        api: r.api,
        model: r.model.clone(),
        max_tokens: 2048,
    };
    let expected = r.draft_source()?;
    let fence = spec.fence.clone();
    let token = host.token.clone();
    let request = DraftRequest {
        spec,
        kind,
        backend,
        attribution: attr,
    };
    let result = compose_blocking(
        runtime,
        &mut host,
        request,
        token,
        &mut Observation::default(),
    );
    let result = match result {
        Ok(DraftOutcome::Ready(generated))
            if generated.source == expected
                && generated.kind == kind
                && generated.request_id == fence.request
                && generated.backend_id == fence.backend_id
                && generated.requested_model.as_ref()
                    == Some(&host.lane.active.summary.model_id) =>
        {
            Ok(generated)
        }
        Ok(DraftOutcome::Stopped(_)) => Err(Error::Stopped),
        _ => Err(Error::Denied),
    };
    if r.local_service() {
        r.observed(result.is_ok());
        host.rt.changes.notify();
    }
    result
}
