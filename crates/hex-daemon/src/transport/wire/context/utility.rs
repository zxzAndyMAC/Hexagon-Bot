//! One tool-free request on the selected background binding. Reuse the live
//! host's grant, credential, cancellation, output guard and usage projection.
use super::*;
use rusqlite::OptionalExtension;

#[derive(Clone)]
pub(in crate::transport::wire) struct Snapshot {
    session: SessionSummary,
    group: Option<Group>,
    backend: BackendId,
}

fn selected(db: &Connection) -> Result<Option<BackendId>> {
    Ok(db
        .query_row(
            "SELECT backend FROM background_utility_route WHERE singleton=1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(BackendId::new))
}

impl Snapshot {
    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        let s = w3_work::idle(db, &self.session.session_id)?;
        require(s == self.session && selected(db)?.as_ref() == Some(&self.backend))?;
        if let Some(group) = &self.group {
            require(Group::get(db, &group.group_id)? == *group)?;
        }
        Ok(())
    }
}

pub(in crate::transport::wire) fn infer(
    k: &Kernel,
    session: &SessionSummary,
    group: Option<Group>,
    prompt: String,
) -> Result<Option<String>> {
    let Some(backend) = k.store.db.call(|db| selected(db))? else {
        return Ok(None);
    };
    let snapshot = Snapshot {
        session: session.clone(),
        group,
        backend: backend.clone(),
    };
    let route = k.providers.route(&backend).ok_or(Error::Denied)?;
    require(route.composer && route.native().is_none())?;
    let slot = FallbackSlot {
        backend_id: backend,
        model_id: route.model.clone(),
        effort: None,
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    let rt = Runtime {
        store: k.store.clone(),
        changes: k.changes.clone(),
        ledger: k.telemetry.clone(),
        providers: k.providers.clone(),
        spool: None,
    };
    let attempt = Uuid::now_v7();
    let mut host = background_host(
        rt,
        fresh().into(),
        slot,
        attempt,
        TurnCancel::default(),
        prompt,
    )?;
    host.lane.draft = None;
    host.lane.utility = Some(snapshot);
    host.lane.active.session_id = session.session_id.clone();
    let result = k
        .turn_host
        .utility(attempt, host.token.clone(), || submit(&mut host));
    k.store.db.write(move |db| {
        db.execute("UPDATE live_grants SET phase=CASE WHEN phase='dispatched' THEN 'fenced' ELSE 'closed' END
                    WHERE attempt=? AND phase IN ('reserved','claimed','dispatched')",[attempt.to_string()])?;
        Ok(())
    })?;
    usage::retire(&k.store, &k.telemetry, Some(attempt.to_string()))?;
    k.changes.notify();
    result.map(Some)
}

fn submit(host: &mut Host) -> Result<String> {
    let mut runtime = agent::TurnRuntime::new(host.lane.state.clone());
    runtime
        .control(host, Input::Start)
        .map_err(|_| Error::Denied)?;
    let prompt = host.prompt(None)?;
    let t = host.lane.active.summary.clone();
    let limit = host
        .rt
        .store
        .db
        .call(move |db| context::input_budget(db, &t.backend_id, &t.model_id))?;
    let input = agent::render(&prompt, &core::SecretRedactor::new()).map_err(|_| Error::Denied)?;
    if input.len().div_ceil(4) > limit as usize {
        return Err(Error::Rpc(ErrorCode::ContextOverflow));
    }
    let stop = host.request(&mut runtime, prompt)?;
    require(host.completed && stop == agent::Stop::Completed && host.output.len() <= 8192)?;
    host.guard(&host.output)?;
    Ok(std::mem::take(&mut host.output))
}

fn selected_slot_backend(db: &Connection, s: &SessionSummary, b: &Bot) -> Result<BackendId> {
    let chain = FallbackChain::get(db, &b.fallback_chain_id)?;
    selection::next_choice(db, &s.session_id, &b.bot_id)?
        .and_then(|(backend, model)| {
            chain
                .slots
                .iter()
                .find(|x| x.backend_id == backend && x.model_id == model)
        })
        .or_else(|| chain.slots.first())
        .map(|slot| slot.backend_id.clone())
        .ok_or(Error::Exhausted)
}

/// Strict `HttpOnly` backend resolver for front-door intent classification (`INV-D83-02`):
/// 1. Prefer `background_utility_route WHERE singleton=1` when it resolves to a valid HTTP route.
/// 2. Else, ONLY when `providers.dynamic()` is `true`, try the current session primary bot's
///    selected valid `HttpOnly` slot; if native or unavailable, fall back to
///    `providers.pick_internal_route(None, InternalRoutePolicy::HttpOnly)`.
/// 3. Never select a native CLI/ACP backend; preserve `dynamic() == false` loopback fixtures.
pub(in crate::transport::wire) fn resolve_http_utility_backend(
    db: &Connection,
    session: &SessionSummary,
    providers: &Providers,
) -> Result<Option<BackendId>> {
    if let Some(id) = selected(db)? {
        if providers.route(&id).is_some_and(|r| r.native().is_none())
            && providers.valid_now(&id).is_ok()
        {
            return Ok(Some(id));
        }
        if !providers.dynamic() {
            return Ok(None);
        }
    }
    if !providers.dynamic() {
        return Ok(None);
    }
    let candidate_bots: Vec<BotId> = match &session.target {
        SessionTarget::DirectBot { bot_id } => vec![bot_id.clone()],
        SessionTarget::GroupChat { group_id } => match Group::get(db, group_id) {
            Ok(group) => {
                let mut ids = Vec::with_capacity(group.member_bot_ids.len());
                if let GroupRoutingMode::LeadBot { lead_bot_id } = &group.policy.routing_mode {
                    ids.push(lead_bot_id.clone());
                }
                for id in group.member_bot_ids {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                ids
            }
            Err(_) => Vec::new(),
        },
    };
    for bot_id in candidate_bots {
        if let Ok(bot) = Bot::get(db, &bot_id)
            && let Ok(backend_id) = selected_slot_backend(db, session, &bot)
            && providers
                .pick_internal_route(Some(&backend_id), providers::InternalRoutePolicy::HttpOnly)
                .is_some()
        {
            return Ok(Some(backend_id));
        }
    }
    Ok(providers
        .pick_internal_route(None, providers::InternalRoutePolicy::HttpOnly)
        .map(|r| r.id.clone()))
}

const COMPACT_MAX_OUTPUT_TOKENS: u32 = 1_024;
const COMPACT_STREAM_CAP_BYTES: usize = 8_192;

fn effort_wire_str(effort: agent::Effort) -> String {
    match effort {
        agent::Effort::Level(level) => match level {
            agent::EffortLevel::Minimal => "minimal".into(),
            agent::EffortLevel::Low => "low".into(),
            agent::EffortLevel::Medium => "medium".into(),
            agent::EffortLevel::High => "high".into(),
            agent::EffortLevel::XHigh => "xhigh".into(),
            agent::EffortLevel::Max => "max".into(),
        },
        agent::Effort::Budget(tokens) => tokens.to_string(),
    }
}

struct BoundedUtilitySpec {
    providers: Providers,
    route: std::sync::Arc<providers::Route>,
    auth: agent::Auth,
    ready: agent::Ready,
    protocol: core::ProtocolAxis,
    prompt_goal: String,
    timeout_ms: u64,
    max_output_tokens: u32,
    effort: Option<String>,
    cancel: TurnCancel,
}

/// Runs a single tool-free online inference on a detached thread with a hard `rx.recv_timeout`
/// deadline and `TurnCancel` abort, touching zero SQLite connections while HTTP is in flight
/// (`P0-7`, `INV-ADE-24`).
pub(in crate::transport::wire) fn infer_bounded(
    providers: Providers,
    backend: BackendId,
    prompt: String,
    deadline: Duration,
    cancel: Option<TurnCancel>,
) -> Result<Option<String>> {
    infer_bounded_with_budget(
        providers,
        backend,
        prompt,
        deadline,
        COMPACT_MAX_OUTPUT_TOKENS,
        None,
        cancel,
    )
}

/// Runs a single tool-free bounded HTTP utility inference with explicit output token budget
/// and optional reasoning effort (applied only when confirmed supported by the route's
/// `EffortSpec`, safely ignored otherwise — `INV-D83-02`).
pub(in crate::transport::wire) fn infer_bounded_with_budget(
    providers: Providers,
    backend: BackendId,
    prompt: String,
    deadline: Duration,
    max_output_tokens: u32,
    effort: Option<agent::Effort>,
    cancel: Option<TurnCancel>,
) -> Result<Option<String>> {
    let Some(route) = providers.route(&backend) else {
        return Ok(None);
    };
    if route.native().is_some() || providers.valid_now(&backend).is_err() {
        return Ok(None);
    }
    let (auth, mut ready, protocol) = match route.readiness() {
        Ok(state) => state,
        Err(_) => return Ok(None),
    };
    if route.local_service() {
        ready = agent::Ready::Ready;
    }
    let resolved_effort = effort.and_then(|e| {
        let raw = effort_wire_str(e);
        route.effort(Some(raw.as_str())).ok().flatten().map(|_| raw)
    });
    let cancel = cancel.unwrap_or_default();
    let worker_cancel = cancel.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Result<String>>(1);
    let timeout_ms = (deadline.as_millis() as u64).max(1);
    let spec = BoundedUtilitySpec {
        providers,
        route,
        auth,
        ready,
        protocol,
        prompt_goal: prompt,
        timeout_ms,
        max_output_tokens: max_output_tokens.max(1),
        effort: resolved_effort,
        cancel: worker_cancel,
    };
    std::thread::Builder::new()
        .name("compact-online".into())
        .spawn(move || {
            let _ = tx.send(run_bounded_http(spec));
        })?;
    let end = std::time::Instant::now() + deadline;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Stopped);
        }
        let Some(remaining) = end.checked_duration_since(std::time::Instant::now()) else {
            cancel.cancel();
            return Ok(None);
        };
        let step = remaining.min(Duration::from_millis(25));
        match rx.recv_timeout(step) {
            Ok(Ok(text)) => {
                return if cancel.is_cancelled() {
                    Err(Error::Stopped)
                } else {
                    Ok(Some(text))
                };
            }
            Ok(Err(_)) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return if cancel.is_cancelled() {
                    Err(Error::Stopped)
                } else {
                    Ok(None)
                };
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn run_bounded_http(spec: BoundedUtilitySpec) -> Result<String> {
    use hex_agent::AgentDriver;
    use ring::rand::SecureRandom;

    let BoundedUtilitySpec {
        providers,
        route,
        auth,
        ready,
        protocol,
        prompt_goal,
        timeout_ms,
        max_output_tokens,
        effort,
        cancel,
    } = spec;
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
            effort: effort.clone(),
            permission_profile: None,
            context_window_tokens: 32_768,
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
        max_tokens: max_output_tokens,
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
        "Compact utility",
        core::BackendTransport::DirectLlm,
        core::CapabilityMask::STREAMING,
        driver.mode(),
        32_768,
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
        constraints: vec![],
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
    let open = agent::OpenSpec {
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
        domain: "compact".into(),
        billing: core::BillingMode::UnknownPricing,
    };
    let mut host = BoundedUtilityHost {
        providers,
        backend_id: route.id.clone(),
        effort,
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
        .open_live(&mut host, &driver, open, attr, cancel)
        .map_err(|_| Error::Denied)?
        .run_blocking(&mut observed)
        .map_err(|e| match e {
            agent::AgentError::Timeout => Error::Timeout,
            _ => Error::Stopped,
        })?;
    // Length stops do not set the reducer's Completed flag. Only a complete JSON
    // document can be salvaged, and callers still validate their own typed schema.
    require(
        (host.completed && stop == agent::Stop::Completed)
            || (stop == agent::Stop::Truncated
                && !host.output.trim().is_empty()
                && utility::parse_strict_json::<serde_json::Value>(&host.output).is_ok()),
    )?;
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

struct BoundedUtilityHost {
    providers: Providers,
    backend_id: BackendId,
    effort: Option<String>,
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

impl agent::ResourcePort for BoundedUtilityHost {
    fn read(&mut self, _: &agent::TurnDispatch, _: agent::ScopedRead) -> agent::Result<String> {
        Err(Denied)
    }
}

impl AgentHostPort for BoundedUtilityHost {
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

impl LiveHost for BoundedUtilityHost {
    fn bind(&mut self, s: &agent::OpenSpec) -> agent::Result<Transport> {
        if self.bound.as_ref() != Some(&s.fence)
            || s.run.run_id() != self.run
            || !self.current(&s.fence)
        {
            return Err(Denied);
        }
        self.providers
            .bind(&self.backend_id, &mut self.secret, self.effort.as_deref())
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

impl agent::RuntimeHost for BoundedUtilityHost {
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
                    if self.output.len() > COMPACT_STREAM_CAP_BYTES {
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

#[cfg(test)]
mod d83_utility_tests {
    use super::*;
    use serde_json::Value;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn spawn_capture_server()
    -> Result<(std::net::SocketAddr, std::thread::JoinHandle<Option<Value>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().ok()?;
            stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut chunk).ok()?;
                if n == 0 {
                    return None;
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let content_len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while buf.len() < header_end + content_len {
                let n = stream.read(&mut chunk).ok()?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let body: Value =
                serde_json::from_slice(&buf[header_end..header_end + content_len]).ok()?;
            let resp = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"{\\\"ok\\\":true}\"}}]}\n\n",
                "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            Some(body)
        });
        Ok((addr, handle))
    }

    #[test]
    fn d83_infer_bounded_with_budget_forwards_max_tokens_and_supported_low_effort() -> Result<()> {
        let key = [0x83; 32];
        let (addr, srv) = spawn_capture_server()?;
        let endpoint = format!("http://{addr}/v1/chat/completions");
        let svc_id = ServiceId::new(fresh());
        let bid = BackendId::new(fresh());
        let service = ServiceView {
            id: svc_id,
            rev: SafeU64::from_u32(1),
            preset_id: None,
            brand_key: None,
            name: "d83-effort-unit".into(),
            protocol: ModelServiceProtocol::OpenAiChat,
            endpoint_display: endpoint,
            enabled: true,
            key_state: ServiceKeyState::LocalNoKey,
            test_state: ServiceTestState::Untested,
            model_count: 1,
            is_background_utility: true,
            is_image_generation: false,
        };
        let model = ModelDescriptor {
            id: "gpt-5".into(),
            display_name: Some("GPT-5".into()),
            context_window: Some(128_000),
            max_output_tokens: Some(4_096),
            supports_tools: true,
            supports_vision: false,
            effort_spec: EffortSpec::Levels {
                values: vec!["low".into(), "medium".into(), "high".into()],
                default_value: Some("medium".into()),
            },
        };
        let route = std::sync::Arc::new(providers::Route::service(
            bid.clone(),
            service,
            model,
            None,
            false,
        )?);
        let providers = Providers::with_test_routes(key, vec![route])?;

        let out = infer_bounded_with_budget(
            providers,
            bid,
            "classify".into(),
            Duration::from_millis(4_500),
            256,
            Some(agent::Effort::Level(agent::EffortLevel::Low)),
            None,
        )?;
        assert_eq!(out.as_deref(), Some("{\"ok\":true}"));
        let body = srv
            .join()
            .map_err(|_| Error::Invalid)?
            .ok_or(Error::Invalid)?;
        assert_eq!(body["max_tokens"].as_u64(), Some(256));
        assert_eq!(body["reasoning_effort"].as_str(), Some("low"));
        Ok(())
    }
}
