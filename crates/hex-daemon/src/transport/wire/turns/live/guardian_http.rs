//! Isolated one-shot HTTP runner for [`super::guardian::GuardianReviewSession`].
//!
//! Resolves `background_utility_route` while bypassing `context/utility.rs::idle()` (only
//! verifying `!session.archived` and route validity), then runs a tool-free (`tools: []`,
//! `max_tokens: 160`, `0` retries) request through `hex_agent::TurnRuntime` with a `400ms`
//! hard deadline and zero idle RAM/processes.

use super::*;
use hex_agent::AgentDriver;
use ring::rand::SecureRandom;
use rusqlite::OptionalExtension;
use std::sync::mpsc;

const GUARDIAN_MAX_OUTPUT_TOKENS: u32 = 160;
const GUARDIAN_STREAM_CAP_BYTES: usize = 1_024;
const GUARDIAN_CANCEL_POLL_MS: u64 = 20;

struct GuardianHttpSpec {
    providers: Providers,
    route: std::sync::Arc<providers::Route>,
    auth: agent::Auth,
    ready: agent::Ready,
    protocol: core::ProtocolAxis,
    rubric: &'static str,
    prompt_goal: String,
    timeout_ms: u64,
    cancel: TurnCancel,
}

pub(super) fn wait_with_parent_cancel<T>(
    rx: mpsc::Receiver<Result<T>>,
    timeout: Duration,
    parent_cancel: &TurnCancel,
    guardian_cancel: &TurnCancel,
) -> Result<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if parent_cancel.is_cancelled() {
            guardian_cancel.cancel();
            return Err(Error::Stale);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            guardian_cancel.cancel();
            return Err(Error::Timeout);
        }
        let slice = remaining.min(Duration::from_millis(GUARDIAN_CANCEL_POLL_MS));
        match rx.recv_timeout(slice) {
            Ok(res) => return res,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                guardian_cancel.cancel();
                return Err(Error::Stopped);
            }
        }
    }
}

pub(super) fn dispatch_utility_route(
    rt: &Runtime,
    session_id: &SessionId,
    rubric: &'static str,
    prompt_goal: String,
    timeout: Duration,
    parent_cancel: &TurnCancel,
) -> Result<String> {
    if parent_cancel.is_cancelled() {
        return Err(Error::Stale);
    }
    let sid = session_id.clone();
    let backend = rt.store.db.call(move |db| {
        let session = SessionSummary::get(db, &sid)?;
        // Only require !archived; NEVER call w3_work::idle() because the parent turn is running.
        require(!session.archived)?;
        Ok(db
            .query_row(
                "SELECT backend FROM background_utility_route WHERE singleton=1",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(BackendId::new))
    })?;
    if parent_cancel.is_cancelled() {
        return Err(Error::Stale);
    }
    let Some(backend) = backend else {
        return Err(Error::Exhausted);
    };
    let route = rt.providers.route(&backend).ok_or(Error::Denied)?;
    require(route.composer && route.native().is_none())?;
    rt.providers.valid_now(&backend)?;
    let (auth, mut ready, protocol) = route.readiness()?;
    if route.local_service() {
        ready = agent::Ready::Ready;
    }
    let providers = rt.providers.clone();
    let guardian_cancel = TurnCancel::default();
    let cancel_handle = guardian_cancel.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let timeout_ms = (timeout.as_millis() as u64).max(1);
    let spec = GuardianHttpSpec {
        providers,
        route,
        auth,
        ready,
        protocol,
        rubric,
        prompt_goal,
        timeout_ms,
        cancel: cancel_handle,
    };
    std::thread::Builder::new()
        .name("guardian-review".into())
        .spawn(move || {
            let _ = tx.send(run_guardian_http(spec));
        })?;
    wait_with_parent_cancel(rx, timeout, parent_cancel, &guardian_cancel)
}

fn run_guardian_http(http: GuardianHttpSpec) -> Result<String> {
    let GuardianHttpSpec {
        providers,
        route,
        auth,
        ready,
        protocol,
        rubric,
        prompt_goal,
        timeout_ms,
        cancel,
    } = http;
    let mut seed = Entropy([0; 32]);
    ring::rand::SystemRandom::new()
        .fill(&mut seed.0)
        .map_err(|_| Error::Stopped)?;
    let (issuer, verifier) = core::PlatformHandlePair::bootstrap(&mut seed);
    let (session_id, bot_id, turn_id) = (
        core::SessionId::from_uuid(uid()),
        core::BotId::from_uuid(uid()),
        core::TurnId::from_uuid(uid()),
    );
    let (attempt_id, request_id, run) = (
        core::AttemptId::from_uuid(uid()),
        core::RequestId::from_uuid(uid()),
        uid(),
    );
    let core_backend: core::BackendId = parse(route.id.as_str())?;
    let epoch = core::ExecutionEpoch::initial();
    let chain = core::FallbackChain::new(
        core::FallbackChainId::from_uuid(uid()),
        core::Revision::initial(),
        vec![core::FallbackSlot {
            backend_id: core_backend,
            model_id: route.model.clone(),
            pool_id: core::PoolId::new(&route.pool),
            effort: None,
            permission_profile: None,
            context_window_tokens: 8_192,
            allowed_data_egress: core::DataEgressScope::Unrestricted,
            capabilities: core::CapabilityMask::STREAMING,
        }],
        Default::default(),
    );
    let state = core::SwitchoverState::new(
        session_id,
        bot_id,
        turn_id,
        epoch,
        chain,
        agent::Mode::HostMediated,
    );
    let driver = agent::DirectLlmBackend {
        api: route.api,
        model: route.model.clone(),
        max_tokens: GUARDIAN_MAX_OUTPUT_TOKENS,
        tools: vec![],
    };
    let host_id = core::ExecutionHostId::local_host();
    let fence = agent::TurnDispatch {
        token: core::FencingToken::new(session_id, bot_id, turn_id, epoch),
        backend_id: core_backend,
        slot: 0,
        request: request_id,
        attempt: attempt_id,
        membership_revision: core::MemberVersion::initial(),
    };
    let mut backend = agent::AgentBackend::new(
        core_backend,
        host_id.clone(),
        "Guardian utility",
        core::BackendTransport::DirectLlm,
        core::CapabilityMask::STREAMING,
        driver.mode(),
        8_192,
    );
    backend.installation = core::InstallationAxis::Available;
    backend.auth = auth;
    backend.session_ready = ready;
    backend.protocol = protocol;
    let prompt = core::HandoffCapsule::build(core::HandoffCapsuleInput {
        capsule_id: core::CapsuleId::from_uuid(uid()),
        session_id,
        bot_id,
        turn_id,
        source_epoch: epoch,
        group_id: None,
        high_watermark: core::Seq::new(0),
        policy_revision: core::Revision::initial(),
        goal: prompt_goal,
        constraints: vec![rubric.into()],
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
        timeline_digest: String::new(),
        identity_header: core::CapsuleIdentityHeader {
            bot_id,
            soul_rev: core::SoulRev::initial(),
            soul_markdown: String::new(),
            memory_snippets: vec![],
        },
        payload_bytes: vec![],
    });
    let spec = agent::OpenSpec {
        fence,
        backend,
        run: issuer.mint_run_ref(run, host_id),
        credential_ref: Some(issuer.mint_secret_handle(&route.pool)),
        deadline_ms: timeout_ms,
        prompt,
    };
    let attr = agent::Attribution {
        record_id: core::UsageRecordId::from_uuid(uid()),
        account: None,
        workspace: None,
        domain: "guardian".into(),
        billing: core::BillingMode::UnknownPricing,
    };
    let mut host = GuardianHost {
        providers,
        backend_id: route.id.clone(),
        run,
        turn_id,
        epoch,
        started: Instant::now(),
        cancel: cancel.clone(),
        bound: None,
        queue: VecDeque::new(),
        verifier,
        redactor: core::SecretRedactor::new(),
        secret: Default::default(),
        output: String::new(),
        completed: false,
    };
    let mut runtime = agent::TurnRuntime::new(state);
    runtime
        .control(&mut host, Input::Start)
        .map_err(|_| Error::Denied)?;
    let mut observed = Observation::default();
    let stop = runtime
        .open_live(&mut host, &driver, spec, attr, cancel)
        .map_err(|_| Error::Denied)?
        .run_blocking(&mut observed)
        .map_err(|e| match e {
            agent::AgentError::Timeout => Error::Timeout,
            _ => Error::Stopped,
        })?;
    require(host.completed && stop == agent::Stop::Completed)?;
    if !host.secret.is_empty()
        && host
            .output
            .as_bytes()
            .windows(host.secret.len())
            .any(|w| w == host.secret.as_slice())
    {
        return Err(Error::Denied);
    }
    Ok(host.output)
}

struct GuardianHost {
    providers: Providers,
    backend_id: BackendId,
    run: core::UuidV7,
    turn_id: core::TurnId,
    epoch: core::ExecutionEpoch,
    started: Instant,
    cancel: TurnCancel,
    bound: Option<agent::TurnDispatch>,
    queue: VecDeque<agent::Outbound>,
    verifier: core::PlatformHandleVerifier,
    redactor: core::SecretRedactor,
    secret: zeroize::Zeroizing<Vec<u8>>,
    output: String,
    completed: bool,
}

impl agent::ResourcePort for GuardianHost {
    fn read(&mut self, _: &agent::TurnDispatch, _: agent::ScopedRead) -> agent::Result<String> {
        Err(Denied)
    }
}

impl AgentHostPort for GuardianHost {
    fn verifier(&self) -> &core::PlatformHandleVerifier {
        &self.verifier
    }
    fn redactor(&self) -> &core::SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> LogicalTime {
        LogicalTime::new(self.started.elapsed().as_millis() as u64)
    }
    fn workspace(&self, _: &agent::RunRef) -> agent::Result<String> {
        Err(Denied)
    }
    fn current(&self, f: &agent::TurnDispatch) -> bool {
        !self.cancel.is_cancelled()
            && self.bound.as_ref().is_none_or(|b| b == f)
            && f.token.epoch == self.epoch
            && f.token.turn_id == self.turn_id
    }
    fn claim_start(&mut self, s: &agent::OpenSpec) -> agent::Result<()> {
        if self.bound.is_some() || s.run.run_id() != self.run || !self.current(&s.fence) {
            return Err(Denied);
        }
        self.bound = Some(s.fence.clone());
        Ok(())
    }
    fn send(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
        c: Option<&core::SecretHandle>,
        io: agent::Outbound,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f)
            || r.run_id() != self.run
            || c.is_none()
            || !matches!(io, agent::Outbound::Http(_))
            || !self.current(f)
            || self.queue.len() >= 2
        {
            return Err(Denied);
        }
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: agent::Event) -> agent::Result<()> {
        Err(Denied)
    }
}

impl LiveHost for GuardianHost {
    fn bind(&mut self, s: &agent::OpenSpec) -> agent::Result<Transport> {
        if self.bound.as_ref() != Some(&s.fence)
            || s.run.run_id() != self.run
            || !self.current(&s.fence)
        {
            return Err(Denied);
        }
        self.providers
            .bind(&self.backend_id, &mut self.secret, None)
            .map_err(|_| Denied)
    }
    fn take(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
    ) -> agent::Result<Option<agent::Outbound>> {
        if self.bound.as_ref() != Some(f) || r.run_id() != self.run || !self.current(f) {
            return Err(Denied);
        }
        Ok(self.queue.pop_front())
    }
    fn max_tool_steps(&self) -> u16 {
        1
    }
}

impl agent::RuntimeHost for GuardianHost {
    fn timestamp(&self) -> core::TimestampMs {
        core::TimestampMs::new(now().map_or(0, |n| n.get()))
    }
    fn commit(
        &mut self,
        _: &core::SwitchoverState,
        effects: &[Effect],
        _: Option<&agent::Event>,
    ) -> agent::Result<()> {
        for effect in effects {
            match effect {
                Effect::EmitVisibleText { text, .. } => {
                    self.output.push_str(text);
                    if self.output.len() > GUARDIAN_STREAM_CAP_BYTES {
                        return Err(agent::AgentError::TooLarge);
                    }
                }
                Effect::TurnTerminated {
                    outcome: core::SwitchoverOutcome::Completed,
                } => self.completed = true,
                _ => {}
            }
        }
        Ok(())
    }
}
