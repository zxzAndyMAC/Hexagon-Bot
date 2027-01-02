//! D65 end-to-end streaming and `SelectTurnModel` consistency integration tests.
use hex_agent::{Api, ConfirmedEffort, EffortLevel, EffortSupport};
use hex_daemon::{
    auth::AppKey,
    platform::Agent,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::{
    self as protocol, ClientFrame, CommandRequest as C, CommandResponse as A, FallbackSlot,
    FallbackSlotHealth, MidTurnSwitchPolicy, ModelServiceProtocol, QueryRequest as Q,
    QueryResponse as R, RequestId, SafeU64, ServerFrame, ServiceDraftInput, SessionId,
    SessionTarget, StreamDeltaEvent, StreamPayload, StreamTopic, SubscriptionId, TimelineEntryKind,
    WorkspaceScope,
};
use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
use ring::hmac;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KEY: [u8; 32] = [65; 32];

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn temp_home() -> Test<(tempfile::TempDir, PathBuf)> {
    let tmp = tempfile::Builder::new().prefix("hx-d65-").tempdir()?;
    let home = tmp.path().canonicalize()?;
    for name in [
        ".local",
        ".local/bin",
        ".codex",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        let path = home.join(name);
        fs::create_dir_all(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    Ok((tmp, home))
}

fn write_exec(path: &Path, body: &str) -> Test {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

struct DaemonHandle {
    sock: PathBuf,
    thread: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
}

impl DaemonHandle {
    fn start(home: &Path, services: HostServices) -> Test<Self> {
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        let start = Instant::now();
        loop {
            match Client::connect(&sock, &AppKey::new(KEY)) {
                Ok(_) => break,
                Err(_) if start.elapsed() < Duration::from_secs(8) => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Self {
            sock,
            thread: Some(handle),
        })
    }

    fn peer(&self) -> Test<WirePeer> {
        WirePeer::connect(&self.sock)
    }

    fn shutdown(mut self) -> Test {
        let mut client = Client::connect(&self.sock, &AppKey::new(KEY))?;
        client.request(&Request::Shutdown)?;
        if let Some(handle) = self.thread.take() {
            handle.join().map_err(|_| "daemon join failed")??;
        }
        Ok(())
    }
}

impl Drop for DaemonHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.thread.take() {
            if let Ok(mut client) = Client::connect(&self.sock, &AppKey::new(KEY)) {
                let _ = client.request(&Request::Shutdown);
            }
            let _ = handle.join();
        }
    }
}

struct WirePeer(UnixStream);

impl WirePeer {
    fn connect(path: &Path) -> Test<Self> {
        let start = Instant::now();
        let mut sock = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(e) if start.elapsed() > Duration::from_secs(5) => return Err(e.into()),
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        };
        sock.set_read_timeout(Some(Duration::from_secs(10)))?;
        let key = hmac::Key::new(hmac::HMAC_SHA256, &KEY);
        let mut nonce = [0; 32];
        sock.read_exact(&mut nonce)?;
        let challenge = [19; 32];
        sock.write_all(hmac::sign(&key, &nonce).as_ref())?;
        sock.write_all(&challenge)?;
        let mut tag = [0; 32];
        sock.read_exact(&mut tag)?;
        hmac::verify(
            &key,
            &[b"ready".as_slice(), &challenge, &nonce].concat(),
            &tag,
        )
        .map_err(|_| "server proof")?;
        Ok(Self(sock))
    }

    fn send(&mut self, frame: &ClientFrame) -> Test {
        let bytes = serde_json::to_vec(frame)?;
        self.0.write_all(&(bytes.len() as u32).to_be_bytes())?;
        self.0.write_all(&bytes)?;
        Ok(())
    }

    fn recv(&mut self) -> Test<ServerFrame> {
        let mut size = [0; 4];
        self.0.read_exact(&mut size)?;
        let n = u32::from_be_bytes(size);
        let mut buf = vec![0; n as usize];
        self.0.read_exact(&mut buf)?;
        Ok(serde_json::from_slice(&buf)?)
    }

    fn recv_timeout(&mut self, timeout: Duration) -> Test<Option<ServerFrame>> {
        self.0.set_read_timeout(Some(timeout))?;
        let mut size = [0; 4];
        match self.0.read_exact(&mut size) {
            Ok(()) => {
                let n = u32::from_be_bytes(size);
                let mut buf = vec![0; n as usize];
                self.0.read_exact(&mut buf)?;
                self.0.set_read_timeout(Some(Duration::from_secs(10)))?;
                Ok(Some(serde_json::from_slice(&buf)?))
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                self.0.set_read_timeout(Some(Duration::from_secs(10)))?;
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }

    fn query(&mut self, query: Q) -> Test<R> {
        let request_id = RequestId::from(fresh_id());
        self.send(&ClientFrame::Query {
            request_id: request_id.clone(),
            query,
        })?;
        match self.recv()? {
            ServerFrame::QueryResult {
                request_id: got,
                result,
            } if got == request_id => Ok(result),
            other => Err(format!("unexpected query reply: {other:?}").into()),
        }
    }

    fn cmd(&mut self, command: C) -> Test<A> {
        let request_id = RequestId::from(fresh_id());
        self.send(&ClientFrame::Command {
            request_id: request_id.clone(),
            command,
        })?;
        match self.recv()? {
            ServerFrame::CommandAck {
                request_id: got,
                result,
            } if got == request_id => Ok(result),
            other => Err(format!("unexpected cmd reply: {other:?}").into()),
        }
    }

    fn subscribe_timeline(&mut self, session_id: &SessionId) -> Test<SubscriptionId> {
        let sub_id = SubscriptionId::from(format!("sub-{}", fresh_id()));
        self.send(&ClientFrame::Subscribe {
            subscription_id: sub_id.clone(),
            topic: StreamTopic::SessionTimeline {
                session_id: session_id.clone(),
            },
            since_seq: Some(SafeU64::ZERO),
        })?;
        Ok(sub_id)
    }
}

fn wait_ready(peer: &mut WirePeer, agent: Agent) -> Test<protocol::AgentBackendStatus> {
    let start = Instant::now();
    loop {
        let R::BackendList { backends } = peer.query(Q::ListBackends { kind_filter: None })? else {
            return Err("backend list".into());
        };
        if let Some(b) = backends
            .into_iter()
            .find(|b| b.display_name == agent.binary())
            && b.orthogonal.auth == protocol::AuthState::Authenticated
            && b.capabilities.streaming
        {
            return Ok(b);
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err("codex backend not ready".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_pid_dead(pid: i32) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if matches!(kill(Pid::from_raw(pid), None), Err(Errno::ESRCH)) {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

fn wait_settled(
    peer: &mut WirePeer,
    session_id: &SessionId,
) -> Test<protocol::CanonicalSessionSnapshot> {
    let start = Instant::now();
    loop {
        let R::SessionLoaded { snapshot } = peer.query(Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: None,
        })?
        else {
            return Err("load session".into());
        };
        if !snapshot.summary.is_running && snapshot.active_turns.is_empty() {
            return Ok(*snapshot);
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("session did not settle: {:?}", snapshot.active_turns).into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn write_codex_cache(home: &Path) -> Test {
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[
            {"slug":"gpt-5.4-codex","priority":1,"default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"}]},
            {"slug":"gpt-6.2-astra","priority":2,"default_reasoning_level":"high","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"}]}
        ]}"#,
    )?;
    Ok(())
}

fn send_msg(session_id: SessionId, text: &str) -> C {
    C::SendMessage {
        retire_queued_item_id: None,
        session_id,
        text: text.into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }
}

#[test]
fn d65_native_codex_realtime_streaming_and_exact_reconciliation() -> Test {
    let (_tmp, home) = temp_home()?;
    write_codex_cache(&home)?;
    let codex_script = r#"#!/bin/sh
set -eu
case "${1:-}" in
--version) echo 1.2.3; exit 0;;
login) echo Logged in; exit 0;;
--help) echo 'app-server'; exit 0;;
esac
read -r _init
echo '{"id":1,"result":{}}'
read -r _inited
read -r _thread
sb='{"type":"readOnly","networkAccess":false}'
echo '{"method":"mcpServer/startupStatus/updated","params":{"name":"ade","status":"ready"}}'
echo '{"id":2,"result":{"approvalsReviewer":"user","approvalPolicy":"on-request","sandbox":'"$sb"',"thread":{"id":"th-stream"}}}'
read -r _turn
echo '{"id":3,"result":{"turn":{"id":"tu-stream"}}}'
case "$_turn" in
*lecture416*)
    source=$(/bin/cat source.txt)
    echo '{"method":"item/completed","params":{"threadId":"th-stream","turnId":"tu-stream","item":{"id":"read1","type":"commandExecution","command":"cat source.txt","commandActions":[{"type":"read","path":"source.txt"}],"status":"completed","exitCode":0}}}'
    if [ "$source" = retry ]; then
        echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"retried"}}'
        echo '{"method":"turn/completed","params":{"threadId":"th-stream","turn":{"id":"tu-stream","status":"completed"}}}'
        read -r _eof || true
        exit 0
    fi
    line='LECTURE_LINE' || exit 97
    i=0
    while [ "$i" -lt 27 ]; do
        echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"'"$line"'"}}'
        i=$((i+1))
    done
    echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"LECTURE_TAIL"}}'
    echo '{"method":"turn/completed","params":{"threadId":"th-stream","turn":{"id":"tu-stream","status":"failed","error":{"code":503}}}}'
    read -r _eof || true
    exit 0;;
esac
echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"First chunk "}}'
/bin/sleep 0.07
echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"Second chunk "}}'
/bin/sleep 0.07
echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"第三段中文"}}'
/bin/sleep 0.07
echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"Fourth chunk "}}'
/bin/sleep 0.07
echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-stream","turnId":"tu-stream","itemId":"m1","delta":"Fifth chunk."}}'
echo '{"method":"turn/completed","params":{"threadId":"th-stream","turn":{"id":"tu-stream","status":"completed"}}}'
read -r _eof || true
"#;
    let line = "字".repeat(1000);
    let tail = format!("{}END", "文".repeat(418));
    let codex_script = codex_script
        .replace("LECTURE_LINE", &line)
        .replace("LECTURE_TAIL", &tail);
    write_exec(&home.join(".local/bin/codex"), &codex_script)?;

    let daemon = DaemonHandle::start(&home, HostServices::default().with_home_dir(home.clone()))?;
    let mut ctrl = daemon.peer()?;
    let codex = wait_ready(&mut ctrl, Agent::Codex)?;
    let R::BotList { bots } = ctrl.query(Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots[0].bot_id.clone();
    ctrl.cmd(C::UpsertFallbackChain {
        chain_id: Some(bots[0].fallback_chain_id.clone()),
        name: "Codex Stream".into(),
        shared: true,
        slots: vec![FallbackSlot {
            backend_id: codex.backend_id.clone(),
            model_id: "gpt-5.4-codex".into(),
            effort: Some("medium".into()),
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        }],
    })?;
    let repo = home.join("repo");
    fs::create_dir(&repo)?;
    fs::write(repo.join("source.txt"), "initial")?;
    let A::WorkspaceBound { scope } = ctrl.cmd(C::BindWorkspacePath {
        raw_path: repo.to_str().ok_or("path")?.into(),
    })?
    else {
        return Err("bind".into());
    };
    let A::SessionCreated { session } = ctrl.cmd(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: true,
    })?
    else {
        return Err("create session".into());
    };

    ctrl.cmd(C::SetSessionPermissionMode {
        session_id: session.session_id.clone(),
        mode: protocol::SessionPermissionMode::ReadOnlyPlan,
        host_approval_receipt_id: None,
    })?;
    let mut sub = daemon.peer()?;
    let sub_id = sub.subscribe_timeline(&session.session_id)?;
    ctrl.cmd(send_msg(session.session_id.clone(), "stream please"))?;

    let mut text_deltas: Vec<(Instant, u64, String)> = Vec::new();
    let mut last_seq: u64 = 0;
    let completed_at;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if Instant::now() > deadline {
            return Err(format!("streaming timeout after {:?}", text_deltas).into());
        }
        let frame = sub.recv()?;
        let ServerFrame::StreamEvent {
            subscription_id,
            payload: StreamPayload::SessionDelta { delta },
            ..
        } = frame
        else {
            continue;
        };
        if subscription_id != sub_id {
            continue;
        }
        match delta {
            StreamDeltaEvent::TextDelta { seq, delta, .. } => {
                assert!(seq.get() > last_seq, "seq must strictly increase");
                last_seq = seq.get();
                text_deltas.push((Instant::now(), seq.get(), delta));
            }
            StreamDeltaEvent::TurnCompleted { seq, .. } => {
                assert!(seq.get() > last_seq, "terminal seq must strictly increase");
                completed_at = Instant::now();
                break;
            }
            StreamDeltaEvent::TurnFailed { error, .. } => {
                return Err(format!("turn failed unexpectedly: {error:?}").into());
            }
            _ => {}
        }
    }

    assert!(
        text_deltas.len() >= 3,
        "expected >= 3 real-time TextDelta events before TurnCompleted, got {}",
        text_deltas.len()
    );
    let first_t = text_deltas[0].0;
    let last_t = text_deltas[text_deltas.len() - 1].0;
    assert!(
        last_t.duration_since(first_t) >= Duration::from_millis(100),
        "expected >= 100ms spread between first and last delta, got {:?}",
        last_t.duration_since(first_t)
    );
    assert!(completed_at >= last_t);

    let streamed: String = text_deltas.iter().map(|(_, _, s)| s.as_str()).collect();
    let snapshot = wait_settled(&mut ctrl, &session.session_id)?;
    let assistant_text = snapshot
        .entries
        .into_iter()
        .find_map(|e| match e.kind {
            TimelineEntryKind::AssistantMessage { text, .. } => Some(text),
            _ => None,
        })
        .ok_or("missing assistant message")?;
    assert_eq!(
        assistant_text,
        "First chunk Second chunk 第三段中文Fourth chunk Fifth chunk."
    );
    assert_eq!(
        assistant_text, streamed,
        "committed assistant text must match streamed deltas byte-for-byte"
    );

    // INV-V416-SEC2-02..04: a transient failure keeps the full safe suffix and remains retryable.
    drop(sub);
    let body = format!("{}{tail}", line.repeat(27));
    assert_eq!(body.len(), 82257);
    ctrl.cmd(send_msg(session.session_id.clone(), "lecture416"))?;
    let snapshot = wait_settled(&mut ctrl, &session.session_id)?;
    let [.., partial, notice] = snapshot.entries.as_slice() else {
        return Err("missing failure".into());
    };
    assert!(matches!(
        notice.kind,
        TimelineEntryKind::SystemNotice { .. }
    ));
    let TimelineEntryKind::AssistantMessage {
        interrupted,
        tool_receipts,
        full_text_bytes: Some(bytes),
        full_text_sha256: Some(hash),
        text,
        ..
    } = &partial.kind
    else {
        return Err("missing full text".into());
    };
    assert_eq!(bytes.get(), 82257);
    assert_eq!(hash.as_str(), hex_core::sha256(body.as_bytes()).to_hex());
    assert!(body.starts_with(text) && !text.is_empty());
    assert!(*interrupted);
    assert_eq!(tool_receipts.len(), 1);
    let r = &tool_receipts[0];
    assert_eq!(r.tier, protocol::ToolExecutionTier::ReadChip);
    assert_eq!(r.status, protocol::ToolExecutionStatus::Committed);
    assert_eq!(r.affected_target.as_deref(), Some("source.txt"));
    drop(ctrl);
    daemon.shutdown()?;
    fs::write(repo.join("source.txt"), "retry")?;
    let daemon = DaemonHandle::start(&home, HostServices::default().with_home_dir(home.clone()))?;
    let mut ctrl = daemon.peer()?;
    wait_ready(&mut ctrl, Agent::Codex)?;
    let retry = || C::RetryLastTurn {
        session_id: session.session_id.clone(),
        command_id: fresh_id().into(),
    };
    let cmd = retry();
    let ack = ctrl.cmd(cmd.clone())?;
    assert!(
        matches!(&ack,A::LastTurnRetried{dispatched_turn_ids,..} if dispatched_turn_ids.len()==1)
    );
    let snapshot = wait_settled(&mut ctrl, &session.session_id)?;
    assert_eq!(ctrl.cmd(cmd)?, ack);
    ctrl.send(&ClientFrame::Command {
        request_id: fresh_id().into(),
        command: retry(),
    })?;
    assert!(
        matches!(ctrl.recv()?,ServerFrame::Error { error,.. } if error.code == protocol::ErrorCode::Conflict)
    );
    let retried = snapshot.entries.iter().filter(|e| {
        matches!(&e.kind,
        TimelineEntryKind::AssistantMessage {text, interrupted:false,..} if text=="retried")
    });
    assert_eq!(retried.count(), 1);
    daemon.shutdown()
}

fn accept_http_request(listener: &TcpListener) -> Test<(TcpStream, String)> {
    let start = Instant::now();
    let mut io = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if start.elapsed() < Duration::from_secs(5) => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e.into()),
        }
    };
    io.set_nonblocking(false)?;
    io.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 8192 {
        let mut b = [0];
        io.read_exact(&mut b)?;
        bytes.push(b[0]);
    }
    let headers = String::from_utf8(bytes)?.to_lowercase();
    if let Some(len) = headers
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .and_then(|v| v.trim().parse::<usize>().ok())
    {
        let mut body = vec![0; len];
        io.read_exact(&mut body)?;
    }
    Ok((io, headers))
}

fn create_local_service(
    peer: &mut WirePeer,
    name: &str,
    listener: &TcpListener,
    model_id: &str,
) -> Test<protocol::ServiceView> {
    let A::ServicePrepared { prepared } = peer.cmd(C::PrepareService {
        draft: ServiceDraftInput {
            preset_id: None,
            brand_key: None,
            name: name.into(),
            protocol: ModelServiceProtocol::OpenAiChat,
            base_url: format!("http://{}", listener.local_addr()?),
            local_no_key: true,
        },
        target_service_id: None,
        expected_rev: None,
    })?
    else {
        return Err("prepare service".into());
    };
    let draft_key = prepared.draft_id.to_string();
    let serve_models = |listener: &TcpListener,
                        model: &str|
     -> Test<thread::JoinHandle<Result<(), String>>> {
        let cloned = listener.try_clone()?;
        let model_owned = model.to_owned();
        Ok(thread::spawn(move || -> Result<(), String> {
            let (mut io, _) = accept_http_request(&cloned).map_err(|e| e.to_string())?;
            let body = format!(r#"{{"data":[{{"id":"{model_owned}"}}]}}"#);
            write!(
                io,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        }))
    };
    let t = serve_models(listener, model_id)?;
    peer.cmd(C::TestService {
        service_or_draft_id: draft_key.clone(),
        mode: protocol::ServiceTestMode::Catalog,
        model_id: Some(model_id.into()),
    })?;
    t.join().map_err(|_| "test service join")??;
    let t = serve_models(listener, model_id)?;
    peer.query(Q::FetchServiceModels {
        service_or_draft_id: draft_key,
        cursor: None,
    })?;
    t.join().map_err(|_| "model probe join")??;
    let A::ServiceSaved { service } = peer.cmd(C::CreateService {
        command_id: protocol::CommandId::from(fresh_id()),
        draft_id: prepared.draft_id,
        credential_receipt_id: None,
        enabled: true,
    })?
    else {
        return Err("create service".into());
    };
    Ok(service)
}

#[test]
fn d65_select_turn_model_next_turn_and_abort_handoff_consistency() -> Test {
    // Part A + B: Active online SelectTurnModel(NextTurnOnly) + SelectTurnModel(AbortAndHandoff)
    // targeting slot[1] with explicit effort.
    let (_tmp, home) = temp_home()?;
    let server_a = TcpListener::bind("127.0.0.1:0")?;
    server_a.set_nonblocking(true)?;
    let server_b = TcpListener::bind("127.0.0.1:0")?;
    server_b.set_nonblocking(true)?;

    let daemon = DaemonHandle::start(&home, HostServices::default().with_home_dir(home.clone()))?;
    let mut ctrl = daemon.peer()?;
    let svc_a = create_local_service(&mut ctrl, "SlotA", &server_a, "model-a")?;
    let svc_b = create_local_service(&mut ctrl, "SlotB", &server_b, "model-b")?;
    let R::BackendList { backends } = ctrl.query(Q::ListBackends {
        kind_filter: Some(protocol::BackendKind::DirectLlm),
    })?
    else {
        return Err("backends".into());
    };
    let b_a = backends
        .iter()
        .find(|b| b.display_name == "SlotA")
        .ok_or("missing SlotA")?
        .backend_id
        .clone();
    let b_b = backends
        .iter()
        .find(|b| b.display_name == "SlotB")
        .ok_or("missing SlotB")?
        .backend_id
        .clone();
    daemon.shutdown()?;

    // Restart with confirmed effort evidence on SlotB so AbortAndHandoff can select effort="high".
    let services = HostServices::default()
        .with_home_dir(home.clone())
        .with_service_effort(
            svc_b.id.clone(),
            svc_b.rev,
            ConfirmedEffort {
                api: Api::OpenAiChat,
                model: "model-b".into(),
                support: EffortSupport::Levels(vec![EffortLevel::Low, EffortLevel::High]),
            },
        );
    let _ = svc_a;
    let daemon = DaemonHandle::start(&home, services)?;
    let mut ctrl = daemon.peer()?;
    let R::BotList { bots } = ctrl.query(Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots[0].bot_id.clone();
    let A::FallbackChainSaved { chain } = ctrl.cmd(C::UpsertFallbackChain {
        chain_id: Some(bots[0].fallback_chain_id.clone()),
        name: "Two Slot Switch".into(),
        shared: true,
        slots: vec![
            FallbackSlot {
                backend_id: b_a.clone(),
                model_id: "model-a".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            },
            FallbackSlot {
                backend_id: b_b.clone(),
                model_id: "model-b".into(),
                effort: Some("low".into()),
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            },
        ],
    })?
    else {
        return Err("chain save".into());
    };
    let A::SessionCreated { session } = ctrl.cmd(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: true,
    })?
    else {
        return Err("create session".into());
    };

    // NextTurnOnly with pinned expected_rev == chain.updated_at_ms.
    let A::TurnModelSelected {
        resolution: next_res,
        handoff: next_handoff,
    } = ctrl.cmd(C::SelectTurnModel {
        session_id: session.session_id.clone(),
        bot_id: bot_id.clone(),
        backend_id: b_b.clone(),
        model_id: "model-b".into(),
        effort: Some("low".into()),
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
    })?
    else {
        return Err("select next turn".into());
    };
    assert!(next_handoff.is_none());
    assert_eq!(next_res.rev, chain.updated_at_ms);
    assert_eq!(next_res.next_turn_backend_id, b_b);
    assert_eq!(next_res.next_turn_model_id, "model-b");
    assert_eq!(next_res.next_turn_effort.as_deref(), Some("low"));
    assert_eq!(next_res.applied_policy, MidTurnSwitchPolicy::NextTurnOnly);

    // Reset next-turn choice back to SlotA before testing live AbortAndHandoff to SlotB(high).
    ctrl.cmd(C::SelectTurnModel {
        session_id: session.session_id.clone(),
        bot_id: bot_id.clone(),
        backend_id: b_a.clone(),
        model_id: "model-a".into(),
        effort: None,
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
    })?;

    ctrl.cmd(send_msg(session.session_id.clone(), "handoff test"))?;
    let (mut io_a, _) = accept_http_request(&server_a)?;
    write!(
        io_a,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n"
    )?;
    let _ = io_a.flush();

    let A::TurnModelSelected {
        resolution: handoff_res,
        handoff: Some(capsule),
    } = ctrl.cmd(C::SelectTurnModel {
        session_id: session.session_id.clone(),
        bot_id: bot_id.clone(),
        backend_id: b_b.clone(),
        model_id: "model-b".into(),
        effort: Some("high".into()),
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    })?
    else {
        return Err("select abort and handoff".into());
    };
    drop(io_a);
    assert_eq!(handoff_res.rev, chain.updated_at_ms);
    assert_eq!(handoff_res.next_turn_backend_id, b_b);
    assert_eq!(handoff_res.next_turn_model_id, "model-b");
    assert_eq!(handoff_res.next_turn_effort.as_deref(), Some("high"));
    assert_eq!(
        handoff_res.applied_policy,
        MidTurnSwitchPolicy::AbortAndHandoff
    );
    assert_eq!(capsule.to_backend_id, handoff_res.next_turn_backend_id);
    assert_eq!(capsule.to_model_id, handoff_res.next_turn_model_id);
    assert_eq!(capsule.to_effort, handoff_res.next_turn_effort);

    let (mut io_b, _) = accept_http_request(&server_b)?;
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"switched ok\"}}]}\n\ndata: [DONE]\n\n";
    write!(
        io_b,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        sse.len(),
        sse
    )?;
    drop(io_b);
    wait_settled(&mut ctrl, &session.session_id)?;
    daemon.shutdown()?;

    // Part C + D: Offline-lane SelectTurnModel(AbortAndHandoff) + plain SwitchTurnBackend isolation.
    let (_tmp_off, home_off) = temp_home()?;
    let daemon_off = DaemonHandle::start(
        &home_off,
        HostServices::default().with_home_dir(home_off.clone()),
    )?;
    let mut off = daemon_off.peer()?;
    let R::BotList { bots } = off.query(Q::ListBots)? else {
        return Err("offline bots".into());
    };
    let bot_id = bots[0].bot_id.clone();
    let R::FallbackChainList { chains } = off.query(Q::ListFallbackChains)? else {
        return Err("offline chains".into());
    };
    let chain = chains
        .into_iter()
        .find(|c| c.chain_id == bots[0].fallback_chain_id)
        .ok_or("missing bot chain")?;
    assert!(chain.slots.len() >= 2, "demo chain needs >= 2 slots");
    let slot0 = chain.slots[0].clone();
    let slot1 = chain.slots[1].clone();
    let A::SessionCreated { session } = off.cmd(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: true,
    })?
    else {
        return Err("offline session".into());
    };

    // Start offline turn and switch via SelectTurnModel(AbortAndHandoff) to slot[1].
    off.cmd(send_msg(session.session_id.clone(), "offline handoff"))?;
    let A::TurnModelSelected {
        resolution: off_res,
        handoff: Some(off_cap),
    } = off.cmd(C::SelectTurnModel {
        session_id: session.session_id.clone(),
        bot_id: bot_id.clone(),
        backend_id: slot1.backend_id.clone(),
        model_id: slot1.model_id.clone(),
        effort: None,
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    })?
    else {
        return Err("offline select abort and handoff".into());
    };
    assert_eq!(off_res.rev, chain.updated_at_ms);
    assert_eq!(off_res.next_turn_backend_id, slot1.backend_id);
    assert_eq!(off_res.next_turn_model_id, slot1.model_id);
    assert_eq!(off_res.next_turn_effort, None);
    assert_eq!(off_res.applied_policy, MidTurnSwitchPolicy::AbortAndHandoff);
    assert_eq!(off_cap.to_backend_id, off_res.next_turn_backend_id);
    assert_eq!(off_cap.to_model_id, off_res.next_turn_model_id);
    assert_eq!(off_cap.to_effort, off_res.next_turn_effort);
    wait_settled(&mut off, &session.session_id)?;

    // Persist Choice = slot[0], then run plain SwitchTurnBackend(AbortAndHandoff) to slot[1];
    // verify Choice stays slot[0] (plain SwitchTurnBackend never overwrites Choice).
    off.cmd(C::SelectTurnModel {
        session_id: session.session_id.clone(),
        bot_id: bot_id.clone(),
        backend_id: slot0.backend_id.clone(),
        model_id: slot0.model_id.clone(),
        effort: None,
        expected_rev: chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::NextTurnOnly,
    })?;
    off.cmd(send_msg(session.session_id.clone(), "plain switch"))?;
    off.cmd(C::SwitchTurnBackend {
        session_id: session.session_id.clone(),
        bot_id: bot_id.clone(),
        turn_id: None,
        target_backend_id: slot1.backend_id.clone(),
        target_model_id: slot1.model_id.clone(),
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    })?;
    let R::AgentOptions { options } = off.query(Q::ListAgentOptions {
        session_id: Some(session.session_id.clone()),
        bot_id,
    })?
    else {
        return Err("agent options".into());
    };
    let active = options
        .active_selection
        .ok_or("expected active selection")?;
    assert_eq!(active.next_turn_backend_id, slot0.backend_id);
    assert_eq!(active.next_turn_model_id, slot0.model_id);
    wait_settled(&mut off, &session.session_id)?;
    daemon_off.shutdown()
}

#[test]
fn d65_mid_stream_cancel_and_secret_abort_reap_without_ghost_deltas() -> Test {
    // Subcase A: Mid-stream CancelTurn after visible delta emitted.
    for with_steer in [false, true] {
        let (_tmp, home) = temp_home()?;
        write_codex_cache(&home)?;
        let pid_file = home.join("cancel_child.pid");
        let script = format!(
            r#"#!/bin/sh
set -eu
case "${{1:-}}" in
--version) echo 1.2.3; exit 0;;
login) echo Logged in; exit 0;;
--help) echo 'app-server'; exit 0;;
esac
printf '%s\n' "$$" > "{}"
read -r _init
echo '{{"id":1,"result":{{}}}}'
read -r _inited
read -r _thread
sb='{{"type":"readOnly","networkAccess":false}}'
echo '{{"method":"mcpServer/startupStatus/updated","params":{{"name":"ade","status":"ready"}}}}'
echo '{{"id":2,"result":{{"approvalsReviewer":"user","approvalPolicy":"on-request","sandbox":'"$sb"',"thread":{{"id":"th-cancel"}}}}}}'
read -r _turn
echo '{{"id":3,"result":{{"turn":{{"id":"tu-cancel"}}}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-cancel","turnId":"tu-cancel","itemId":"m1","delta":"Visible "}}}}'
/bin/sleep 0.02
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-cancel","turnId":"tu-cancel","itemId":"m1","delta":"buffered tail "}}}}'
/bin/sleep 30
"#,
            pid_file.display()
        );
        let script = if with_steer {
            script.replace(
                "/bin/sleep 30",
                r#"read -r steer
echo '{"id":4,"result":{"turnId":"tu-cancel"}}'
echo '{"method":"item/agentMessage/delta","params":{"threadId":"th-cancel","turnId":"tu-cancel","itemId":"m1","delta":"after ACK"}}'
echo '{"method":"item/started","params":{"threadId":"th-cancel","turnId":"tu-cancel","item":{"type":"userMessage","id":"m2"}}}'
/bin/sleep 30"#,
            )
        } else {
            script
        };
        write_exec(&home.join(".local/bin/codex"), &script)?;

        let daemon =
            DaemonHandle::start(&home, HostServices::default().with_home_dir(home.clone()))?;
        let mut ctrl = daemon.peer()?;
        let codex = wait_ready(&mut ctrl, Agent::Codex)?;
        let R::BotList { bots } = ctrl.query(Q::ListBots)? else {
            return Err("bots".into());
        };
        let bot_id = bots[0].bot_id.clone();
        ctrl.cmd(C::UpsertFallbackChain {
            chain_id: Some(bots[0].fallback_chain_id.clone()),
            name: "Cancel Stream".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: codex.backend_id,
                model_id: "gpt-5.4-codex".into(),
                effort: Some("medium".into()),
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        })?;
        let A::SessionCreated { session } = ctrl.cmd(C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: WorkspaceScope::Unbound,
            title: None,
            is_instant: true,
        })?
        else {
            return Err("create session".into());
        };

        let mut sub = daemon.peer()?;
        let sub_id = sub.subscribe_timeline(&session.session_id)?;
        let A::MessageAccepted {
            dispatched_turn_ids,
            ..
        } = ctrl.cmd(send_msg(session.session_id.clone(), "cancel me"))?
        else {
            return Err("message accepted".into());
        };
        let turn_id = dispatched_turn_ids[0].clone();

        // Wait until first visible TextDelta arrives before cancelling.
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if Instant::now() > deadline {
                return Err("never received visible delta before cancel".into());
            }
            if let ServerFrame::StreamEvent {
                subscription_id,
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::TextDelta { delta, .. },
                    },
                ..
            } = sub.recv()?
                && subscription_id == sub_id
                && delta.contains("Visible")
            {
                break;
            }
        }

        let instruction = "steerunique ".repeat(30);
        if with_steer {
            ctrl.cmd(C::SteerTurn {
                session_id: session.session_id.clone(),
                turn_id: turn_id.clone(),
                text: instruction.clone(),
                attachment_tokens: vec![],
            })?;
            loop {
                if let Some(ServerFrame::StreamEvent {
                    payload:
                        StreamPayload::SessionDelta {
                            delta:
                                StreamDeltaEvent::TurnSteered {
                                    disposition: protocol::SteerDisposition::Injected,
                                    ..
                                },
                        },
                    ..
                }) = sub.recv_timeout(Duration::from_secs(2))?
                {
                    break;
                }
                if Instant::now() > deadline {
                    return Err("no live steer ACK".into());
                }
            }
        }
        ctrl.cmd(C::CancelTurn {
            session_id: session.session_id.clone(),
            turn_id: turn_id.clone(),
        })?;

        // Drain until TurnCancelled, then verify ZERO late ghost TextDelta arrive for 150ms.
        let cancel_deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if Instant::now() > cancel_deadline {
                return Err("missing TurnCancelled".into());
            }
            if let ServerFrame::StreamEvent {
                subscription_id,
                payload:
                    StreamPayload::SessionDelta {
                        delta: StreamDeltaEvent::TurnCancelled { .. },
                    },
                ..
            } = sub.recv()?
                && subscription_id == sub_id
            {
                break;
            }
        }

        let ghost_end = Instant::now() + Duration::from_millis(160);
        while Instant::now() < ghost_end {
            let rem = ghost_end.saturating_duration_since(Instant::now());
            if let Some(ServerFrame::StreamEvent {
                subscription_id,
                payload: StreamPayload::SessionDelta { delta },
                ..
            }) = sub.recv_timeout(rem)?
                && subscription_id == sub_id
            {
                assert!(
                    !matches!(delta, StreamDeltaEvent::TextDelta { .. }),
                    "late ghost TextDelta after cancel: {delta:?}"
                );
            }
        }

        let child_pid: i32 = fs::read_to_string(&pid_file)?.trim().parse()?;
        assert!(
            wait_pid_dead(child_pid),
            "child pid {child_pid} survived CancelTurn"
        );
        let snapshot = wait_settled(&mut ctrl, &session.session_id)?;
        let messages: Vec<_> = snapshot
            .entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                TimelineEntryKind::AssistantMessage {
                    text, interrupted, ..
                } => Some((text, *interrupted)),
                _ => None,
            })
            .collect();
        assert_eq!(messages.len(), 1, "with_steer={with_steer}");
        assert!(messages[0].0.starts_with("Visible") && messages[0].1);
        let check = |snap: &protocol::CanonicalSessionSnapshot| {
            if with_steer {
                // No item/completed: the next userMessage seals the old item before cancellation.
                assert_eq!(
                    snap.entries
                        .iter()
                        .filter(|e| matches!(&e.kind,
                    TimelineEntryKind::AssistantMessage {text, interrupted:true, ..}
                    if text == "Visible buffered tail after ACK"))
                        .count(),
                    1
                );
            }
            assert_eq!(snap.entries.iter().filter(|e|matches!(&e.kind,TimelineEntryKind::UserMessage{steered_turn_id:Some(tid),text,..} if tid==&turn_id && text==&instruction)).count(),usize::from(with_steer));
        };
        check(&snapshot);
        daemon.shutdown()?;
        if with_steer {
            let daemon =
                DaemonHandle::start(&home, HostServices::default().with_home_dir(home.clone()))?;
            let mut ctrl = daemon.peer()?;
            check(&wait_settled(&mut ctrl, &session.session_id)?);
            let R::HistorySearchResults { hits, .. } = ctrl.query(Q::SearchHistory {
                query: "steerunique".into(),
                session_id: Some(session.session_id.clone()),
                workspace_scope_id: None,
                include_archived: false,
                limit: None,
                offset: None,
            })?
            else {
                return Err("history".into());
            };
            assert_eq!(hits.len(), 1);
            daemon.shutdown()?;
        }
    }

    // Subcase B: Mid-stream cross-boundary secret abort.
    {
        let (_tmp, home) = temp_home()?;
        write_codex_cache(&home)?;
        let pid_file = home.join("secret_child.pid");
        let script = format!(
            r#"#!/bin/sh
set -eu
case "${{1:-}}" in
--version) echo 1.2.3; exit 0;;
login) echo Logged in; exit 0;;
--help) echo 'app-server'; exit 0;;
esac
printf '%s\n' "$$" > "{}"
read -r _init
echo '{{"id":1,"result":{{}}}}'
read -r _inited
read -r _thread
sb='{{"type":"readOnly","networkAccess":false}}'
echo '{{"method":"mcpServer/startupStatus/updated","params":{{"name":"ade","status":"ready"}}}}'
echo '{{"id":2,"result":{{"approvalsReviewer":"user","approvalPolicy":"on-request","sandbox":'"$sb"',"thread":{{"id":"th-sec"}}}}}}'
read -r _turn
echo '{{"id":3,"result":{{"turn":{{"id":"tu-sec"}}}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-sec","turnId":"tu-sec","itemId":"m1","delta":"Safe intro "}}}}'
/bin/sleep 0.08
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-sec","turnId":"tu-sec","itemId":"m1","delta":"Bearer "}}}}'
echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-sec","turnId":"tu-sec","itemId":"m1","delta":"abcdefgh1234 "}}}}'
/bin/sleep 30
"#,
            pid_file.display()
        );
        write_exec(&home.join(".local/bin/codex"), &script)?;

        let daemon =
            DaemonHandle::start(&home, HostServices::default().with_home_dir(home.clone()))?;
        let mut ctrl = daemon.peer()?;
        let codex = wait_ready(&mut ctrl, Agent::Codex)?;
        let R::BotList { bots } = ctrl.query(Q::ListBots)? else {
            return Err("bots".into());
        };
        let bot_id = bots[0].bot_id.clone();
        ctrl.cmd(C::UpsertFallbackChain {
            chain_id: Some(bots[0].fallback_chain_id.clone()),
            name: "Secret Abort Stream".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: codex.backend_id,
                model_id: "gpt-5.4-codex".into(),
                effort: Some("medium".into()),
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        })?;
        let A::SessionCreated { session } = ctrl.cmd(C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: WorkspaceScope::Unbound,
            title: None,
            is_instant: true,
        })?
        else {
            return Err("create session".into());
        };

        let mut sub = daemon.peer()?;
        let sub_id = sub.subscribe_timeline(&session.session_id)?;
        ctrl.cmd(send_msg(session.session_id.clone(), "leak secret"))?;

        let deadline = Instant::now() + Duration::from_secs(8);
        let mut saw_safe = false;
        let mut saw_terminal = false;
        while Instant::now() < deadline {
            if let Some(ServerFrame::StreamEvent {
                subscription_id,
                payload: StreamPayload::SessionDelta { delta },
                ..
            }) = sub.recv_timeout(Duration::from_millis(100))?
                && subscription_id == sub_id
            {
                match delta {
                    StreamDeltaEvent::TextDelta { delta, .. } => {
                        assert!(
                            !delta.contains("abcdefgh1234"),
                            "secret leaked in TextDelta: {delta:?}"
                        );
                        if delta.contains("Safe intro") {
                            saw_safe = true;
                        }
                    }
                    StreamDeltaEvent::TurnCompleted { .. } => {
                        return Err("secret-leaking turn must never complete".into());
                    }
                    StreamDeltaEvent::TurnFailed { .. }
                    | StreamDeltaEvent::TurnCancelled { .. } => {
                        saw_terminal = true;
                        break;
                    }
                    _ => {}
                }
            } else {
                let R::SessionLoaded { snapshot } = ctrl.query(Q::LoadSession {
                    session_id: session.session_id.clone(),
                    since_seq: None,
                    limit: None,
                })?
                else {
                    return Err("load".into());
                };
                if snapshot
                    .active_turns
                    .iter()
                    .any(|t| t.state == protocol::TurnState::PausedUnknownSideEffect)
                    || (!snapshot.summary.is_running
                        && snapshot.active_turns.is_empty()
                        && saw_safe)
                {
                    saw_terminal = true;
                    break;
                }
            }
        }
        assert!(saw_safe, "expected initial safe delta before secret abort");
        assert!(saw_terminal, "expected abort after mid-stream secret hit");

        let child_pid: i32 = fs::read_to_string(&pid_file)?.trim().parse()?;
        assert!(
            wait_pid_dead(child_pid),
            "child pid {child_pid} survived mid-stream secret abort"
        );

        let ghost_end = Instant::now() + Duration::from_millis(160);
        while Instant::now() < ghost_end {
            let rem = ghost_end.saturating_duration_since(Instant::now());
            if let Some(ServerFrame::StreamEvent {
                subscription_id,
                payload: StreamPayload::SessionDelta { delta },
                ..
            }) = sub.recv_timeout(rem)?
                && subscription_id == sub_id
            {
                assert!(
                    !matches!(delta, StreamDeltaEvent::TextDelta { .. }),
                    "late ghost TextDelta after secret abort: {delta:?}"
                );
            }
        }

        let R::SessionLoaded { snapshot } = ctrl.query(Q::LoadSession {
            session_id: session.session_id.clone(),
            since_seq: None,
            limit: None,
        })?
        else {
            return Err("load final".into());
        };
        assert!(
            !snapshot
                .entries
                .iter()
                .any(|e| matches!(e.kind, TimelineEntryKind::AssistantMessage { .. })),
            "aborted secret turn must never commit AssistantMessage"
        );
        daemon.shutdown()?;
    }

    Ok(())
}

#[test]
fn d66_zero_delay_startup_window_abort_and_handoff() -> Test {
    let (_tmp, home) = temp_home()?;
    write_codex_cache(&home)?;
    let pid_file = home.join("d66_slow_codex.pid");
    let pid_tmp = home.join("d66_slow_codex.pid.tmp");
    let codex_stub = format!(
        r#"#!/bin/sh
set -eu
case "${{1:-}}" in
--version) echo 1.2.3; exit 0;;
login) echo Logged in; exit 0;;
--help) echo 'app-server'; exit 0;;
esac
case "$*" in
*gpt-6.2-astra*)
  read -r _init
  echo '{{"id":1,"result":{{}}}}'
  read -r _inited
  read -r _thread
  sb='{{"type":"readOnly","networkAccess":false}}'
  echo '{{"method":"mcpServer/startupStatus/updated","params":{{"name":"ade","status":"ready"}}}}'
  echo '{{"id":2,"result":{{"approvalsReviewer":"user","approvalPolicy":"on-request","sandbox":'"$sb"',"thread":{{"id":"th-d66"}}}}}}'
  read -r _turn
  echo '{{"id":3,"result":{{"turn":{{"id":"tu-d66"}}}}}}'
  echo '{{"method":"item/agentMessage/delta","params":{{"threadId":"th-d66","turnId":"tu-d66","itemId":"m1","delta":"d66 target ok"}}}}'
  echo '{{"method":"turn/completed","params":{{"threadId":"th-d66","turn":{{"id":"tu-d66","status":"completed"}}}}}}'
  read -r _eof || true
  ;;
*)
  printf '%s\n' "$$" > "{}"
  mv "{}" "{}"
  /bin/sleep 30
  ;;
esac
"#,
        pid_tmp.display(),
        pid_tmp.display(),
        pid_file.display()
    );
    write_exec(&home.join(".local/bin/codex"), &codex_stub)?;

    let daemon = DaemonHandle::start(&home, HostServices::default().with_home_dir(home.clone()))?;
    let mut ctrl = daemon.peer()?;
    let codex = wait_ready(&mut ctrl, Agent::Codex)?;
    let R::BotList { bots } = ctrl.query(Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots[0].bot_id.clone();
    let chain_id = bots[0].fallback_chain_id.clone();

    let slow_slot = FallbackSlot {
        backend_id: codex.backend_id.clone(),
        model_id: "gpt-5.4-codex".into(),
        effort: Some("medium".into()),
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    let target_slot = FallbackSlot {
        backend_id: codex.backend_id.clone(),
        model_id: "gpt-6.2-astra".into(),
        effort: Some("low".into()),
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    ctrl.cmd(C::UpsertFallbackChain {
        chain_id: Some(chain_id.clone()),
        name: "D66 Initial Native Chain".into(),
        shared: true,
        slots: vec![slow_slot.clone(), target_slot.clone()],
    })?;
    let A::SessionCreated { session } = ctrl.cmd(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: true,
    })?
    else {
        return Err("create session".into());
    };

    let A::MessageAccepted { .. } =
        ctrl.cmd(send_msg(session.session_id.clone(), "zero delay switch"))?
    else {
        return Err("message accepted".into());
    };

    // 0ms immediate ChatView.tsx:488-496 sequence: reorder target to slot 0 while preserving original slot 0 in slot 1, then AbortAndHandoff.
    let A::FallbackChainSaved { chain: t3_chain } = ctrl.cmd(C::UpsertFallbackChain {
        chain_id: Some(chain_id),
        name: "D66 Reordered Native Chain".into(),
        shared: true,
        slots: vec![target_slot, slow_slot],
    })?
    else {
        return Err("upsert t3".into());
    };
    let A::TurnModelSelected {
        resolution,
        handoff: Some(capsule),
    } = ctrl.cmd(C::SelectTurnModel {
        session_id: session.session_id.clone(),
        bot_id: bot_id.clone(),
        backend_id: codex.backend_id.clone(),
        model_id: "gpt-6.2-astra".into(),
        effort: Some("high".into()),
        expected_rev: t3_chain.updated_at_ms,
        policy: MidTurnSwitchPolicy::AbortAndHandoff,
    })?
    else {
        return Err("expected TurnModelSelected with handoff".into());
    };

    // Strict v3.rs:491-498 7-field + handoff capsule validation.
    assert_eq!(resolution.session_id, session.session_id);
    assert_eq!(resolution.bot_id, bot_id);
    assert_eq!(resolution.next_turn_backend_id, codex.backend_id);
    assert_eq!(resolution.next_turn_model_id, "gpt-6.2-astra");
    assert_eq!(resolution.next_turn_effort.as_deref(), Some("high"));
    assert_eq!(
        resolution.applied_policy,
        MidTurnSwitchPolicy::AbortAndHandoff
    );
    assert_eq!(resolution.rev, t3_chain.updated_at_ms);
    assert_eq!(capsule.to_backend_id, resolution.next_turn_backend_id);
    assert_eq!(capsule.to_model_id, resolution.next_turn_model_id);
    assert_eq!(capsule.to_effort, resolution.next_turn_effort);

    let snapshot = wait_settled(&mut ctrl, &session.session_id)?;
    if pid_file.exists() {
        let child_pid: i32 = fs::read_to_string(&pid_file)?.trim().parse()?;
        assert!(
            wait_pid_dead(child_pid),
            "slow slot-0 codex pid {child_pid} survived 0ms AbortAndHandoff"
        );
    }
    assert!(snapshot.entries.iter().any(|e| matches!(
        &e.kind,
        TimelineEntryKind::SwitchoverNotice { trace }
            if trace.from_model_id == "gpt-5.4-codex"
                && trace.to_model_id.as_deref() == Some("gpt-6.2-astra")
                && trace.handoff_used
    )));
    let assistant_msgs: Vec<_> = snapshot
        .entries
        .iter()
        .filter_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage {
                text,
                backend_id,
                model_id,
                ..
            } => Some((text.as_str(), backend_id, model_id.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(assistant_msgs.len(), 1);
    assert_eq!(assistant_msgs[0].0, "d66 target ok");
    assert_eq!(assistant_msgs[0].1, &codex.backend_id);
    assert_eq!(assistant_msgs[0].2, "gpt-6.2-astra");

    daemon.shutdown()
}
