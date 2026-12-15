use hex_agent::live::{
    HttpBinding, LiveHost, Observation, SteerDisposition, SteerPayload, ToolCallExecution,
    ToolCallIntent, ToolExecutionOutcome, Transport, TurnCancel,
};
use hex_agent::*;
use hex_core::{
    self as c, CounterBasis, DecisionInput, DomainEffect, SecretRedactor, UsageDelta, UsageLedger,
    UuidV7,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, oneshot};

type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn uid(seq: u16, tag: &str) -> UuidV7 {
    let mut tail = [0u8; 8];
    tail.copy_from_slice(&c::sha256(tag.as_bytes()).as_bytes()[..8]);
    UuidV7::from_parts(1, seq, tail)
}

fn handle_pair() -> &'static (c::PlatformHandleIssuer, c::PlatformHandleVerifier) {
    static PAIR: OnceLock<(c::PlatformHandleIssuer, c::PlatformHandleVerifier)> = OnceLock::new();
    PAIR.get_or_init(|| c::PlatformHandlePair::bootstrap(&mut c::SeededEntropy::from_seed(77)))
}

fn read_file_tool() -> ToolDefinition {
    ToolDefinition {
        name: "read_file".into(),
        schema: json!({
            "type": "object",
            "required": ["path"],
            "properties": {"path": {"type": "string"}},
            "additionalProperties": false
        }),
    }
}

fn structured_prompt() -> StructuredPrompt {
    StructuredPrompt {
        l0_system: "Static L0 system prompt".into(),
        l1_workspace_memory: Some("Static L1 workspace rules".into()),
        l2_compaction_summary: Some("Earlier compacted context".into()),
        l2_turns: vec![
            PromptTurn {
                role: PromptTurnRole::User,
                content: "u0".into(),
            },
            PromptTurn {
                role: PromptTurnRole::Assistant,
                content: "a0".into(),
            },
        ],
        l3_user_input: "Inspect files and report".into(),
        prompt_cache_key: None,
    }
}

/// Strict UsageProjector-equivalent identity check (`hex-telemetry/src/usage.rs:22-35`).
fn assert_no_usage_identity_conflict(
    ledger: &mut UsageLedger,
    seen_finals: &mut BTreeMap<(c::AttemptId, c::RequestId, String), usize>,
    delta: UsageDelta,
) -> Result<()> {
    let key = (
        delta.attempt_id,
        delta.request_id,
        delta.accounting_domain.clone(),
    );
    if delta.basis == CounterBasis::Final {
        let count = seen_finals.entry(key).or_insert(0);
        *count += 1;
        if *count > 1 {
            return Err(AgentError::Conflict);
        }
    }
    ledger.ingest(delta);
    Ok(())
}

struct MultiToolHost {
    transport: Option<Transport>,
    queue: VecDeque<Outbound>,
    redactor: SecretRedactor,
    start: Instant,
    bound: Option<TurnDispatch>,
    next_req_seq: u16,
    duplicate_request_id: bool,
    max_steps: u16,
    tool_outcomes: VecDeque<ToolExecutionOutcome>,
    tool_calls_seen: Vec<ToolCallIntent>,
    steer_queue: VecDeque<SteerPayload>,
    steer_delay_polls: usize,
    resolved_steers: Vec<(c::RequestId, String, SteerDisposition)>,
    confirmed_steers: Vec<(c::RequestId, String, SteerDisposition)>,
    minted_requests: Vec<c::RequestId>,
    events: Vec<Payload>,
    ledger: UsageLedger,
    final_usage_per_request: BTreeMap<(c::AttemptId, c::RequestId, String), usize>,
    on_tool_start: Option<Arc<Notify>>,
}

impl MultiToolHost {
    fn new(api: Api, addr: std::net::SocketAddr) -> Result<Self> {
        Ok(Self {
            transport: Some(Transport::Http(HttpBinding::loopback(api, addr)?)),
            queue: VecDeque::new(),
            redactor: SecretRedactor::new(),
            start: Instant::now(),
            bound: None,
            next_req_seq: 100,
            duplicate_request_id: false,
            max_steps: 32,
            tool_outcomes: VecDeque::new(),
            tool_calls_seen: Vec::new(),
            steer_queue: VecDeque::new(),
            steer_delay_polls: 0,
            resolved_steers: Vec::new(),
            confirmed_steers: Vec::new(),
            minted_requests: Vec::new(),
            events: Vec::new(),
            ledger: UsageLedger::default(),
            final_usage_per_request: BTreeMap::new(),
            on_tool_start: None,
        })
    }
}

impl ResourcePort for MultiToolHost {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}

impl AgentHostPort for MultiToolHost {
    fn verifier(&self) -> &c::PlatformHandleVerifier {
        &handle_pair().1
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> c::LogicalTime {
        c::LogicalTime::new(self.start.elapsed().as_millis() as u64)
    }
    fn claim_start(&mut self, spec: &OpenSpec) -> Result<()> {
        if self.bound.is_some() {
            return Err(AgentError::Denied);
        }
        self.bound = Some(spec.fence.clone());
        self.minted_requests.push(spec.fence.request);
        Ok(())
    }
    fn workspace(&self, _: &RunRef) -> Result<String> {
        Ok("/workspace".into())
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        self.bound.as_ref().is_none_or(|b| b == f)
    }
    fn send(
        &mut self,
        _: &RunRef,
        f: &TurnDispatch,
        key: Option<&c::SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        if self.bound.as_ref() != Some(f) || key.is_some() != matches!(io, Outbound::Http(_)) {
            return Err(AgentError::Denied);
        }
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: Event) -> Result<()> {
        Err(AgentError::Denied)
    }
}

impl RuntimeHost for MultiToolHost {
    fn timestamp(&self) -> c::TimestampMs {
        c::TimestampMs::new(self.now().as_u64())
    }
    fn commit(
        &mut self,
        _: &c::SwitchoverState,
        effects: &[DomainEffect],
        event: Option<&Event>,
    ) -> Result<()> {
        for effect in effects {
            if let DomainEffect::RecordUsage { delta, .. } = effect {
                assert_no_usage_identity_conflict(
                    &mut self.ledger,
                    &mut self.final_usage_per_request,
                    *delta.clone(),
                )?;
            }
        }
        if let Some(ev) = event {
            self.events.push(ev.payload.clone());
        }
        Ok(())
    }
}

impl LiveHost for MultiToolHost {
    fn bind(&mut self, spec: &OpenSpec) -> Result<Transport> {
        if self.bound.as_ref() != Some(&spec.fence) {
            return Err(AgentError::Denied);
        }
        self.transport.take().ok_or(AgentError::Denied)
    }
    fn take(&mut self, _: &RunRef, f: &TurnDispatch) -> Result<Option<Outbound>> {
        if self.bound.as_ref() != Some(f) {
            return Err(AgentError::Stale);
        }
        Ok(self.queue.pop_front())
    }
    fn max_tool_steps(&self) -> u16 {
        self.max_steps
    }
    fn next_tool_round_request(&mut self, fence: &TurnDispatch) -> Result<c::RequestId> {
        if self.bound.as_ref() != Some(fence) {
            return Err(AgentError::Stale);
        }
        if self.duplicate_request_id {
            return Ok(fence.request);
        }
        self.next_req_seq = self.next_req_seq.saturating_add(1);
        let next = c::RequestId::from_uuid(uid(self.next_req_seq, "round-req"));
        let mut updated = fence.clone();
        updated.request = next;
        self.bound = Some(updated);
        self.minted_requests.push(next);
        Ok(next)
    }
    fn begin_tool_execution(
        &mut self,
        fence: &TurnDispatch,
        call: ToolCallIntent,
    ) -> Result<ToolExecutionOutcome> {
        if self.bound.as_ref() != Some(fence) {
            return Err(AgentError::Stale);
        }
        self.tool_calls_seen.push(call);
        if let Some(notify) = &self.on_tool_start {
            notify.notify_one();
        }
        Ok(self.tool_outcomes.pop_front().unwrap_or_else(|| {
            ToolExecutionOutcome::Ready(ToolCallExecution {
                content: "default tool output".into(),
                is_error: false,
            })
        }))
    }
    fn poll_steer(&mut self, fence: &TurnDispatch) -> Result<Option<SteerPayload>> {
        if self.bound.as_ref() != Some(fence) {
            return Err(AgentError::Stale);
        }
        if self.steer_delay_polls > 0 {
            self.steer_delay_polls -= 1;
            return Ok(None);
        }
        Ok(self.steer_queue.pop_front())
    }
    fn confirm_steer_injected(&mut self, fence: &TurnDispatch, steer_id: &str) -> Result<()> {
        if self.bound.as_ref() != Some(fence) {
            return Err(AgentError::Stale);
        }
        self.confirmed_steers.push((
            fence.request,
            steer_id.to_owned(),
            SteerDisposition::Injected,
        ));
        Ok(())
    }
    fn resolve_steer(
        &mut self,
        fence: &TurnDispatch,
        steer_id: &str,
        disposition: SteerDisposition,
    ) -> Result<()> {
        if self.bound.as_ref() != Some(fence) {
            return Err(AgentError::Stale);
        }
        self.resolved_steers
            .push((fence.request, steer_id.to_owned(), disposition));
        if disposition == SteerDisposition::Injected {
            self.confirm_steer_injected(fence, steer_id)?;
        }
        Ok(())
    }
}

fn setup_lane(model: &str) -> (TurnRuntime, OpenSpec, Attribution) {
    let session = c::SessionId::from_uuid(uid(10, "sess"));
    let bot = c::BotId::from_uuid(uid(11, "bot"));
    let turn = c::TurnId::from_uuid(uid(12, "turn"));
    let epoch = c::ExecutionEpoch::initial();
    let token = c::FencingToken::new(session, bot, turn, epoch);
    let backend_id = c::BackendId::from_uuid(uid(13, "backend"));
    let host_id = c::ExecutionHostId::local_host();

    let mut backend = AgentBackend::new(
        backend_id,
        host_id.clone(),
        "direct-loop",
        c::BackendTransport::DirectLlm,
        c::CapabilityMask::all(),
        Mode::HostMediated,
        128_000,
    );
    backend.installation = c::InstallationAxis::Available;
    backend.auth = Auth::Authenticated;
    backend.session_ready = Ready::Ready;

    let chain = c::FallbackChain::new(
        c::FallbackChainId::from_uuid(uid(14, "chain")),
        c::Revision::initial(),
        vec![c::FallbackSlot {
            backend_id,
            model_id: model.into(),
            pool_id: c::PoolId::new("pool-1"),
            effort: None,
            permission_profile: None,
            context_window_tokens: 128_000,
            allowed_data_egress: c::DataEgressScope::Unrestricted,
            capabilities: c::CapabilityMask::all(),
        }],
        Default::default(),
    );
    let lane = TurnRuntime::new(c::SwitchoverState::new(
        session,
        bot,
        turn,
        epoch,
        chain,
        Mode::HostMediated,
    ));
    let issuer = &handle_pair().0;
    let spec = OpenSpec {
        fence: TurnDispatch {
            token,
            backend_id,
            slot: 0,
            attempt: c::AttemptId::from_uuid(uid(15, "attempt")),
            request: c::RequestId::from_uuid(uid(16, "req-0")),
            membership_revision: c::MemberVersion::initial(),
        },
        run: issuer.mint_run_ref(uid(17, "run"), host_id),
        credential_ref: Some(issuer.mint_secret_handle("cred-ref")),
        deadline_ms: 15_000,
        backend,
        prompt: HandoffCapsule::build(c::HandoffCapsuleInput {
            capsule_id: c::CapsuleId::from_uuid(uid(18, "cap")),
            session_id: session,
            group_id: None,
            bot_id: bot,
            turn_id: turn,
            source_epoch: epoch,
            high_watermark: c::Seq::ZERO,
            policy_revision: c::Revision::initial(),
            goal: "Inspect files and report".into(),
            constraints: Vec::new(),
            reply_slot: "reply-1".into(),
            workspace_snapshot: c::WorkspaceSnapshot {
                scope: c::WorkspaceScope::Unbound,
                git_branch: None,
                git_head: None,
                dirty_files: Vec::new(),
            },
            decisions: Vec::new(),
            completed_tool_receipts: Vec::new(),
            pending_effects: Vec::new(),
            timeline_digest: String::new(),
            identity_header: c::CapsuleIdentityHeader {
                bot_id: bot,
                soul_rev: c::SoulRev::initial(),
                soul_markdown: String::new(),
                memory_snippets: Vec::new(),
            },
            payload_bytes: Vec::new(),
        }),
    };
    let attribution = Attribution {
        record_id: c::UsageRecordId::from_uuid(uid(19, "usage-0")),
        account: None,
        workspace: None,
        domain: "test".into(),
        billing: c::BillingMode::UnknownPricing,
    };
    (lane, spec, attribution)
}

async fn read_http_json_body(stream: &mut TcpStream) -> std::io::Result<Value> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "eof before headers",
            ));
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]);
    let content_len: usize = headers
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = &buf[header_end..header_end + content_len];
    serde_json::from_slice(body)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

async fn write_sse_response(stream: &mut TcpStream, body: &str) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

#[tokio::test]
async fn anthropic_multi_tool_loop_mints_fresh_request_ids_preserves_signed_thinking_and_kv_prefix()
-> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let sig0 = "EqQBCgIYAhIMRoundZeroSignedThinkingBlob0123456789ABCDEF==";
    let red0 = "ErUBCgIYAhIMRoundZeroRedactedThinkingBlob9876543210FEDC==";
    let sig1 = "EqQBCgIYAhIMRoundOneSignedThinkingBlobAABBCCDDEEFF001122==";

    let sse_round0 = format!(
        concat!(
            "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m0\",\"usage\":{{\"input_tokens\":50,\"output_tokens\":1}}}}}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"thinking\",\"thinking\":\"\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"thinking_delta\",\"thinking\":\"Plan step 1\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"signature_delta\",\"signature\":\"{sig0}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":1,\"content_block\":{{\"type\":\"redacted_thinking\",\"data\":\"{red0}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":1}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":2,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"read_file\",\"input\":{{}}}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":2,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\\\"path\\\":\\\"a.rs\\\"}}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":2}}\n\n",
            "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":10}}}}\n\n",
            "data: {{\"type\":\"message_stop\"}}\n\n"
        ),
        sig0 = sig0,
        red0 = red0,
    );
    let sse_round1 = format!(
        concat!(
            "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m1\",\"usage\":{{\"input_tokens\":80,\"cache_read_input_tokens\":50,\"output_tokens\":1}}}}}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"thinking\",\"thinking\":\"\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"thinking_delta\",\"thinking\":\"Plan step 2\"}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"signature_delta\",\"signature\":\"{sig1}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
            "data: {{\"type\":\"content_block_start\",\"index\":1,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"t2\",\"name\":\"read_file\",\"input\":{{}}}}}}\n\n",
            "data: {{\"type\":\"content_block_delta\",\"index\":1,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\\\"path\\\":\\\"b.rs\\\"}}\"}}}}\n\n",
            "data: {{\"type\":\"content_block_stop\",\"index\":1}}\n\n",
            "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":12}}}}\n\n",
            "data: {{\"type\":\"message_stop\"}}\n\n"
        ),
        sig1 = sig1,
    );
    let sse_round2 = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m2\",\"usage\":{\"input_tokens\":110,\"cache_read_input_tokens\":80,\"output_tokens\":1}}}\n\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"All done!\"}}\n\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":8}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );

    let server = async move {
        let mut bodies = Vec::new();
        for sse in [&sse_round0, &sse_round1, sse_round2] {
            let (mut s, _) = listener.accept().await?;
            bodies.push(read_http_json_body(&mut s).await?);
            write_sse_response(&mut s, sse).await?;
        }
        Ok::<Vec<Value>, std::io::Error>(bodies)
    };

    let (mut lane, spec, attr) = setup_lane("claude-sonnet-4");
    let attempt_id = spec.fence.attempt;
    let mut host = MultiToolHost::new(Api::AnthropicMessages, addr)?;
    host.tool_outcomes
        .push_back(ToolExecutionOutcome::Ready(ToolCallExecution {
            content: "fn a() {}".into(),
            is_error: false,
        }));
    host.tool_outcomes
        .push_back(ToolExecutionOutcome::Ready(ToolCallExecution {
            content: "fn b() {}".into(),
            is_error: false,
        }));
    // Enqueue one h2A live steer; it will be injected at the Round 0 -> Round 1 tool boundary.
    host.steer_queue.push_back(SteerPayload {
        steer_id: "steer-boundary-1".into(),
        text: "Also check b.rs carefully".into(),
    });

    lane.control(&mut host, DecisionInput::Start)?;
    let driver = StructuredDirectLlm {
        backend: DirectLlmBackend {
            api: Api::AnthropicMessages,
            model: "claude-sonnet-4".into(),
            max_tokens: 1024,
            tools: vec![read_file_tool()],
        },
        prompt: structured_prompt(),
    };
    let cancel = TurnCancel::default();
    let turn = lane.open_live(&mut host, &driver, spec, attr, cancel)?;
    let mut obs = Observation::default();

    let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
    let stop = turn_res?;
    let bodies = server_res?;
    assert_eq!(stop, Stop::Completed);
    assert_eq!(bodies.len(), 3);

    // 1. Fresh RequestId per round + 3 clean UsageLedger records without IdentityConflict.
    assert_eq!(host.minted_requests.len(), 3);
    assert_ne!(host.minted_requests[0], host.minted_requests[1]);
    assert_ne!(host.minted_requests[1], host.minted_requests[2]);
    assert_ne!(host.minted_requests[0], host.minted_requests[2]);
    for &req_id in &host.minted_requests {
        assert!(host.ledger.record_for(attempt_id, req_id, "test").is_some());
    }

    // 2. KV-cache prefix immutability across all 3 HTTP requests.
    let base_msg_len = bodies[0]["messages"].as_array().ok_or("b0")?.len();
    for b in &bodies[1..] {
        assert_eq!(b["system"], bodies[0]["system"]);
        assert_eq!(b["tools"], bodies[0]["tools"]);
        let msgs = b["messages"].as_array().ok_or("msgs")?;
        assert_eq!(
            &msgs[..base_msg_len],
            bodies[0]["messages"].as_array().ok_or("b0")?.as_slice()
        );
    }

    // 3. Signed & redacted thinking prepended verbatim on Round 1 & Round 2, NEVER leaked to events.
    let r1_msgs = bodies[1]["messages"].as_array().ok_or("r1")?;
    assert_eq!(r1_msgs[base_msg_len]["content"][0]["type"], "thinking");
    assert_eq!(r1_msgs[base_msg_len]["content"][0]["signature"], sig0);
    assert_eq!(
        r1_msgs[base_msg_len]["content"][1]["type"],
        "redacted_thinking"
    );
    assert_eq!(r1_msgs[base_msg_len]["content"][1]["data"], red0);
    assert_eq!(r1_msgs[base_msg_len]["content"][2]["type"], "tool_use");
    assert_eq!(
        r1_msgs[base_msg_len + 1]["content"][1]["text"],
        "<steering_instruction>Also check b.rs carefully</steering_instruction>"
    );

    let r2_msgs = bodies[2]["messages"].as_array().ok_or("r2")?;
    assert_eq!(r2_msgs[base_msg_len + 2]["content"][0]["signature"], sig1);

    let events_dbg = format!("{:?}", host.events);
    assert!(!events_dbg.contains(sig0));
    assert!(!events_dbg.contains(red0));
    assert!(!events_dbg.contains(sig1));

    // 4. confirm_steer_injected fired exactly once for the injected steer.
    assert_eq!(
        host.confirmed_steers,
        vec![(
            host.minted_requests[1],
            "steer-boundary-1".into(),
            SteerDisposition::Injected,
        )]
    );
    Ok(())
}

#[tokio::test]
async fn deepseek_multi_tool_and_natural_completion_steer_preserves_reasoning_and_prefix() -> Check
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let sse_r0 = concat!(
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Read a.rs first\"}}]}\n\n",
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"id\":\"c0\",\"choices\":[],\"usage\":{\"prompt_tokens\":40,\"completion_tokens\":10}}\n\n",
        "data: [DONE]\n\n"
    );
    let sse_r1 = concat!(
        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"Looks good\"}}]}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Initial answer.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":60,\"completion_tokens\":8}}\n\n",
        "data: [DONE]\n\n"
    );
    let sse_r2 = concat!(
        "data: {\"id\":\"c2\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Revised after steer.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"c2\",\"choices\":[],\"usage\":{\"prompt_tokens\":75,\"completion_tokens\":6}}\n\n",
        "data: [DONE]\n\n"
    );

    let server = async move {
        let mut bodies = Vec::new();
        for sse in [sse_r0, sse_r1, sse_r2] {
            let (mut s, _) = listener.accept().await?;
            bodies.push(read_http_json_body(&mut s).await?);
            write_sse_response(&mut s, sse).await?;
        }
        Ok::<Vec<Value>, std::io::Error>(bodies)
    };

    let (mut lane, spec, attr) = setup_lane("deepseek-reasoner");
    let mut host = MultiToolHost::new(Api::OpenAiChat, addr)?;
    host.tool_outcomes
        .push_back(ToolExecutionOutcome::Ready(ToolCallExecution {
            content: "fn a() {}".into(),
            is_error: false,
        }));
    // Enqueue steer after round 0 tool check -> wait: we test natural-completion steer by
    // pushing a steer right after round 0 finishes, or simpler: test tool-boundary None then
    // steer arriving on round 1! Let's enqueue steer inside `begin_tool_execution`? No,
    // `poll_steer` is called after Round 0's tool, so to hit Round 1 natural completion let's
    // test with a custom wrapper or inject at Round 0 and verify Round 1 natural completion too.
    // Here we queue TWO steers: one at Round 0 tool boundary and one at Round 1 natural stop!
    host.steer_queue.push_back(SteerPayload {
        steer_id: "steer-tool-boundary".into(),
        text: "Include summary".into(),
    });
    host.steer_queue.push_back(SteerPayload {
        steer_id: "steer-natural-stop".into(),
        text: "Now add one final line".into(),
    });

    lane.control(&mut host, DecisionInput::Start)?;
    let driver = StructuredDirectLlm {
        backend: DirectLlmBackend {
            api: Api::OpenAiChat,
            model: "deepseek-reasoner".into(),
            max_tokens: 1024,
            tools: vec![read_file_tool()],
        },
        prompt: structured_prompt(),
    };
    let turn = lane.open_live(&mut host, &driver, spec, attr, TurnCancel::default())?;
    let mut obs = Observation::default();

    let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
    assert_eq!(turn_res?, Stop::Completed);
    let bodies = server_res?;
    assert_eq!(bodies.len(), 3);

    // Round 1 preserves DeepSeek reasoning_content + tool_calls + tool result + steer.
    let base_len = bodies[0]["messages"].as_array().ok_or("b0")?.len();
    assert_eq!(
        bodies[1]["messages"][base_len]["reasoning_content"],
        "Read a.rs first"
    );
    assert_eq!(
        bodies[1]["messages"][base_len + 2]["content"],
        "<steering_instruction>Include summary</steering_instruction>"
    );

    // Round 2 preserves Round 1 assistant text + reasoning_content + natural-completion steer.
    let r2_msgs = bodies[2]["messages"].as_array().ok_or("r2")?;
    assert_eq!(r2_msgs[base_len + 3]["content"], "Initial answer.");
    assert_eq!(r2_msgs[base_len + 3]["reasoning_content"], "Looks good");
    assert_eq!(
        r2_msgs[base_len + 4]["content"],
        "<steering_instruction>Now add one final line</steering_instruction>"
    );
    assert_eq!(host.confirmed_steers.len(), 2);
    Ok(())
}

#[tokio::test]
async fn tool_step_guard_enforces_max_tool_steps_and_returns_turn_limit() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let make_sse = |i: usize| {
        format!(
            "data: {{\"id\":\"c{i}\",\"choices\":[{{\"index\":0,\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"call_{i}\",\"type\":\"function\",\"function\":{{\"name\":\"read_file\",\"arguments\":\"{{\\\"path\\\":\\\"f{i}.rs\\\"}}\"}}}}]}}}}]}}\n\n\
             data: {{\"id\":\"c{i}\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
             data: [DONE]\n\n"
        )
    };

    let server = async move {
        // Expect 3 HTTP requests: Round 0 (step 1), Round 1 (step 2), Round 2 (hits limit -> stops!).
        for i in 0..3 {
            let (mut s, _) = listener.accept().await?;
            let _ = read_http_json_body(&mut s).await?;
            write_sse_response(&mut s, &make_sse(i)).await?;
        }
        // Must NOT receive a 4th HTTP request.
        assert!(
            tokio::time::timeout(Duration::from_millis(80), listener.accept())
                .await
                .is_err()
        );
        Ok::<(), std::io::Error>(())
    };

    let (mut lane, spec, attr) = setup_lane("gpt-5");
    let mut host = MultiToolHost::new(Api::OpenAiChat, addr)?;
    host.max_steps = 2;
    lane.control(&mut host, DecisionInput::Start)?;
    let driver = StructuredDirectLlm {
        backend: DirectLlmBackend {
            api: Api::OpenAiChat,
            model: "gpt-5".into(),
            max_tokens: 512,
            tools: vec![read_file_tool()],
        },
        prompt: structured_prompt(),
    };
    let turn = lane.open_live(&mut host, &driver, spec, attr, TurnCancel::default())?;
    let mut obs = Observation::default();

    let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
    server_res?;
    assert_eq!(turn_res?, Stop::TurnLimit);
    // Executed strictly 2 tool steps, never the 3rd.
    assert_eq!(host.tool_calls_seen.len(), 2);
    Ok(())
}

#[tokio::test]
async fn approval_wait_releases_http_socket_and_preserves_thinking_on_approve_and_deny() -> Check {
    for approved in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (approval_tx, approval_rx) = oneshot::channel();
        let sig = "EqQBCgIYAhIMPreservedAcrossApprovalWaitSignature123456789==";

        let sse_r0 = format!(
            concat!(
                "data: {{\"type\":\"message_start\",\"message\":{{\"id\":\"m0\",\"usage\":{{\"input_tokens\":30,\"output_tokens\":1}}}}}}\n\n",
                "data: {{\"type\":\"content_block_start\",\"index\":0,\"content_block\":{{\"type\":\"thinking\",\"thinking\":\"\"}}}}\n\n",
                "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"thinking_delta\",\"thinking\":\"Need approval\"}}}}\n\n",
                "data: {{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{{\"type\":\"signature_delta\",\"signature\":\"{sig}\"}}}}\n\n",
                "data: {{\"type\":\"content_block_stop\",\"index\":0}}\n\n",
                "data: {{\"type\":\"content_block_start\",\"index\":1,\"content_block\":{{\"type\":\"tool_use\",\"id\":\"toolu_app\",\"name\":\"read_file\",\"input\":{{}}}}}}\n\n",
                "data: {{\"type\":\"content_block_delta\",\"index\":1,\"delta\":{{\"type\":\"input_json_delta\",\"partial_json\":\"{{\\\"path\\\":\\\"secret.rs\\\"}}\"}}}}\n\n",
                "data: {{\"type\":\"content_block_stop\",\"index\":1}}\n\n",
                "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"tool_use\"}},\"usage\":{{\"output_tokens\":9}}}}\n\n",
                "data: {{\"type\":\"message_stop\"}}\n\n"
            ),
            sig = sig
        );
        let sse_r1 = concat!(
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":50,\"output_tokens\":1}}}\n\n",
            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Acknowledged.\"}}\n\n",
            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
            "data: {\"type\":\"message_stop\"}\n\n"
        );

        let server = async move {
            let (mut s0, _) = listener.accept().await?;
            let _ = read_http_json_body(&mut s0).await?;
            write_sse_response(&mut s0, &sse_r0).await?;
            // Prove Round 0 HTTP socket is closed/released BEFORE approval is resolved!
            let mut eof_buf = [0u8; 16];
            let n = tokio::time::timeout(Duration::from_secs(2), s0.read(&mut eof_buf))
                .await
                .map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "socket still open")
                })??;
            assert_eq!(
                n, 0,
                "Round 0 HTTP socket must close before approval completes"
            );
            drop(s0);

            if approved {
                let _ = approval_tx.send(Ok(ToolCallExecution {
                    content: "approved content".into(),
                    is_error: false,
                }));
            } else {
                // Dropping sender or sending is_error=true both report denial without losing context.
                let _ = approval_tx.send(Ok(ToolCallExecution {
                    content: "User denied tool execution".into(),
                    is_error: true,
                }));
            }

            let (mut s1, _) = listener.accept().await?;
            let r1_body = read_http_json_body(&mut s1).await?;
            write_sse_response(&mut s1, sse_r1).await?;
            Ok::<Value, std::io::Error>(r1_body)
        };

        let (mut lane, spec, attr) = setup_lane("claude-sonnet-4");
        let mut host = MultiToolHost::new(Api::AnthropicMessages, addr)?;
        host.tool_outcomes
            .push_back(ToolExecutionOutcome::Pending(approval_rx));
        lane.control(&mut host, DecisionInput::Start)?;
        let driver = StructuredDirectLlm {
            backend: DirectLlmBackend {
                api: Api::AnthropicMessages,
                model: "claude-sonnet-4".into(),
                max_tokens: 1024,
                tools: vec![read_file_tool()],
            },
            prompt: structured_prompt(),
        };
        let turn = lane.open_live(&mut host, &driver, spec, attr, TurnCancel::default())?;
        let mut obs = Observation::default();

        let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
        assert_eq!(turn_res?, Stop::Completed);
        let r1_body = server_res?;
        let msgs = r1_body["messages"].as_array().ok_or("msgs")?;
        let assistant = &msgs[msgs.len() - 2];
        let user = &msgs[msgs.len() - 1];
        assert_eq!(assistant["content"][0]["signature"], sig);
        if approved {
            assert_eq!(user["content"][0]["content"], "approved content");
            assert!(user["content"][0].get("is_error").is_none());
        } else {
            assert_eq!(user["content"][0]["content"], "User denied tool execution");
            assert_eq!(user["content"][0]["is_error"], true);
        }
    }
    Ok(())
}

#[tokio::test]
async fn cancel_during_approval_wait_aborts_immediately_without_next_http_round() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (_approval_tx, approval_rx) = oneshot::channel::<Result<ToolCallExecution>>();
    let tool_started = Arc::new(Notify::new());

    let sse_r0 = concat!(
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );

    let cancel = TurnCancel::default();
    let cancel_trigger = cancel.clone();
    let started_wait = tool_started.clone();

    let server = async move {
        let (mut s0, _) = listener.accept().await?;
        let _ = read_http_json_body(&mut s0).await?;
        write_sse_response(&mut s0, sse_r0).await?;
        started_wait.notified().await;
        cancel_trigger.cancel();
        // Verify no Round 1 HTTP request is ever attempted after cancel.
        assert!(
            tokio::time::timeout(Duration::from_millis(80), listener.accept())
                .await
                .is_err()
        );
        Ok::<(), std::io::Error>(())
    };

    let (mut lane, spec, attr) = setup_lane("gpt-5");
    let mut host = MultiToolHost::new(Api::OpenAiChat, addr)?;
    host.on_tool_start = Some(tool_started);
    host.tool_outcomes
        .push_back(ToolExecutionOutcome::Pending(approval_rx));
    lane.control(&mut host, DecisionInput::Start)?;
    let driver = StructuredDirectLlm {
        backend: DirectLlmBackend {
            api: Api::OpenAiChat,
            model: "gpt-5".into(),
            max_tokens: 512,
            tools: vec![read_file_tool()],
        },
        prompt: structured_prompt(),
    };
    let turn = lane.open_live(&mut host, &driver, spec, attr, cancel)?;
    let mut obs = Observation::default();

    let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
    server_res?;
    assert_eq!(turn_res?, Stop::Cancelled);
    Ok(())
}

#[tokio::test]
async fn duplicate_request_id_rejected_fail_closed_and_echo_guard_persists_across_rounds() -> Check
{
    // Part A: Reusing the same RequestId on Round 1 fails closed with AgentError::Conflict.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let sse_r0 = concat!(
            "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let server = async move {
            let (mut s0, _) = listener.accept().await?;
            let _ = read_http_json_body(&mut s0).await?;
            write_sse_response(&mut s0, sse_r0).await?;
            Ok::<(), std::io::Error>(())
        };
        let (mut lane, spec, attr) = setup_lane("gpt-5");
        let mut host = MultiToolHost::new(Api::OpenAiChat, addr)?;
        host.duplicate_request_id = true;
        lane.control(&mut host, DecisionInput::Start)?;
        let driver = StructuredDirectLlm {
            backend: DirectLlmBackend {
                api: Api::OpenAiChat,
                model: "gpt-5".into(),
                max_tokens: 512,
                tools: vec![read_file_tool()],
            },
            prompt: structured_prompt(),
        };
        let turn = lane.open_live(&mut host, &driver, spec, attr, TurnCancel::default())?;
        let mut obs = Observation::default();
        let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
        server_res?;
        assert_eq!(turn_res, Err(AgentError::Conflict));
    }

    // Part B: echo_guard stays active across Round 1 and blocks API key canary leakage.
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let sse_r0 = concat!(
            "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let sse_r1_leak = concat!(
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"leak fixture-only-canary\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let server = async move {
            for sse in [sse_r0, sse_r1_leak] {
                let (mut s, _) = listener.accept().await?;
                let _ = read_http_json_body(&mut s).await?;
                write_sse_response(&mut s, sse).await?;
            }
            Ok::<(), std::io::Error>(())
        };
        let (mut lane, spec, attr) = setup_lane("gpt-5");
        let mut host = MultiToolHost::new(Api::OpenAiChat, addr)?;
        lane.control(&mut host, DecisionInput::Start)?;
        let driver = StructuredDirectLlm {
            backend: DirectLlmBackend {
                api: Api::OpenAiChat,
                model: "gpt-5".into(),
                max_tokens: 512,
                tools: vec![read_file_tool()],
            },
            prompt: structured_prompt(),
        };
        let turn = lane.open_live(&mut host, &driver, spec, attr, TurnCancel::default())?;
        let mut obs = Observation::default();
        let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
        server_res?;
        assert_eq!(turn_res, Err(AgentError::Denied));
        assert!(
            !format!("{:?}", host.events).contains("fixture-only-canary"),
            "echo_guard must prevent key publication on Round 1+"
        );
    }
    Ok(())
}

#[tokio::test]
async fn natural_completion_at_max_steps_queues_steer_and_commits_completed() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;

    let sse_r0 = concat!(
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let sse_r1 = concat!(
        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Final natural answer.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );

    let server = async move {
        for sse in [sse_r0, sse_r1] {
            let (mut s, _) = listener.accept().await?;
            let _ = read_http_json_body(&mut s).await?;
            write_sse_response(&mut s, sse).await?;
        }
        // Must NOT issue a 3rd HTTP request when step limit is already exhausted.
        assert!(
            tokio::time::timeout(Duration::from_millis(80), listener.accept())
                .await
                .is_err()
        );
        Ok::<(), std::io::Error>(())
    };

    let (mut lane, spec, attr) = setup_lane("gpt-5");
    let mut host = MultiToolHost::new(Api::OpenAiChat, addr)?;
    host.max_steps = 1;
    // Skip poll_steer on Round 0 tool boundary so steer arrives at Round 1 natural completion.
    host.steer_delay_polls = 1;
    host.steer_queue.push_back(SteerPayload {
        steer_id: "steer-at-limit".into(),
        text: "Follow up after this turn".into(),
    });
    lane.control(&mut host, DecisionInput::Start)?;
    let driver = StructuredDirectLlm {
        backend: DirectLlmBackend {
            api: Api::OpenAiChat,
            model: "gpt-5".into(),
            max_tokens: 512,
            tools: vec![read_file_tool()],
        },
        prompt: structured_prompt(),
    };
    let turn = lane.open_live(&mut host, &driver, spec, attr, TurnCancel::default())?;
    let mut obs = Observation::default();

    let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
    server_res?;
    assert_eq!(turn_res?, Stop::Completed);
    assert_eq!(host.minted_requests.len(), 2);
    assert_eq!(
        host.resolved_steers,
        vec![(
            host.minted_requests[1],
            "steer-at-limit".into(),
            SteerDisposition::QueuedAfterActive,
        )]
    );
    assert!(host.confirmed_steers.is_empty());
    Ok(())
}

#[tokio::test]
async fn dropped_approval_channel_returns_unavailable_without_next_http_round() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (approval_tx, approval_rx) = oneshot::channel::<Result<ToolCallExecution>>();
    let tool_started = Arc::new(Notify::new());
    let started_wait = tool_started.clone();

    let sse_r0 = concat!(
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_0\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]}}]}\n\n",
        "data: {\"id\":\"c0\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );

    let server = async move {
        let (mut s0, _) = listener.accept().await?;
        let _ = read_http_json_body(&mut s0).await?;
        write_sse_response(&mut s0, sse_r0).await?;
        started_wait.notified().await;
        // Drop sender without replying: must fail closed with Unavailable, never fabricate denial.
        drop(approval_tx);
        assert!(
            tokio::time::timeout(Duration::from_millis(80), listener.accept())
                .await
                .is_err()
        );
        Ok::<(), std::io::Error>(())
    };

    let (mut lane, spec, attr) = setup_lane("gpt-5");
    let mut host = MultiToolHost::new(Api::OpenAiChat, addr)?;
    host.on_tool_start = Some(tool_started);
    host.tool_outcomes
        .push_back(ToolExecutionOutcome::Pending(approval_rx));
    lane.control(&mut host, DecisionInput::Start)?;
    let driver = StructuredDirectLlm {
        backend: DirectLlmBackend {
            api: Api::OpenAiChat,
            model: "gpt-5".into(),
            max_tokens: 512,
            tools: vec![read_file_tool()],
        },
        prompt: structured_prompt(),
    };
    let turn = lane.open_live(&mut host, &driver, spec, attr, TurnCancel::default())?;
    let mut obs = Observation::default();

    let (turn_res, server_res) = tokio::join!(turn.run(&mut obs), server);
    server_res?;
    assert_eq!(turn_res, Err(AgentError::Unavailable));
    Ok(())
}
