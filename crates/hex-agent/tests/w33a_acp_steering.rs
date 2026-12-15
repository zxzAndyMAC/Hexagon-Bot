use hex_agent::live::{
    Installation, LiveHost, Observation, SteerDisposition, SteerPayload, Transport, TurnCancel,
};
use hex_agent::*;
use hex_core::{self as c, DecisionInput, DomainEffect, SecretRedactor, UuidV7};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

type Check<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn uid(seq: u16, tag: &str) -> UuidV7 {
    let mut tail = [0u8; 8];
    tail.copy_from_slice(&c::sha256(tag.as_bytes()).as_bytes()[..8]);
    UuidV7::from_parts(1, seq, tail)
}

fn handle_pair() -> &'static (c::PlatformHandleIssuer, c::PlatformHandleVerifier) {
    static PAIR: OnceLock<(c::PlatformHandleIssuer, c::PlatformHandleVerifier)> = OnceLock::new();
    PAIR.get_or_init(|| c::PlatformHandlePair::bootstrap(&mut c::SeededEntropy::from_seed(88)))
}

fn make_acp_spec_and_lane(model: &str) -> (TurnRuntime, OpenSpec, Attribution) {
    let session = c::SessionId::from_uuid(uid(1, "acp-sess"));
    let bot = c::BotId::from_uuid(uid(2, "acp-bot"));
    let turn = c::TurnId::from_uuid(uid(3, "acp-turn"));
    let epoch = c::ExecutionEpoch::initial();
    let token = c::FencingToken::new(session, bot, turn, epoch);
    let backend_id = c::BackendId::from_uuid(uid(4, "acp-backend"));
    let host_id = c::ExecutionHostId::local_host();

    let mut backend = AgentBackend::new(
        backend_id,
        host_id.clone(),
        "agy-acp",
        c::BackendTransport::Acp,
        c::CapabilityMask::all(),
        Mode::Opaque,
        128_000,
    );
    backend.installation = c::InstallationAxis::Available;
    backend.auth = Auth::Authenticated;
    backend.session_ready = Ready::Ready;
    backend.record_acp_initialize_ok();

    let chain = c::FallbackChain::new(
        c::FallbackChainId::from_uuid(uid(5, "acp-chain")),
        c::Revision::initial(),
        vec![c::FallbackSlot {
            backend_id,
            model_id: model.into(),
            pool_id: c::PoolId::new("acp-pool"),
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
        Mode::Opaque,
    ));
    let issuer = &handle_pair().0;
    let spec = OpenSpec {
        fence: TurnDispatch {
            token,
            backend_id,
            slot: 0,
            attempt: c::AttemptId::from_uuid(uid(6, "acp-attempt")),
            request: c::RequestId::from_uuid(uid(7, "acp-req")),
            membership_revision: c::MemberVersion::initial(),
        },
        run: issuer.mint_run_ref(uid(8, "acp-run"), host_id),
        credential_ref: None,
        deadline_ms: 15_000,
        backend,
        prompt: HandoffCapsule::build(c::HandoffCapsuleInput {
            capsule_id: c::CapsuleId::from_uuid(uid(9, "acp-cap")),
            session_id: session,
            group_id: None,
            bot_id: bot,
            turn_id: turn,
            source_epoch: epoch,
            high_watermark: c::Seq::ZERO,
            policy_revision: c::Revision::initial(),
            goal: "Run ACP task".into(),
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
        record_id: c::UsageRecordId::from_uuid(uid(10, "acp-usage")),
        account: None,
        workspace: None,
        domain: "test".into(),
        billing: c::BillingMode::UnknownPricing,
    };
    (lane, spec, attribution)
}

#[derive(Default)]
struct ProtoHost {
    redactor: SecretRedactor,
    sent: Vec<Value>,
    events: Vec<Payload>,
}

impl ResourcePort for ProtoHost {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}

impl AgentHostPort for ProtoHost {
    fn verifier(&self) -> &c::PlatformHandleVerifier {
        &handle_pair().1
    }
    fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> c::LogicalTime {
        c::LogicalTime::ZERO
    }
    fn claim_start(&mut self, _: &OpenSpec) -> Result<()> {
        Ok(())
    }
    fn workspace(&self, _: &RunRef) -> Result<String> {
        Ok("/workspace".into())
    }
    fn current(&self, _: &TurnDispatch) -> bool {
        true
    }
    fn send(
        &mut self,
        _: &RunRef,
        _: &TurnDispatch,
        _: Option<&c::SecretHandle>,
        io: Outbound,
    ) -> Result<()> {
        if let Outbound::Rpc(bytes) = io {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| AgentError::InvalidFrame)?;
            self.sent.push(v);
        }
        Ok(())
    }
    fn emit(&mut self, event: Event) -> Result<()> {
        self.events.push(event.payload);
        Ok(())
    }
}

fn feed_json(session: &mut Session, host: &mut ProtoHost, v: Value) -> Result<()> {
    let line = format!("{v}\n");
    session.feed(host, line.as_bytes())
}

#[test]
fn acp_initialize_negotiates_overlapping_prompt_vs_cancel_and_requeue() -> Check {
    let cases = [
        (
            json!({"steering": true}),
            SteerCapability::OverlappingPrompt,
        ),
        (
            json!({"sessionSteering": true}),
            SteerCapability::OverlappingPrompt,
        ),
        (
            json!({"steering": {"graceMs": 1500}}),
            SteerCapability::OverlappingPrompt,
        ),
        (json!({}), SteerCapability::CancelAndRequeue),
        (
            json!({"steering": false}),
            SteerCapability::CancelAndRequeue,
        ),
    ];

    for (agent_caps, expected) in cases {
        let mut host = ProtoHost::default();
        let (_, spec, _) = make_acp_spec_and_lane("agy-1");
        let driver = AcpBackend {
            initialize_id: 1,
            load_session: None,
        };
        let mut session = driver.open(spec, &mut host)?;
        assert_eq!(session.steer_capability(), SteerCapability::Unsupported);
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":agent_caps}}),
        )?;
        assert_eq!(session.steer_capability(), expected);
    }
    Ok(())
}

#[test]
fn acp_protocol_steer_injected_prompt_required_and_eof_unknown() -> Check {
    // 1. Normal `result` -> Injected, then `promptRequired` -> QueuedAfterActive.
    {
        let mut host = ProtoHost::default();
        let (_, spec, _) = make_acp_spec_and_lane("agy-1");
        let driver = AcpBackend {
            initialize_id: 1,
            load_session: None,
        };
        let mut session = driver.open(spec, &mut host)?;
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"steering":true}}}),
        )?;
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-42"}}),
        )?;

        // Reject secret in steer fail-closed.
        assert_eq!(
            session.start_acp_steer(&mut host, "bad".into(), "sk-ant-api03-xxxxxxxxxxxxxxxxxxxx"),
            Err(AgentError::Denied)
        );

        // Steer #1: normal result -> Injected.
        session.start_acp_steer(&mut host, "steer-1".into(), "Focus on tests")?;
        let steer_rpc = host.sent.last().ok_or("steer rpc")?.clone();
        assert_eq!(steer_rpc["method"], "_session/steering");
        assert_eq!(steer_rpc["params"]["sessionId"], "s-42");
        assert_eq!(
            steer_rpc["params"]["prompt"],
            json!([{"type":"text","text":"Focus on tests"}])
        );
        let rpc_id_1 = steer_rpc["id"].as_u64().ok_or("rpc id 1")?;
        assert_ne!(rpc_id_1, 3); // Must not collide with session/prompt id=3.
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":rpc_id_1,"result":{"accepted":true}}),
        )?;
        assert_eq!(
            session.take_acp_steer_dispositions(),
            vec![("steer-1".into(), SteerDisposition::Injected)]
        );

        // Steer #2: promptRequired error -> QueuedAfterActive.
        session.start_acp_steer(&mut host, "steer-2".into(), "One more tweak")?;
        let rpc_id_2 = host.sent.last().ok_or("steer rpc 2")?["id"]
            .as_u64()
            .ok_or("rpc id 2")?;
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":rpc_id_2,"error":{"code":-32001,"message":"promptRequired"}}),
        )?;
        assert_eq!(
            session.take_acp_steer_dispositions(),
            vec![("steer-2".into(), SteerDisposition::QueuedAfterActive)]
        );

        // Steer #3: expire as Unknown; late reply must be silently absorbed (no double settle).
        session.start_acp_steer(&mut host, "steer-3".into(), "Late reply test")?;
        let rpc_id_3 = host.sent.last().ok_or("steer rpc 3")?["id"]
            .as_u64()
            .ok_or("rpc id 3")?;
        assert_eq!(
            session.expire_acp_steer_unknown(),
            Some(("steer-3".into(), SteerDisposition::Unknown))
        );
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":rpc_id_3,"result":{}}),
        )?;
        assert!(session.take_acp_steer_dispositions().is_empty());
    }

    // 2. EOF while steer is pending -> settled honestly as Unknown.
    {
        let mut host = ProtoHost::default();
        let (_, spec, _) = make_acp_spec_and_lane("agy-1");
        let driver = AcpBackend {
            initialize_id: 1,
            load_session: None,
        };
        let mut session = driver.open(spec, &mut host)?;
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"sessionSteering":true}}}),
        )?;
        feed_json(
            &mut session,
            &mut host,
            json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s-eof"}}),
        )?;
        session.start_acp_steer(&mut host, "steer-eof".into(), "Are you still there?")?;
        session.eof(&mut host)?;
        assert_eq!(
            session.take_acp_steer_dispositions(),
            vec![("steer-eof".into(), SteerDisposition::Unknown)]
        );
    }
    Ok(())
}

#[cfg(unix)]
struct NativeAcpHost {
    workspace: String,
    transport: Option<Transport>,
    queue: VecDeque<Outbound>,
    redactor: SecretRedactor,
    start: Instant,
    bound: Option<TurnDispatch>,
    steer_notify: Arc<Notify>,
    steer_queue: VecDeque<SteerPayload>,
    reported_caps: Vec<SteerCapability>,
    resolved_steers: Vec<(String, SteerDisposition)>,
    confirmed_injected: Vec<String>,
    cancel_on_marker: Option<(String, TurnCancel)>,
}

#[cfg(unix)]
impl ResourcePort for NativeAcpHost {
    fn read(&mut self, _: &TurnDispatch, _: ScopedRead) -> Result<String> {
        Err(AgentError::Denied)
    }
}

#[cfg(unix)]
impl AgentHostPort for NativeAcpHost {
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
        Ok(())
    }
    fn workspace(&self, _: &RunRef) -> Result<String> {
        Ok(self.workspace.clone())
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
        if self.bound.as_ref() != Some(f) || key.is_some() {
            return Err(AgentError::Denied);
        }
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: Event) -> Result<()> {
        Err(AgentError::Denied)
    }
}

#[cfg(unix)]
impl RuntimeHost for NativeAcpHost {
    fn timestamp(&self) -> c::TimestampMs {
        c::TimestampMs::new(self.now().as_u64())
    }
    fn commit(
        &mut self,
        _: &c::SwitchoverState,
        _: &[DomainEffect],
        event: Option<&Event>,
    ) -> Result<()> {
        if let Some((marker, cancel)) = &self.cancel_on_marker
            && let Some(ev) = event
            && let Payload::Delta(_, text) = &ev.payload
            && text.contains(marker.as_str())
        {
            cancel.cancel();
        }
        Ok(())
    }
}

#[cfg(unix)]
impl LiveHost for NativeAcpHost {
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
    fn poll_steer(&mut self, fence: &TurnDispatch) -> Result<Option<SteerPayload>> {
        if self.bound.as_ref() != Some(fence) {
            return Err(AgentError::Stale);
        }
        Ok(self.steer_queue.pop_front())
    }
    fn confirm_steer_injected(&mut self, _: &TurnDispatch, steer_id: &str) -> Result<()> {
        self.confirmed_injected.push(steer_id.to_owned());
        Ok(())
    }
    fn steer_notify(&self) -> Option<Arc<Notify>> {
        Some(self.steer_notify.clone())
    }
    fn report_steer_capability(
        &mut self,
        _: &TurnDispatch,
        capability: SteerCapability,
    ) -> Result<()> {
        self.reported_caps.push(capability);
        Ok(())
    }
    fn resolve_steer(
        &mut self,
        fence: &TurnDispatch,
        steer_id: &str,
        disposition: SteerDisposition,
    ) -> Result<()> {
        self.resolved_steers
            .push((steer_id.to_owned(), disposition));
        if disposition == SteerDisposition::Injected {
            self.confirm_steer_injected(fence, steer_id)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
const AGY_FIXTURE_SCRIPT: &str = r#"#!/bin/sh
set -eu
mode=$(cat "$HOME/mode")
read -r _init
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"steering":true}}}'
read -r _new
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"live-s1"}}'
read -r _prompt
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"live-s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"working"}}}}'
read -r steer_line
printf '%s\n' "$steer_line" >> "$HOME/steer_log"
case "$mode" in
  injected)
    echo '{"jsonrpc":"2.0","id":4,"result":{"accepted":true}}'
    echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
    ;;
  prompt_required)
    echo '{"jsonrpc":"2.0","id":4,"error":{"code":-32001,"message":"promptRequired"}}'
    echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
    ;;
  grace_timeout)
    # Intentionally exceed ACP_STEER_GRACE_MS (1,500ms) before replying late and ending turn.
    sleep 1.8
    echo '{"jsonrpc":"2.0","id":4,"result":{"accepted":true}}'
    echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
    ;;
  eof_disconnect)
    exit 0
    ;;
  cancel_mid_steer)
    echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"live-s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"steer_in_flight"}}}}'
    sleep 30 &
    wait
    ;;
  *)
    exit 2
    ;;
esac
"#;

#[cfg(unix)]
async fn run_native_mode(
    home: &Path,
    mode: &str,
    steer_id: &str,
    cancel_marker: Option<&str>,
) -> Check<(Stop, NativeAcpHost)> {
    std::fs::write(home.join("mode"), mode)?;
    let log_path = home.join("steer_log");
    let _ = std::fs::remove_file(&log_path);

    let (mut lane, spec, attr) = make_acp_spec_and_lane("agy-1");
    let notify = Arc::new(Notify::new());
    let cancel = TurnCancel::default();
    let mut host = NativeAcpHost {
        workspace: home.to_string_lossy().into_owned(),
        transport: Some(Transport::Native(Installation::agy()?)),
        queue: VecDeque::new(),
        redactor: SecretRedactor::new(),
        start: Instant::now(),
        bound: None,
        steer_notify: notify.clone(),
        steer_queue: VecDeque::from([SteerPayload {
            steer_id: steer_id.into(),
            text: "Adjust approach".into(),
        }]),
        reported_caps: Vec::new(),
        resolved_steers: Vec::new(),
        confirmed_injected: Vec::new(),
        cancel_on_marker: cancel_marker.map(|m| (m.to_owned(), cancel.clone())),
    };
    notify.notify_one();
    lane.control(&mut host, DecisionInput::Start)?;
    let driver = AcpBackend {
        initialize_id: 1,
        load_session: None,
    };
    let turn = lane.open_live(&mut host, &driver, spec, attr, cancel)?;
    let mut obs = Observation::default();
    let stop = turn.run(&mut obs).await?;
    Ok((stop, host))
}

#[cfg(unix)]
#[tokio::test]
async fn acp_live_native_steer_injected_prompt_required_grace_timeout_and_eof_disconnect() -> Check
{
    use std::os::unix::fs::PermissionsExt;

    if let Some(dir) = std::env::var_os("HEX_W33A_ACP_FIXTURE") {
        let home = Path::new(&dir);
        assert_eq!(ACP_STEER_GRACE_MS, 1_500);

        // 1. Normal `_session/steering` -> Injected.
        let (stop, host) = run_native_mode(home, "injected", "s-ok", None).await?;
        assert_eq!(stop, Stop::Completed);
        assert_eq!(host.reported_caps, vec![SteerCapability::OverlappingPrompt]);
        assert_eq!(
            host.resolved_steers,
            vec![("s-ok".into(), SteerDisposition::Injected)]
        );
        assert_eq!(host.confirmed_injected, vec!["s-ok"]);

        // 2. `promptRequired` error -> QueuedAfterActive.
        let (stop, host) = run_native_mode(home, "prompt_required", "s-pr", None).await?;
        assert_eq!(stop, Stop::Completed);
        assert_eq!(
            host.resolved_steers,
            vec![("s-pr".into(), SteerDisposition::QueuedAfterActive)]
        );
        assert!(host.confirmed_injected.is_empty());

        // 3. Exceeding 1,500ms ACP grace window -> honest Unknown, zero blind retry, late reply absorbed.
        let t0 = Instant::now();
        let (stop, host) = run_native_mode(home, "grace_timeout", "s-timeout", None).await?;
        let elapsed = t0.elapsed();
        assert_eq!(stop, Stop::Completed);
        assert!(elapsed >= Duration::from_millis(1_500));
        assert_eq!(
            host.resolved_steers,
            vec![("s-timeout".into(), SteerDisposition::Unknown)]
        );
        assert!(host.confirmed_injected.is_empty());
        let sent_lines = std::fs::read_to_string(home.join("steer_log"))?;
        assert_eq!(
            sent_lines.lines().count(),
            1,
            "must never blind-retry _session/steering after grace timeout"
        );

        // 4. Child EOF / disconnect mid-steer -> honest Unknown.
        let (stop, host) = run_native_mode(home, "eof_disconnect", "s-eof", None).await?;
        assert_eq!(stop, Stop::Interrupted);
        assert_eq!(
            host.resolved_steers,
            vec![("s-eof".into(), SteerDisposition::Unknown)]
        );
        assert!(host.confirmed_injected.is_empty());

        // 5. Outer TurnCancel interrupting in-flight `_session/steering` -> honest Unknown.
        let (stop, host) = run_native_mode(
            home,
            "cancel_mid_steer",
            "s-cancel",
            Some("steer_in_flight"),
        )
        .await?;
        assert_eq!(stop, Stop::Cancelled);
        assert_eq!(
            host.resolved_steers,
            vec![("s-cancel".into(), SteerDisposition::Unknown)]
        );
        assert!(host.confirmed_injected.is_empty());
        let cancel_lines = std::fs::read_to_string(home.join("steer_log"))?;
        assert_eq!(cancel_lines.lines().count(), 1);
        return Ok(());
    }

    // Parent test spawns isolated subprocess with fake `$HOME/.local/bin/agy` (zero global HOME mutation).
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let bin = home.join(".local/bin");
    std::fs::create_dir_all(&bin)?;
    std::fs::create_dir(home.join("tmp"))?;
    let agy = bin.join("agy");
    std::fs::write(&agy, AGY_FIXTURE_SCRIPT)?;
    std::fs::set_permissions(&agy, std::fs::Permissions::from_mode(0o700))?;

    let mut child = tokio::process::Command::new(std::env::current_exe()?);
    child
        .kill_on_drop(true)
        .env_clear()
        .current_dir(&home)
        .env("HEX_W33A_ACP_FIXTURE", &home)
        .env("HOME", &home)
        .env("TMPDIR", home.join("tmp"))
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .args([
            "--exact",
            "acp_live_native_steer_injected_prompt_required_grace_timeout_and_eof_disconnect",
        ]);
    let output = tokio::time::timeout(Duration::from_secs(20), child.output()).await??;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "isolated ACP steer fixture failed:\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    Ok(())
}
