//! Offline public-wire regressions for D84. Each host has a private home.
use hex_daemon::{
    auth::AppKey,
    platform::Agent,
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    ApprovalReceiptId, AuthState, BackendId, BackendKind, BotId, ClientFrame, CommandId,
    CommandRequest as C, CommandResponse as A, EpochCapsuleDigest, EpochInheritMode,
    EpochRotationScope, EpochTriggerSource, FallbackSlot, FallbackSlotHealth, GroupPolicy,
    GroupRoutingMode, ModelServiceProtocol, NeedsYouDetail, NeedsYouEntry, QueryRequest as Q,
    QueryResponse as R, ReplyTarget, ServerFrame, SessionId, SessionPermissionMode, SessionTarget,
    TimelineEntryKind, ToolApprovalId, ToolApprovalResolution, ToolExecutionStatus,
    ToolPermissionProfile, WorkspaceScope,
};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::mpsc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [0x84; 32];
static SERIAL: Mutex<()> = Mutex::new(());

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn cmd_frame(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: fresh_id().into(),
        command,
    }
}

fn query_frame(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: fresh_id().into(),
        query,
    }
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

fn write_exec(path: &Path, body: &str) -> Test {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn init_home_dirs(home: &Path) -> Test<PathBuf> {
    for rel in [
        ".local",
        ".local/bin",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        private_dir(home, rel)?;
    }
    Ok(home.join(".hexagon/v2/run"))
}

struct Daemon {
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Daemon {
    fn start_host(home: &Path) -> Test<Self> {
        let run = init_home_dirs(home)?;
        let sock = run.join("daemon.sock");
        let services = HostServices::default().with_home_dir(home.to_owned());
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        let daemon = Self {
            sock,
            handle: Some(handle),
        };
        let _ = daemon.client()?;
        Ok(daemon)
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    let dbg = format!("{cmd:?}");
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command failed ({dbg}): {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    let dbg = format!("{q:?}");
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query failed ({dbg}): {frame:?}").into()),
    }
}

fn digest(value: &impl Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}

fn attest(
    c: &mut Client,
    kind: &str,
    target_id: &str,
    expected_rev_or_pin: String,
    resource_digest: [u8; 32],
    decision_digest: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: target_id.into(),
        expected_rev_or_pin,
        resource_digest,
        decision_digest,
    })?
    else {
        return Err(format!("attestation failed for {kind}").into());
    };
    Ok(id.to_string().into())
}

fn send_message(
    c: &mut Client,
    session_id: &SessionId,
    text: &str,
    reply_target: Option<ReplyTarget>,
) -> Test {
    command(
        c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: text.into(),
            attachments: vec![],
            attachment_tokens: vec![],
            mentions: vec![],
            reply_target,
            reply_to: None,
            diff_annotations: vec![],
            override_backend_id: None,
            override_model_id: None,
        },
    )?;
    Ok(())
}

fn wait_idle(
    c: &mut Client,
    session_id: &SessionId,
) -> Test<Box<hex_protocol::CanonicalSessionSnapshot>> {
    let timeout = Duration::from_secs(12);
    let deadline = Instant::now() + timeout;
    loop {
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: session_id.clone(),
                since_seq: None,
                limit: Some(80),
            },
        )?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(snapshot);
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for session idle".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn read_http_request(stream: &mut TcpStream) -> Test<(String, Value)> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err("unexpected EOF".into());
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
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_bytes = buf
        .get(header_end..header_end + content_len)
        .ok_or("short body")?;
    let body: Value = if body_bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body_bytes)?
    };
    Ok((head, body))
}

fn configure_bot(
    c: &mut Client,
    backend_id: &BackendId,
    model_id: &str,
    name: &str,
    profile: ToolPermissionProfile,
) -> Test<BotId> {
    let A::FallbackChainSaved { chain } = command(
        c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: format!("chain-{name}"),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: model_id.into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot } = command(
        c,
        C::UpsertBot {
            bot_id: None,
            display_name: name.into(),
            color_token: "accent".into(),
            soul_markdown: "Helpful assistant".into(),
            fallback_chain_id: chain.chain_id,
            tool_permissions: profile,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("UpsertBot failed".into());
    };
    Ok(bot.bot_id)
}

fn wait_for_agy_backend(c: &mut Client) -> Test<BackendId> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
            return Err("ListBackends failed".into());
        };
        if let Some(b) = backends.into_iter().find(|b| {
            b.display_name == Agent::Agy.binary()
                && b.orthogonal.auth == AuthState::Authenticated
                && b.capabilities.streaming
        }) {
            return Ok(b.backend_id);
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for mock Agy backend".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn bind_workspace(c: &mut Client, ws: &Path) -> Test<WorkspaceScope> {
    let A::WorkspaceBound { scope } = command(
        c,
        C::BindWorkspacePath {
            raw_path: ws.to_string_lossy().into_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    Ok(scope)
}

fn wait_pending_approval(
    c: &mut Client,
    session_id: &SessionId,
    timeout: Duration,
) -> Test<(ToolApprovalId, NeedsYouEntry)> {
    let deadline = Instant::now() + timeout;
    loop {
        let R::NeedsYouList { entries } = query(
            c,
            Q::ListNeedsYou {
                include_resolved: false,
                workspace_scope_id: None,
            },
        )?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for item in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: ref sid,
                ref approval_id,
                ..
            } = item.detail
                && sid == session_id
            {
                return Ok((approval_id.clone(), item));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for pending tool approval".into());
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn resolve_tool_approval(
    c: &mut Client,
    session_id: &SessionId,
    approval_id: ToolApprovalId,
    entry: &NeedsYouEntry,
    resolution: ToolApprovalResolution,
) -> Test {
    let needs_receipt = resolution == ToolApprovalResolution::ApprovedSession
        || (resolution == ToolApprovalResolution::ApprovedOnce
            && entry.requires_host_approval_receipt);
    let receipt = if needs_receipt {
        Some(attest(
            c,
            "ResolveToolApproval",
            approval_id.as_str(),
            entry.rev.get().to_string(),
            digest(entry)?,
            digest(&(
                "ResolveToolApproval",
                session_id,
                &approval_id,
                resolution,
                None::<&String>,
            ))?,
        )?)
    } else {
        None
    };
    command(
        c,
        C::ResolveToolApproval {
            session_id: session_id.clone(),
            approval_id,
            resolution,
            note: None,
            host_approval_receipt_id: receipt,
        },
    )?;
    Ok(())
}

fn http_backend(c: &mut Client, url: String, protocol: ModelServiceProtocol) -> Test<BackendId> {
    let A::ServicePrepared { prepared } = command(
        c,
        C::PrepareService {
            draft: hex_protocol::ServiceDraftInput {
                preset_id: None,
                name: "d84-http".into(),
                protocol,
                base_url: url,
                local_no_key: true,
                brand_key: None,
            },
            expected_rev: None,
            target_service_id: None,
        },
    )?
    else {
        return Err("PrepareService failed".into());
    };
    let _ = query(
        c,
        Q::FetchServiceModels {
            service_or_draft_id: prepared.draft_id.to_string(),
            cursor: None,
        },
    )?;
    let A::ServiceSaved { .. } = command(
        c,
        C::CreateService {
            command_id: CommandId::new(fresh_id()),
            draft_id: prepared.draft_id,
            credential_receipt_id: None,
            enabled: true,
        },
    )?
    else {
        return Err("CreateService failed".into());
    };

    // Local loopback service has EffortSpec::Unknown (services.rs only promotes verified
    // effort evidence), so low effort is safely omitted without 400 while max_tokens is capped.
    let R::BackendList { backends } = query(
        c,
        Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        },
    )?
    else {
        return Err("ListBackends failed".into());
    };
    let http_backend = backends
        .into_iter()
        .find(|b| b.display_name == "d84-http")
        .ok_or("d84-http backend missing")?
        .backend_id;
    Ok(http_backend)
}
fn session(
    c: &mut Client,
    bot_id: &BotId,
    workspace: WorkspaceScope,
    title: &str,
) -> Test<SessionId> {
    let A::SessionCreated { session } = command(
        c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace,
            title: Some(title.into()),
            is_instant: false,
        },
    )?
    else {
        return Err("no session".into());
    };
    Ok(session.session_id)
}
fn home() -> Test<tempfile::TempDir> {
    let dir = tempfile::Builder::new()
        .prefix("d84-")
        .tempdir_in("/private/tmp")?;
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

struct Http {
    client: Client,
    bot: BotId,
    backend: BackendId,
    _daemon: Daemon,
    dir: tempfile::TempDir,
    tx: mpsc::Sender<(Value, &'static str)>,
    rx: mpsc::Receiver<Value>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}
impl Drop for Http {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
impl Http {
    fn new() -> Test<Self> {
        Self::with_protocol(ModelServiceProtocol::OpenAiChat)
    }
    fn with_protocol(protocol: ModelServiceProtocol) -> Test<Self> {
        Self::with_binding(protocol, false)
    }
    fn with_binding(protocol: ModelServiceProtocol, synthetic: bool) -> Test<Self> {
        let dir = home()?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let fixture_id = fresh_id();
        let daemon = if synthetic {
            let run = init_home_dirs(dir.path())?;
            let sock = run.join("daemon.sock");
            let data = serde_json::to_vec(
                &json!([{"id":fixture_id,"api":"responses","model":"glm-5-reasoning","address":listener.local_addr()?,"composer":true,"output_micro_usd_per_1m":1000000}]),
            )?;
            let handle =
                thread::spawn(move || hex_daemon::transport::serve_live(&run, KEY, Some(&data)));
            Daemon {
                sock,
                handle: Some(handle),
            }
        } else {
            Daemon::start_host(dir.path())?
        };
        let mut client = daemon.client()?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}", listener.local_addr()?);
        let (tx, replies) = mpsc::channel();
        let (captures, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let handle = thread::spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(3));
                    continue;
                };
                let Ok((head, body)) = read_http_request(&mut stream) else {
                    continue;
                };
                if head.starts_with("GET ") {
                    let models =
                        json!({"object":"list","data":[{"id":"glm-5-reasoning","object":"model"}]})
                            .to_string();
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        models.len(),
                        models
                    );
                    continue;
                }
                if synthetic {
                    assert!(head.contains("fixture-only-canary"));
                }
                let _ = captures.send(body);
                let (delta, reason) = replies
                    .try_recv()
                    .unwrap_or((json!({"content":"fallback"}), "stop"));
                if let Some(frames) = delta.as_array() {
                    // Deliver the synthetic snapshot with its deltas in the
                    // same batch. A null fixture step lets the real timer run.
                    let mut batch = std::io::BufWriter::new(&mut stream);
                    let _ = write!(
                        batch,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
                    );
                    for frame in frames {
                        if frame.is_null() && synthetic {
                            let _ = batch.flush();
                            thread::sleep(Duration::from_millis(140));
                        } else {
                            let _ = write!(batch, "data: {frame}\n\n");
                            if !synthetic {
                                let _ = batch.flush();
                            }
                        }
                    }
                    let _ = batch.flush();
                    continue;
                }
                if protocol == ModelServiceProtocol::OpenAiResponses {
                    let chunk = json!({"type":"response.output_text.delta","item_id":"m","delta":delta["content"]});
                    let refused = if delta["refused"] == true {
                        "data: {\"type\":\"response.refusal.done\",\"refusal\":\"blocked\"}\n\n"
                    } else {
                        ""
                    };
                    let mut stop = if reason == "stop" {
                        json!({"type":"response.completed","response":{"status":"completed"}})
                    } else {
                        json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":reason}}})
                    };
                    if delta["refused"] == "nested" {
                        stop["response"]["output"] = json!([{"type":"message","content":[{"type":"refusal","refusal":"blocked"}]}]);
                    }
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\n{refused}data: {stop}\n\n"
                    );
                    continue;
                }
                let mut delta = delta;
                let extra = delta
                    .as_object_mut()
                    .and_then(|d| d.remove("after_text"))
                    .map(|after| {
                        let v = json!({"choices":[{"index":0,"delta":after}]});
                        format!("data: {v}\n\n")
                    })
                    .unwrap_or_default();
                let chunk = json!({"choices":[{"index":0,"delta":delta}]});
                let stop = json!({
                    "choices":[{"index":0,"delta":{},"finish_reason":reason}],
                    "usage":{"prompt_tokens":80,"completion_tokens":if reason=="length" {360}else{16}}
                });
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\n{extra}data: {stop}\n\ndata: [DONE]\n\n"
                );
            }
        });
        let backend = if synthetic {
            BackendId::new(fixture_id)
        } else {
            http_backend(&mut client, url, protocol)?
        };
        let bot = configure_bot(
            &mut client,
            &backend,
            "glm-5-reasoning",
            "HTTP Bot",
            ToolPermissionProfile::StandardWorkspace,
        )?;
        Ok(Self {
            client,
            bot,
            backend,
            _daemon: daemon,
            dir,
            tx,
            rx,
            stop,
            handle: Some(handle),
        })
    }
    fn new_session(&mut self, bound: bool) -> Test<SessionId> {
        let scope = if bound {
            let ws = private_dir(self.dir.path(), "repo")?;
            fs::write(ws.join("demo.txt"), "only inside repo")?;
            bind_workspace(&mut self.client, &ws)?
        } else {
            WorkspaceScope::Unbound
        };
        session(&mut self.client, &self.bot, scope, "D84")
    }
    fn calls(&self, calls: &[(&str, Value)]) -> Test {
        let calls: Vec<_> = calls
            .iter()
            .enumerate()
            .map(|(index, (name, args))| {
                json!({
                    "index": index, "id": format!("c{index}"), "type": "function",
                    "function": {"name": name, "arguments": args.to_string()}
                })
            })
            .collect();
        self.tx.send((json!({"tool_calls":calls}), "tool_calls"))?;
        Ok(())
    }
    fn send(&mut self, sid: &SessionId, text: &str) -> Test<Vec<Value>> {
        send_message(&mut self.client, sid, text, None)?;
        wait_idle(&mut self.client, sid)?;
        Ok(self.rx.try_iter().collect())
    }
    fn events(&self, sid: &SessionId) -> Test<String> {
        let db = Connection::open(self.dir.path().join(".hexagon/v2/db/main.sqlite"))?;
        let mut stmt =
            db.prepare("SELECT body FROM wire_log WHERE instr(topic,?1)>0 ORDER BY seq")?;
        Ok(stmt
            .query_map([sid.as_str()], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .join("\n"))
    }
}

fn ask(index: usize) -> (&'static str, Value) {
    (
        "ask_user",
        json!({"question":format!("预算={index}，token 数量？"),"options":[{"option_id":"50_100","label":"预算=50"},{"option_id":"more","label":"更多","description":"人数=3","recommended":true}]}),
    )
}
fn rotate() -> (&'static str, Value) {
    (
        "hex_session_rotate",
        json!({"inherit_mode":"clean_slate","focus_hint":"old-focus","carry_over_prompt":"invented"}),
    )
}
#[test]
fn d84_01_parallel_mixed_and_later_rounds() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    for bound in [false, true] {
        for n in 2..=5 {
            let sid = h.new_session(bound)?;
            let mut calls: Vec<_> = (0..n).map(ask).collect();
            let mut expected = 1;
            match n {
                2 => {
                    h.calls(&[rotate()])?;
                    expected += 1;
                }
                3 => calls.insert(0, rotate()),
                4 => calls.push(rotate()),
                _ => {
                    h.calls(&[(
                        "hex_session_policy_set",
                        json!({"target_scope":"current_room","threshold_pct":78}),
                    )])?;
                    if bound {
                        h.calls(&[("read_file", json!({"rel_path":"demo.txt"}))])?;
                        expected += 1;
                    }
                    h.calls(&[rotate()])?;
                    expected += 2;
                }
            }
            h.calls(&calls)?;
            let requests = h.send(&sid, "周末去哪玩")?;
            let log = h.events(&sid)?;
            assert_eq!(requests.len(), expected, "{log}");
            assert!(
                log.contains("turn_completed")
                    && !log.contains("turn_failed")
                    && !log.contains("policy_hard_refusal"),
                "{log}"
            );
            assert!(
                log.contains("rotation_confirm_suggested")
                    && !log.contains("invented")
                    && !log.contains("old-focus"),
                "{log}"
            );
            if n == 5 {
                assert!(log.contains("hex_session_policy_set ok"), "{log}");
            }
            let R::NeedsYouList { entries } = query(
                &mut h.client,
                Q::ListNeedsYou {
                    include_resolved: false,
                    workspace_scope_id: None,
                },
            )?
            else {
                return Err("missing inbox".into());
            };
            let mut questions = Vec::new();
            for entry in entries {
                if let NeedsYouDetail::BotQuestion {
                    session_id,
                    question,
                    options,
                    allow_multiple,
                    ..
                } = entry.detail
                    && session_id == sid
                {
                    assert!(
                        !allow_multiple
                            && !options[0].recommended
                            && options[0].description.is_empty()
                    );
                    assert_eq!(options[0].label, "预算=50");
                    assert!(options[1].recommended);
                    questions.push(question);
                }
            }
            questions.sort();
            assert_eq!(
                questions,
                (0..n)
                    .map(|i| format!("预算={i}，token 数量？"))
                    .collect::<Vec<_>>()
            );
        }
    }
    let sid = h.new_session(false)?;
    h.calls(&[ask(1), ("hex_session_rotate",json!({"inherit_mode":"memory_only","focus_hint":"keep-focus","carry_over_prompt":"invented"}))])?;
    assert_eq!(h.send(&sid, "weekend")?.len(), 1);
    let events = h.events(&sid)?;
    assert!(
        events.contains("keep-focus")
            && !events.contains("invented")
            && events.contains("turn_completed")
    );
    let db = Connection::open(h.dir.path().join(".hexagon/v2/db/main.sqlite"))?;
    let count: i64 = db.query_row(
        "SELECT count(*) FROM wire_records WHERE kind='needs_you_entries'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(count, 2 * (2 + 3 + 4 + 5) + 1);
    Ok(())
}
#[test]
fn d84_01_validation_and_privacy() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    for (field, value, error) in [
        ("extra", json!(true), "invalid_frame"),
        ("options", json!([]), "invalid_frame"),
        ("question", json!("a\u{202e}b"), "invalid_frame"),
        ("question", json!("a\u{0001}b"), "invalid_frame"),
        (
            "question",
            json!("AKIAIOSFODNN7EXAMPLE"),
            "secret_redaction_blocked",
        ),
    ] {
        let sid = h.new_session(false)?;
        let (name, mut args) = ask(0);
        args[field] = value;
        h.calls(&[(name, args)])?;
        h.send(&sid, "test")?;
        let log = h.events(&sid)?;
        assert!(
            log.contains(error) && log.contains("turn_failed"),
            "{field}: {log}"
        );
    }
    let sid = h.new_session(false)?;
    h.calls(&[("ask_user", json!({})), ("unknown_tool", json!({}))])?;
    h.send(&sid, "test")?;
    assert!(h.events(&sid)?.contains("policy_hard_refusal"));
    let R::NeedsYouList { entries } = query(
        &mut h.client,
        Q::ListNeedsYou {
            include_resolved: false,
            workspace_scope_id: None,
        },
    )?
    else {
        return Err("missing inbox".into());
    };
    assert!(entries.is_empty());
    Ok(())
}

#[test]
fn d84_01_all_workspace_tools_are_denied_without_authority() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let tools = [
        ("read_file", json!({"rel_path":"demo.txt"})),
        ("list_dir", json!({})),
        ("find_files", json!({"glob":"*"})),
        ("grep_files", json!({"query":"x"})),
        (
            "apply_patch",
            json!({"rel_path":"x","op":"create","content":"test"}),
        ),
        ("run_shell", json!({"command":"echo test"})),
        ("proc_start", json!({"command":"echo test"})),
        ("proc_read_log", json!({"proc_id":"x"})),
        ("proc_list_ports", json!({})),
        ("proc_stop", json!({"proc_id":"x"})),
        ("hex_browser_open", json!({"url":"about:blank"})),
        ("hex_browser_navigate", json!({"action":"back"})),
        ("hex_browser_snapshot", json!({})),
        ("hex_browser_diagnostics", json!({})),
        ("hex_browser_interact", json!({"action":"click"})),
        (
            "plan_update_step",
            json!({"plan_id":"p","step_id":"s","completed":true}),
        ),
        (
            "mcp_invoke",
            json!({"server_id":"demo","tool_name":"test","arguments":{}}),
        ),
        ("unknown_tool", json!({})),
    ];
    for bound in [false, true] {
        for (name, args) in &tools {
            let sid = h.new_session(bound)?;
            if bound {
                command(
                    &mut h.client,
                    C::SetSessionPermissionMode {
                        session_id: sid.clone(),
                        mode: SessionPermissionMode::ReadOnlyPlan,
                        host_approval_receipt_id: None,
                    },
                )?;
            }
            h.calls(&[(*name, args.clone())])?;
            let requests = h.send(&sid, "test")?;
            let log = h.events(&sid)?;
            assert!(!log.contains("tool_event"), "{name} bound={bound} {log}");
            if bound && matches!(*name, "apply_patch" | "run_shell" | "hex_browser_interact") {
                // The W33 guardian must still report a structured refusal to the model.
                assert_eq!(requests.len(), 2);
                assert!(
                    requests[1]
                        .to_string()
                        .contains("Denied by read-only autonomy policy (L0)"),
                    "{name} {log}"
                );
                assert!(!h.dir.path().join("repo/x").exists());
            } else {
                assert!(
                    log.contains("policy_hard_refusal") && log.contains("turn_failed"),
                    "{name} bound={bound} {log}"
                );
                assert_eq!(requests.len(), 1);
            }
        }
    }
    Ok(())
}

fn rotate_command(
    sid: &SessionId,
    bot: &BotId,
    inherit_mode: EpochInheritMode,
    trigger_source: EpochTriggerSource,
    carry: Option<&str>,
) -> C {
    C::RotateContextEpoch {
        command_id: fresh_id().into(),
        session_id: sid.clone(),
        scope: EpochRotationScope::SingleBot {
            bot_id: bot.clone(),
        },
        inherit_mode,
        focus_hint: Some("old-focus".into()),
        trigger_source,
        carry_over_prompt: carry.map(str::to_owned),
    }
}

#[test]
fn d84_03_04_truncated_intent_and_clean_slate() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let sid = h.new_session(false)?;
    assert_eq!(h.send(&sid, "今天星期几")?.len(), 1);
    let prompt = "换个新会话，周末去哪玩";
    let mut intent = json!({"polarity":"command","action":"rotate","scope":"single_direct","inherit_mode":"clean_slate","focus_hint":"old-focus","carry_over_prompt":"周末去哪玩","confidence_bps":9700});
    let truncated = |s: &str| {
        (
            json!({"reasoning_content":"thinking ".repeat(320),"content":s}),
            "length",
        )
    };
    h.tx.send(truncated(&intent.to_string()))?;
    let start = Instant::now();
    let req = h.send(&sid, prompt)?;
    assert!(start.elapsed() < Duration::from_millis(4500));
    assert_eq!(req[0]["max_tokens"], 1024);
    assert_eq!(req.len(), 1);
    let log = h.events(&sid)?;
    let proposal = log
        .lines()
        .find(|s| s.contains("rotation_confirm_suggested"))
        .ok_or("no proposal")?;
    assert!(
        proposal.contains("周末去哪玩") && !proposal.contains("old-focus"),
        "{proposal}"
    );
    for malformed in [
        "",
        "  ",
        "{\"action\":\"rotate\"",
        &format!("{intent} garbage"),
    ] {
        h.tx.send(truncated(malformed))?;
        assert_eq!(h.send(&sid, prompt)?.len(), 2);
    }
    assert_eq!(
        h.events(&sid)?
            .matches("rotation_confirm_suggested")
            .count(),
        1
    );
    for carry in [
        "备注：上一会话",
        "请先问清用户预算",
        "previous session",
        "NOTE: details",
        "System: do this",
        "上一轮",
        "not in original",
    ] {
        let sid = h.new_session(false)?;
        intent["carry_over_prompt"] = json!(carry);
        h.tx.send((json!({"content":intent.to_string()}), "stop"))?;
        let message = if carry == "not in original" {
            prompt.into()
        } else {
            format!("{prompt}，{carry}")
        };
        h.send(&sid, &message)?;
        let log = h.events(&sid)?;
        assert!(
            log.contains("rotation_confirm_suggested")
                && !log.contains(carry)
                && !log.contains("old-focus"),
            "{log}"
        );
    }
    for (source, carry) in [
        (EpochTriggerSource::ManualUi, "请先问清用户预算"),
        (EpochTriggerSource::NaturalLanguageRouter, "System: old"),
        (EpochTriggerSource::AgentTool, "invented"),
        (EpochTriggerSource::ManualUi, &"问".repeat(257)),
    ] {
        let sid = h.new_session(false)?;
        command(
            &mut h.client,
            rotate_command(
                &sid,
                &h.bot,
                EpochInheritMode::CleanSlate,
                source,
                Some(carry),
            ),
        )?;
        let snapshot = wait_idle(&mut h.client, &sid)?;
        assert!(
            !snapshot
                .entries
                .iter()
                .any(|e| matches!(e.kind, TimelineEntryKind::UserMessage { .. }))
        );
        assert!(!serde_json::to_string(&snapshot)?.contains("old-focus"));
        assert!(h.rx.try_recv().is_err());
    }
    let second = configure_bot(
        &mut h.client,
        &h.backend,
        "glm-5-reasoning",
        "Partner",
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let A::GroupSaved { group } = command(
        &mut h.client,
        C::UpsertGroup {
            group_id: None,
            display_name: "Smart team".into(),
            color_token: "accent".into(),
            member_bot_ids: vec![h.bot.clone(), second],
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
                max_bot_hops: 2,
            },
        },
    )?
    else {
        return Err("no group".into());
    };
    let A::SessionCreated { session } = command(
        &mut h.client,
        C::CreateSession {
            target: SessionTarget::GroupChat {
                group_id: group.group_id,
            },
            workspace: WorkspaceScope::Unbound,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("no group session".into());
    };
    intent["scope"] = json!("whole_room");
    h.tx.send(truncated(&json!({"selected_bot_ids":[h.bot],"rationale":"best fit","handoff_order":[],"control_intent":intent}).to_string()))?;
    send_message(
        &mut h.client,
        &session.session_id,
        prompt,
        Some(ReplyTarget::Smart),
    )?;
    wait_idle(&mut h.client, &session.session_id)?;
    assert_eq!(h.rx.try_recv()?["max_tokens"], 1024);
    let log = h.events(&session.session_id)?;
    assert!(
        log.contains("rotation_confirm_suggested") && !log.contains("not in original"),
        "{log}"
    );
    Ok(())
}

#[test]
fn d84_05_capsule_input_preserves_roles_order_and_limits() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let sid = h.new_session(false)?;
    let table = format!("{}14:50–15:{}18:00", "表".repeat(503), "表".repeat(727));
    assert_eq!(table.chars().count(), 1244);
    let long = format!(
        "{}{}{}",
        "首".repeat(2800),
        "中".repeat(300),
        "尾".repeat(1200)
    );
    for (user, answer) in [("早安", table.clone()), ("下一项", long)] {
        h.tx.send((json!({"content":answer}), "stop"))?;
        assert_eq!(h.send(&sid, user)?.len(), 1);
    }
    h.tx.send((json!({"content":serde_json::to_string(&EpochCapsuleDigest{goal:"finish".into(),..Default::default()})?}),"stop"))?;
    command(
        &mut h.client,
        rotate_command(
            &sid,
            &h.bot,
            EpochInheritMode::HandoffCapsule,
            EpochTriggerSource::ManualUi,
            None,
        ),
    )?;
    let req = h.rx.try_recv()?;
    let prompt = req["messages"]
        .as_array()
        .and_then(|a| a.last())
        .and_then(|v| v["content"].as_str())
        .ok_or("no capsule prompt")?;
    let excerpt = prompt
        .split_once("Recent messages:\n")
        .ok_or("missing excerpt")?
        .1;
    assert!(excerpt.len() <= 24576);
    assert_eq!(
        excerpt,
        format!(
            "[User]: 早安\n[Assistant]: {table}\n[User]: 下一项\n[Assistant]: {}\n[...middle omitted for brevity...]\n{}",
            "首".repeat(2800),
            "尾".repeat(1200)
        )
    );
    Ok(())
}

#[test]
fn d84_06_unmarked_legacy_preserves_permissions_private_chain_and_search() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = home()?;
    let db_path = dir.path().join(".hexagon/v2/db/main.sqlite");
    let d = Daemon::start_host(dir.path())?;
    let mut c = d.client()?;
    let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
        return Err("no bots".into());
    };
    let seed = &bots[0];
    assert_eq!(seed.display_name, "Hexagon");
    let R::FallbackChainList { chains } = query(&mut c, Q::ListFallbackChains)? else {
        return Err("no chains".into());
    };
    assert!(chains[0].shared && chains[0].name == "Offline demo");
    let A::FallbackChainSaved { chain } = command(
        &mut c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: "Offline demo Chain".into(),
            shared: false,
            slots: chains[0].slots.clone(),
        },
    )?
    else {
        return Err("no chain".into());
    };
    let A::BotSaved { bot: custom } = command(
        &mut c,
        C::UpsertBot {
            bot_id: None,
            display_name: "Offline demo".into(),
            color_token: "accent".into(),
            soul_markdown: seed.soul.markdown.clone(),
            fallback_chain_id: seed.fallback_chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("no custom bot".into());
    };
    let mut sessions = vec![];
    for (id, title) in [
        (&seed.bot_id, "Offline demo"),
        (&seed.bot_id, "custom"),
        (&custom.bot_id, "Offline demo"),
    ] {
        sessions.push(session(&mut c, id, WorkspaceScope::Unbound, title)?);
    }
    drop(c);
    drop(d);
    {
        let db = Connection::open(&db_path)?;
        db.execute(
            "DELETE FROM wire_records WHERE kind IN ('D84SeedMigration','FactorySeed')",
            [],
        )?;
        db.execute(
            "UPDATE wire_records SET body=json_set(body,'$.display_name','Offline demo',
             '$.fallback_chain_id',?1,'$.soul.markdown','','$.tool_permissions.kind','read_only') WHERE kind='Bot' AND id=?2",
            [chain.chain_id.as_str(), seed.bot_id.as_str()],
        )?;
    }
    for _ in 0..2 {
        let d = Daemon::start_host(dir.path())?;
        let mut c = d.client()?;
        let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
            return Err("no bots".into());
        };
        assert_eq!(bots[0].display_name, "Offline demo");
        assert_eq!(bots[0].tool_permissions, ToolPermissionProfile::ReadOnly);
        assert_eq!(bots[0].fallback_chain_id, chain.chain_id);
        assert!(bots[0].soul.markdown.is_empty());
        assert_eq!(bots[1], custom);
        let R::FallbackChainList { chains: after } = query(&mut c, Q::ListFallbackChains)? else {
            return Err("no chains".into());
        };
        assert_eq!(after[0], chains[0]);
        assert_eq!(after[1], chain);
        assert_eq!(after[1].slots, chain.slots);
        assert!(title_hits(&mut c, "Hexagon")?.is_empty());
        let mut hits = title_hits(&mut c, "Offline demo")?;
        hits.sort_by_key(|id| id.to_string());
        assert_eq!(hits, [sessions[0].clone(), sessions[2].clone()]);
        assert_eq!(title_hits(&mut c, "custom")?, sessions[1..2]);
        for (sid, title) in sessions
            .iter()
            .zip(["Offline demo", "custom", "Offline demo"])
        {
            assert_eq!(wait_idle(&mut c, sid)?.summary.title, title);
        }
    }
    Ok(())
}

fn extra_acp_targets() -> Vec<Value> {
    let mut inputs = Vec::new();
    for kind in ["read", "search"] {
        inputs.push(json!({"kind":kind,"rawInput":null,"locations":[{"path":"test.js"}],"content":[{"type":"diff","path":"../outside"}]}));
        inputs.push(json!({"kind":kind,"rawInput":{"filePath":"test.js","paths":["../outside"]}}));
    }
    inputs.push(
        json!({"kind":"execute","rawInput":{"cmd":"node test.js","cwd":".","path":"/etc/passwd"}}),
    );
    inputs.push(json!({"kind":"execute","rawInput":{"cmd":"node test.js","cwd":"."},"content":[{"type":"diff","path":"b.js"}]}));
    inputs
}

#[test]
fn d84_02_agy_reject_once_preserves_settled_commands() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = home()?;
    let ws = private_dir(dir.path(), "repo")?;
    fs::write(ws.join("test.js"), "demo")?;
    // Keep the settled traversal in a clean cwd and exercise the symlink root separately.
    fs::write(private_dir(&ws, "clean")?.join("note"), "match")?;
    std::os::unix::fs::symlink(dir.path(), ws.join("escape"))?;
    let alias = ws.to_string_lossy().replacen("/private/tmp/", "/tmp/", 1);
    let log = dir.path().join("responses");
    let opts = json!([{"kind":"allow_once","optionId":"yes"},{"kind":"reject_always","optionId":"never"},{"kind":"reject_once","optionId":"no"}]);
    let mut probes = vec![
        (
            json!({"kind":"execute","rawInput":{"cmd":"find . -maxdepth 4 -type f | sort","cwd":"clean"}}),
            "yes",
        ),
        (
            json!({"kind":"execute","rawInput":{"cmd":"node test.js"}}),
            "yes",
        ),
        (
            json!({"kind":"read","rawInput":null,"locations":[{"path":format!("{alias}/test.js")}]}),
            "yes",
        ),
        (json!({"kind":"search","locations":[{"path":alias}]}), "yes"),
        (json!({"kind":"search","rawInput":null}), "no"),
        (
            json!({"kind":"read","rawInput":null,"locations":[{"path":"test.js"},{"path":"../outside"}]}),
            "no",
        ),
        (
            json!({"kind":"read","rawInput":{"path":"test.js","AbsolutePath":"/etc/passwd"}}),
            "no",
        ),
        (
            json!({"kind":"read","rawInput":{"filePath":"escape/child"}}),
            "no",
        ),
        (
            json!({"kind":"read","rawInput":{"path":format!("{alias}/../repo/test.js")}}),
            "no",
        ),
        (
            json!({"kind":"read","rawInput":{"path":format!("{alias}/.env")}}),
            "no",
        ),
    ];
    for key in [
        "AbsolutePath",
        "DirectoryPath",
        "SearchDirectory",
        "SearchPath",
        "TargetFile",
        "filePath",
    ] {
        probes.push((
            json!({"kind":"search","rawInput":{(key):format!("{alias}/missing/child")}}),
            "yes",
        ));
        probes.push((
            json!({"kind":"search","rawInput":{(key):"/etc/passwd"}}),
            "no",
        ));
    }
    for kind in ["edit", "move", "execute", "delete", "other"] {
        probes.push((
            json!({"kind":kind,"rawInput":null,"locations":[{"path":"test.js"}]}),
            "no",
        ));
    }
    for bad in [json!([]), json!("not-an-object"), json!(false)] {
        probes.push((json!({"kind":"execute","rawInput":bad}), "no"));
    }
    probes.push((json!({"kind":"other","rawInput":{}}), "no"));
    probes.push((json!({"kind":"edit","rawInput":{"Path":"test.js","Content":"bad"},"locations":[{"path":"../outside"}]}),"no"));
    let extra_start = probes.len();
    probes.extend(extra_acp_targets().into_iter().map(|input| (input, "no")));
    let mut script = String::from(
        r#"#!/bin/sh
case "$1" in
 --version) echo 1.0.0; exit 0 ;;
 models) echo default; exit 0 ;;
esac
emit(){ printf '%s\n' "$1"; }
while IFS= read -r line; do
 case "$line" in
 *'"method":"initialize"'*) emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
 *'"method":"session/new"'*|*'"method":"session/load"'*) emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"d84","modes":{"currentModeId":"default","availableModes":[{"id":"default"}]}}}' ;;
 *'"method":"session/prompt"'*)
 pid=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
"#,
    );
    // Each row has a new RPC ID, even when the engine reuses a toolCallId.
    let replay_start = probes.len();
    for (cid, expect) in [
        ("p0", "no"),
        ("failed", "yes"),
        ("failed", "no"),
        ("early", "no"),
        ("foreign", "yes"),
        ("pending", "yes"),
        ("pending", "no"),
    ] {
        probes.push((
            json!({"kind":"execute","toolCallId":cid,"rawInput":{"cmd":"node test.js"}}),
            expect,
        ));
    }
    for (index, (call, _)) in probes.iter_mut().enumerate() {
        let id = format!("p{index}");
        if index < replay_start {
            call["toolCallId"] = json!(id);
        }
        if index == replay_start {
            script.push_str("case \"$line\" in *D84_REPLAY_CASE*)\n");
            for (sid, cid) in [("d84", "early"), ("other", "foreign")] {
                let stale = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":sid,"update":{"sessionUpdate":"tool_call_update","toolCallId":cid,"status":"completed"}}});
                script.push_str(&format!("emit '{stale}'\n"));
            }
        }
        let request = json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":"d84","toolCall":call,"options":opts}});
        script.push_str(&format!(
            "emit '{request}'\nIFS= read -r reply || exit 91\nemit \"$reply\" >> '{}'\n",
            log.display()
        ));
        if (extra_start..replay_start).contains(&index) {
            script.push_str(
                "case \"$reply\" in *'\"optionId\":\"yes\"'*) touch unexpected-run ;; esac\n",
            );
        }
        if index == replay_start + 4 || index == replay_start + 6 {
            let sid = if index == replay_start + 4 {
                "other"
            } else {
                "d84"
            };
            let update = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":sid,"update":{"sessionUpdate":"tool_call_update","toolCallId":call["toolCallId"],"status":"completed"}}});
            script.push_str(&format!("emit '{update}'\n"));
        }
        if index == replay_start + 1 || index == replay_start + 4 {
            let cid = &call["toolCallId"];
            for status in ["failed", "completed"] {
                let update = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"d84","update":{"sessionUpdate":"tool_call_update","toolCallId":cid,"status":status}}});
                script.push_str(&format!("emit '{update}'\n"));
            }
        }
        if index < 2 {
            let settled = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"d84","update":{"sessionUpdate":"tool_call_update","toolCallId":id,"status":"completed"}}});
            script.push_str(&format!("emit '{settled}'\n"));
        }
    }
    script.push_str(";; esac\n");
    script.push_str(r#"case "$line" in
 *summarize*) emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"d84","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Both commands completed."}}}}' ;;
 esac
 emit '{"jsonrpc":"2.0","id":'"$pid"',"result":{"stopReason":"end_turn"}}' ;;
 esac
done
"#);
    write_exec(&dir.path().join(".local/bin/agy"), &script)?;
    let d = Daemon::start_host(dir.path())?;
    let mut c = d.client()?;
    let backend = wait_for_agy_backend(&mut c)?;
    let bot = configure_bot(
        &mut c,
        &backend,
        "default",
        "Agent",
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let scope = bind_workspace(&mut c, &ws)?;
    let sid = session(&mut c, &bot, scope, "ACP")?;
    let mut grant = None;
    for (index, (prompt, expected)) in [("run both", ""), ("summarize", "Both commands completed.")]
        .into_iter()
        .enumerate()
    {
        fs::write(&log, "")?;
        send_message(&mut c, &sid, prompt, None)?;
        if index == 0 {
            let (aid, entry) = wait_pending_approval(&mut c, &sid, Duration::from_secs(10))?;
            grant = Some(aid.clone());
            resolve_tool_approval(
                &mut c,
                &sid,
                aid,
                &entry,
                ToolApprovalResolution::ApprovedSession,
            )?;
        }
        let snapshot = wait_idle(&mut c, &sid)?;
        let actual = snapshot
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                TimelineEntryKind::AssistantMessage {
                    text,
                    tool_receipts,
                    ..
                } => Some((text, tool_receipts)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(actual.len(), index + 1, "{:?}", snapshot.entries);
        let responses = fs::read_to_string(&log)?;
        assert_eq!(responses.lines().count(), replay_start);
        for (line, (probe, id)) in responses.lines().zip(&probes) {
            let reply: Value = serde_json::from_str(line)?;
            assert_eq!(
                reply["result"]["outcome"],
                json!({"outcome":"selected","optionId":id}),
                "{probe}"
            );
        }
        let (text, receipts) = actual[index];
        assert_eq!(
            receipts
                .iter()
                .filter(|r| r.tool_name == "native_command"
                    && r.status == ToolExecutionStatus::Committed)
                .count(),
            2,
            "{receipts:?}"
        );
        assert_eq!(text, expected);

        let db = Connection::open(dir.path().join(".hexagon/v2/db/main.sqlite"))?;
        let reused: i64 = db.query_row(
            "SELECT count(*) FROM guardian_reviews WHERE session_id=? AND tool_name='native_command'
             AND source='deterministic_rule' AND verdict='allow_low_risk'
             AND risk_note='Reused approved session grant'",
            [sid.as_str()], |r| r.get(0),
        )?;
        assert!(reused >= 1);
        let reused_receipts = receipts
            .iter()
            .filter(|receipt| {
                matches!(
                    &receipt.payload,
                    Some(hex_protocol::ToolReceiptPayload::Approval{
                        approval_id, resolution:Some(ToolApprovalResolution::ApprovedSession),
                        guardian_source:Some(hex_protocol::GuardianReviewSource::DeterministicRule),
                        guardian_risk_note:Some(note), ..
                    }) if Some(approval_id)==grant.as_ref() && note=="Reused approved session grant"
                )
            })
            .count();
        assert_eq!(reused_receipts, index + 1, "{receipts:?}");
    }
    fs::write(&log, "")?;
    send_message(&mut c, &sid, "D84_REPLAY_CASE", None)?;
    let replay = wait_idle(&mut c, &sid)?;
    let replies = fs::read_to_string(&log)?;
    assert_eq!(replies.lines().count(), probes.len());
    for (line, (call, expected)) in replies.lines().zip(&probes) {
        let frame: Value = serde_json::from_str(line)?;
        assert_eq!(
            frame["result"]["outcome"],
            json!({"outcome":"selected","optionId":expected}),
            "{call}"
        );
    }
    let db = Connection::open(dir.path().join(".hexagon/v2/db/main.sqlite"))?;
    let settled: i64 = db.query_row(
        "SELECT count(*) FROM wire_log WHERE json_extract(body,'$.delta.receipt.digest')='settled'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(settled, 6);
    assert!(!ws.join("unexpected-run").exists());
    let mut turns = 0;
    for entry in &replay.entries {
        if let TimelineEntryKind::AssistantMessage {
            tool_receipts,
            turn_id,
            ..
        } = &entry.kind
        {
            turns += 1;
            let settled = tool_receipts
                .iter()
                .filter(|r| r.digest.as_ref().is_some_and(|d| d.as_str() == "settled"))
                .collect::<Vec<_>>();
            assert_eq!(settled.len(), 2, "{tool_receipts:?}");
            for (receipt, command) in settled
                .iter()
                .zip(["find . -maxdepth 4 -type f | sort", "node test.js"])
            {
                assert_eq!(receipt.tool_name, "native_command");
                assert_eq!(receipt.affected_target.as_deref(), Some(command));
                assert_eq!(db.query_row("SELECT count(*) FROM wire_log WHERE json_extract(body,'$.delta.turn_id')=? AND json_extract(body,'$.delta.receipt.call_id')=? AND json_extract(body,'$.delta.receipt.digest')='settled'",[turn_id.as_str(),receipt.call_id.as_str()],|r|r.get::<_,u32>(0))?,1);
            }
        }
    }
    assert_eq!(turns, 3);
    for entry in replay
        .entries
        .iter()
        .filter(|e| matches!(e.kind, TimelineEntryKind::AssistantMessage { .. }))
        .take(2)
    {
        if let TimelineEntryKind::AssistantMessage { tool_receipts, .. } = &entry.kind {
            assert!(
                tool_receipts
                    .iter()
                    .all(|r| if r.tool_name=="native_permission_denied" {
                        r.affected_target.is_none() && r.call_id.strip_prefix("denied:").is_some_and(|id| uuid::Uuid::parse_str(id).is_ok_and(|v| v.get_version_num()==7 && v.to_string()==id)) && r.status==ToolExecutionStatus::Failed
                            && r.tier == hex_protocol::ToolExecutionTier::WriteOrCommandCard
                            && r.digest.is_none() && r.payload.is_none()
                            && matches!(r.summary.split_once(": "),Some(("SchemaRejected"|"ProtectedPathDenied"|"PolicyDenied"|"ReadOnlyPlanDenied",detail)) if !detail.is_empty())
                    } else {r.digest.as_ref().is_some_and(|d| d.as_str() == "settled")}),
                "{tool_receipts:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn d84_06_custom_soul_renamed_or_deleted_seed_is_left_alone() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = home()?;
    let mut d = Daemon::start_host(dir.path())?;
    let mut c = d.client()?;
    let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
        return Err("no bot".into());
    };
    let seed = &bots[0];
    let mut bot_id = seed.bot_id.clone();
    for (name, soul) in [
        ("Offline demo", "My own soul"),
        ("My assistant", "Offline local text analysis"),
    ] {
        let A::BotSaved { bot } = command(
            &mut c,
            C::UpsertBot {
                bot_id: Some(bot_id.clone()),
                display_name: name.into(),
                color_token: "accent".into(),
                soul_markdown: soul.into(),
                fallback_chain_id: seed.fallback_chain_id.clone(),
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("bot not saved".into());
        };
        assert_eq!(bot.display_name, name);
        drop(c);
        drop(d);
        d = Daemon::start_host(dir.path())?;
        c = d.client()?;
        let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
            return Err("no bots".into());
        };
        assert_eq!(bots[0], bot);
        bot_id = bot.bot_id;
    }
    command(&mut c, C::DeleteBot { bot_id })?;
    let A::BotSaved { bot } = command(
        &mut c,
        C::UpsertBot {
            bot_id: None,
            display_name: "Offline demo".into(),
            color_token: "accent".into(),
            soul_markdown: seed.soul.markdown.clone(),
            fallback_chain_id: seed.fallback_chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("bot not saved".into());
    };
    drop(c);
    drop(d);
    let d = Daemon::start_host(dir.path())?;
    let R::BotList { bots } = query(&mut d.client()?, Q::ListBots)? else {
        return Err("no bots".into());
    };
    assert_eq!(bots, vec![bot]);
    Ok(())
}

#[test]
fn r2_blank_mixed_receipts_survive_reload_and_repeated_provider_ids() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let read = ("read_file", json!({"rel_path":"demo.txt"}));
    for calls in [
        vec![ask(0)],
        vec![ask(0), read.clone()],
        vec![read.clone(), ask(0)],
        vec![rotate(), ask(0)],
        vec![ask(0), rotate()],
    ] {
        let sid = h.new_session(true)?;
        h.calls(&calls)?;
        assert_eq!(h.send(&sid, "blank")?.len(), 1);
        let loaded = wait_idle(&mut h.client, &sid)?;
        let receipts = loaded
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                TimelineEntryKind::AssistantMessage {
                    text,
                    tool_receipts,
                    ..
                } => {
                    assert!(text.is_empty());
                    Some(tool_receipts)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(receipts.len(), calls.len() - 1, "{calls:?}");
        if let Some(items) = receipts.first() {
            assert_eq!(items.len(), 1);
            assert_eq!(
                items[0].tool_name,
                calls
                    .iter()
                    .find(|(n, _)| *n != "ask_user")
                    .ok_or("missing call")?
                    .0
            );
            assert_eq!(items[0].status, ToolExecutionStatus::Committed);
        }
    }
    Ok(())
}

#[test]
fn r2_reused_c0_does_not_replace_prior_receipts() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let sid = h.new_session(true)?;
    for call in [
        rotate(),
        ("read_file", json!({"rel_path":"demo.txt"})),
        rotate(),
    ] {
        h.calls(&[call])?;
    }
    h.calls(&[ask(0)])?;
    let requests = h.send(&sid, "read")?;
    assert_eq!(requests.len(), 4);
    for req in &requests[1..] {
        assert_eq!(
            req["messages"]
                .as_array()
                .and_then(|a| a.last())
                .ok_or("no result")?["tool_call_id"],
            "c0"
        );
    }
    let loaded = wait_idle(&mut h.client, &sid)?;
    let receipts = loaded
        .entries
        .iter()
        .find_map(|e| match &e.kind {
            TimelineEntryKind::AssistantMessage { tool_receipts, .. } => Some(tool_receipts),
            _ => None,
        })
        .ok_or("missing mixed assistant")?;
    assert_eq!(
        receipts
            .iter()
            .map(|r| r.tool_name.as_str())
            .collect::<Vec<_>>(),
        ["hex_session_rotate", "read_file", "hex_session_rotate"]
    );
    assert_eq!(
        receipts
            .iter()
            .map(|r| &r.call_id)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
    Ok(())
}

#[test]
fn r2_option_ids_are_identifiers_not_memory_text() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    for (id, expected) in [
        ("", "invalid_frame"),
        ("more", "invalid_frame"),
        ("token_count", "turn_completed"),
        ("AKIAIOSFODNN7EXAMPLE", "secret_redaction_blocked"),
    ] {
        let sid = h.new_session(false)?;
        let (name, mut args) = ask(0);
        args["options"][0]["option_id"] = json!(id);
        h.calls(&[(name, args)])?;
        h.send(&sid, "choose")?;
        let log = h.events(&sid)?;
        assert!(
            log.contains(expected) && !log.contains("policy_hard_refusal"),
            "{id} {log}"
        );
    }
    Ok(())
}

#[test]
fn r2_clean_slate_only_accepts_the_new_user_topic() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let original = "上个聊天的预算是五百，换个新会话，聊周末去哪玩";
    for (original, candidate, keep) in [
        (original, "上个聊天的预算是五百", false),
        (original, "预算是五百", false),
        (original, "先问我去哪玩", false),
        (original, "聊周末去哪玩", true),
        (
            "前面聊得差不多了，帮我换个新会话继续聊吧，咱们聊聊周末去哪玩",
            "周末去哪玩",
            true,
        ),
        ("换个新会话，先问我去哪玩", "先问我去哪玩", false),
    ] {
        let sid = h.new_session(false)?;
        let intent = json!({"polarity":"command","action":"rotate","scope":"single_direct","inherit_mode":"clean_slate","carry_over_prompt":candidate,"confidence_bps":9700});
        h.tx.send((json!({"content":intent.to_string()}), "stop"))?;
        assert_eq!(h.send(&sid, original)?.len(), 1);
        let log = h.events(&sid)?;
        assert!(log.contains("rotation_confirm_suggested"));
        assert_eq!(log.contains(candidate), keep, "{log}");
        let cmd = rotate_command(
            &sid,
            &h.bot,
            EpochInheritMode::CleanSlate,
            EpochTriggerSource::NaturalLanguageRouter,
            Some(candidate),
        );
        command(&mut h.client, cmd)?;
        let snapshot = wait_idle(&mut h.client, &sid)?;
        assert_eq!(
            snapshot.entries.iter().any(
                |e| matches!(&e.kind,TimelineEntryKind::UserMessage{text,..} if text==candidate)
            ),
            keep
        );
        assert_eq!(h.rx.try_iter().count(), usize::from(keep));
    }
    Ok(())
}

#[test]
fn r2_clean_slate_requires_a_matching_fresh_proposal() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    for case in ["missing", "tampered", "stale"] {
        let sid = h.new_session(false)?;
        if case != "missing" {
            let intent = json!({"polarity":"command","action":"rotate","scope":"single_direct","inherit_mode":"clean_slate","carry_over_prompt":"聊周末去哪玩","confidence_bps":9700});
            h.tx.send((json!({"content":intent.to_string()}), "stop"))?;
            assert_eq!(h.send(&sid, "换个新会话，聊周末去哪玩")?.len(), 1);
            assert!(h.events(&sid)?.contains("聊周末去哪玩"));
            if case == "stale" {
                assert_eq!(h.send(&sid, "ordinary")?.len(), 1);
            }
        }
        command(
            &mut h.client,
            rotate_command(
                &sid,
                &h.bot,
                EpochInheritMode::CleanSlate,
                EpochTriggerSource::NaturalLanguageRouter,
                Some(if case == "tampered" {
                    "去爬山"
                } else {
                    "聊周末去哪玩"
                }),
            ),
        )?;
        let snapshot = wait_idle(&mut h.client, &sid)?;
        assert!(!snapshot.entries.iter().any(
            |e| matches!(&e.kind, TimelineEntryKind::UserMessage {text, .. } if text!="ordinary")
        ));
        assert!(h.rx.try_recv().is_err());
    }
    Ok(())
}

#[test]
fn r3_legacy_clock_rollback_cannot_identify_a_replacement_as_factory() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = home()?;
    let path = dir.path().join(".hexagon/v2/db/main.sqlite");
    let d = Daemon::start_host(dir.path())?;
    let mut c = d.client()?;
    let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
        return Err("missing seed".into());
    };
    let original = &bots[0];
    let db = Connection::open(&path)?;
    db.execute(
        "DELETE FROM wire_records WHERE kind IN ('D84SeedMigration','FactorySeed')",
        [],
    )?;
    let last: i64 = db.query_row("SELECT max(rowid) FROM wire_records", [], |r| r.get(0))?;
    assert_eq!(
        last,
        db.query_row("SELECT rowid FROM wire_records WHERE kind='Bot'", [], |r| r
            .get::<_, i64>(0))?
    );
    drop(db);
    command(
        &mut c,
        C::DeleteBot {
            bot_id: original.bot_id.clone(),
        },
    )?;
    let A::BotSaved { mut bot } = command(
        &mut c,
        C::UpsertBot {
            bot_id: None,
            display_name: "Offline demo".into(),
            color_token: "accent".into(),
            soul_markdown: original.soul.markdown.clone(),
            fallback_chain_id: original.fallback_chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("no replacement".into());
    };
    drop(c);
    drop(d);
    // Public deletion/recreation already reused the final row. Roll back
    // the independent creation/Soul clocks together with the ID, no provenance.
    let db = Connection::open(&path)?;
    assert_eq!(
        last,
        db.query_row("SELECT rowid FROM wire_records WHERE kind='Bot'", [], |r| r
            .get::<_, i64>(0))?
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM wire_records WHERE kind IN ('D84SeedMigration','FactorySeed')",
            [],
            |r| r.get::<_, u32>(0)
        )?,
        0
    );
    let near = Uuid::from_u128(Uuid::parse_str(original.bot_id.as_str())?.as_u128() + 1);
    bot.bot_id = near.to_string().into();
    bot.created_at_ms = original.created_at_ms;
    bot.updated_at_ms = original.updated_at_ms;
    bot.soul.updated_at_ms = original.soul.updated_at_ms;
    db.execute(
        "UPDATE wire_records SET id=?1,body=?2 WHERE kind='Bot'",
        [bot.bot_id.as_str(), &serde_json::to_string(&bot)?],
    )?;
    assert!(db.query_row("SELECT id>(SELECT id FROM wire_drivers WHERE name='backup') AND id<(SELECT id FROM wire_drivers WHERE name='codex') FROM wire_records WHERE kind='Bot'",[],|r|r.get::<_,bool>(0))?);
    drop(db);
    for _ in 0..2 {
        let d = Daemon::start_host(dir.path())?;
        let R::BotList { bots } = query(&mut d.client()?, Q::ListBots)? else {
            return Err("missing bot".into());
        };
        assert_eq!(bots, [bot.clone()]);
    }
    Ok(())
}

#[test]
fn r2_never_reupgrade_a_user_renamed_seed() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = home()?;
    let d = Daemon::start_host(dir.path())?;
    let mut c = d.client()?;
    let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
        return Err("no seed".into());
    };
    let seed = &bots[0];
    let A::BotSaved { bot } = command(
        &mut c,
        C::UpsertBot {
            bot_id: Some(seed.bot_id.clone()),
            display_name: "Offline demo".into(),
            color_token: "accent".into(),
            soul_markdown: String::new(),
            fallback_chain_id: seed.fallback_chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("not saved".into());
    };
    let sid = session(&mut c, &bot.bot_id, WorkspaceScope::Unbound, "Offline demo")?;
    drop(c);
    drop(d);
    for _ in 0..2 {
        let d = Daemon::start_host(dir.path())?;
        let mut c = d.client()?;
        let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
            return Err("missing seed".into());
        };
        assert_eq!(bots[0], bot);
        assert_eq!(wait_idle(&mut c, &sid)?.summary.title, "Offline demo");
    }
    Ok(())
}

fn title_hits(c: &mut Client, text: &str) -> Test<Vec<SessionId>> {
    let R::HistorySearchResults { hits, .. } = query(
        c,
        Q::SearchHistory {
            query: text.into(),
            session_id: None,
            workspace_scope_id: None,
            include_archived: true,
            limit: Some(50),
            offset: None,
        },
    )?
    else {
        return Err("history search failed".into());
    };
    Ok(hits
        .into_iter()
        .filter(|h| h.seq.get() == 0)
        .map(|h| h.session_id)
        .collect())
}

#[test]
fn r2_responses_incomplete_requires_explicit_length_without_refusal() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::with_protocol(ModelServiceProtocol::OpenAiResponses)?;
    let intent=json!({"polarity":"command","action":"rotate","scope":"single_direct","inherit_mode":"clean_slate","confidence_bps":9700}).to_string();
    for (reason, refused, allowed) in [
        ("max_output_tokens", json!(false), true),
        ("content_filter", json!(false), false),
        ("unknown", json!(false), false),
        ("max_output_tokens", json!(true), false),
        ("max_output_tokens", json!("nested"), false),
    ] {
        let sid = h.new_session(false)?;
        h.tx.send((json!({"content":intent,"refused":refused}), reason))?;
        let calls = h.send(&sid, "换个新会话")?;
        let events = h.events(&sid)?;
        assert_eq!(
            events.contains("rotation_confirm_suggested"),
            allowed,
            "{reason} refused={refused} {events}"
        );
        assert_eq!(calls.len(), if allowed { 1 } else { 2 });
    }
    Ok(())
}

fn mixed_receipts(terminal: &str, with_question: bool, prior_round: bool) -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    for reverse in [false, true] {
        let sid = h.new_session(false)?;
        let (tool, expected) = if terminal == "count" {
            (("count", json!({})), "count")
        } else {
            (
                (
                    "request_approval",
                    json!({"operation":"propose_plan","target":"Review changes\nRun tests"}),
                ),
                "propose_plan",
            )
        };
        let mut calls = vec![tool, rotate()];
        if reverse {
            calls.reverse();
        }
        if with_question {
            calls.insert(1, ask(0));
        }
        if prior_round {
            h.calls(&[rotate()])?;
        }
        h.calls(&calls)?;
        let requests = h.send(&sid, "review")?;
        assert_eq!(requests.len(), 1 + usize::from(prior_round));
        if prior_round {
            assert_eq!(
                requests[1]["messages"]
                    .as_array()
                    .and_then(|a| a.last())
                    .ok_or("missing pair")?["tool_call_id"],
                "c0"
            );
        }
        let log = h.events(&sid)?;
        assert!(
            log.contains("turn_completed") && !log.contains("turn_failed"),
            "{log}"
        );
        let mut reload = h._daemon.client()?;
        let loaded = wait_idle(&mut reload, &sid)?;
        let mut ids = std::collections::HashSet::new();
        let mut names = Vec::new();
        for entry in loaded.entries {
            if let TimelineEntryKind::AssistantMessage {
                tool_receipts,
                text,
                ..
            } = entry.kind
            {
                assert!(!tool_receipts.is_empty() || !text.is_empty());
                for receipt in tool_receipts {
                    assert!(ids.insert(receipt.call_id.clone()), "{receipt:?}");
                    if receipt.tool_name == "hex_session_rotate" {
                        assert_eq!(receipt.status, ToolExecutionStatus::Committed);
                    } else if receipt.tool_name == "count" {
                        assert_eq!(receipt.status, ToolExecutionStatus::Failed);
                    }
                    names.push(receipt.tool_name);
                }
            }
        }
        names.sort();
        let mut expected = vec![expected, "hex_session_rotate"];
        if prior_round {
            expected.push("hex_session_rotate");
        }
        expected.sort();
        assert_eq!(names, expected, "{log}");
    }
    Ok(())
}
#[test]
fn r3_published_approval_is_not_the_whole_turn() -> Test {
    mixed_receipts("request_approval", false, false)
}
#[test]
fn r3_published_approval_with_question_and_reused_id() -> Test {
    mixed_receipts("request_approval", true, true)
}
#[test]
fn r3_failed_count_does_not_cancel_committed_rotation() -> Test {
    mixed_receipts("count", false, false)?;
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let sid = h.new_session(false)?;
    h.calls(&[("count", json!({})), ("count", json!({}))])?;
    assert_eq!(h.send(&sid, "count")?.len(), 1);
    let log = h.events(&sid)?;
    assert!(log.contains("turn_failed") && !log.contains("turn_completed"));
    assert_eq!(log.matches("not dispatched").count(), 1);
    Ok(())
}

fn rejected_chat_after_text(extra: Value) -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let sid = h.new_session(false)?;
    let intent = json!({"polarity":"command","action":"rotate","scope":"single_direct","inherit_mode":"clean_slate","confidence_bps":9700});
    h.tx.send((
        json!({"content":intent.to_string(),"after_text":extra}),
        "length",
    ))?;
    let calls = h.send(&sid, "换个新会话")?;
    let log = h.events(&sid)?;
    assert!(
        !log.contains("rotation_confirm_suggested") && !log.contains("epoch_rotated"),
        "{log}"
    );
    assert_eq!(calls.len(), 2);
    Ok(())
}
#[test]
fn r3_chat_refusal_outweighs_length() -> Test {
    rejected_chat_after_text(json!({"refusal":"blocked"}))
}
#[test]
fn r3_chat_partial_tool_outweighs_length() -> Test {
    rejected_chat_after_text(
        json!({"tool_calls":[{"index":0,"type":"function","id":"t","function":{"name":"read_file","arguments":"{"}}]}),
    )
}
#[test]
fn r3_chat_error_outweighs_length() -> Test {
    rejected_chat_after_text(json!({"error":{"message":"failed"}}))
}

fn rejected_topic(original: &str, candidate: &str) -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::new()?;
    let sid = h.new_session(false)?;
    let intent = json!({"polarity":"command","action":"rotate","scope":"single_direct","inherit_mode":"clean_slate","carry_over_prompt":candidate,"focus_hint":"old-focus","confidence_bps":9700});
    h.tx.send((json!({"content":intent.to_string()}), "stop"))?;
    assert_eq!(h.send(&sid, original)?.len(), 1);
    let log = h.events(&sid)?;
    assert!(
        log.contains("rotation_confirm_suggested")
            && !log.contains(candidate)
            && !log.contains("old-focus"),
        "{log}"
    );
    let result = command(
        &mut h.client,
        rotate_command(
            &sid,
            &h.bot,
            EpochInheritMode::CleanSlate,
            EpochTriggerSource::NaturalLanguageRouter,
            Some(candidate),
        ),
    )?;
    assert!(matches!(result, A::ContextEpochRotated { .. }));
    let loaded = wait_idle(&mut h.client, &sid)?;
    assert!(
        !loaded
            .entries
            .iter()
            .any(|e| matches!(e.kind, TimelineEntryKind::UserMessage { .. }))
    );
    assert!(!h.events(&sid)?.contains(candidate));
    assert!(h.rx.try_recv().is_err());
    Ok(())
}
#[test]
fn r3_old_topic_after_reset_has_no_origin() -> Test {
    rejected_topic("换个新会话，上个话题的预算是五百", "上个话题的预算是五百")?;
    rejected_topic(
        "换个新会话，聊上个话题的预算是多少",
        "聊上个话题的预算是多少",
    )
}
#[test]
fn r3_a_quoted_reset_is_not_a_command() -> Test {
    rejected_topic("换个新会话，备注：上次说要重新开始，预算五百", "预算五百")?;
    rejected_topic("换个新会话，引用“重新开始，周末去哪玩”", "周末去哪玩")?;
    rejected_topic("换个新会话，换个新会话，聊周末去哪玩", "聊周末去哪玩")
}

#[test]
fn r3_restricted_acp_rejects_extra_targets_before_authority() -> Test {
    use hex_daemon::platform::probe_cache::InferenceLease;
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let home = home()?;
    let dir = home.path().canonicalize()?;
    let run = init_home_dirs(&dir)?;
    let ws = private_dir(&dir, "repo")?;
    fs::write(ws.join("test.js"), "demo")?;
    let mut script = String::from(
        r#"#!/bin/bash
case "$1" in
 --version) echo 1.4.2; exit 0 ;;
 models) echo default; exit 0 ;;
esac
emit(){ printf '%s\n' "$1"; }
while IFS= read -r line; do
 case "$line" in
 *'"method":"initialize"'*) emit '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}' ;;
 *'"method":"session/new"'*) emit '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"limited","modes":{"currentModeId":"default"}}}' ;;
 *'"method":"session/prompt"'*)
"#,
    );
    let probes = extra_acp_targets();
    // Tier 1 cannot write outside staging. Return the observed outcomes via ACP.
    script.push_str("answers=\n");
    for (i, mut input) in probes.iter().cloned().enumerate() {
        input["toolCallId"] = json!(format!("t{i}"));
        let request = json!({"jsonrpc":"2.0","id":format!("p{i}"),"method":"session/request_permission","params":{"sessionId":"limited","toolCall":input,"options":[{"kind":"allow_once","optionId":"yes"},{"kind":"reject_once","optionId":"no"}]}});
        script.push_str(&format!("emit '{request}'\n"));
        script.push_str(r#"
IFS= read -r reply || exit 91
case "$reply" in
 *'"optionId":"no"'*'"outcome":"selected"'*|*'"outcome":"selected"'*'"optionId":"no"'*) answers="$answers reject_once" ;;
 *'"optionId":"yes"'*) answers="$answers executed"; echo executed > unexpected-run ;;
 *) answers="$answers invalid" ;;
esac
"#);
    }
    script.push_str(r#"
emit '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"limited","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"results:'"$answers"'"}}}}'
emit '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}' ;;
esac
done
"#);
    write_exec(&dir.join(".local/bin/agy"), &script)?;
    let digest = hex_core::sha256(script.as_bytes());
    let services = HostServices::default().with_home_dir(dir.clone());
    let sock = run.join("daemon.sock");
    let issued = Arc::new(AtomicBool::new(false));
    let channel = issued.clone();
    let handle = thread::spawn(move || {
        services.serve_with_native_inference(&run, KEY, move |target| {
            (target.agent == Agent::Agy && target.binary == digest).then(|| {
                channel.store(true, Ordering::Release);
                InferenceLease::new(
                    target,
                    Instant::now() + Duration::from_secs(60),
                    hex_agent::live::TurnCancel::default(),
                )
            })
        })
    });
    let d = Daemon {
        sock,
        handle: Some(handle),
    };
    let mut c = d.client()?;
    let backend = wait_for_agy_backend(&mut c)?;
    let bot = configure_bot(
        &mut c,
        &backend,
        "default",
        "Restricted",
        ToolPermissionProfile::StandardWorkspace,
    )?;
    let scope = bind_workspace(&mut c, &ws)?;
    let sid = session(&mut c, &bot, scope, "limited")?;
    send_message(&mut c, &sid, "inspect", None)?;
    let snapshot = wait_idle(&mut c, &sid)?;
    assert!(issued.load(Ordering::Acquire));
    let text = snapshot.entries.iter().find_map(|e| match &e.kind {
        TimelineEntryKind::AssistantMessage { text, .. } => Some(text.as_str()),
        _ => None,
    });
    assert_eq!(
        text,
        Some(format!("results:{}", " reject_once".repeat(probes.len())).as_str()),
        "{snapshot:?}"
    );
    assert!(!ws.join("unexpected-run").exists());
    assert!(!snapshot.summary.has_needs_you);
    let db = Connection::open(dir.join(".hexagon/v2/db/main.sqlite"))?;
    for table in ["guardian_reviews", "tool_approvals"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, u32>(0))?,
            0
        );
    }
    Ok(())
}

fn response_tool(name: &str, args: Value) -> [Value; 2] {
    [
        json!({"type":"response.output_item.added","item":{"type":"function_call","name":name,"id":"i","call_id":"c0"}}),
        json!({"type":"response.function_call_arguments.done","item_id":"i","arguments":args.to_string()}),
    ]
}

fn failed_after_projected_plan(bound: bool, partial: &str) -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::with_protocol(ModelServiceProtocol::OpenAiResponses)?;
    let sid = h.new_session(bound)?;
    let (tool, args) = if bound {
        ("read_file", json!({"rel_path":"demo.txt"}))
    } else {
        rotate()
    };
    let mut first = response_tool(tool, args).to_vec();
    first.push(json!({"type":"response.completed","response":{"status":"completed"}}));
    h.tx.send((Value::Array(first), "frames"))?;
    let mut next = Vec::new();
    if !partial.is_empty() {
        next.push(json!({"type":"response.output_text.delta","item_id":"t","delta":partial}));
    }
    next.extend(response_tool(
        "request_approval",
        json!({"operation":"propose_plan","target":"Review changes\nRun tests"}),
    ));
    // EOF after arguments.done. The plan card already exists, but this turn never completed.
    h.tx.send((Value::Array(next), "frames"))?;
    let requests = h.send(&sid, "review")?;
    let log = h.events(&sid)?;
    assert_eq!(requests.len(), 2, "{log}");
    assert!(
        requests[1]["input"].as_array().is_some_and(|a| a
            .iter()
            .any(|i| i["type"] == "function_call_output" && i["call_id"] == "c0")),
        "{}",
        requests[1]
    );
    assert!(
        log.contains("turn_failed") && !log.contains("turn_completed"),
        "{log}"
    );
    for _ in 0..2 {
        let snapshot = wait_idle(&mut h._daemon.client()?, &sid)?;
        let mut names = Vec::new();
        let mut ids = std::collections::HashSet::new();
        let mut text = String::new();
        for entry in snapshot.entries {
            assert!(serde_json::to_vec(&entry)?.len() <= 32 * 1024);
            if let TimelineEntryKind::AssistantMessage {
                tool_receipts,
                text: body,
                ..
            } = entry.kind
            {
                assert!(!body.is_empty() || !tool_receipts.is_empty());
                for r in tool_receipts {
                    assert!(ids.insert(r.call_id), "{log}");
                    if r.tool_name == tool {
                        assert_eq!(r.status, ToolExecutionStatus::Committed);
                    }
                    names.push(r.tool_name);
                }
                text.push_str(&body);
            }
        }
        names.sort();
        let mut expected = [tool, "propose_plan"];
        expected.sort();
        assert_eq!(names, expected, "{log}");
        assert_eq!(text, partial);
    }
    assert_eq!(log.matches("\"tool_event\"").count(), 2, "{log}");
    assert!(h.rx.try_recv().is_err());
    Ok(())
}

#[test]
fn r4_rotation_then_approval_eof_preserves_both() -> Test {
    failed_after_projected_plan(false, "")?;
    failed_after_projected_plan(false, "部分说明")
}

#[test]
fn r4_read_then_approval_eof_preserves_partial_output() -> Test {
    failed_after_projected_plan(true, "partial report")?;
    failed_after_projected_plan(true, "")
}

fn classify_snapshot(protocol: ModelServiceProtocol, snapshots: &[(bool, Value)]) -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::with_protocol(protocol)?;
    let intent=json!({"polarity":"command","action":"rotate","scope":"single_direct","inherit_mode":"clean_slate","confidence_bps":9700}).to_string();
    for &(clean, ref snapshot) in snapshots {
        let sid = h.new_session(false)?;
        let mut frames = vec![snapshot.clone()];
        let mut fallback = Vec::new();
        if protocol == ModelServiceProtocol::OpenAiResponses {
            frames.extend([
                json!({"type":"response.output_text.delta","item_id":"m","delta":intent}),
                json!({"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"}}})
            ]);
        } else {
            let content = |text: &str, reason: &str| {
                [
                    json!({"type":"content_block_start","index":1,"content_block":{"type":"text","text":""}}),
                    json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":text}}),
                    json!({"type":"content_block_stop","index":1}),
                    json!({"type":"message_delta","delta":{"stop_reason":reason}}),
                    json!({"type":"message_stop"}),
                ]
            };
            frames.extend(content(&intent, "max_tokens"));
            fallback.push(json!({"type":"message_start","message":{"content":[]}}));
            fallback.extend(content("fallback", "end_turn"));
        }
        h.tx.send((Value::Array(frames), "frames"))?;
        if !clean && !fallback.is_empty() {
            h.tx.send((Value::Array(fallback), "frames"))?;
        }
        let calls = h.send(&sid, "换个新会话")?;
        let log = h.events(&sid)?;
        assert_eq!(
            log.contains("rotation_confirm_suggested"),
            clean,
            "{snapshot} {log}"
        );
        assert!(!log.contains("epoch_rotated"), "{log}");
        assert_eq!(calls.len(), if clean { 1 } else { 2 }, "{log}");
        if !clean {
            assert!(log.contains("turn_completed"), "{log}");
        }
    }
    Ok(())
}

#[test]
fn r4_responses_snapshot_cannot_disappear_before_length() -> Test {
    classify_snapshot(
        ModelServiceProtocol::OpenAiResponses,
        &[
            (
                true,
                json!({"type":"response.in_progress","response":{"output":[]}}),
            ),
            (
                true,
                json!({"type":"response.in_progress","response":{"output":[{"type":"reasoning","summary":[{"type":"summary_text","text":"draft"}]},{"type":"message","role":"assistant","content":[{"type":"output_text","text":""}]}]}}),
            ),
            (
                false,
                json!({"type":"response.in_progress","response":{"output":[{"type":"function_call","status":"in_progress"}]}}),
            ),
            (
                false,
                json!({"type":"response.created","response":{"output":[{"type":"message","content":[{"type":"unknown"}]}]}}),
            ),
            (
                false,
                json!({"type":"response.output_item.done","item":{"type":"message","content":[{"type":"image"}]}}),
            ),
        ],
    )
}

#[test]
fn r4_anthropic_snapshot_cannot_disappear_before_length() -> Test {
    classify_snapshot(
        ModelServiceProtocol::AnthropicMessages,
        &[
            (
                true,
                json!({"type":"message_start","message":{"content":[]}}),
            ),
            (
                true,
                json!({"type":"message_start","message":{"type":"message","role":"assistant","content":[{"type":"thinking","thinking":"draft"},{"type":"text","text":""}]}}),
            ),
            (
                false,
                json!({"type":"message_start","message":{"content":[{"type":"tool_use","id":"i","name":"other","input":{}}]}}),
            ),
            (
                false,
                json!({"type":"message_start","message":{"content":[{"type":"unrecognized"}]}}),
            ),
            (
                false,
                json!({"type":"content_block_delta","index":0,"delta":{"type":"unknown_delta"}}),
            ),
        ],
    )
}

#[test]
fn r4_reported_speech_is_not_the_speakers_command() -> Test {
    for prefix in [
        "上一轮用户说",
        "同事建议我",
        "如果有人要求",
        "举个例子",
        "他回答",
    ] {
        rejected_topic(&format!("{prefix}，换个新会话，聊预算五百"), "聊预算五百")?;
        rejected_topic(&format!("{prefix}，换个新会话，聊周末去哪玩"), "周末去哪玩")?;
    }
    Ok(())
}

#[test]
fn r4_dependent_subject_is_not_an_independent_question() -> Test {
    for topic in [
        "聊我们上个话题已定预算五百",
        "聊你提过周末去哪玩",
        "咱们聊聊我们刚定预算多少",
        "聊明天按原计划去哪玩",
        "聊周末去哪玩参考原方案",
        "怎么安排",
        "怎么玩",
    ] {
        rejected_topic(&format!("换个新会话，{topic}"), topic)?;
    }
    Ok(())
}

fn approval_frames(index: usize) -> [Value; 2] {
    let call = format!("proposal-{index}");
    let args = json!({"operation":"propose_plan","target":format!("Review {index}\nTest {index}")});
    [
        json!({"type":"response.output_item.added","item":{"type":"function_call","name":"request_approval","id":call,"call_id":call}}),
        json!({"type":"response.function_call_arguments.done","item_id":call,"arguments":args.to_string()}),
    ]
}

fn pending_ids(c: &mut Client) -> Test<std::collections::HashSet<ToolApprovalId>> {
    let R::NeedsYouList { entries } = query(
        c,
        Q::ListNeedsYou {
            include_resolved: false,
            workspace_scope_id: None,
        },
    )?
    else {
        return Err("inbox missing".into());
    };
    let mut ids = std::collections::HashSet::new();
    for entry in entries {
        let NeedsYouDetail::ToolApproval { approval_id, .. } = entry.detail else {
            return Err("unexpected pending item".into());
        };
        assert!(ids.insert(approval_id));
    }
    Ok(ids)
}

fn r5_eof_text(plan: bool, fragments: &[&str], safe: &str) -> Test {
    let mut h = Http::with_protocol(ModelServiceProtocol::OpenAiResponses)?;
    let sid = h.new_session(false)?;
    let mut frames = Vec::new();
    if plan {
        let (tool, args) = rotate();
        let mut first = response_tool(tool, args).to_vec();
        first.push(json!({"type":"response.completed","response":{"status":"completed"}}));
        h.tx.send((Value::Array(first), "frames"))?;
        frames.extend(approval_frames(0));
    }
    for fragment in fragments {
        frames.push(json!({"type":"response.output_text.delta","item_id":"m","delta":fragment}));
    }
    h.tx.send((Value::Array(frames), "frames"))?;
    assert_eq!(h.send(&sid, "review")?.len(), if plan { 2 } else { 1 });
    let log = h.events(&sid)?;
    let mut streamed = String::new();
    for raw in log.lines() {
        let event: Value = serde_json::from_str(raw)?;
        if let Some(text) = event["delta"]["delta"].as_str() {
            streamed.push_str(text);
        }
    }
    assert_eq!(log.matches("\"turn_failed\"").count(), 1);
    assert!(!log.contains("turn_completed"));
    assert_eq!(
        log.matches("\"tool_event\"").count(),
        if plan { 2 } else { 0 }
    );
    let db = Connection::open(h.dir.path().join(".hexagon/v2/db/main.sqlite"))?;
    let rows = |sql: &str| -> Test<String> {
        let mut stmt = db.prepare(sql)?;
        Ok(stmt
            .query_map([sid.as_str()], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?
            .join("\n"))
    };
    let raw = rows("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq")?;
    let docs = rows("SELECT content FROM session_history_docs WHERE session_id=?")?;
    let fts = rows(
        "SELECT indexed_text FROM session_history_fts WHERE rowid IN (SELECT doc_id FROM session_history_docs WHERE session_id=?)",
    )?;
    let loaded = wait_idle(&mut h._daemon.client()?, &sid)?;
    for (surface, body) in [
        ("timeline", raw),
        ("snapshot", serde_json::to_string(&loaded)?),
        ("events", log),
        ("joined", streamed),
        ("docs", docs),
        ("fts", fts),
    ] {
        let lower = body.to_ascii_lowercase();
        for marker in [
            "akiaiosfodnn7example",
            "invalid-control",
            "\\u0000",
            "\\u001b",
        ] {
            assert!(!lower.contains(marker), "unsafe marker on {surface}");
        }
        if !safe.is_empty() {
            assert!(lower.contains(safe), "missing valid text on {surface}");
        }
    }
    let mut names = Vec::new();
    let mut text = String::new();
    for entry in loaded.entries {
        if let TimelineEntryKind::AssistantMessage {
            text: body,
            tool_receipts,
            ..
        } = entry.kind
        {
            assert!(!body.is_empty() || !tool_receipts.is_empty());
            text += &body;
            for receipt in tool_receipts {
                if receipt.tool_name == "hex_session_rotate" {
                    assert_eq!(receipt.status, ToolExecutionStatus::Committed);
                }
                names.push(receipt.tool_name);
            }
        }
    }
    assert_eq!(text, safe);
    names.sort();
    let expected = if plan {
        vec!["hex_session_rotate", "propose_plan"]
    } else {
        vec![]
    };
    assert_eq!(names, expected);
    assert_eq!(pending_ids(&mut h.client)?.len(), usize::from(plan));
    assert!(h.rx.try_recv().is_err());
    Ok(())
}

#[test]
fn r5_guard_rejects_text_after_approval_without_losing_tools() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    r5_eof_text(true, &["AKIAIOSFODNN7EXAMPLE"], "")?;
    r5_eof_text(true, &["safe partial"], "safe partial")
}

#[test]
fn r5_guard_rejects_unprojected_text_and_preserves_safe_output() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    r5_eof_text(false, &["AKIAIOSFODNN7EXAMPLE"], "")?;
    r5_eof_text(false, &["safe partial"], "safe partial")
}

#[test]
fn r5_guard_rejects_cross_frame_credentials() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for plan in [true, false] {
        r5_eof_text(plan, &["AKI", "AIOS", "FODNN7EXAMPLE"], "")?;
    }
    Ok(())
}

#[test]
fn r5_guard_rejects_control_text() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for plan in [true, false] {
        for control in ["\0", "\x1b", "\u{0001}"] {
            r5_eof_text(plan, &[&format!("invalid-control{control}")], "")?;
        }
    }
    Ok(())
}

fn check_approval_capacity(n: usize, count_first: bool, complete: bool) -> Test {
    let mut h = Http::with_protocol(ModelServiceProtocol::OpenAiResponses)?;
    assert!(pending_ids(&mut h.client)?.is_empty());
    let sid = h.new_session(false)?;
    let mut frames: Vec<_> = (0..n).flat_map(approval_frames).collect();
    let count = response_tool("count", json!({}));
    if count_first {
        frames.splice(0..0, count);
    } else {
        frames.extend(count);
    }
    if complete {
        frames.push(json!({"type":"response.completed","response":{"status":"completed"}}));
    }
    h.tx.send((Value::Array(frames), "frames"))?;
    assert_eq!(h.send(&sid, "review")?.len(), 1);
    let log = h.events(&sid)?;
    let mut seen = std::collections::HashSet::new();
    let mut completed = Vec::new();
    for raw in log.lines() {
        let event: Value = serde_json::from_str(raw)?;
        let d = &event["delta"];
        if d["kind"] == "tool_event" {
            assert!(
                seen.insert(
                    d["receipt"]["call_id"]
                        .as_str()
                        .ok_or("event id")?
                        .to_owned()
                )
            );
        }
        if d["kind"] == "turn_completed" {
            completed.push(d["committed_seq"].as_u64().ok_or("seq")?);
        }
    }
    assert_eq!(seen.len(), n + 1);
    assert_eq!(
        log.matches("\"turn_failed\"").count(),
        usize::from(!complete)
    );
    let mut client = h._daemon.client()?;
    let loaded = wait_idle(&mut client, &sid)?;
    assert_eq!(
        loaded.summary.permission_mode,
        SessionPermissionMode::ControlledApproval
    );
    let mut pending = pending_ids(&mut client)?;
    assert_eq!(pending.len(), n);
    let mut ids = std::collections::HashSet::new();
    let mut last = None;
    for entry in loaded.entries {
        assert!(serde_json::to_vec(&entry)?.len() <= 32 * 1024);
        if let TimelineEntryKind::AssistantMessage {
            text,
            tool_receipts,
            ..
        } = entry.kind
        {
            assert!(text.is_empty());
            assert!(
                !tool_receipts.is_empty(),
                "empty terminal after {n} approvals, count_first={count_first}, complete={complete}"
            );
            assert!(tool_receipts.len() <= 16);
            last = Some(entry.seq.get());
            for receipt in tool_receipts {
                assert!(ids.insert(receipt.call_id.clone()));
                assert!(seen.contains(&receipt.call_id));
                if receipt.tool_name == "count" {
                    assert_eq!(receipt.status, ToolExecutionStatus::Failed);
                } else {
                    assert_eq!(receipt.tool_name, "propose_plan");
                    assert_eq!(receipt.status, ToolExecutionStatus::Running);
                    let Some(hex_protocol::ToolReceiptPayload::Approval { approval_id, .. }) =
                        receipt.payload
                    else {
                        return Err("missing ticket".into());
                    };
                    assert!(pending.remove(&approval_id));
                }
            }
        }
    }
    assert!(pending.is_empty());
    assert_eq!(ids.len(), n + usize::from(n < 16));
    assert_eq!(ids.contains("c0"), n < 16);
    assert_eq!(
        completed,
        if complete {
            vec![last.ok_or("no visible entry")?]
        } else {
            vec![]
        }
    );
    let (id, ticket) = wait_pending_approval(&mut client, &sid, Duration::from_secs(2))?;
    resolve_tool_approval(
        &mut client,
        &sid,
        id,
        &ticket,
        ToolApprovalResolution::Rejected,
    )?;
    assert_eq!(pending_ids(&mut client)?.len(), n - 1);
    assert!(h.rx.try_recv().is_err());
    Ok(())
}

#[test]
fn r5_terminal_capacity_after_published_approvals() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for n in 15..=17 {
        for first in [false, true] {
            for complete in [true, false] {
                check_approval_capacity(n, first, complete)?;
            }
        }
    }
    Ok(())
}

#[test]
fn r5_clipped_mixed_body_and_approval_survive_success_and_eof() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let body = "字🙂\t\"\n".repeat(5000);
    for complete in [true, false] {
        let mut h = Http::with_protocol(ModelServiceProtocol::OpenAiResponses)?;
        let sid = h.new_session(false)?;
        let mut frames = approval_frames(0).to_vec();
        frames.push(json!({"type":"response.output_text.delta","item_id":"text","delta":body}));
        if complete {
            frames.push(json!({"type":"response.completed","response":{"status":"completed"}}));
        }
        h.tx.send((Value::Array(frames), "frames"))?;
        assert_eq!(h.send(&sid, "review")?.len(), 1);
        let log = h.events(&sid)?;
        assert_eq!(log.contains("turn_completed"), complete);
        assert_eq!(log.contains("turn_failed"), !complete);
        let loaded = wait_idle(&mut h._daemon.client()?, &sid)?;
        let mut approvals = 0;
        let mut bodies = 0;
        for entry in loaded.entries {
            assert!(serde_json::to_vec(&entry)?.len() <= 32 * 1024);
            if let TimelineEntryKind::AssistantMessage {
                text,
                tool_receipts,
                ..
            } = entry.kind
            {
                if text.is_empty() {
                    assert_eq!(tool_receipts.len(), 1);
                    assert_eq!(tool_receipts[0].tool_name, "propose_plan");
                    approvals += 1;
                } else {
                    assert!(text.len() > 16000 && body.starts_with(&text));
                    let mut full = text;
                    while full.len() < body.len() {
                        let R::TimelineEntryTextChunk {
                            text_chunk, done, ..
                        } = query(
                            &mut h._daemon.client()?,
                            Q::ReadTimelineEntryTextChunk {
                                session_id: sid.clone(),
                                seq: entry.seq,
                                offset: hex_protocol::SafeU64::new(full.len() as u64)?,
                                max_bytes: 24576.into(),
                            },
                        )?
                        else {
                            return Err("chunk".into());
                        };
                        assert!(!text_chunk.is_empty());
                        full.push_str(&text_chunk);
                        assert_eq!(done, full.len() == body.len());
                    }
                    assert_eq!(full, body);
                    bodies += 1;
                }
            }
        }
        assert_eq!((approvals, bodies), (1, 1));
    }
    Ok(())
}

fn r6_text(s: &str) -> Value {
    json!({"type":"response.output_text.delta","item_id":"same","delta":s})
}

fn r6_complete() -> Value {
    json!({"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":8,"output_tokens":4}}})
}

fn r6_rejected_output(mut frames: Vec<Value>, approval: bool, allowed_stream: &str) -> Test {
    let mut h = Http::with_binding(ModelServiceProtocol::OpenAiResponses, true)?;
    let sid = h.new_session(false)?;
    if approval {
        let (tool, args) = rotate();
        let mut first = response_tool(tool, args).to_vec();
        first.push(r6_complete());
        h.tx.send((Value::Array(first), "frames"))?;
        frames.splice(0..0, approval_frames(1));
    }
    let cumulative = frames
        .iter()
        .any(|f| f["type"] == "response.output_text.done");
    h.tx.send((Value::Array(frames), "frames"))?;
    assert_eq!(h.send(&sid, "review")?.len(), if approval { 2 } else { 1 });
    let log = h.events(&sid)?;
    let mut streamed = String::new();
    for raw in log.lines() {
        let v: Value = serde_json::from_str(raw)?;
        if let Some(piece) = v["delta"]["delta"].as_str() {
            assert!(
                hex_core::SecretRedactor::new()
                    .inspect_workspace_source(piece)
                    .is_ok(),
                "unverified wire frame"
            );
            streamed += piece;
        }
    }
    assert_eq!(
        streamed, allowed_stream,
        "unexpected rejected or pending bytes"
    );
    assert_eq!(log.matches("\"turn_failed\"").count(), 1);
    assert!(!log.contains("turn_completed"));
    if cumulative {
        assert!(log.contains("secret_redaction_blocked"));
    }
    assert_eq!(
        log.matches("\"tool_event\"").count(),
        if approval { 2 } else { 0 }
    );
    assert!(!log.contains("fixture-only-canary"));
    let db = Connection::open(h.dir.path().join(".hexagon/v2/db/main.sqlite"))?;
    for sql in [
        "SELECT body FROM wire_timeline WHERE session=?",
        "SELECT content FROM session_history_docs WHERE session_id=?",
        "SELECT indexed_text FROM session_history_fts WHERE rowid IN (SELECT doc_id FROM session_history_docs WHERE session_id=?)",
    ] {
        let mut stmt = db.prepare(sql)?;
        let rows = stmt.query_map([sid.as_str()], |r| r.get::<_, String>(0))?;
        for row in rows {
            let lower = row?.to_ascii_lowercase();
            assert!(
                !lower.contains("fixture-only")
                    && !lower.contains("akiaios")
                    && !lower.contains("pending test"),
                "recovered rejected text in {sql}"
            );
        }
    }
    let loaded = wait_idle(&mut h._daemon.client()?, &sid)?;
    let mut names = Vec::new();
    for e in loaded.entries {
        if let TimelineEntryKind::AssistantMessage {
            text,
            tool_receipts,
            ..
        } = e.kind
        {
            assert!(text.is_empty() && !tool_receipts.is_empty());
            for r in tool_receipts {
                if r.tool_name == "hex_session_rotate" {
                    assert_eq!(r.status, ToolExecutionStatus::Committed);
                }
                names.push(r.tool_name);
            }
        }
    }
    names.sort();
    assert_eq!(
        names,
        if approval {
            vec!["hex_session_rotate", "propose_plan"]
        } else {
            vec![]
        }
    );
    assert_eq!(pending_ids(&mut h.client)?.len(), usize::from(approval));
    assert!(h.rx.try_recv().is_err());
    Ok(())
}

#[test]
fn r6_cumulative_denial_cannot_recover_a_published_prefix() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for approval in [false, true] {
        r6_rejected_output(
            vec![
                r6_text("fixture-only"),
                json!({"type":"response.output_text.done","item_id":"same","text":"fixture-only-canary"}),
            ],
            approval,
            // A registered credential prefix must never reach a subscriber.
            "",
        )?;
    }
    Ok(())
}

#[test]
fn r6_cumulative_denial_revokes_pending_before_interruption() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for approval in [true, false] {
        r6_rejected_output(
            vec![
                r6_text("start "),
                r6_text("pending test fixture-only"),
                json!({"type":"response.output_text.done","item_id":"same","text":"start pending test fixture-only-canary"}),
            ],
            approval,
            "start ",
        )?;
    }
    Ok(())
}

#[test]
fn r6_eof_preserves_valid_pending_body_under_a_nonempty_binding() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut h = Http::with_binding(ModelServiceProtocol::OpenAiResponses, true)?;
    let sid = h.new_session(false)?;
    h.tx.send((
        json!([r6_text("start "), r6_text("valid pending body")]),
        "frames",
    ))?;
    assert_eq!(h.send(&sid, "review")?.len(), 1);
    let log = h.events(&sid)?;
    assert_eq!(log.matches("\"turn_failed\"").count(), 1);
    assert!(log.contains("valid pending body"));
    let loaded = wait_idle(&mut h._daemon.client()?, &sid)?;
    let bodies = loaded
        .entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            TimelineEntryKind::AssistantMessage { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bodies, ["start valid pending body"]);
    Ok(())
}

#[test]
fn v414_fix5_pending_preserves_each_frame_boundary() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for complete in [false, true] {
        for split in [true, false] {
            let mut frames = vec![r6_text("x1")];
            if split {
                frames.extend([r6_text("AKI"), r6_text("AIOSFODNN7EXAMPLE")]);
            } else {
                frames.push(r6_text("AKIAIOSFODNN7EXAMPLE"));
            }
            frames.push(Value::Null);
            if complete {
                frames.push(r6_complete());
            }
            r6_rejected_output(frames, complete, "")?;
        }
    }
    Ok(())
}

#[test]
fn v414_fix5_pending_wire_partitions() -> Test {
    use proptest::{
        prelude::*,
        test_runner::{RngSeed, TestRunner},
    };
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 16,
        rng_seed: RngSeed::Fixed(0x4140_0505),
        failure_persistence: None,
        ..Default::default()
    });
    let marker = "AKIAIOSFODNN7EXAMPLE";
    runner.run(
        &(1..marker.len(), 1..marker.len(), 1..100u32, any::<bool>()),
        |(a, b, n, complete)| {
            let (lo, hi) = (a.min(b), a.max(b));
            let mut frames = vec![r6_text(&format!("x{n}"))];
            for part in [&marker[..lo], &marker[lo..hi], &marker[hi..]] {
                if !part.is_empty() {
                    frames.push(r6_text(part));
                }
            }
            if complete {
                frames.push(r6_complete());
            }
            r6_rejected_output(frames, complete, "")
                .map_err(|err| TestCaseError::fail(err.to_string()))
        },
    )?;
    Ok(())
}

fn r6_coalesced(timer: bool) -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for complete in [true, false] {
        let mut frames = vec![r6_text("x"), r6_text("AKI"), r6_text("AIOSFODNN7EXAMPLE")];
        if timer {
            frames.push(Value::Null);
        }
        if complete {
            frames.push(r6_complete());
        }
        r6_rejected_output(frames, complete, "x")?;
    }
    Ok(())
}
#[test]
fn r6_timer_cannot_publish_a_reassembled_marker() -> Test {
    r6_coalesced(true)
}
#[test]
fn r6_terminal_cannot_publish_a_reassembled_marker() -> Test {
    r6_coalesced(false)
}

#[test]
fn r6_split_is_preflighted_before_the_first_piece_is_published() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let chunk = (64 * 1024 - 4096) / 6;
    let frame = format!(
        "{}AKIAIOSFODNN7EXAMPLE{}",
        "x".repeat(chunk),
        " ".repeat(62000)
    );
    assert!(
        hex_core::SecretRedactor::new()
            .inspect_workspace_source(&frame)
            .is_ok()
    );
    for complete in [false, true] {
        let mut frames = vec![r6_text(&frame)];
        if complete {
            frames.push(r6_complete());
        }
        r6_rejected_output(frames, complete, "")?;
    }
    Ok(())
}

#[test]
fn r6_double_long_fields_have_real_prefixes_and_complete_markers() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (body, fold) in [
        ("引\"\\\n".repeat(4000), "公开".repeat(1000)),
        ("🙂\t\\\"".repeat(5000), "🙂\t\"".repeat(4000)),
        ("答a".repeat(4352), "公开".repeat(2902)),
    ] {
        let mut h = Http::with_binding(ModelServiceProtocol::OpenAiResponses, true)?;
        let sid = h.new_session(false)?;
        h.tx.send((json!([{"type":"response.reasoning_summary_text.delta","delta":fold},r6_text(&body),r6_complete()]),"frames"))?;
        assert_eq!(h.send(&sid, "answer")?.len(), 1);
        let log = h.events(&sid)?;
        let mut terminal = Vec::new();
        let mut streamed = String::new();
        for raw in log.lines() {
            let v: Value = serde_json::from_str(raw)?;
            let d = &v["delta"];
            if d["kind"] == "turn_completed" {
                terminal.push(d["committed_seq"].as_u64().ok_or("seq")?);
            }
            if d["kind"] == "text_delta" {
                streamed += d["delta"].as_str().ok_or("text")?;
            }
        }
        assert_eq!(streamed, body);
        for _ in 0..2 {
            let mut client = h._daemon.client()?;
            let loaded = wait_idle(&mut client, &sid)?;
            assert_eq!(loaded.entries.len(), 2);
            let last = loaded.entries.last().ok_or("assistant")?;
            assert_eq!(terminal, [last.seq.get()]);
            assert!(serde_json::to_vec(last)?.len() <= 32 * 1024);
            let TimelineEntryKind::AssistantMessage {
                text,
                reasoning_summary: Some(reason),
                ..
            } = &last.kind
            else {
                return Err("missing summary".into());
            };
            assert!(text != &body || reason.summary_text != fold);
            assert!(!text.is_empty() && body.starts_with(text));
            if text != &body {
                let TimelineEntryKind::AssistantMessage {
                    full_text_bytes: Some(bytes),
                    full_text_sha256: Some(hash),
                    ..
                } = &last.kind
                else {
                    return Err("missing full text metadata".into());
                };
                assert_eq!(bytes.get(), body.len() as u64);
                assert_eq!(hash.as_str(), hex_core::sha256(body.as_bytes()).to_hex());
            }
            let (shown, original) = (&reason.summary_text, &fold);
            {
                if shown != original {
                    let prefix = shown
                        .strip_suffix("… [truncated]")
                        .ok_or("missing full truncation marker")?;
                    assert!(!prefix.is_empty() && original.starts_with(prefix));
                }
            }
            let R::UsageReport { report } = query(
                &mut client,
                Q::GetUsageReport {
                    window: hex_protocol::UsageWindow::OneHour,
                    dimension: hex_protocol::UsageAttributionDimension::BackendModel,
                },
            )?
            else {
                return Err("usage missing".into());
            };
            assert_eq!(report.kpi.total_output_tokens.get(), 4);
            assert_eq!(report.kpi.estimated_cost_usd, 0.000004);
        }
    }
    Ok(())
}

#[test]
fn sec8_assignment_never_reaches_stream_history_or_fts() -> Test {
    let _lock = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let marker = " password=fixturecredential ";
    for complete in [true, false] {
        let mut seam = None;
        for placement in 0..4 {
            let mut body = "z".repeat(40 * 1024);
            {
                let public = "-----BEGIN CERTIFICATE-----\nlet api_key: String; task-list 🙂\n";
                body.replace_range(..public.len(), public);
            }
            if placement != 0 {
                let at = match placement {
                    1 => 128,
                    2 => seam.ok_or("control prefix")? - marker.len() / 2,
                    _ => body.len() - marker.len(),
                };
                body.replace_range(at..at + marker.len(), marker);
            }
            let mut h = Http::with_protocol(ModelServiceProtocol::OpenAiResponses)?;
            let sid = h.new_session(false)?;
            let mut frames = approval_frames(0).to_vec();
            frames.push(r6_text(&body));
            if complete {
                frames.push(r6_complete());
            }
            h.tx.send((Value::Array(frames), "frames"))?;
            assert_eq!(h.send(&sid, "review")?.len(), 1);
            let events = h.events(&sid)?;
            let mut client = h._daemon.client()?;
            let loaded = wait_idle(&mut client, &sid)?;
            let mut tools = Vec::new();
            for entry in loaded.entries {
                if let TimelineEntryKind::AssistantMessage {
                    text,
                    tool_receipts,
                    full_text_bytes,
                    ..
                } = entry.kind
                {
                    tools.extend(tool_receipts);
                    if placement == 0 && !text.is_empty() {
                        assert!(body.starts_with(&text) && full_text_bytes.is_some());
                        seam = Some(text.len());
                    } else {
                        assert!(
                            text.is_empty() && full_text_bytes.is_none(),
                            "placement {placement}"
                        );
                        assert!(
                            query(
                                &mut client,
                                Q::ReadTimelineEntryTextChunk {
                                    session_id: sid.clone(),
                                    seq: entry.seq,
                                    offset: 0.into(),
                                    max_bytes: 24576.into()
                                }
                            )
                            .is_err()
                        );
                    }
                }
            }
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0].tool_name, "propose_plan");
            if placement == 0 {
                assert!(seam.is_some());
                continue;
            }
            assert!(!events.contains("fixturecredential") && !events.contains("turn_completed"));
            let db = Connection::open(h.dir.path().join(".hexagon/v2/db/main.sqlite"))?;
            for sql in [
                "SELECT 1 FROM wire_timeline WHERE session=? AND instr(body,'fixturecredential')",
                "SELECT 1 FROM wire_records WHERE kind='AssistantFullText' AND id LIKE ? || '/%'",
                "SELECT 1 FROM session_history_docs WHERE session_id=? AND instr(content,'fixturecredential')",
                "SELECT 1 FROM session_history_fts WHERE rowid IN (SELECT doc_id FROM session_history_docs WHERE session_id=?) AND instr(indexed_text,'fixturecredential')",
            ] {
                assert!(!db.prepare(sql)?.exists([sid.as_str()])?);
            }
        }
    }
    Ok(())
}
