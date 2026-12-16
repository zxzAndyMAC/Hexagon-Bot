//! W34A-AGENT 100% offline local loopback TCP mock tests for:
//! - `live::transfer` (`fetch_manifest_bytes`, `download_stream_bounded`, 64 KiB manifest cap,
//!   HTTP downgrade rejection, redirect-to-private-IP SSRF rejection, max redirects, cancellation)
//! - DirectLlm passive HTTP rate-limit header capture (allowlist-only, zero sensitive headers,
//!   zero extra requests).

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use hex_agent::live::{
    HttpBinding, LiveHost, MAX_MANIFEST_BYTES, Observation, TransferError, TransferPolicy,
    Transport, TurnCancel, download_stream_bounded, fetch_manifest_bytes, is_dns_ip_allowed,
};
use hex_agent::{
    AgentBackend, AgentHostPort, Api, Attribution, Auth, DirectLlmBackend, Event, HandoffCapsule,
    MAX_RATE_LIMIT_HEADERS, Mode, OpenSpec, Outbound, Ready, ResourcePort, Result as AgentResult,
    RuntimeHost, ScopedRead, Stop, TurnDispatch, TurnRuntime, filter_rate_limit_headers,
    is_allowlisted_rate_limit_header,
};
use hex_core::{self as c, DecisionInput, DomainEffect, SecretRedactor, UuidV7};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Check = Result<(), Box<dyn std::error::Error>>;

async fn spawn_http_once(
    response_bytes: Vec<u8>,
) -> std::io::Result<(String, tokio::task::JoinHandle<()>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let handle = tokio::spawn(async move {
        if let Ok((mut peer, _)) = listener.accept().await {
            let mut req_buf = [0u8; 2048];
            let _ = peer.read(&mut req_buf).await;
            let _ = peer.write_all(&response_bytes).await;
            let _ = peer.shutdown().await;
        }
    });
    Ok((format!("http://{addr}/manifest.json"), handle))
}

// ============================================================================
// Part 1: live::transfer bounded manifest + streaming download + SSRF + cancel
// ============================================================================

#[tokio::test]
async fn fetch_manifest_bytes_enforces_64kib_cap_and_allows_exact_limit() -> Check {
    let policy = TransferPolicy::loopback_for_test();
    let cancel = TurnCancel::default();

    // Exact 64 KiB succeeds.
    let exact_body = vec![b'x'; MAX_MANIFEST_BYTES as usize];
    let mut resp_ok = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        exact_body.len()
    )
    .into_bytes();
    resp_ok.extend_from_slice(&exact_body);
    let (url_ok, h_ok) = spawn_http_once(resp_ok).await?;
    let got = fetch_manifest_bytes(&policy, &url_ok, &cancel).await?;
    assert_eq!(got.len(), MAX_MANIFEST_BYTES as usize);
    h_ok.await?;

    // 64 KiB + 1 with Content-Length fails closed before reading body.
    let over_len = MAX_MANIFEST_BYTES + 1;
    let mut resp_cl =
        format!("HTTP/1.1 200 OK\r\nContent-Length: {over_len}\r\nConnection: close\r\n\r\n")
            .into_bytes();
    resp_cl.extend(std::iter::repeat_n(b'y', over_len as usize));
    let (url_cl, h_cl) = spawn_http_once(resp_cl).await?;
    assert_eq!(
        fetch_manifest_bytes(&policy, &url_cl, &cancel).await,
        Err(TransferError::SizeLimitExceeded {
            limit_bytes: MAX_MANIFEST_BYTES
        })
    );
    h_cl.await?;

    // 64 KiB + 1 WITHOUT Content-Length (streamed) also fails closed on chunks.
    let mut resp_stream = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_vec();
    resp_stream.extend(std::iter::repeat_n(b'z', over_len as usize));
    let (url_stream, h_stream) = spawn_http_once(resp_stream).await?;
    assert_eq!(
        fetch_manifest_bytes(&policy, &url_stream, &cancel).await,
        Err(TransferError::SizeLimitExceeded {
            limit_bytes: MAX_MANIFEST_BYTES
        })
    );
    h_stream.await?;
    Ok(())
}

#[tokio::test]
async fn transfer_rejects_http_downgrade_and_redirect_ssrf_to_private_ips() -> Check {
    let prod = TransferPolicy::production();
    let cancel = TurnCancel::default();

    // Production policy rejects plaintext HTTP and loopback/private/userinfo targets immediately.
    assert_eq!(
        fetch_manifest_bytes(&prod, "http://releases.hexagon.dev/manifest.json", &cancel).await,
        Err(TransferError::InsecureScheme)
    );
    for blocked in [
        "https://127.0.0.1/manifest.json",
        "http://127.0.0.1:8080/manifest.json",
        "https://169.254.169.254/latest/meta-data",
        "https://10.0.0.1/internal",
        "https://192.168.1.1/admin",
        "https://user:pass@releases.hexagon.dev/manifest.json",
        "https://localhost/manifest.json",
    ] {
        assert_eq!(
            fetch_manifest_bytes(&prod, blocked, &cancel).await,
            Err(TransferError::BlockedTarget),
            "production must block {blocked}"
        );
    }

    // Loopback test server redirects to cloud metadata & private RFC1918 & loopback targets -> rejected!
    let test_policy = TransferPolicy::loopback_for_test();
    for target in [
        "http://169.254.169.254/latest/meta-data/",
        "https://169.254.169.254/latest/meta-data/",
        "https://10.0.0.1/secret",
        "https://192.168.0.1/secret",
        "http://127.0.0.1:9/loopback-hop",
    ] {
        let resp = format!(
            "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .into_bytes();
        let (url, h) = spawn_http_once(resp).await?;
        assert_eq!(
            fetch_manifest_bytes(&test_policy, &url, &cancel).await,
            Err(TransferError::BlockedTarget),
            "redirect to {target} must be blocked"
        );
        h.await?;
    }

    // Redirect exceeding 5 hops fails closed with TooManyRedirects.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let loop_handle = tokio::spawn(async move {
        for _ in 0..8 {
            if let Ok((mut peer, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = peer.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/hop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = peer.write_all(resp.as_bytes()).await;
            }
        }
    });
    let mut hop_policy = TransferPolicy::loopback_for_test();
    hop_policy.allow_redirect_to_loopback = true;
    assert_eq!(
        fetch_manifest_bytes(&hop_policy, &format!("http://{addr}/hop"), &cancel).await,
        Err(TransferError::TooManyRedirects)
    );
    loop_handle.abort();
    Ok(())
}

#[tokio::test]
async fn download_stream_bounded_streams_chunks_and_honors_mid_stream_cancel() -> Check {
    let policy = TransferPolicy::loopback_for_test();

    // Pre-cancelled token never connects.
    let pre_cancel = TurnCancel::default();
    pre_cancel.cancel();
    assert_eq!(
        download_stream_bounded(
            &policy,
            "http://127.0.0.1:1/never",
            1024,
            &pre_cancel,
            |_| Ok(())
        )
        .await,
        Err(TransferError::Cancelled)
    );

    // Mid-stream cancellation aborts a stalled chunked response cleanly.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let cancel = TurnCancel::default();
    let cancel_trigger = cancel.clone();
    let server = tokio::spawn(async move {
        if let Ok((mut peer, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = peer.read(&mut buf).await;
            let _ = peer
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\nhello-chunk-1")
                .await;
            let _ = peer.flush().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let mut received = Vec::new();
    let res = download_stream_bounded(
        &policy,
        &format!("http://{addr}/payload.tar.zst"),
        4096,
        &cancel,
        |chunk| {
            received.extend_from_slice(chunk);
            cancel_trigger.cancel();
            Ok(())
        },
    )
    .await;
    assert_eq!(res, Err(TransferError::Cancelled));
    assert_eq!(received, b"hello-chunk-1");
    server.abort();
    Ok(())
}

// ============================================================================
// Part 2: DirectLlm passive HTTP rate-limit header capture (0 extra requests)
// ============================================================================

#[test]
fn rate_limit_header_filter_enforces_strict_allowlist_and_bounds() {
    assert!(is_allowlisted_rate_limit_header(
        "Anthropic-RateLimit-Requests-Remaining"
    ));
    assert!(is_allowlisted_rate_limit_header("x-ratelimit-limit-tokens"));
    assert!(is_allowlisted_rate_limit_header("Retry-After"));
    for forbidden in [
        "authorization",
        "set-cookie",
        "cookie",
        "x-api-key",
        "x-goog-api-key",
        "proxy-authorization",
        "content-type",
    ] {
        assert!(!is_allowlisted_rate_limit_header(forbidden));
    }

    let oversized = "9".repeat(200);
    let mut raw: Vec<(String, String)> = vec![
        ("Set-Cookie".into(), "session=secret".into()),
        ("Authorization".into(), "Bearer secret".into()),
        ("x-ratelimit-oversized".into(), oversized),
        ("x-ratelimit-ctl".into(), "10\r\nEvil: 1".into()),
    ];
    for i in 0..40 {
        raw.push((format!("x-ratelimit-custom-{i}"), format!("{i}")));
    }
    let filtered = filter_rate_limit_headers(raw);
    assert_eq!(filtered.len(), MAX_RATE_LIMIT_HEADERS);
    assert!(filtered.iter().all(|(k, v)| {
        is_allowlisted_rate_limit_header(k) && v.len() <= 128 && !k.contains("cookie")
    }));
}

fn uid(seq: u16) -> UuidV7 {
    UuidV7::from_parts(1, seq, [9; 8])
}

fn handle_pair() -> &'static (c::PlatformHandleIssuer, c::PlatformHandleVerifier) {
    static PAIR: OnceLock<(c::PlatformHandleIssuer, c::PlatformHandleVerifier)> = OnceLock::new();
    PAIR.get_or_init(|| c::PlatformHandlePair::bootstrap(&mut c::SeededEntropy::from_seed(341)))
}

struct PassiveHeaderHost {
    transport: Option<Transport>,
    queue: VecDeque<Outbound>,
    redactor: SecretRedactor,
    start: Instant,
    bound: Option<TurnDispatch>,
    callback_headers: Vec<(String, String)>,
}

impl ResourcePort for PassiveHeaderHost {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> AgentResult<String> {
        Err(hex_agent::AgentError::Denied)
    }
}

impl AgentHostPort for PassiveHeaderHost {
    fn verifier(&self) -> &c::PlatformHandleVerifier {
        &handle_pair().1
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> c::LogicalTime {
        c::LogicalTime::new(self.start.elapsed().as_millis() as u64)
    }
    fn workspace(&self, _: &c::RunRef) -> AgentResult<String> {
        Ok("/tmp".to_owned())
    }
    fn claim_start(&mut self, spec: &OpenSpec) -> AgentResult<()> {
        self.bound = Some(spec.fence.clone());
        Ok(())
    }
    fn current(&self, fence: &TurnDispatch) -> bool {
        self.bound.as_ref().is_none_or(|b| b == fence)
    }
    fn send(
        &mut self,
        _: &c::RunRef,
        _: &TurnDispatch,
        _: Option<&c::SecretHandle>,
        io: Outbound,
    ) -> AgentResult<()> {
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: Event) -> AgentResult<()> {
        Err(hex_agent::AgentError::Denied)
    }
}

impl RuntimeHost for PassiveHeaderHost {
    fn timestamp(&self) -> c::TimestampMs {
        c::TimestampMs::new(self.now().as_u64())
    }
    fn commit(
        &mut self,
        _: &c::SwitchoverState,
        _: &[DomainEffect],
        _: Option<&Event>,
    ) -> AgentResult<()> {
        Ok(())
    }
}

impl LiveHost for PassiveHeaderHost {
    fn bind(&mut self, _: &OpenSpec) -> AgentResult<Transport> {
        self.transport.take().ok_or(hex_agent::AgentError::Denied)
    }
    fn take(&mut self, _: &c::RunRef, _: &TurnDispatch) -> AgentResult<Option<Outbound>> {
        Ok(self.queue.pop_front())
    }
    fn observe_rate_limit_headers(&mut self, _: &TurnDispatch, headers: &[(String, String)]) {
        self.callback_headers = headers.to_vec();
    }
}

#[tokio::test]
async fn direct_llm_passively_captures_rate_limit_headers_with_zero_extra_requests() -> Check {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let request_count = Arc::new(AtomicUsize::new(0));
    let req_counter = request_count.clone();

    let server = tokio::spawn(async move {
        if let Ok((mut peer, _)) = listener.accept().await {
            req_counter.fetch_add(1, Ordering::SeqCst);
            let mut req_buf = [0u8; 4096];
            let _ = peer.read(&mut req_buf).await;
            let sse = concat!(
                "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Type: text/event-stream\r\n\
                 X-RateLimit-Limit-Requests: 1000\r\n\
                 X-RateLimit-Remaining-Requests: 999\r\n\
                 X-RateLimit-Reset-Requests: 1s\r\n\
                 Anthropic-RateLimit-Tokens-Limit: 50000\r\n\
                 Anthropic-RateLimit-Tokens-Remaining: 49000\r\n\
                 Set-Cookie: sid=super-secret-cookie\r\n\
                 Authorization: Bearer must-not-capture\r\n\
                 X-Api-Key: sk-must-not-capture\r\n\
                 Content-Length: {}\r\n\
                 Connection: close\r\n\r\n{sse}",
                sse.len()
            );
            let _ = peer.write_all(resp.as_bytes()).await;
            let _ = peer.shutdown().await;
        }
    });

    let issuer = &handle_pair().0;
    let host_id = c::ExecutionHostId::local_host();
    let backend_id = c::BackendId::from_uuid(uid(1));
    let chain_id = c::FallbackChainId::from_uuid(uid(2));
    let session_id = c::SessionId::from_uuid(uid(3));
    let bot_id = c::BotId::from_uuid(uid(4));
    let turn_id = c::TurnId::from_uuid(uid(5));
    let attempt_id = c::AttemptId::from_uuid(uid(6));
    let request_id = c::RequestId::from_uuid(uid(7));
    let epoch = c::ExecutionEpoch::initial();

    let mut backend = AgentBackend::new(
        backend_id,
        host_id.clone(),
        "openai-test",
        c::BackendTransport::DirectLlm,
        c::CapabilityMask::all(),
        Mode::HostMediated,
        128_000,
    );
    backend.installation = c::InstallationAxis::Available;
    backend.auth = Auth::Authenticated;
    backend.session_ready = Ready::Ready;

    let chain = c::FallbackChain::new(
        chain_id,
        c::Revision::initial(),
        vec![c::FallbackSlot {
            backend_id,
            model_id: "gpt-4o".to_owned(),
            pool_id: c::PoolId::new("openai:test"),
            effort: None,
            permission_profile: None,
            context_window_tokens: 128_000,
            allowed_data_egress: c::DataEgressScope::Unrestricted,
            capabilities: c::CapabilityMask::all(),
        }],
        Default::default(),
    );
    let mut lane = TurnRuntime::new(c::SwitchoverState::new(
        session_id,
        bot_id,
        turn_id,
        epoch,
        chain,
        Mode::HostMediated,
    ));
    let mut host = PassiveHeaderHost {
        transport: Some(Transport::Http(HttpBinding::loopback(
            Api::OpenAiChat,
            addr,
        )?)),
        queue: VecDeque::new(),
        redactor: SecretRedactor::new(),
        start: Instant::now(),
        bound: None,
        callback_headers: Vec::new(),
    };
    lane.control(&mut host, DecisionInput::Start)?;

    let capsule = HandoffCapsule::build(c::HandoffCapsuleInput {
        capsule_id: c::CapsuleId::from_uuid(uid(8)),
        session_id,
        group_id: None,
        bot_id,
        turn_id,
        source_epoch: epoch,
        high_watermark: c::Seq::ZERO,
        policy_revision: c::Revision::initial(),
        goal: "hi".to_owned(),
        constraints: Vec::new(),
        reply_slot: "reply-1".to_owned(),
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
            bot_id,
            soul_rev: c::SoulRev::initial(),
            soul_markdown: "Be concise".to_owned(),
            memory_snippets: Vec::new(),
        },
        payload_bytes: Vec::new(),
    });

    let spec = OpenSpec {
        fence: TurnDispatch {
            token: c::FencingToken::new(session_id, bot_id, turn_id, epoch),
            backend_id,
            slot: 0,
            attempt: attempt_id,
            request: request_id,
            membership_revision: c::MemberVersion::initial(),
        },
        run: issuer.mint_run_ref(uid(9), host_id),
        credential_ref: Some(issuer.mint_secret_handle("keychain:test")),
        deadline_ms: 5_000,
        backend,
        prompt: capsule,
    };
    let driver = DirectLlmBackend {
        api: Api::OpenAiChat,
        model: "gpt-4o".to_owned(),
        max_tokens: 64,
        tools: Vec::new(),
    };
    let attribution = Attribution {
        record_id: c::UsageRecordId::from_uuid(uid(10)),
        account: None,
        workspace: None,
        domain: "openai".to_owned(),
        billing: c::BillingMode::UnknownPricing,
    };

    let mut obs = Observation::default();
    let stop = lane
        .open_live(&mut host, &driver, spec, attribution, TurnCancel::default())?
        .run(&mut obs)
        .await?;
    server.await?;

    assert_eq!(stop, Stop::Completed);
    assert_eq!(obs.status, Some(200));
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        1,
        "must make 0 extra HTTP requests"
    );
    assert_eq!(obs.rate_limit_headers.len(), 5);
    assert_eq!(obs.rate_limit_headers, host.callback_headers);
    assert!(
        obs.rate_limit_headers
            .contains(&("x-ratelimit-limit-requests".to_owned(), "1000".to_owned()))
    );
    assert!(obs.rate_limit_headers.contains(&(
        "anthropic-ratelimit-tokens-remaining".to_owned(),
        "49000".to_owned()
    )));
    for (k, v) in &obs.rate_limit_headers {
        assert!(!k.contains("cookie") && !k.contains("authorization") && !k.contains("api-key"));
        assert!(!v.contains("secret") && !v.contains("must-not-capture"));
    }
    Ok(())
}

// ============================================================================
// Part 3: R2 Regression Tests (P1-3 exact 5-hop redirect & unconditional DNS guard)
// ============================================================================

async fn run_redirect_chain(hops: usize) -> Result<Vec<u8>, TransferError> {
    let Ok(listener) = TcpListener::bind("127.0.0.1:0").await else {
        return Err(TransferError::Network);
    };
    let Ok(addr) = listener.local_addr() else {
        return Err(TransferError::Network);
    };
    let server = tokio::spawn(async move {
        for step in 0..=hops {
            let Ok((mut peer, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 1024];
            let _ = peer.read(&mut buf).await;
            let resp = if step < hops {
                let next = step + 1;
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/hop/{next}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            } else {
                "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nreached"
                    .to_owned()
            };
            let _ = peer.write_all(resp.as_bytes()).await;
            let _ = peer.shutdown().await;
        }
    });
    let mut policy = TransferPolicy::loopback_for_test();
    policy.max_redirects = 5;
    policy.allow_redirect_to_loopback = true;
    let res = fetch_manifest_bytes(
        &policy,
        &format!("http://{addr}/hop/0"),
        &TurnCancel::default(),
    )
    .await;
    server.abort();
    res
}

#[tokio::test]
async fn r2_transfer_redirect_exact_five_hops_allowed_six_rejected() -> Check {
    let ok_body = run_redirect_chain(5).await?;
    assert_eq!(ok_body, b"reached");
    assert_eq!(
        run_redirect_chain(6).await,
        Err(TransferError::TooManyRedirects)
    );
    Ok(())
}

#[test]
fn r2_dns_resolver_guard_rejects_private_ips_even_when_loopback_allowed() {
    let forbidden_always: [IpAddr; 9] = [
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1)),
        IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 1)),
    ];
    for ip in forbidden_always {
        assert!(!is_dns_ip_allowed(ip, false), "prod must block {ip}");
        assert!(
            !is_dns_ip_allowed(ip, true),
            "loopback-allowed mode must still block non-loopback private IP {ip}"
        );
    }

    for lo in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 42)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        assert!(
            !is_dns_ip_allowed(lo, false),
            "prod must block loopback {lo}"
        );
        assert!(
            is_dns_ip_allowed(lo, true),
            "test mode permits loopback {lo}"
        );
    }

    for pub_ip in [
        IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)),
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)),
    ] {
        assert!(is_dns_ip_allowed(pub_ip, false));
        assert!(is_dns_ip_allowed(pub_ip, true));
    }
}
