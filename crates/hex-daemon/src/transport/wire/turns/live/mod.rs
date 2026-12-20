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
mod coalesce;
mod grant;
#[path = "../guardian.rs"]
pub(in crate::transport::wire::turns) mod guardian;
mod guardian_http;
#[cfg(test)]
mod guardian_tests;
mod manual;
mod native;
mod observed;
mod port;
mod project;
pub(in crate::transport::wire) mod steer;
mod steer_mailbox;
#[cfg(test)]
mod steer_tests;
mod tool;
pub(in crate::transport::wire) mod tools;
use native::NativeDirectory;
#[path = "../../context/utility.rs"]
pub(in crate::transport::wire) mod utility;

#[derive(Clone)]
pub(in crate::transport::wire) struct Runtime {
    pub store: Store,
    pub changes: Changes,
    pub ledger: crate::telemetry_store::Telemetry,
    pub providers: Providers,
    pub spool: Option<std::sync::Arc<crate::spool::SpoolStore>>,
}
#[derive(Clone, Default)]
pub(in crate::transport::wire::turns) struct LiveServices {
    pub approvals: tools::LiveApprovalBroker,
    pub acp_capabilities: steer::AcpCapabilityRegistry,
    pub diagnostics: tools::diagnostics::DiagnosticsCoordinator,
}
#[derive(Clone, Default)]
struct Control(
    std::sync::Arc<std::sync::Mutex<TurnCancel>>,
    manual::Mailbox,
);
impl Control {
    fn with_steer(steer: steer::SteerMailbox) -> Self {
        let mailbox: manual::Mailbox = Default::default();
        if let Ok(mut pending) = mailbox.lock() {
            pending.steer = steer;
        }
        Self(Default::default(), mailbox)
    }
    fn steer(&self) -> steer::SteerMailbox {
        self.1.lock().map(|p| p.steer.clone()).unwrap_or_default()
    }
    fn cancel(&self) {
        // Preemption iron law: CancelTurn always drains SteerMailbox first.
        self.steer().drain_preempted();
        self.0.lock().unwrap_or_else(|e| e.into_inner()).cancel()
    }
    fn manual_pending(&self) -> bool {
        self.1.lock().is_ok_and(|m| m.request.is_some())
    }
    fn renew(&self) -> Result<TurnCancel> {
        let mut token = self.0.lock().map_err(|_| Error::Stopped)?;
        require(!token.is_cancelled())?;
        *token = TurnCancel::default();
        Ok(token.clone())
    }
}
#[derive(Clone)]
pub(in crate::transport::wire::turns) struct SteerSlot {
    pub steer: steer::SteerMailbox,
}
#[derive(Clone)]
struct CancelSlot {
    control: Control,
    session_id: SessionId,
    unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[derive(Clone, Default)]
pub(super) struct CancelTable(std::sync::Arc<std::sync::Mutex<HashMap<TurnId, CancelSlot>>>);
impl CancelTable {
    fn insert(&self, id: TurnId, slot: CancelSlot) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(id, slot);
        }
    }
    fn remove(&self, id: &TurnId) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(id);
        }
    }
    pub(super) fn has_active(&self) -> bool {
        self.0.lock().is_ok_and(|m| !m.is_empty())
    }
    pub(super) fn is_unknown_side_effect(&self, session: &SessionId, id: &TurnId) -> bool {
        self.0.lock().is_ok_and(|map| {
            map.get(id).is_some_and(|slot| {
                slot.session_id == *session
                    && slot
                        .unknown_side_effect
                        .load(std::sync::atomic::Ordering::Acquire)
            })
        })
    }
    pub(super) fn lookup_steer_slot(&self, session: &SessionId, id: &TurnId) -> Option<SteerSlot> {
        let map = self.0.lock().ok()?;
        let slot = map.get(id)?;
        if slot.session_id != *session {
            return None;
        }
        Some(SteerSlot {
            steer: slot.control.steer(),
        })
    }
    pub(super) fn signal_cancel(&self, session: &SessionId, id: &TurnId) {
        let control = {
            let Ok(map) = self.0.lock() else { return };
            let Some(slot) = map.get(id) else { return };
            if slot.session_id != *session
                || slot
                    .unknown_side_effect
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return;
            }
            slot.control.clone()
        };
        control.cancel();
    }
}
struct WorkerEntry {
    control: Control,
    session_id: SessionId,
    unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: WorkerHandle,
}
#[derive(Default)]
pub(super) struct Workers {
    entries: HashMap<TurnId, WorkerEntry>,
    cancels: CancelTable,
    services: LiveServices,
}
impl Drop for Workers {
    fn drop(&mut self) {
        for entry in self.entries.values() {
            entry.control.cancel();
        }
        for (id, entry) in self.entries.drain() {
            self.cancels.remove(&id);
            let _ = entry.handle.join();
        }
    }
}
impl Workers {
    pub(super) fn new(cancels: CancelTable, services: LiveServices) -> Self {
        Self {
            entries: HashMap::new(),
            cancels,
            services,
        }
    }
    pub(super) fn interrupt(&self, id: &TurnId) {
        if let Some(entry) = self.entries.get(id) {
            entry.control.cancel();
        }
    }
    pub(super) fn collect(&mut self) {
        let cancels = &self.cancels;
        self.entries.retain(|id, entry| {
            let alive = !entry.handle.is_finished();
            if !alive {
                cancels.remove(id);
            }
            alive
        });
    }
    pub(super) fn cancel(&mut self, rt: &Runtime, session: &SessionId, id: &TurnId) -> Result<A> {
        // Step 1 (< 1ms, 0 DB lock): verify session & non-PausedUnknownSideEffect, then abort immediately.
        if let Some(entry) = self.entries.get(id)
            && entry.session_id == *session
            && !entry
                .unknown_side_effect
                .load(std::sync::atomic::Ordering::Acquire)
        {
            entry.control.cancel();
        }
        // Step 2: authoritative DB commit preserving terminal state and UnknownSideEffect fencing.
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
        rt.changes.notify();
        ack.ok_or(Error::OutcomeUnknown)
    }
    pub(super) fn start(&mut self, rt: Runtime, lane: Lane, relay: Relay) {
        let id = lane.active.turn_id.clone();
        let session_id = lane.active.session_id.clone();
        let init_cap = rt.providers.route(&lane.active.summary.backend_id).map_or(
            core::SteerCapability::Unsupported,
            |r| {
                if r.native().is_none() {
                    core::SteerCapability::ActiveToolBoundary
                } else {
                    core::SteerCapability::CancelAndRequeue
                }
            },
        );
        let is_maint = lane.draft.is_some() || lane.utility.is_some();
        let token = Control::with_steer(steer::SteerMailbox::new(init_cap, is_maint));
        let unknown_side_effect = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = token.clone();
        let unknown_flag = unknown_side_effect.clone();
        let worker = rt.clone();
        let initial = lane.clone();
        let cancels = self.cancels.clone();
        let services = self.services.clone();
        let done_id = id.clone();
        // Registration and cancellation are serialized on the scheduler. The
        // response cannot become visible before this token is installed.
        let slot = CancelSlot {
            control: token.clone(),
            session_id: session_id.clone(),
            unknown_side_effect: unknown_side_effect.clone(),
        };
        cancels.insert(id.clone(), slot);
        let result = spawn_worker("live-turn", move || {
            let mut host = Host::new_with_services(
                worker.clone(),
                initial,
                stop,
                unknown_flag,
                services.clone(),
            );
            let run_result = host.execute();
            services.approvals.cancel_turn(&done_id);
            host.control.steer().drain_preempted();
            if let Err(error) = run_result {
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
            cancels.remove(&done_id);
        });
        match result {
            Ok(handle) => {
                self.entries.insert(
                    id,
                    WorkerEntry {
                        control: token,
                        session_id,
                        unknown_side_effect,
                        handle,
                    },
                );
            }
            Err(_) => {
                self.cancels.remove(&id);
                rt.fail(lane, ErrorCode::BackendUnavailable);
            }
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
struct Host {
    rt: Runtime,
    services: LiveServices,
    lane: Lane,
    control: Control,
    token: TurnCancel,
    unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    coalescer: coalesce::DeltaCoalescer,
    cache_meta: Option<context::cache::CacheMeta>,
    has_exact_usage: bool,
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
    work_root: Option<w3_work::files::Root>,
    mcp_lazy: bool,
    shadow: tools::patch_tool::TurnShadowTracker,
    round_index: u32,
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
    fn new(
        rt: Runtime,
        lane: Lane,
        control: Control,
        unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self::new_with_services(
            rt,
            lane,
            control,
            unknown_side_effect,
            LiveServices::default(),
        )
    }
    fn new_with_services(
        rt: Runtime,
        lane: Lane,
        control: Control,
        unknown_side_effect: std::sync::Arc<std::sync::atomic::AtomicBool>,
        services: LiveServices,
    ) -> Self {
        let token = control.0.lock().unwrap_or_else(|e| e.into_inner()).clone();
        use ring::rand::SecureRandom;
        let mut seed = Entropy([0; 32]);
        if ring::rand::SystemRandom::new().fill(&mut seed.0).is_err() {
            token.cancel()
        }
        let (issuer, verifier) = core::PlatformHandlePair::bootstrap(&mut seed);
        Self {
            cwd: None,
            work_root: None,
            mcp_lazy: false,
            shadow: Default::default(),
            round_index: 0,
            images: None,
            rt,
            services,
            lane,
            control,
            token,
            unknown_side_effect,
            coalescer: coalesce::DeltaCoalescer::default(),
            cache_meta: None,
            has_exact_usage: false,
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
            self.control.steer().reset_for_new_attempt();
            self.cwd = None;
            self.work_root = None;
            self.mcp_lazy = false;
            self.round_index = 0;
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
            self.coalescer.reset();
            self.cache_meta = None;
            self.has_exact_usage = false;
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
    fn assemble_structured(
        &self,
        route: &providers::Route,
        tools: &[agent::ToolDefinition],
        capsule: &core::HandoffCapsule,
    ) -> Result<context::assemble::AssembledPrompt> {
        let a = self.lane.active.clone();
        let api = route.api;
        let endpoint = route.cache_key_endpoint().map(str::to_owned);
        let tools_owned: Vec<agent::ToolDefinition> = tools
            .iter()
            .map(|t| agent::ToolDefinition {
                name: t.name.clone(),
                schema: t.schema.clone(),
            })
            .collect();
        let ws_instr = self.lane.resources.workspace_instructions.clone();
        let diff_tail = self.lane.resources.diff_annotations_l3.clone();
        let goal = self.lane.text.clone();
        let through = capsule.manifest.high_watermark.get();
        let observed_at_ms = now().map_or(0, |n| n.get());
        let mut assembled = self.rt.store.db.write(move |db| {
            let s = SessionSummary::get(db, &a.session_id)?;
            let b = Bot::get(db, &a.summary.bot_id)?;
            let media = db
                .query_row(
                    "SELECT tokens FROM context_media WHERE session=? AND bot=? AND turn=?",
                    rusqlite::params![
                        a.session_id.as_str(),
                        a.summary.bot_id.as_str(),
                        a.turn_id.as_str()
                    ],
                    |r| r.get::<_, u32>(0),
                )
                .ok()
                .map_or(0, u64::from);
            let out = context::assemble::assemble(
                db,
                context::assemble::AssembleInput {
                    session: &s,
                    bot: &b,
                    backend_id: &a.summary.backend_id,
                    model_id: &a.summary.model_id,
                    api,
                    endpoint: endpoint.as_deref(),
                    tools: &tools_owned,
                    workspace_instructions: ws_instr.as_deref(),
                    current_user_input: &goal,
                    through_seq: through,
                    observed_at_ms,
                    git_dirty_summary: None,
                    quota_warning: None,
                    citations: Vec::new(),
                    media_tokens: media,
                    diff_annotations_tail: diff_tail.as_deref(),
                },
            )?;
            if out.masked_through_seq.is_some() {
                context::cache::save_masked_through_seq(db, &a.session_id, out.masked_through_seq)?;
            }
            Ok(out)
        })?;
        if self.lane.state.epoch() != core::ExecutionEpoch::initial() {
            if !capsule.completed_tool_receipts.is_empty() || !capsule.decisions.is_empty() {
                let mut from_cap = agent::StructuredPrompt::from_capsule(capsule, &self.redactor)
                    .map_err(|_| Error::Denied)?;
                from_cap.prompt_cache_key = assembled.structured.prompt_cache_key;
                assembled.structured = from_cap;
            } else if assembled.structured.l2_compaction_summary.is_none()
                && assembled.structured.l2_turns.is_empty()
                && !capsule.timeline_digest.is_empty()
            {
                assembled.structured.l2_compaction_summary = Some(capsule.timeline_digest.clone());
            }
        }
        Ok(assembled)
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
        let mut extra_tool_bytes = 0usize;
        let native_agent = route.native();
        self.cache_meta = None;
        self.has_exact_usage = false;
        self.mcp_lazy = false;
        let mut structured_bytes = None;
        let (driver, transport): (Box<dyn agent::AgentDriver>, _) = match native_agent {
            Some(agent) => {
                if regular {
                    let assembled = self.assemble_structured(&route, &[], &prompt)?;
                    self.cache_meta = Some(assembled.meta);
                }
                native::driver_for(agent)?
            }
            None => {
                self.work_root = if regular {
                    self.lane
                        .resources
                        .root
                        .as_ref()
                        .map(|r| r.to_work_root(self.lane.active.session_id.clone()))
                        .transpose()?
                } else {
                    None
                };
                let mut driver = direct_for_turn(
                    &route,
                    self.max_tokens()?,
                    regular,
                    self.work_root.is_some(),
                );
                let mcp_lazy = regular
                    && self
                        .rt
                        .store
                        .mcp_session_is_lazy(self.lane.active.session_id.as_str());
                self.mcp_lazy = mcp_lazy;
                if mcp_lazy {
                    driver.tools.extend(crate::mcp::exposure::lazy_meta_tools());
                }
                let full_decl = context::declarations(&driver)?;
                declarations = if self.work_root.is_some() || mcp_lazy {
                    let base = context::declarations(&direct(&route, self.max_tokens()?, regular))?;
                    extra_tool_bytes = full_decl.saturating_sub(base) as usize * 4;
                    base
                } else {
                    full_decl
                };
                if regular {
                    let assembled = self.assemble_structured(&route, &driver.tools, &prompt)?;
                    assembled
                        .structured
                        .validate(&self.redactor)
                        .map_err(|e| match e {
                            hex_agent::AgentError::Budget | hex_agent::AgentError::TooLarge => {
                                Error::Rpc(ErrorCode::ContextOverflow)
                            }
                            _ => Error::Denied,
                        })?;
                    structured_bytes = Some(context::assemble::structured_rendered_len(
                        &assembled.structured,
                    ));
                    self.cache_meta = Some(assembled.meta);
                    (
                        Box::new(agent::StructuredDirectLlm {
                            backend: driver,
                            prompt: assembled.structured,
                        }),
                        core::BackendTransport::DirectLlm,
                    )
                } else {
                    (Box::new(driver), core::BackendTransport::DirectLlm)
                }
            }
        };
        if regular {
            let a = self.lane.active.clone();
            let attached = !self.lane.resources.items.is_empty();
            let bytes = match structured_bytes {
                Some(n) => {
                    self.lane
                        .resources
                        .host
                        .as_ref()
                        .ok_or(Error::Denied)?
                        .running()?;
                    n
                }
                None => self.lane.rendered_len(&prompt, &self.redactor)?,
            };
            self.rt.store.db.call(move |db| {
                context::check_rendered(
                    db,
                    &a.session_id,
                    &a.summary,
                    bytes.saturating_add(extra_tool_bytes),
                    attached,
                    Some(declarations),
                )
            })?;
        }
        let native = native_agent.is_some();
        if let Some(agent) = native_agent {
            self.cwd = Some(NativeDirectory::prepare(
                agent,
                self.lane.resources.root.as_ref(),
                &self.rt.store,
                &self.lane.active.session_id,
            )?);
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
        if native
            && self.lane.resources.root.is_some()
            && let Some(plan) = self.native_plan(&route)?
        {
            return self.request_native(runtime, spec, driver.as_ref(), attr, plan);
        }
        let mut observed = Observation::default();
        let result = runtime
            .open_live(self, driver.as_ref(), spec, attr, token)
            .map_err(|_| Error::Denied)?
            .run_blocking(&mut observed);
        self.coalescer.close();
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
    direct_for_turn(route, max_tokens, with_tools, false)
}

pub(in crate::transport::wire) fn direct_for_turn(
    route: &providers::Route,
    max_tokens: u32,
    with_tools: bool,
    with_workspace_coding_tools: bool,
) -> agent::DirectLlmBackend {
    let mut all_tools = if with_tools {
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
    };
    if with_tools && with_workspace_coding_tools {
        all_tools.extend(tools::coding_tools());
    }
    agent::DirectLlmBackend {
        api: route.api,
        model: route.model.clone(),
        max_tokens,
        tools: all_tools,
    }
}

struct Prepared {
    spec: agent::OpenSpec,
    driver: Box<dyn agent::AgentDriver>,
    attr: agent::Attribution,
    native: bool,
}
