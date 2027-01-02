use super::*;
use hex_core::{self as c, DecisionInput as Input, UuidV7};
use serde_json::json;
use std::{collections::VecDeque, time::Instant};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
mod ade_p0;
mod blocking;
mod d25;
mod effort;
mod media;
mod native_stream;
mod p1b_mcp;
mod p1c_engines;
mod probe;
pub(super) mod requests;
mod speech;
const GREETING: &str = "Reply only Hi. Do not use tools, read files, or make changes.";
fn uid(n: u16) -> UuidV7 {
    UuidV7::from_parts(1, n, [1; 8])
}
struct Host {
    mcp: Option<p1b_mcp::Dispatch>,
    next: u16,
    transport: Option<Transport>,
    assets: Option<Result<AuthorizedAttachments>>,
    queue: VecDeque<Outbound>,
    verifier: PlatformHandleVerifier,
    redactor: SecretRedactor,
    dir: tempfile::TempDir,
    start: Instant,
    claimed: Option<TurnDispatch>,
    events: Vec<Payload>,
    committed: Option<std::sync::mpsc::Sender<Payload>>,
    ledger: c::UsageLedger,
    billable: (i64, i64),
    visible: Arc<Notify>,
    cancel_on_text: Option<TurnCancel>,
    live: bool,
}
impl ResourcePort for Host {
    fn attachments(&mut self, f: &TurnDispatch, _: &str) -> Result<AuthorizedAttachments> {
        if self.claimed.as_ref() != Some(f) {
            return Err(Denied);
        }
        self.assets.take().unwrap_or_else(|| Ok(Default::default()))
    }
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(Denied)
    }
}
impl AgentHostPort for Host {
    fn verifier(&self) -> &PlatformHandleVerifier {
        &self.verifier
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> LogicalTime {
        LogicalTime::new(self.start.elapsed().as_millis() as u64)
    }
    fn workspace(&self, _: &RunRef) -> Result<String> {
        self.dir.path().to_str().map(String::from).ok_or(Denied)
    }
    fn claim_start(&mut self, s: &OpenSpec) -> Result<()> {
        if self.claimed.is_some() {
            return Err(Denied);
        }
        self.claimed = Some(s.fence.clone());
        Ok(())
    }
    fn current(&self, f: &TurnDispatch) -> bool {
        self.claimed.as_ref().is_none_or(|bound| bound == f)
    }
    fn send(
        &mut self,
        r: &RunRef,
        f: &TurnDispatch,
        key: Option<&SecretHandle>,
        mut io: Outbound,
    ) -> Result<()> {
        if self.claimed.as_ref() != Some(f)
            || r.run_id() != uid(7)
            || key.is_some() != matches!(io, Outbound::Http(_))
        {
            return Err(Denied);
        }
        // D25 projection at the last hop: only the constant greeting goes on the wire.
        if self.live {
            match &mut io {
                Outbound::Cli { stdin, .. } => *stdin = GREETING.into(),
                Outbound::Rpc(bytes) => {
                    let mut v: Value = serde_json::from_slice(bytes).map_err(|_| Denied)?;
                    if v["method"] == "session/prompt" {
                        v["params"]["prompt"] = json!([{"type":"text","text":GREETING}]);
                        io = rpc(v)?;
                    }
                }
                Outbound::Http(req) => {
                    req.body["messages"] = json!([{"role":"user","content":GREETING}]);
                    req.body["thinking"] = json!({"type":"disabled"});
                    if req.body["max_tokens"] != 32 || !req.body["tools"].is_null() {
                        return Err(Denied);
                    }
                }
                _ => {}
            }
        }
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: Event) -> Result<()> {
        Err(Denied)
    }
}
impl RuntimeHost for Host {
    fn accepts_rich_tools(&self) -> bool {
        true
    }
    fn timestamp(&self) -> c::TimestampMs {
        c::TimestampMs::new(self.now().as_u64())
    }
    fn commit(
        &mut self,
        _: &c::SwitchoverState,
        effects: &[c::DomainEffect],
        event: Option<&Event>,
    ) -> Result<()> {
        for e in effects {
            match e {
                c::DomainEffect::RecordUsage { delta, .. } => {
                    let d = self.ledger.ingest(*delta.clone());
                    self.billable.0 += d.billable_input_delta;
                    self.billable.1 += d.billable_output_delta;
                }
                c::DomainEffect::EmitVisibleText { .. } => {
                    self.visible.notify_one();
                    if let Some(token) = &self.cancel_on_text {
                        token.cancel()
                    }
                }
                _ => {}
            }
        }
        if let Some(e) = event {
            if self.live {
                match &e.payload {
                    Payload::Delta(_, s) | Payload::Snapshot(_, s) | Payload::ThinkingDelta(s) => {
                        self.redactor.inspect(s).map_err(|_| Denied)?
                    }
                    Payload::ToolRichEvent(_)
                    | Payload::ToolObserved(_)
                    | Payload::Intent { .. }
                    | Payload::ToolArgumentsDelta { .. } => return Err(Denied),
                    _ => {}
                }
            } else {
                self.events.push(e.payload.clone());
                if let Some(sender) = &self.committed {
                    let _ = sender.send(e.payload.clone());
                }
            }
        }
        Ok(())
    }
}
impl LiveHost for Host {
    fn next_tool_round_request(&mut self, f: &TurnDispatch) -> Result<c::RequestId> {
        if self.mcp.is_none() || self.claimed.as_ref() != Some(f) {
            return Err(AgentError::Incompatible);
        }
        self.next += 1;
        let request = c::RequestId::from_uuid(uid(self.next));
        self.claimed = Some(TurnDispatch {
            request,
            ..f.clone()
        });
        Ok(request)
    }
    fn execute_tool(
        &mut self,
        f: &TurnDispatch,
        call: ToolCallIntent,
    ) -> Result<ToolCallExecution> {
        if self.claimed.as_ref() != Some(f) {
            return Err(Stale);
        }
        self.mcp.as_mut().ok_or(AgentError::Incompatible)?(call)
    }
    fn bind(&mut self, spec: &OpenSpec) -> Result<Transport> {
        if self.claimed.as_ref() != Some(&spec.fence) || spec.run.run_id() != uid(7) {
            return Err(Denied);
        }
        self.transport.take().ok_or(Denied)
    }
    fn take(&mut self, run: &RunRef, f: &TurnDispatch) -> Result<Option<Outbound>> {
        if self.claimed.as_ref() != Some(f) || run.run_id() != uid(7) {
            return Err(Denied);
        }
        Ok(self.queue.pop_front())
    }
}

struct Case {
    lane: TurnRuntime,
    host: Host,
    spec: OpenSpec,
    driver: Box<dyn AgentDriver>,
    attribution: Attribution,
    cancel: TurnCancel,
}
fn setup(
    route: Transport,
    driver: impl AgentDriver + 'static,
    acp: bool,
    live: bool,
) -> Result<Case> {
    struct Random([u8; 32]);
    impl c::Entropy for Random {
        fn fill_bytes(&mut self, dest: &mut [u8]) {
            dest.copy_from_slice(&self.0)
        }
    }
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| Denied)?;
    let (issuer, verifier) = c::PlatformHandlePair::bootstrap(&mut Random(bytes));
    let mut host = Host {
        mcp: None,
        next: 50,
        transport: Some(route),
        queue: VecDeque::new(),
        verifier,
        redactor: SecretRedactor::new(),
        dir: tempfile::tempdir().map_err(|_| Unavailable)?,
        start: Instant::now(),
        claimed: None,
        events: vec![],
        assets: None,
        committed: None,
        ledger: Default::default(),
        billable: (0, 0),
        visible: Default::default(),
        cancel_on_text: None,
        live,
    };
    let session = c::SessionId::from_uuid(uid(1));
    let bot = c::BotId::from_uuid(uid(2));
    let turn = c::TurnId::from_uuid(uid(3));
    let epoch = c::ExecutionEpoch::initial();
    let slot = |id, pool| c::FallbackSlot {
        backend_id: c::BackendId::from_uuid(uid(id)),
        model_id: driver.model().unwrap_or("native").into(),
        pool_id: c::PoolId::new(pool),
        effort: None,
        permission_profile: None,
        context_window_tokens: 4096,
        allowed_data_egress: c::DataEgressScope::Unrestricted,
        capabilities: c::CapabilityMask::all(),
    };
    let mut slots = vec![slot(4, "one")];
    if !live {
        slots.extend([slot(5, "one"), slot(6, "two")]);
    }
    let chain = c::FallbackChain::new(
        c::FallbackChainId::from_uuid(uid(8)),
        c::Revision::initial(),
        slots,
        Default::default(),
    );
    let mut lane = TurnRuntime::new(c::SwitchoverState::new(
        session,
        bot,
        turn,
        epoch,
        chain,
        driver.mode(),
    ));
    lane.control(&mut host, Input::Start)?;
    let fence = TurnDispatch {
        token: FencingToken::new(session, bot, turn, epoch),
        slot: 0,
        backend_id: c::BackendId::from_uuid(uid(4)),
        attempt: c::AttemptId::from_uuid(uid(9)),
        request: c::RequestId::from_uuid(uid(10)),
        membership_revision: MemberVersion::initial(),
    };
    let prompt = HandoffCapsule::build(c::HandoffCapsuleInput {
        capsule_id: c::CapsuleId::from_uuid(uid(11)),
        session_id: session,
        group_id: None,
        bot_id: bot,
        turn_id: turn,
        source_epoch: epoch,
        high_watermark: c::Seq::ZERO,
        policy_revision: c::Revision::initial(),
        goal: GREETING.into(),
        constraints: vec![],
        reply_slot: "m".into(),
        workspace_snapshot: c::WorkspaceSnapshot {
            scope: c::WorkspaceScope::Unbound,
            git_branch: None,
            git_head: None,
            dirty_files: vec![],
        },
        decisions: vec![],
        completed_tool_receipts: vec![],
        pending_effects: vec![],
        timeline_digest: "".into(),
        identity_header: c::CapsuleIdentityHeader {
            bot_id: bot,
            soul_rev: c::SoulRev::initial(),
            soul_markdown: "".into(),
            memory_snippets: vec![],
        },
        payload_bytes: vec![],
    });
    let http = driver.mode() == Mode::HostMediated;
    let id = c::ExecutionHostId::local_host();
    let mut backend = AgentBackend::new(
        fence.backend_id,
        id.clone(),
        "local",
        if http {
            BackendTransport::DirectLlm
        } else if acp {
            BackendTransport::Acp
        } else {
            BackendTransport::Cli
        },
        c::CapabilityMask::all(),
        driver.mode(),
        4096,
    );
    backend.installation = c::InstallationAxis::Available;
    backend.auth = Auth::Authenticated;
    backend.session_ready = Ready::Ready;
    if !http {
        backend.protocol = if acp {
            c::ProtocolAxis::Acp
        } else {
            c::ProtocolAxis::Cli
        };
    }
    let spec = OpenSpec {
        fence,
        backend,
        run: issuer.mint_run_ref(uid(7), id),
        credential_ref: http.then(|| issuer.mint_secret_handle("one")),
        deadline_ms: if live { 60000 } else { 4000 },
        prompt,
    };
    Ok(Case {
        lane,
        host,
        spec,
        driver: Box::new(driver),
        cancel: TurnCancel::default(),
        attribution: Attribution {
            record_id: c::UsageRecordId::from_uuid(uid(12)),
            account: None,
            workspace: None,
            domain: "test".into(),
            billing: c::BillingMode::UnknownPricing,
        },
    })
}
struct Outcome {
    lane: TurnRuntime,
    host: Host,
    observation: Observation,
    result: Result<Stop>,
    cancel: TurnCancel,
}
impl Case {
    async fn run(self) -> Result<Outcome> {
        let Case {
            mut lane,
            mut host,
            spec,
            driver,
            cancel,
            attribution,
        } = self;
        let mut observation = Observation::default();
        let result = lane
            .open_live(&mut host, &*driver, spec, attribution, cancel.clone())?
            .run(&mut observation)
            .await;
        Ok(Outcome {
            lane,
            host,
            observation,
            result,
            cancel,
        })
    }
}
fn http(api: Api, model: &str) -> DirectLlmBackend {
    DirectLlmBackend {
        api,
        model: model.into(),
        max_tokens: 32,
        tools: vec![],
    }
}

type Check = std::result::Result<(), Box<dyn std::error::Error>>;
async fn listen(api: Api) -> Result<(Case, TcpListener)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| Unavailable)?;
    let binding = HttpBinding::loopback(api, listener.local_addr().map_err(|_| Unavailable)?)?;
    let case = setup(Transport::Http(binding), http(api, "test"), false, false)?;
    Ok((case, listener))
}
async fn read_request(listener: &TcpListener) -> std::io::Result<(tokio::net::TcpStream, String)> {
    let (mut s, _) = tokio::time::timeout(Duration::from_secs(2), listener.accept()).await??;
    let mut buf = [0; 8192];
    let mut len = 0;
    loop {
        let n = s.read(&mut buf[len..]).await?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        len += n;
        if buf[..len].ends_with(b"}") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&buf[..len]);
    assert!(text.starts_with("POST "));
    Ok((s, text.into_owned()))
}
async fn accept(listener: &TcpListener) -> std::io::Result<tokio::net::TcpStream> {
    let (s, text) = read_request(listener).await?;
    assert!(text.contains("fixture-only-canary"));
    Ok(s)
}
const HEAD: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
const TEXT: &str =
    "data: {\"type\":\"response.output_text.delta\",\"item_id\":\"x\",\"delta\":\"hello\"}\n\n";
#[test]
fn local_inference_requires_exact_loopback_preview() -> Check {
    let api = Api::OpenAiChat;
    for base in [
        "https://example.org",
        "http://127.1",
        "http://localhost.evil",
        "https://127.0.0.1.example",
        "http://user@localhost",
        "http://[::ffff:127.0.0.1]",
        "http://localhost:0",
        "http://localhost/../route",
    ] {
        assert!(HttpBinding::local_no_key(api, &format!("{base}/v1/chat/completions")).is_err());
    }
    for path in [
        "",
        "/v1",
        "/v1/models",
        "/v1/messages",
        "/v1/responses",
        "/v1/chat/completions/",
        "/v1/chat/completions?q=1",
        "/v1/chat/completions#frag",
    ] {
        assert!(HttpBinding::local_no_key(api, &format!("http://localhost{path}")).is_err());
    }
    let url = "https://[::1]/v1/chat/completions";
    HttpBinding::local_no_key(api, url)?;
    assert!(HttpBinding::https(api, url, "synthetic".into()).is_err());
    Ok(())
}

#[tokio::test]
async fn local_inference_preserves_preview_without_credentials_or_redirects() -> Check {
    let presets = provider_presets::presets()?;
    for (id, host, prefix, status) in [
        ("ollama", "localhost", "", 200),
        ("lm-studio", "127.0.0.1", "/gateway", 200),
        ("ollama", "localhost", "/proxy", 307),
    ] {
        let preset = presets.iter().find(|p| p.id == id).ok_or(Denied)?;
        let api = preset.protocols[0];
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let authority = format!("{host}:{}", listener.local_addr()?.port());
        let path = reqwest::Url::parse(&preset.base_url)?.path().to_owned();
        let urls = provider_url::preview(api, &format!("http://{authority}{prefix}{path}"))?;
        let binding = HttpBinding::local_no_key(api, &urls.inference)?;
        let case = setup(Transport::Http(binding), http(api, "test"), false, false)?;
        let server = async {
            let (mut socket, request) = read_request(&listener).await?;
            let headers = request
                .split_once("\r\n\r\n")
                .ok_or(Denied)?
                .0
                .to_ascii_lowercase();
            assert!(
                request.starts_with(&format!("POST {prefix}/v1/chat/completions HTTP/1.1\r\n"))
            );
            assert!(
                headers
                    .lines()
                    .any(|line| line == format!("host: {authority}"))
            );
            assert!(!headers.contains("authorization:") && !headers.contains("api-key:"));
            assert!(!request.contains("fixture-only-canary"));
            if status == 307 {
                socket
                    .write_all(
                        b"HTTP/1.1 307 Redirect\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await?;
                assert!(
                    tokio::time::timeout(Duration::from_millis(80), listener.accept())
                        .await
                        .is_err()
                );
            } else {
                socket.write_all(HEAD.as_bytes()).await?;
                socket.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await?;
            }
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let (outcome, served) = tokio::join!(case.run(), server);
        served?;
        let outcome = outcome?;
        assert_eq!(outcome.observation.status, Some(status));
        if status == 200 {
            assert_eq!(outcome.result?, Stop::Completed);
            assert!(matches!(&outcome.host.events[0], Payload::Delta(_, s) if s == "hello"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn fragmented_chat_delivers_before_end_and_counts_once() -> Check {
    let (case, listener) = listen(Api::OpenAiChat).await?;
    let signal = case.host.visible.clone();
    let server = async {
        let mut s = accept(&listener).await?;
        s.write_all(HEAD.as_bytes()).await?;
        s.write_all(
            b"data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"plan\"}}]}\n\n",
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        for part in "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"答\"}}]}\r\n\r\n"
            .as_bytes()
            .chunks(2)
        {
            s.write_all(part).await?;
        }
        tokio::time::timeout(Duration::from_secs(1), signal.notified()).await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        s.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":15,\"completion_tokens\":4,\"prompt_tokens_details\":{\"cached_tokens\":7}}}\n\ndata: [DONE]\n\n").await?;
        Ok::<_, std::io::Error>(())
    };
    let (o, s) = tokio::join!(case.run(), server);
    s?;
    let o = o?;
    assert_eq!(o.result?, Stop::Completed);
    assert_eq!(o.observation.status, Some(200));
    assert_eq!(o.host.billable, (15, 4));
    assert!(matches!(&o.host.events[0],Payload::ThinkingDelta(s) if s=="plan"));
    let f = o.host.claimed.ok_or(Denied)?;
    let r = o
        .host
        .ledger
        .record_for(f.attempt, f.request, "test")
        .ok_or(Denied)?;
    assert_eq!(r.counts.cache_read, Some(7));
    assert_eq!(r.counts.normalize().total, Some(19));
    assert!(
        o.lane
            .first_text(f.request)
            .is_some_and(|t| t.as_u64() >= 15)
    );
    Ok(())
}
async fn exchange(
    api: Api,
    status: u16,
    body: &str,
) -> std::result::Result<Outcome, Box<dyn std::error::Error>> {
    let (case, listener) = listen(api).await?;
    let server = async {
        let mut s = accept(&listener).await?;
        let reply = format!(
            "HTTP/1.1 {status} test\r\nRetry-After: 2\r\nX-Api-Key: synthetic-private\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        for part in reply.as_bytes().chunks(3) {
            s.write_all(part).await?;
        }
        Ok::<_, std::io::Error>(())
    };
    let (o, s) = tokio::join!(case.run(), server);
    s?;
    Ok(o?)
}
#[tokio::test]
async fn real_fsm_quota_skips_same_pool_and_fences_ambiguous_signals() -> Check {
    for (status, code, kind, exhausted) in [
        (429, "insufficient_quota", Failure::QuotaExhausted, true),
        (
            529,
            "credit_balance_exhausted",
            Failure::QuotaExhausted,
            true,
        ),
        (200, "insufficient_quota", Failure::QuotaExhausted, true),
        (429, "", Failure::Ambiguous, false),
        (429, "rate_limit_error", Failure::Ambiguous, false),
        (529, "overloaded_error", Failure::TransientError, false),
        (
            429,
            "billing_hard_limit_reached",
            Failure::QuotaExhausted,
            false,
        ),
    ] {
        let mut body=json!({"type":"error","error":{"type":code,"message":"insufficient_quota synthetic-private fixture-only-canary","retry_after_ms":2300}}).to_string();
        if status == 200 {
            body = format!("data: {body}\n\n")
        }
        let mut o = exchange(Api::AnthropicMessages, status, &body).await?;
        let Stop::Failed(fault) = o.result? else {
            return Err(Denied.into());
        };
        assert_eq!(fault.retry_after_ms, Some(2300));
        assert_eq!(classify_failure(&fault).kind, kind);
        assert_eq!(
            o.lane
                .state()
                .exhausted_pools()
                .contains(&c::PoolId::new("one")),
            exhausted
        );
        assert_eq!(o.lane.state().pending_target_slot(), exhausted.then_some(2));
        if exhausted {
            o.lane.control(
                &mut o.host,
                Input::CleanupConfirmed {
                    partial_opaque_cleanup: false,
                },
            )?;
            o.lane.control(&mut o.host, Input::Activate)?;
            assert_eq!(o.lane.state().active_slot_index(), Some(2));
        }
        let diag = format!("{:?}", o.host.events);
        assert!(!diag.contains("synthetic-private") && !diag.contains("fixture-only-canary"));
    }
    let o = exchange(
        Api::OpenAiResponses,
        429,
        r#"{"error":{"code":"rate_limit_exceeded","type":"tokens"}}"#,
    )
    .await?;
    let Stop::Failed(f) = o.result? else {
        return Err(Denied.into());
    };
    assert_eq!(classify_failure(&f).gate, Gate::Cooldown { min_ms: 2000 });
    assert!(o.lane.state().exhausted_pools().is_empty());
    Ok(())
}
#[tokio::test]
async fn cancel_interrupts_silent_header_and_body_wait_and_closes_socket() -> Check {
    for headers in [false, true] {
        let (case, listener) = listen(Api::OpenAiResponses).await?;
        let cancel = case.cancel.clone();
        let server = async {
            let mut s = accept(&listener).await?;
            if headers {
                s.write_all(HEAD.as_bytes()).await?;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            std::thread::spawn(move || cancel.cancel())
                .join()
                .map_err(|_| std::io::ErrorKind::Other)?;
            let n = tokio::time::timeout(Duration::from_secs(1), s.read(&mut [0u8])).await??;
            assert_eq!(n, 0);
            Ok::<_, std::io::Error>(())
        };
        let (o, s) = tokio::join!(case.run(), server);
        s?;
        assert_eq!(o?.result?, Stop::Cancelled);
    }
    Ok(())
}
#[tokio::test]
async fn cancellation_in_batch_discards_late_tool_and_terminal() -> Check {
    let (mut case, listener) = listen(Api::OpenAiResponses).await?;
    case.host.cancel_on_text = Some(case.cancel.clone());
    let server = async {
        let mut s = accept(&listener).await?;
        s.write_all(format!("{HEAD}{TEXT}data: {{\"type\":\"response.output_item.added\",\"item\":{{\"type\":\"function_call\",\"id\":\"a\",\"name\":\"x\"}}}}\n\ndata: {{\"type\":\"response.function_call_arguments.done\",\"item_id\":\"a\",\"arguments\":\"{{}}\"}}\n\ndata: {{\"type\":\"response.completed\"}}\n\n").as_bytes()).await
    };
    let (o, s) = tokio::join!(case.run(), server);
    s?;
    let o = o?;
    assert_eq!(o.result?, Stop::Cancelled);
    assert!(
        o.host
            .events
            .iter()
            .all(|p| matches!(p, Payload::Delta(..) | Payload::Terminal(Stop::Cancelled)))
    );
    Ok(())
}
#[tokio::test]
async fn eof_is_interruption_and_http_never_redirects() -> Check {
    let o = exchange(Api::OpenAiResponses, 200, TEXT).await?;
    assert_eq!(o.result?, Stop::Interrupted);
    assert!(o.lane.state().pending_target_slot().is_none());
    let (case, listener) = listen(Api::OpenAiChat).await?;
    let server = async {
        let mut s = accept(&listener).await?;
        s.write_all(
            format!(
                "HTTP/1.1 307 Redirect\r\nLocation: http://{}/other\r\nContent-Length: 0\r\n\r\n",
                listener.local_addr()?
            )
            .as_bytes(),
        )
        .await?;
        assert!(
            tokio::time::timeout(Duration::from_millis(80), listener.accept())
                .await
                .is_err()
        );
        Ok::<_, std::io::Error>(())
    };
    let (o, s) = tokio::join!(case.run(), server);
    s?;
    assert_eq!(o?.observation.status, Some(307));
    assert!(HttpBinding::https(Api::OpenAiChat, "http://localhost", "fixture".into()).is_err());
    Ok(())
}

fn process(script: &'static str, acp: bool) -> Result<Case> {
    let binding = Transport::Native(Installation::fixture(script)?);
    if acp {
        setup(
            binding,
            AcpBackend {
                initialize_id: 1,
                load_session: None,
            },
            true,
            false,
        )
    } else {
        setup(binding, CliBackend(CliVersion::CodexExecV1), false, false)
    }
}
fn clean(cancel: &TurnCancel) -> Check {
    let exit = cancel.group_exit().ok_or(Denied)?;
    assert!(exit.leader_reaped);
    assert_eq!(exit.group, Cleanup::Confirmed);
    Ok(())
}
#[tokio::test]
async fn acp_matches_initialize_before_prompt_and_denies_permission() -> Check {
    let case = process(
        r#"
read -r init || exit 1
echo '{"jsonrpc":"2.0","id":4,"result":{"protocolVersion":1}}'
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r new || exit 1
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}'
read -r prompt || exit 1
echo '{"jsonrpc":"2.0","method":"session/request_permission","id":7,"params":{}}'
read -r reply || exit 1
case "$reply" in *cancelled*) ;; *) exit 1 ;; esac
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
"#,
        true,
    )?;
    let o = case.run().await?;
    assert_eq!(o.result?, Stop::Completed);
    assert!(o.observation.prompted);
    clean(&o.cancel)
}
const HANG: &str = "sleep 30 & wait";
#[tokio::test]
async fn cancel_timeout_drop_and_malformed_child_reap_group() -> Check {
    for scenario in 0..4 {
        let mut case = process(
            if scenario == 3 {
                "sleep 30 & echo bad; wait"
            } else {
                HANG
            },
            false,
        )?;
        let cancel = case.cancel.clone();
        if scenario == 1 {
            case.spec.deadline_ms = 120;
        }
        if scenario == 2 {
            assert!(
                tokio::time::timeout(Duration::from_millis(100), case.run())
                    .await
                    .is_err()
            );
        } else {
            let trigger = async {
                if scenario == 0 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    cancel.cancel()
                }
            };
            let (o, _) = tokio::join!(case.run(), trigger);
            assert_eq!(
                o?.result,
                match scenario {
                    0 => Ok(Stop::Cancelled),
                    1 => Err(AgentError::Timeout),
                    _ => Err(AgentError::InvalidFrame),
                }
            );
        }
        clean(&cancel)?;
    }
    Ok(())
}
#[tokio::test]
async fn codex_leader_exit_with_child_still_holding_pipe() -> Check {
    let case = process(
        r#"cat >/dev/null
sleep 30 &
echo '{"type":"item.completed","item":{"type":"agent_message","id":"a","text":"hello"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":7,"cached_input_tokens":4,"output_tokens":1}}'
exit 0"#,
        false,
    )?;
    let o = case.run().await?;
    assert_eq!(o.result?, Stop::Completed);
    assert_eq!(o.host.billable, (7, 1));
    clean(&o.cancel)
}

#[tokio::test]
async fn echoed_key_and_mismatched_control_id_stop_before_publication() -> Check {
    let body = TEXT.replace("hello", "fixture-only-canary");
    let o = exchange(Api::OpenAiResponses, 200, &body).await?;
    assert_eq!(o.result, Err(Denied));
    assert!(!format!("{:?}", o.host.events).contains("fixture-only-canary"));
    let o=exchange(Api::OpenAiResponses,200,concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"current\"}}\n\n",
        "data: {\"type\":\"error\",\"response_id\":\"other\",\"error\":{\"code\":\"insufficient_quota\"}}\n\n"
    )).await?;
    assert_eq!(o.result, Err(AgentError::InvalidFrame));
    assert!(o.lane.state().exhausted_pools().is_empty());
    Ok(())
}
#[tokio::test]
async fn anthropic_absolute_final_preserves_cached_input_and_only_public_thinking() -> Check {
    let o=exchange(Api::AnthropicMessages,200,r#"data: {"type":"message_start","message":{"usage":{"input_tokens":4,"cache_read_input_tokens":7,"output_tokens":1}}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"public"}}

data: {"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"hidden"}}

data: {"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}

data: {"type":"message_stop"}

"#).await?;
    assert_eq!(o.result?, Stop::Completed);
    assert_eq!(o.host.billable, (4, 3));
    let f = o.host.claimed.ok_or(Denied)?;
    let r = o
        .host
        .ledger
        .record_for(f.attempt, f.request, "test")
        .ok_or(Denied)?;
    assert_eq!(r.counts.cache_read, Some(7));
    assert_eq!(r.counts.normalize().total, Some(14));
    assert_eq!(o.lane.ttft_ms(f.request), None);
    assert!(
        o.host
            .events
            .contains(&Payload::ThinkingDelta("public".into()))
    );
    assert!(!format!("{:?}", o.host.events).contains("hidden"));
    Ok(())
}

#[tokio::test]
async fn independent_groups_and_explicit_acp_timeout() -> Check {
    let mut hung = process("read -r init; sleep 30 & wait", true)?;
    hung.spec.deadline_ms = 100;
    let other = process(
        r#"cat >/dev/null
sleep 0.25
echo '{"type":"turn.completed"}'"#,
        false,
    )?;
    let (one, two) = tokio::join!(hung.run(), other.run());
    let (one, two) = (one?, two?);
    assert_eq!(one.result, Err(AgentError::Timeout));
    assert!(!one.observation.prompted);
    assert_eq!(two.result?, Stop::Completed);
    clean(&one.cancel)?;
    clean(&two.cancel)?;
    assert_eq!(two.cancel.group_exit().and_then(|g| g.code), Some(0));
    Ok(())
}
#[tokio::test]
async fn inv_v416_sec2_01_direct_progress_extends_idle_deadline() -> Check {
    let (mut case, listener) = listen(Api::OpenAiChat).await?;
    case.spec.deadline_ms = 500;
    let server = async {
        let mut s = accept(&listener).await?;
        s.write_all(HEAD.as_bytes()).await?;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(160)).await;
            if s.write_all(
                b"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello \"}}]}\n\n",
            )
            .await
            .is_err()
            {
                return Ok::<_, std::io::Error>(());
            }
        }
        s.write_all(b"data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n").await
    };
    let (o, s) = tokio::join!(case.run(), server);
    assert_eq!(o?.result?, Stop::Completed);
    s?;
    Ok(())
}

#[tokio::test]
async fn silent_http_deadline_closes_connection() -> Check {
    let (mut case, listener) = listen(Api::OpenAiChat).await?;
    case.spec.deadline_ms = 200;
    let server = async {
        let mut s = accept(&listener).await?;
        let n = tokio::time::timeout(Duration::from_secs(1), s.read(&mut [0u8])).await??;
        assert_eq!(n, 0);
        Ok::<_, std::io::Error>(())
    };
    let (o, s) = tokio::join!(case.run(), server);
    s?;
    assert_eq!(o?.result, Err(AgentError::Timeout));
    Ok(())
}

#[tokio::test]
async fn protocol_completion_allows_slow_normal_exit() -> Check {
    let case = process(
        r#"cat >/dev/null
echo '{"type":"turn.completed"}'
sleep 1.1
exit 0"#,
        false,
    )?;
    let o = case.run().await?;
    assert_eq!(o.result?, Stop::Completed);
    clean(&o.cancel)?;
    assert_eq!(o.cancel.group_exit().and_then(|g| g.code), Some(0));
    Ok(())
}
