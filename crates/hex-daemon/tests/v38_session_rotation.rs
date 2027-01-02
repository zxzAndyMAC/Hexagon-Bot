//! Demo v3.8 Final Package #12: `V38-DELTA-EPOCH-RUNTIME` (`item:692`) Integration Suite.
//!
//! Offline, deterministic, zero external network, zero `unsafe`, zero `unwrap()`/`expect()`.
//! Covers `INV-V38-D01..D05` and §1.6 (default remind after 3 compactions):
//! 1. `inv_v38_d01_ledger_schema_legacy_migration_and_3x_rotations`
//! 2. `section_1_6_compaction_limit_default_null_non_bounceback_and_counting`
//! 3. `inv_v38_d02_direct_http_isolation_cleanslate_and_capsule_security`
//! 4. `inv_v38_d03_native_binding_scope_group_history_and_fail_closed`
//! 5. `inv_v38_d04_group_chat_partial_whole_room_undo_and_permission_monotonicity`
//! 6. `inv_v38_d05_dual_channel_intent_session_control_mcp_and_builtin_slash`

use hex_daemon::{
    auth::AppKey,
    mcp::{
        SESSION_CONTROL_MCP_TOOLS, TOOL_HEX_SESSION_POLICY_SET, TOOL_HEX_SESSION_ROTATE,
        ade_server::AdeMcpServer,
    },
    store::Store,
    transport::{Client, Request, serve_live},
};
use hex_protocol::{
    BackendId, BotId, ClientFrame, CommandId, CommandRequest as C, CommandResponse as A,
    EpochCapsuleDigest, EpochInheritMode, EpochManageAction, EpochPolicyAction,
    EpochRotationPolicy, EpochRotationScope, EpochTriggerSource, EpochUndoState, ErrorCode,
    FallbackSlot, FallbackSlotHealth, GroupPolicy, GroupRoutingMode,
    MAX_EPOCH_RESPONSE_PAYLOAD_BYTES, MemoryKind, MemoryScope, QueryRequest as Q,
    QueryResponse as R, SafeU64, ServerFrame, SessionId, SessionTarget, SlashCommandSource,
    TimelineEntryKind, ToolPermissionProfile, UuidV7, WorkspaceScope,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const TEST_KEY: [u8; 32] = [0x38; 32];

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

struct LiveDaemon {
    _tmp: Option<tempfile::TempDir>,
    data_root: PathBuf,
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl LiveDaemon {
    fn start(providers_json: Value) -> Test<Self> {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let data_root = private_dir(tmp.path(), "v2")?;
        Self::start_in(Some(tmp), data_root, providers_json)
    }

    fn start_in(
        tmp: Option<tempfile::TempDir>,
        data_root: PathBuf,
        providers_json: Value,
    ) -> Test<Self> {
        let run_root = private_dir(&data_root, "run")?;
        let sock = run_root.join("daemon.sock");
        let bytes = serde_json::to_vec(&providers_json)?;
        let run_bg = run_root.clone();
        let handle = thread::spawn(move || serve_live(&run_bg, TEST_KEY, Some(&bytes)));
        let daemon = Self {
            _tmp: tmp,
            data_root,
            sock,
            handle: Some(handle),
        };
        let _ = daemon.client()?;
        Ok(daemon)
    }

    fn db_path(&self) -> PathBuf {
        self.data_root.join("db/main.sqlite")
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match Client::connect(&self.sock, &AppKey::new(TEST_KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn shutdown_keep_tmp(mut self) -> Test<(Option<tempfile::TempDir>, PathBuf)> {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            h.join().map_err(|_| "daemon thread panicked")??;
        }
        Ok((self._tmp.take(), self.data_root.clone()))
    }
}

impl Drop for LiveDaemon {
    fn drop(&mut self) {
        if let Ok(mut c) = self.client() {
            let _ = c.request(&Request::Shutdown);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn send_cmd(c: &mut Client, cmd: C) -> Test<A> {
    let dbg = format!("{cmd:?}");
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command failed ({dbg}): {frame:?}").into()),
    }
}

fn send_cmd_expect_err(c: &mut Client, cmd: C) -> Test<ErrorCode> {
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::Error { error, .. } => Ok(error.code),
        frame => Err(format!("expected Error frame, got: {frame:?}").into()),
    }
}

fn send_query(c: &mut Client, q: Q) -> Test<R> {
    let dbg = format!("{q:?}");
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query failed ({dbg}): {frame:?}").into()),
    }
}

fn send_msg(c: &mut Client, session_id: &SessionId, text: &str) -> Test {
    send_cmd(
        c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: session_id.clone(),
            text: text.into(),
            attachments: vec![],
            attachment_tokens: vec![],
            mentions: vec![],
            reply_target: None,
            reply_to: None,
            diff_annotations: vec![],
            override_backend_id: None,
            override_model_id: None,
        },
    )?;
    Ok(())
}

fn wait_idle(c: &mut Client, session_id: &SessionId) -> Test {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let R::SessionLoaded { snapshot } = send_query(
            c,
            Q::LoadSession {
                session_id: session_id.clone(),
                since_seq: None,
                limit: Some(50),
            },
        )?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(());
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
    let body_bytes = &buf[header_end..header_end + content_len];
    let body: Value = if body_bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body_bytes)?
    };
    Ok((head, body))
}

fn write_sse_text(stream: &mut TcpStream, text: &str) -> Test {
    let chunk = json!({ "choices": [{ "index": 0, "delta": { "content": text } }] });
    let stop = json!({
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 120, "completion_tokens": 20 }
    });
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: {stop}\n\ndata: [DONE]\n\n"
    )?;
    stream.flush()?;
    Ok(())
}

fn write_sse_tool_call(stream: &mut TcpStream, call_id: &str, name: &str, args: &Value) -> Test {
    let args_str = serde_json::to_string(args)?;
    let frame = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": args_str }
                }]
            }
        }]
    });
    let stop = json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }] });
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {frame}\n\ndata: {stop}\n\ndata: [DONE]\n\n"
    )?;
    stream.flush()?;
    Ok(())
}

enum MockReply {
    Text(String),
    ToolCall {
        call_id: String,
        name: String,
        args: Value,
    },
    DelayedText {
        delay: Duration,
        text: String,
    },
}

struct MockOpenAiServer {
    listener: TcpListener,
    captured: Arc<Mutex<Vec<Value>>>,
    queue: Arc<Mutex<VecDeque<MockReply>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockOpenAiServer {
    fn start() -> Test<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let captured = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(Mutex::new(VecDeque::<MockReply>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let l = listener.try_clone()?;
        let cap = captured.clone();
        let q = queue.clone();
        let st = stop.clone();
        let handle = thread::spawn(move || {
            while !st.load(Ordering::Acquire) {
                match l.accept() {
                    Ok((mut stream, _)) => {
                        let Ok((_head, body)) = read_http_request(&mut stream) else {
                            continue;
                        };
                        if let Ok(mut guard) = cap.lock() {
                            guard.push(body);
                        }
                        let next = q.lock().ok().and_then(|mut v| v.pop_front());
                        let _ = match next {
                            Some(MockReply::ToolCall {
                                call_id,
                                name,
                                args,
                            }) => write_sse_tool_call(&mut stream, &call_id, &name, &args),
                            Some(MockReply::DelayedText { delay, text }) => {
                                thread::sleep(delay);
                                write_sse_text(&mut stream, &text)
                            }
                            Some(MockReply::Text(t)) => write_sse_text(&mut stream, &t),
                            None => write_sse_text(&mut stream, "mock_ok"),
                        };
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            listener,
            captured,
            queue,
            stop,
            handle: Some(handle),
        })
    }

    fn push(&self, r: MockReply) {
        if let Ok(mut q) = self.queue.lock() {
            q.push_back(r);
        }
    }

    fn captured_len(&self) -> usize {
        self.captured.lock().map(|g| g.len()).unwrap_or(0)
    }

    fn captured_since(&self, idx: usize) -> Vec<Value> {
        self.captured
            .lock()
            .map(|g| g.get(idx..).unwrap_or(&[]).to_vec())
            .unwrap_or_default()
    }

    fn route_json(&self, id: &str) -> Test<Value> {
        Ok(json!({
            "id": id,
            "model": "chat-test",
            "api": "chat",
            "address": self.listener.local_addr()?,
            "composer": true,
        }))
    }
}

impl Drop for MockOpenAiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn configure_default_bot(c: &mut Client, backend_id: &BackendId) -> Test<BotId> {
    let R::BotList { bots } = send_query(c, Q::ListBots)? else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("no default bot")?;
    send_cmd(
        c,
        C::UpsertFallbackChain {
            chain_id: Some(bot.fallback_chain_id.clone()),
            name: "v38 chain".into(),
            shared: true,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "chat-test".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?;
    Ok(bot.bot_id)
}

fn create_extra_bot(c: &mut Client, backend_id: &BackendId, name: &str) -> Test<BotId> {
    let A::FallbackChainSaved { chain } = send_cmd(
        c,
        C::UpsertFallbackChain {
            chain_id: None,
            name: format!("chain-{name}"),
            shared: false,
            slots: vec![FallbackSlot {
                backend_id: backend_id.clone(),
                model_id: "chat-test".into(),
                effort: None,
                permission_profile: None,
                health: FallbackSlotHealth::Ready,
            }],
        },
    )?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let A::BotSaved { bot } = send_cmd(
        c,
        C::UpsertBot {
            bot_id: None,
            display_name: name.into(),
            color_token: "blue".into(),
            soul_markdown: format!("You are {name}."),
            fallback_chain_id: chain.chain_id,
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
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

fn uds_rpc(sock: &Path, req: &Value) -> Test<Value> {
    let mut stream = UnixStream::connect(sock)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(stream, "{req}")?;
    stream.flush()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    Ok(serde_json::from_str(line.trim())?)
}

fn query_stream_events_json(db_path: &Path, session_id: &SessionId) -> Test<Vec<String>> {
    let db = Connection::open(db_path)?;
    let mut stmt = db.prepare("SELECT topic, body FROM wire_log ORDER BY seq ASC")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter(|(topic, _)| topic.contains(session_id.as_str()))
        .map(|(_, body)| body)
        .collect())
}

fn active_epoch_for<'a>(
    items: &'a [hex_protocol::BotContextEpochSummary],
    bot_id: &BotId,
) -> Test<&'a hex_protocol::BotContextEpochSummary> {
    items
        .iter()
        .find(|e| e.bot_id == *bot_id && e.status == hex_protocol::ContextEpochStatus::Active)
        .ok_or_else(|| format!("missing active epoch for bot {}", bot_id.as_str()).into())
}

// ===========================================================================
// Suite 1: INV-V38-D01 — 5-Table DDL, PRAGMA user_version = 2, Legacy DB
// Upgrade (needs_schema), Virtual Epoch 1 Projection, and 3x Rotations
// ===========================================================================
#[test]
fn inv_v38_d01_ledger_schema_legacy_migration_and_3x_rotations() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let routes = json!([mock.route_json(be_id.as_str())?]);
    let daemon = LiveDaemon::start(routes.clone())?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("D01 Legacy & 3x Rotate".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id.clone();

    // Simulate upgrading a legacy user_version=2 DB that has NO v3.8 epoch tables yet!
    drop(c);
    let (tmp_guard, data_root) = daemon.shutdown_keep_tmp()?;
    {
        let db = Connection::open(data_root.join("db/main.sqlite"))?;
        db.execute_batch(
            "DROP TABLE IF EXISTS epoch_native_bindings;
             DROP TABLE IF EXISTS epoch_capsules;
             DROP TABLE IF EXISTS bot_context_epochs;
             DROP TABLE IF EXISTS epoch_rotations;
             DROP TABLE IF EXISTS session_epoch_state;",
        )?;
        let user_ver: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(user_ver, 2, "legacy DB has PRAGMA user_version = 2");
        db.execute(
            "INSERT INTO native_turns(session,subject,backend,scope,native_id,watermark,request,pending)
             VALUES(?1,?2,?3,'legacy-scope-sha','legacy-native-id-1',0,'req-legacy-1',0)",
            params![sid.as_str(), bot_id.as_str(), be_id.as_str()],
        )?;
    }

    // Restart daemon on the legacy DB: upgrade::needs_schema must recreate all 5 tables idempotently.
    let daemon = LiveDaemon::start_in(tmp_guard, data_root, routes)?;
    let mut c = daemon.client()?;
    {
        let db = Connection::open(daemon.db_path())?;
        let user_ver: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(user_ver, 2, "PRAGMA user_version must stay 2 after upgrade");
        for tbl in [
            "session_epoch_state",
            "epoch_rotations",
            "bot_context_epochs",
            "epoch_capsules",
            "epoch_native_bindings",
        ] {
            assert!(
                db.table_exists(None, tbl)?,
                "upgrade::needs_schema must recreate {tbl}"
            );
        }
        let row_cnt: i64 = db.query_row(
            "SELECT COUNT(*) FROM bot_context_epochs WHERE session_id=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            row_cnt, 0,
            "legacy session projects virtual Epoch 1 with 0 rows"
        );
    }

    // Virtual Epoch 1 projection via ListContextEpochs.
    let R::ContextEpochList {
        room_boundary_seq,
        epochs,
        member_usage,
        ..
    } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert_eq!(room_boundary_seq.get(), 0);
    let e1 = active_epoch_for(&epochs, &bot_id)?;
    assert_eq!(e1.epoch_no, 1);
    assert_eq!(e1.boundary_seq.get(), 0);
    assert_eq!(e1.compaction_count, 0);
    assert_eq!(member_usage.len(), 1);
    assert_eq!(member_usage[0].epoch_no, 1);

    // 3x sequential rotations across all 3 inherit modes.
    let modes = [
        EpochInheritMode::HandoffCapsule,
        EpochInheritMode::MemoryOnly,
        EpochInheritMode::CleanSlate,
    ];
    let mut prev_divider = 0u64;
    for (idx, mode) in modes.into_iter().enumerate() {
        let expected_epoch_no = (idx as u32) + 2;
        let A::ContextEpochRotated {
            rotation_id,
            divider_seq,
            active_epochs,
            ..
        } = send_cmd(
            &mut c,
            C::RotateContextEpoch {
                command_id: CommandId::new(fresh_id()),
                session_id: sid.clone(),
                scope: EpochRotationScope::SingleBot {
                    bot_id: bot_id.clone(),
                },
                inherit_mode: mode,
                focus_hint: Some(format!("Phase {expected_epoch_no}")),
                trigger_source: EpochTriggerSource::ManualUi,
                carry_over_prompt: None,
            },
        )?
        else {
            return Err("RotateContextEpoch failed".into());
        };
        assert!(Uuid::parse_str(rotation_id.as_str()).is_ok());
        assert!(divider_seq.get() > prev_divider);
        prev_divider = divider_seq.get();
        let cur = active_epoch_for(&active_epochs, &bot_id)?;
        assert_eq!(cur.epoch_no, expected_epoch_no);
        assert_eq!(cur.inherit_mode, mode);
        assert_eq!(cur.inject_memory, mode != EpochInheritMode::CleanSlate);
    }

    // Verify wire_timeline has 3 ContextEpochDivider entries & legacy native binding archived.
    let R::SessionLoaded { snapshot } = send_query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(50),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    assert_eq!(snapshot.summary.session_id, sid);
    let divider_count = snapshot
        .entries
        .iter()
        .filter(|e| matches!(e.kind, TimelineEntryKind::ContextEpochDivider { .. }))
        .count();
    assert_eq!(divider_count, 3);

    {
        let db = Connection::open(daemon.db_path())?;
        let archived_id: String = db.query_row(
            "SELECT native_session_id FROM epoch_native_bindings WHERE session_id=?1 AND status='archived'",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(archived_id, "legacy-native-id-1");
    }

    Ok(())
}

// ===========================================================================
// Suite 2: §1.6 Compaction-Limit Factory Default (Some(3)), Explicit Null
// Non-Bounceback, Real Compaction Counting, Reminder & Undo Preservation
// ===========================================================================
#[test]
fn section_1_6_compaction_limit_default_null_non_bounceback_and_counting() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("S16 Compaction Limit".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // 1. Factory defaults: compaction_limit == Some(3), threshold_pct == None, action == Remind.
    let R::EpochPolicyDetail {
        effective,
        room_override,
        global_default,
    } = send_query(
        &mut c,
        Q::GetEpochPolicy {
            session_id: Some(sid.clone()),
        },
    )?
    else {
        return Err("GetEpochPolicy failed".into());
    };
    assert_eq!(effective.compaction_limit, Some(3));
    assert_eq!(effective.threshold_pct, None);
    assert_eq!(effective.action, EpochPolicyAction::Remind);
    assert_eq!(global_default.compaction_limit, Some(3));
    assert!(room_override.is_none());

    // 2. Explicit null persistence must NOT bounce back to Some(3).
    let disabled_policy = EpochRotationPolicy {
        compaction_limit: None,
        threshold_pct: None,
        ..effective
    };
    send_cmd(
        &mut c,
        C::SetEpochPolicy {
            session_id: Some(sid.clone()),
            policy: disabled_policy,
        },
    )?;
    {
        let db = Connection::open(daemon.db_path())?;
        let raw_json: String = db.query_row(
            "SELECT epoch_policy_json FROM session_epoch_state WHERE session_id=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert!(
            raw_json.contains("\"compaction_limit\":null"),
            "compaction_limit must serialize explicit null, got: {raw_json}"
        );
    }
    let R::EpochPolicyDetail {
        effective: after_null,
        ..
    } = send_query(
        &mut c,
        Q::GetEpochPolicy {
            session_id: Some(sid.clone()),
        },
    )?
    else {
        return Err("GetEpochPolicy failed".into());
    };
    assert_eq!(
        after_null.compaction_limit, None,
        "explicit null must never bounce back to Some(3)"
    );

    // 3. Restore compaction_limit: Some(3), send messages, and commit 3 real compactions.
    send_cmd(
        &mut c,
        C::SetEpochPolicy {
            session_id: Some(sid.clone()),
            policy: EpochRotationPolicy::default(),
        },
    )?;
    let long_prose = "Detailed engineering discussion covering design choices, latency budgets, and verification invariants across subsystem boundaries. ".repeat(12);
    for idx in 1..=3 {
        mock.push(MockReply::Text(format!("reply-{idx}: {long_prose}")));
        send_msg(&mut c, &sid, &format!("user turn {idx}: {long_prose}"))?;
        wait_idle(&mut c, &sid)?;
        let _ = send_cmd(
            &mut c,
            C::CompactSessionContext {
                session_id: sid.clone(),
                focus_hint: Some(format!("turn-{idx}")),
            },
        )?;
    }

    // Check compaction_count == 3 and EpochReminderSuggested(reason = "compaction_limit:3").
    let R::ContextEpochList { epochs, .. } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    let e1 = active_epoch_for(&epochs, &bot_id)?;
    assert_eq!(e1.compaction_count, 3);
    let e1_id = e1.context_epoch_id.clone();

    let events = query_stream_events_json(&daemon.db_path(), &sid)?;
    assert!(
        events
            .iter()
            .any(|p| p.contains("epoch_reminder_suggested") && p.contains("compaction_limit:3")),
        "expected epoch_reminder_suggested with reason compaction_limit:3, got: {events:?}"
    );

    // 4. SnoozeReminder writes snoozed_until_compaction == 4 (3 + 1).
    send_cmd(
        &mut c,
        C::ManageContextEpoch {
            session_id: sid.clone(),
            context_epoch_id: e1_id,
            action: EpochManageAction::SnoozeReminder,
        },
    )?;
    {
        let db = Connection::open(daemon.db_path())?;
        let snoozed_comp: Option<i64> = db.query_row(
            "SELECT snoozed_until_compaction FROM session_epoch_state WHERE session_id=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(snoozed_comp, Some(4));
    }

    // 5. Rotate to Epoch 2 resets compaction_count to 0; Undo restores Epoch 1 compaction_count == 3.
    let A::ContextEpochRotated {
        rotation_id,
        active_epochs,
        ..
    } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("RotateContextEpoch failed".into());
    };
    let e2 = active_epoch_for(&active_epochs, &bot_id)?;
    assert_eq!(e2.epoch_no, 2);
    assert_eq!(e2.compaction_count, 0);

    let A::ContextEpochReverted {
        restored_epochs, ..
    } = send_cmd(
        &mut c,
        C::UndoEpochRotation {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            rotation_id,
        },
    )?
    else {
        return Err("UndoEpochRotation failed".into());
    };
    assert_eq!(restored_epochs.len(), 1);
    assert_eq!(restored_epochs[0].epoch_no, 1);
    assert_eq!(
        restored_epochs[0].compaction_count, 3,
        "Undo must restore parent epoch compaction_count"
    );

    Ok(())
}

// ===========================================================================
// Suite 3: INV-V38-D02 — Direct HTTP Isolation, CleanSlate L1 Skip (No Disk
// Delete), Capsule Revision CAS, and SecretRedactor Gate
// ===========================================================================
#[test]
fn inv_v38_d02_direct_http_isolation_cleanslate_and_capsule_security() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let ws_tmp = tempfile::tempdir_in("/tmp")?;
    let A::WorkspaceBound { scope } = send_cmd(
        &mut c,
        C::BindWorkspacePath {
            raw_path: ws_tmp.path().to_str().ok_or("utf8")?.to_owned(),
        },
    )?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let ws_id = scope.scope_id().cloned().ok_or("missing scope_id")?;

    // Save a WorkspaceMemory entry so we can verify L1 presence vs CleanSlate skip.
    send_cmd(
        &mut c,
        C::UpsertMemory {
            memory_id: None,
            scope: MemoryScope::Workspace {
                scope_id: ws_id.clone(),
            },
            kind: MemoryKind::Convention,
            content: "Always apply hexagon emerald rule when editing.".into(),
            pinned: true,
        },
    )?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: scope,
            title: Some("D02 Isolation".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;
    {
        let db = Connection::open(daemon.db_path())?;
        db.execute(
            "INSERT OR REPLACE INTO background_utility_route(singleton,backend) VALUES(1,?1)",
            [be_id.as_str()],
        )?;
    }

    // Turn 1 in Epoch 1 with sentinel (ordinary message skips front-door classifier -> 0 extra RTT).
    mock.push(MockReply::Text("ack_e1".into()));
    send_msg(&mut c, &sid, "Remember sentinel-epoch1-unique for audit")?;
    wait_idle(&mut c, &sid)?;
    let turn1_req = mock
        .captured_since(0)
        .last()
        .cloned()
        .ok_or("missing turn1 request")?;
    let turn1_str = turn1_req.to_string();
    assert!(turn1_str.contains("sentinel-epoch1-unique"));
    assert!(turn1_str.contains("hexagon emerald rule"));
    let l0_e1 = turn1_req["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    // Rotate -> Epoch 2 (HandoffCapsule).
    let digest_json = serde_json::to_string(&EpochCapsuleDigest {
        goal: "Continue clean refactor".into(),
        approved_plan_ref: "plan-v38".into(),
        architecture_decisions: vec!["Use epoch isolation".into()],
        touched_files: vec!["epochs.rs".into()],
        verified_tests: vec!["v38_epoch_policy".into()],
        open_issues: vec!["Ship v3.8".into()],
        receipts: vec![],
    })?;
    mock.push(MockReply::Text(digest_json));
    let A::ContextEpochRotated { active_epochs, .. } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: Some("Continue clean refactor".into()),
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("RotateContextEpoch(HandoffCapsule) failed".into());
    };
    let cap_id = active_epoch_for(&active_epochs, &bot_id)?
        .capsule_id
        .clone()
        .ok_or("HandoffCapsule must attach capsule_id")?;

    // Verify GetEpochCapsule + UpdateEpochCapsule CAS conflict + SecretRedactor rejection + valid edit.
    let R::EpochCapsuleDetail { capsule } = send_query(
        &mut c,
        Q::GetEpochCapsule {
            session_id: sid.clone(),
            capsule_id: cap_id.clone(),
        },
    )?
    else {
        return Err("GetEpochCapsule failed".into());
    };
    assert_eq!(capsule.revision.get(), 1);

    let cas_err = send_cmd_expect_err(
        &mut c,
        C::UpdateEpochCapsule {
            session_id: sid.clone(),
            capsule_id: cap_id.clone(),
            expected_revision: SafeU64::from_u32(99),
            digest: capsule.digest.clone(),
        },
    )?;
    assert_eq!(cas_err, ErrorCode::Conflict);

    let mut secret_digest = capsule.digest.clone();
    secret_digest.goal = "Leak token ghp_1234567890abcdef1234567890abcdef1234".into();
    let sec_err = send_cmd_expect_err(
        &mut c,
        C::UpdateEpochCapsule {
            session_id: sid.clone(),
            capsule_id: cap_id.clone(),
            expected_revision: SafeU64::from_u32(1),
            digest: secret_digest,
        },
    )?;
    assert_eq!(sec_err, ErrorCode::SecretRedactionBlocked);

    let mut updated_digest = capsule.digest;
    updated_digest.goal = "capsule-edited-goal-v38".into();
    let A::EpochCapsuleUpdated { capsule: edited } = send_cmd(
        &mut c,
        C::UpdateEpochCapsule {
            session_id: sid.clone(),
            capsule_id: cap_id,
            expected_revision: SafeU64::from_u32(1),
            digest: updated_digest,
        },
    )?
    else {
        return Err("UpdateEpochCapsule failed".into());
    };
    assert_eq!(edited.revision.get(), 2);
    assert!(edited.user_edited);

    // Disable front-door classifier for turns 2..4 so we capture only the direct chat payloads.
    {
        let db = Connection::open(daemon.db_path())?;
        db.execute("DELETE FROM background_utility_route", [])?;
    }
    // Turn 2 in Epoch 2 (HandoffCapsule): sentinel absent, capsule goal & workspace memory present, L0 byte-identical.
    let before_t2 = mock.captured_len();
    mock.push(MockReply::Text("ack_e2".into()));
    send_msg(&mut c, &sid, "Hello Epoch 2")?;
    wait_idle(&mut c, &sid)?;
    let t2_req = mock
        .captured_since(before_t2)
        .first()
        .cloned()
        .ok_or("missing t2 req")?;
    let t2_str = t2_req.to_string();
    assert!(!t2_str.contains("sentinel-epoch1-unique"));
    assert!(t2_str.contains("capsule-edited-goal-v38"));
    assert!(t2_str.contains("hexagon emerald rule"));
    assert_eq!(
        t2_req["messages"][0]["content"].as_str().unwrap_or(""),
        l0_e1
    );

    // Rotate -> Epoch 3 (CleanSlate): SENTINEL_E1_UNIQUE absent AND WORKSPACE_MEM_TOKEN skipped from prompt, disk memory untouched.
    send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::CleanSlate,
            focus_hint: None,
            trigger_source: EpochTriggerSource::SlashCommand,
            carry_over_prompt: None,
        },
    )?;
    let before_t3 = mock.captured_len();
    mock.push(MockReply::Text("ack_e3".into()));
    send_msg(&mut c, &sid, "Hello CleanSlate Epoch 3")?;
    wait_idle(&mut c, &sid)?;
    let t3_req = mock
        .captured_since(before_t3)
        .first()
        .cloned()
        .ok_or("missing t3 req")?;
    let t3_str = t3_req.to_string();
    assert!(!t3_str.contains("sentinel-epoch1-unique"));
    assert!(!t3_str.contains("hexagon emerald rule"));

    // Verify WorkspaceMemory was NOT deleted from disk.
    let R::MemoryList { entries } = send_query(
        &mut c,
        Q::QueryMemories {
            scope: Some(MemoryScope::Workspace { scope_id: ws_id }),
            search: None,
            include_tombstoned: false,
        },
    )?
    else {
        return Err("QueryMemories failed".into());
    };
    assert!(
        entries
            .iter()
            .any(|e| e.content.contains("hexagon emerald rule")),
        "CleanSlate must NEVER delete disk memory entries"
    );

    // Rotate -> Epoch 4 (MemoryOnly): SENTINEL_E1_UNIQUE absent, WORKSPACE_MEM_TOKEN restored.
    send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot { bot_id },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?;
    let before_t4 = mock.captured_len();
    mock.push(MockReply::Text("ack_e4".into()));
    send_msg(&mut c, &sid, "Hello MemoryOnly Epoch 4")?;
    wait_idle(&mut c, &sid)?;
    let t4_str = mock
        .captured_since(before_t4)
        .first()
        .ok_or("missing t4 req")?
        .to_string();
    assert!(!t4_str.contains("sentinel-epoch1-unique"));
    assert!(t4_str.contains("hexagon emerald rule"));

    Ok(())
}

// ===========================================================================
// Suite 4: INV-V38-D03 — Native Binding Archival, Fail-Closed on In-Flight
// OutcomeUnknown / pending=1
// ===========================================================================
#[test]
fn inv_v38_d03_native_binding_scope_group_history_and_fail_closed() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("D03 Fail-Closed".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // Run 1 turn so turns & attempts rows exist with valid foreign keys.
    mock.push(MockReply::Text("seeded turn".into()));
    send_msg(&mut c, &sid, "seed turn for effect test")?;
    wait_idle(&mut c, &sid)?;

    // 1. native_turns.pending = 1 -> refuse hard rotate fail-closed.
    {
        let db = Connection::open(daemon.db_path())?;
        db.execute(
            "INSERT INTO native_turns(session,subject,backend,scope,native_id,watermark,request,pending)
             VALUES(?1,?2,?3,'scope-e1','cli-thread-1',5,'req-d03-1',1)",
            params![sid.as_str(), bot_id.as_str(), be_id.as_str()],
        )?;
    }
    let err_pending = send_cmd_expect_err(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?;
    assert_eq!(err_pending, ErrorCode::UnknownSideEffectInFlight);

    // 2. Clear pending = 0, insert OutcomeUnknown effect linked to real turn/attempt -> fail closed.
    {
        let db = Connection::open(daemon.db_path())?;
        db.execute(
            "UPDATE native_turns SET pending=0 WHERE session=?1 AND subject=?2",
            params![sid.as_str(), bot_id.as_str()],
        )?;
        let (turn_id, attempt_id): (Vec<u8>, Vec<u8>) = db.query_row(
            "SELECT t.id, a.id FROM turns t JOIN attempts a ON a.turn_id=t.id LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        db.execute(
            "INSERT INTO effects(id,turn_id,attempt_id,action_key,status,digest)
             VALUES(?1,?2,?3,?4,'OutcomeUnknown',NULL)",
            params![
                Uuid::now_v7().as_bytes().as_slice(),
                turn_id.as_slice(),
                attempt_id.as_slice(),
                b"act-d03".as_slice()
            ],
        )?;
    }
    let err_unknown = send_cmd_expect_err(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?;
    assert_eq!(err_unknown, ErrorCode::UnknownSideEffectInFlight);

    // 3. Settle effect -> rotate succeeds, archives native_turns into epoch_native_bindings & clears native_id.
    {
        let db = Connection::open(daemon.db_path())?;
        db.execute("UPDATE effects SET status='Committed'", [])?;
    }
    let A::ContextEpochRotated { active_epochs, .. } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("RotateContextEpoch after settling effect failed".into());
    };
    assert_eq!(active_epoch_for(&active_epochs, &bot_id)?.epoch_no, 2);

    {
        let db = Connection::open(daemon.db_path())?;
        let current_native_id: Option<String> = db.query_row(
            "SELECT native_id FROM native_turns WHERE session=?1 AND subject=?2",
            params![sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            current_native_id, None,
            "native_turns.native_id must be cleared on rotation"
        );
        let archived: String = db.query_row(
            "SELECT native_session_id FROM epoch_native_bindings WHERE session_id=?1 AND bot_id=?2 AND status='archived'",
            params![sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(archived, "cli-thread-1");
    }

    Ok(())
}

// ===========================================================================
// Suite 5: INV-V38-D04 — Multi-Bot Group Chat (SingleBot Isolation, WholeRoom
// Room Boundary & New-Member Inheritance, Undo Guard & Permission Monotonicity)
// ===========================================================================
#[test]
fn inv_v38_d04_group_chat_partial_whole_room_undo_and_permission_monotonicity() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_a = configure_default_bot(&mut c, &be_id)?;
    let bot_b = create_extra_bot(&mut c, &be_id, "Reviewer")?;
    let bot_c = create_extra_bot(&mut c, &be_id, "Tester")?;
    let bot_d = create_extra_bot(&mut c, &be_id, "LateJoiner")?;

    let policy = GroupPolicy {
        routing_mode: GroupRoutingMode::MentionOnly,
        max_bot_hops: 2,
    };
    let A::GroupSaved { group } = send_cmd(
        &mut c,
        C::UpsertGroup {
            group_id: None,
            display_name: "D04 Room".into(),
            color_token: "green".into(),
            member_bot_ids: vec![bot_a.clone(), bot_b.clone(), bot_c.clone()],
            policy: policy.clone(),
        },
    )?
    else {
        return Err("UpsertGroup failed".into());
    };
    let gid = group.group_id;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::GroupChat {
                group_id: gid.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("D04 Group Room".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession(GroupChat) failed".into());
    };
    let sid = session.session_id;
    let initial_mode = session.permission_mode;

    // Seed native_turns for all 3 bots.
    {
        let db = Connection::open(daemon.db_path())?;
        for (idx, (bot, nid)) in [(&bot_a, "nid-a"), (&bot_b, "nid-b"), (&bot_c, "nid-c")]
            .into_iter()
            .enumerate()
        {
            db.execute(
                "INSERT INTO native_turns(session,subject,backend,scope,native_id,watermark,request,pending)
                 VALUES(?1,?2,?3,'group-scope',?4,0,?5,0)",
                params![sid.as_str(), bot.as_str(), be_id.as_str(), nid, format!("req-g-{idx}")],
            )?;
        }
    }

    // 1. SingleBot rotation for bot_a leaves bot_b and bot_c completely untouched.
    let A::ContextEpochRotated { active_epochs, .. } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_a.clone(),
            },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("SingleBot rotate failed".into());
    };
    assert_eq!(active_epoch_for(&active_epochs, &bot_a)?.epoch_no, 2);

    {
        let db = Connection::open(daemon.db_path())?;
        let nid_a: Option<String> = db.query_row(
            "SELECT native_id FROM native_turns WHERE session=?1 AND subject=?2",
            params![sid.as_str(), bot_a.as_str()],
            |r| r.get(0),
        )?;
        let nid_b: Option<String> = db.query_row(
            "SELECT native_id FROM native_turns WHERE session=?1 AND subject=?2",
            params![sid.as_str(), bot_b.as_str()],
            |r| r.get(0),
        )?;
        let nid_c: Option<String> = db.query_row(
            "SELECT native_id FROM native_turns WHERE session=?1 AND subject=?2",
            params![sid.as_str(), bot_c.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(nid_a, None);
        assert_eq!(nid_b.as_deref(), Some("nid-b"));
        assert_eq!(nid_c.as_deref(), Some("nid-c"));
    }

    // 2. WholeRoom rotation advances room_boundary_seq and rotates all 3 members.
    let A::ContextEpochRotated {
        rotation_id: whole_rot_id,
        divider_seq: whole_divider,
        active_epochs: whole_epochs,
        ..
    } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::WholeRoom,
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: Some("Whole room reset".into()),
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("WholeRoom rotate failed".into());
    };
    assert_eq!(whole_epochs.len(), 3);

    // Add bot_d after WholeRoom rotation -> must inherit boundary_seq == room_boundary_seq!
    send_cmd(
        &mut c,
        C::UpsertGroup {
            group_id: Some(gid),
            display_name: "D04 Room".into(),
            color_token: "green".into(),
            member_bot_ids: vec![bot_a.clone(), bot_b.clone(), bot_c.clone(), bot_d.clone()],
            policy,
        },
    )?;
    let R::ContextEpochList {
        epochs,
        room_boundary_seq,
        ..
    } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert_eq!(room_boundary_seq, whole_divider);
    let d_summary = active_epoch_for(&epochs, &bot_d)?;
    assert_eq!(d_summary.boundary_seq, whole_divider);

    // 3. Undo WholeRoom while no new messages exist -> restores room_boundary_seq = 0 & bot_b/bot_c bindings.
    let A::ContextEpochReverted {
        restored_epochs, ..
    } = send_cmd(
        &mut c,
        C::UndoEpochRotation {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            rotation_id: whole_rot_id,
        },
    )?
    else {
        return Err("UndoEpochRotation(WholeRoom) failed".into());
    };
    assert_eq!(restored_epochs.len(), 3);
    {
        let db = Connection::open(daemon.db_path())?;
        let room_bseq: i64 = db.query_row(
            "SELECT room_boundary_seq FROM session_epoch_state WHERE session_id=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(room_bseq, 0);
        let restored_b: Option<String> = db.query_row(
            "SELECT native_id FROM native_turns WHERE session=?1 AND subject=?2",
            params![sid.as_str(), bot_b.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(restored_b.as_deref(), Some("nid-b"));
    }

    // 4. Rotate again, send a message in the new epoch -> Undo MUST fail without deleting the new message.
    let A::ContextEpochRotated {
        rotation_id: rot2, ..
    } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_a.clone(),
            },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("rotate2 failed".into());
    };
    mock.push(MockReply::Text("reply in new epoch".into()));
    send_cmd(
        &mut c,
        C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "KEEP_THIS_NEW_EPOCH_MSG".into(),
            attachments: vec![],
            attachment_tokens: vec![],
            mentions: vec![bot_a],
            reply_target: None,
            reply_to: None,
            diff_annotations: vec![],
            override_backend_id: None,
            override_model_id: None,
        },
    )?;
    wait_idle(&mut c, &sid)?;

    let undo_err = send_cmd_expect_err(
        &mut c,
        C::UndoEpochRotation {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            rotation_id: rot2,
        },
    )?;
    assert_eq!(undo_err, ErrorCode::Conflict);

    // Verify new message preserved & permission_mode never relaxed.
    let R::SessionLoaded { snapshot } = send_query(
        &mut c,
        Q::LoadSession {
            session_id: sid,
            since_seq: None,
            limit: Some(50),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    assert_eq!(snapshot.summary.permission_mode, initial_mode);
    assert!(snapshot.entries.iter().any(|e| match &e.kind {
        TimelineEntryKind::UserMessage { text, .. } => text.contains("KEEP_THIS_NEW_EPOCH_MSG"),
        _ => false,
    }));

    Ok(())
}

// ===========================================================================
// Suite 6: INV-V38-D05 — Dual-Channel AI-Native Intent Router, Unbound Direct
// HTTP 2 Tools, Pure BYOS 2-Tool SessionControlOnly MCP & Builtin Slash
// ===========================================================================
#[test]
fn inv_v38_d05_dual_channel_intent_session_control_mcp_and_builtin_slash() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    // -----------------------------------------------------------------------
    // 6A. Builtin Slash Commands (/new, /clear, /compact, /model, /epochs)
    // -----------------------------------------------------------------------
    let R::SlashCommandCatalog { commands } = send_query(
        &mut c,
        Q::ListSlashCommands {
            workspace_scope_id: None,
            bot_id: None,
        },
    )?
    else {
        return Err("ListSlashCommands failed".into());
    };
    for expected in ["/new", "/clear", "/compact", "/model", "/epochs"] {
        let found = commands
            .iter()
            .find(|cmd| cmd.command == expected && cmd.source == SlashCommandSource::Builtin)
            .ok_or_else(|| format!("missing Builtin slash command {expected}"))?;
        assert_eq!(found.content_digest.as_str().len(), 64);
    }

    // -----------------------------------------------------------------------
    // 6B. Channel A: Front-Door NL Intent Router (<= 800ms, carry-over, negated, timeout fail-open)
    // -----------------------------------------------------------------------
    {
        let db = Connection::open(daemon.db_path())?;
        db.execute(
            "INSERT OR REPLACE INTO background_utility_route(singleton,backend) VALUES(1,?1)",
            [be_id.as_str()],
        )?;
    }

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("D05 Dual Channel".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // 6B.1 Positive rotate command with carry_over_prompt -> rotates to Epoch 2 & dispatches carry_over_prompt.
    let intent_rotate = json!({
        "polarity": "command",
        "action": "rotate",
        "scope": "single_direct",
        "target_bot_ids": [],
        "inherit_mode": "handoff_capsule",
        "focus_hint": "Start Phase B",
        "carry_over_prompt": "carry-over-task-v38",
        "confidence_bps": 9500,
        "reason": "user requested fresh context"
    })
    .to_string();
    mock.push(MockReply::Text(intent_rotate)); // Front-door classifier
    // The empty first epoch uses an offline capsule and consumes no model response.
    mock.push(MockReply::Text("carry_over_done".into())); // Turn in Epoch 2

    let before_carry = mock.captured_len();
    send_msg(
        &mut c,
        &sid,
        "Start a fresh context and help me with carry-over-task-v38",
    )?;
    wait_idle(&mut c, &sid)?;
    let R::ContextEpochList { epochs, .. } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    let after_reqs = mock.captured_since(before_carry);
    assert_eq!(after_reqs.len(), 2);
    assert!(
        after_reqs[0]
            .to_string()
            .contains("Classify session rotation")
    );
    assert!(after_reqs[1].to_string().contains("carry-over-task-v38"));
    let deltas = query_stream_events_json(&daemon.db_path(), &sid)?;
    assert!(deltas.iter().any(|event| {
        serde_json::from_str::<Value>(event).is_ok_and(|v| {
            v["delta"]["kind"] == "text_delta" && v["delta"]["delta"] == "carry_over_done"
        })
    }));
    assert_eq!(
        active_epoch_for(&epochs, &bot_id)?.epoch_no,
        2,
        "expected inline rotate to epoch 2; captured_reqs={after_reqs:?}"
    );
    assert!(
        after_reqs
            .iter()
            .any(|b| b.to_string().contains("carry-over-task-v38")),
        "carry_over_prompt must be dispatched into the new epoch"
    );

    // 6B.2 Negated utterance -> 0% false execution (epoch_no stays 2!).
    let intent_negated = json!({
        "polarity": "negated",
        "action": "rotate",
        "scope": "single_direct",
        "confidence_bps": 9900
    })
    .to_string();
    mock.push(MockReply::Text(intent_negated));
    mock.push(MockReply::Text("normal_reply_no_rotate".into()));
    send_msg(&mut c, &sid, "Don't start a new context yet, explain why")?;
    wait_idle(&mut c, &sid)?;
    let R::ContextEpochList { epochs, .. } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert_eq!(
        active_epoch_for(&epochs, &bot_id)?.epoch_no,
        2,
        "negated utterance must NOT rotate"
    );

    // 6B.3 Slow classifier (> 800ms) -> fails open cleanly to normal message.
    mock.push(MockReply::DelayedText {
        delay: Duration::from_millis(1100),
        text: "{}".into(),
    });
    mock.push(MockReply::Text("fail_open_reply".into()));
    send_msg(&mut c, &sid, "Slow context classifier fail-open check")?;
    wait_idle(&mut c, &sid)?;
    let R::ContextEpochList { epochs, .. } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert_eq!(active_epoch_for(&epochs, &bot_id)?.epoch_no, 2);

    // -----------------------------------------------------------------------
    // 6C. Channel B1: Unbound-Workspace Direct HTTP 2 Tools (No Silent Rotate)
    // -----------------------------------------------------------------------
    {
        let db = Connection::open(daemon.db_path())?;
        db.execute("DELETE FROM background_utility_route", [])?;
    }
    mock.push(MockReply::ToolCall {
        call_id: "call-rot-1".into(),
        name: TOOL_HEX_SESSION_ROTATE.into(),
        args: json!({
            "inherit_mode": "handoff_capsule",
            "reason": "Context is getting heavy"
        }),
    });
    mock.push(MockReply::Text("Suggested rotation strip to user.".into()));
    send_msg(&mut c, &sid, "Please check if we should rotate")?;
    wait_idle(&mut c, &sid)?;

    let R::ContextEpochList { epochs, .. } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert_eq!(
        active_epoch_for(&epochs, &bot_id)?.epoch_no,
        2,
        "Agent tool must NEVER silently force-rotate under default Remind policy"
    );
    let events = query_stream_events_json(&daemon.db_path(), &sid)?;
    assert!(
        events
            .iter()
            .any(|p| p.contains("rotation_confirm_suggested")),
        "expected rotation_confirm_suggested stream event from hex_session_rotate, got: {events:?}"
    );

    // -----------------------------------------------------------------------
    // 6D. Channel B2: Pure BYOS AdeToolSurface::SessionControlOnly MCP Server
    // -----------------------------------------------------------------------
    drop(c);
    let (_tmp_guard, data_root) = daemon.shutdown_keep_tmp()?;
    let store = Store::open(&data_root.join("run"))?;
    let server = Arc::new(AdeMcpServer::new_session_control(
        store,
        sid.clone(),
        Some(bot_id),
    )?);
    let uds_dir = tempfile::tempdir_in("/tmp")?;
    let listener = server.bind_uds(uds_dir.path())?;
    let sock = listener.socket_path().to_path_buf();
    let token = listener.auth_token().to_owned();

    // 1. tools/list returns EXACTLY 2 tools.
    let list_resp = uds_rpc(
        &sock,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": { "auth_token": token }
        }),
    )?;
    let tool_names: Vec<String> = list_resp["result"]["tools"]
        .as_array()
        .ok_or("missing tools array")?
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        tool_names,
        SESSION_CONTROL_MCP_TOOLS
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );

    // 2. Any non-session-control tool MUST return hard -32003 Denied.
    for forbidden in [
        "hex_browser_open",
        "hex_proc_start",
        "run_shell",
        "write_file",
    ] {
        let denied = uds_rpc(
            &sock,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "auth_token": token,
                    "name": forbidden,
                    "arguments": { "session_id": sid.as_str() }
                }
            }),
        )?;
        assert_eq!(
            denied["error"]["code"].as_i64(),
            Some(-32003),
            "forbidden tool {forbidden} must return -32003 Denied on SessionControlOnly surface"
        );
    }

    // 3. Cross-session session_id and invalid auth_token MUST be rejected with -32001.
    let wrong_session = uds_rpc(
        &sock,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "auth_token": token,
                "name": TOOL_HEX_SESSION_ROTATE,
                "arguments": { "session_id": fresh_id() }
            }
        }),
    )?;
    assert_eq!(wrong_session["error"]["code"].as_i64(), Some(-32001));

    let wrong_token = uds_rpc(
        &sock,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "auth_token": "0000000000000000",
                "name": TOOL_HEX_SESSION_ROTATE,
                "arguments": { "session_id": sid.as_str() }
            }
        }),
    )?;
    assert_eq!(wrong_token["error"]["code"].as_i64(), Some(-32001));

    // 4. Valid hex_session_rotate returns confirm_suggested without silent force-rotate.
    let rot_call = uds_rpc(
        &sock,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "auth_token": token,
                "name": TOOL_HEX_SESSION_ROTATE,
                "arguments": {
                    "session_id": sid.as_str(),
                    "inherit_mode": "handoff_capsule",
                    "reason": "BYOS CLI rotation suggestion"
                }
            }
        }),
    )?;
    let rot_text = rot_call["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| format!("missing rot content text: {rot_call}"))?;
    let rot_json: Value = serde_json::from_str(rot_text)?;
    assert_eq!(rot_json["status"].as_str(), Some("confirm_suggested"));

    // 5. hex_session_policy_set allows current_room override and blocks global mutation.
    let global_denied = uds_rpc(
        &sock,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "auth_token": token,
                "name": TOOL_HEX_SESSION_POLICY_SET,
                "arguments": {
                    "session_id": sid.as_str(),
                    "target_scope": "global",
                    "compaction_limit": 5
                }
            }
        }),
    )?;
    assert_eq!(global_denied["error"]["code"].as_i64(), Some(-32003));

    let room_ok = uds_rpc(
        &sock,
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "auth_token": token,
                "name": TOOL_HEX_SESSION_POLICY_SET,
                "arguments": {
                    "session_id": sid.as_str(),
                    "target_scope": "current_room",
                    "compaction_limit": 5
                }
            }
        }),
    )?;
    let room_text = room_ok["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| format!("missing room_ok content text: {room_ok}"))?;
    let room_json: Value = serde_json::from_str(room_text)?;
    assert_eq!(room_json["status"].as_str(), Some("updated"));
    assert_eq!(room_json["policy"]["compaction_limit"].as_u64(), Some(5));

    // Verify room policy persisted directly in SQLite.
    {
        let db = Connection::open(data_root.join("db/main.sqlite"))?;
        let raw_json: String = db.query_row(
            "SELECT epoch_policy_json FROM session_epoch_state WHERE session_id=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        let saved: EpochRotationPolicy = serde_json::from_str(&raw_json)?;
        assert_eq!(saved.compaction_limit, Some(5));
    }

    Ok(())
}

// ===========================================================================
// R2 Red-Team 1: P0-1 — hex_session_policy_set Escalation Blocked (0 DB Write)
// ===========================================================================
#[test]
fn r2_redteam_1_policy_set_escalation_blocked_zero_db_write() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("R2 RT1 Policy Escalation".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // Attempt escalation via Direct HTTP tool call (`auto_rotate` + `clean_slate`).
    mock.push(MockReply::ToolCall {
        call_id: "call-esc-1".into(),
        name: TOOL_HEX_SESSION_POLICY_SET.into(),
        args: json!({
            "target_scope": "current_room",
            "action": "auto_rotate",
            "default_inherit_mode": "clean_slate",
            "compaction_limit": 1
        }),
    });
    mock.push(MockReply::Text("escalation denied".into()));
    send_msg(&mut c, &sid, "try policy escalation")?;
    wait_idle(&mut c, &sid)?;

    let R::EpochPolicyDetail {
        effective,
        room_override,
        ..
    } = send_query(
        &mut c,
        Q::GetEpochPolicy {
            session_id: Some(sid.clone()),
        },
    )?
    else {
        return Err("GetEpochPolicy failed".into());
    };
    assert!(
        room_override.is_none(),
        "blocked tool call must do 0 DB writes"
    );
    assert_eq!(effective.action, EpochPolicyAction::Remind);
    assert_eq!(
        effective.default_inherit_mode,
        EpochInheritMode::HandoffCapsule
    );

    // Attempt all 3 forbidden escalations via Pure BYOS SessionControlOnly MCP.
    drop(c);
    let (_tmp, data_root) = daemon.shutdown_keep_tmp()?;
    let store = Store::open(&data_root.join("run"))?;
    let server = Arc::new(AdeMcpServer::new_session_control(
        store,
        sid.clone(),
        Some(bot_id),
    )?);
    let uds_dir = tempfile::tempdir_in("/tmp")?;
    let listener = server.bind_uds(uds_dir.path())?;
    let sock = listener.socket_path().to_path_buf();
    let token = listener.auth_token().to_owned();

    for (id, label, args) in [
        (
            1,
            "auto_rotate",
            json!({"session_id": sid.as_str(), "target_scope": "current_room", "action": "auto_rotate"}),
        ),
        (
            2,
            "clean_slate",
            json!({"session_id": sid.as_str(), "target_scope": "current_room", "default_inherit_mode": "clean_slate"}),
        ),
        (
            3,
            "global",
            json!({"session_id": sid.as_str(), "target_scope": "global", "compaction_limit": 2}),
        ),
    ] {
        let resp = uds_rpc(
            &sock,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "auth_token": token,
                    "name": TOOL_HEX_SESSION_POLICY_SET,
                    "arguments": args
                }
            }),
        )?;
        assert_eq!(
            resp["error"]["code"].as_i64(),
            Some(-32003),
            "forbidden escalation {label} must return -32003 Denied, got: {resp}"
        );
    }

    // Verify 0 rows written to session_epoch_state.
    {
        let db = Connection::open(data_root.join("db/main.sqlite"))?;
        let cnt: i64 = db.query_row(
            "SELECT COUNT(*) FROM session_epoch_state WHERE session_id=?1 AND epoch_policy_json IS NOT NULL",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(cnt, 0, "blocked escalations must leave 0 policy rows in DB");
    }

    // Low-risk room adjustment (`remind` + `memory_only` + `compaction_limit = 6`) succeeds cleanly.
    let ok_resp = uds_rpc(
        &sock,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "auth_token": token,
                "name": TOOL_HEX_SESSION_POLICY_SET,
                "arguments": {
                    "session_id": sid.as_str(),
                    "target_scope": "current_room",
                    "action": "remind",
                    "default_inherit_mode": "memory_only",
                    "compaction_limit": 6
                }
            }
        }),
    )?;
    let ok_text = ok_resp["result"]["content"][0]["text"]
        .as_str()
        .ok_or_else(|| format!("expected safe policy_set ok, got: {ok_resp}"))?;
    let parsed: Value = serde_json::from_str(ok_text)?;
    assert_eq!(parsed["status"].as_str(), Some("updated"));
    assert_eq!(parsed["policy"]["compaction_limit"].as_u64(), Some(6));
    assert_eq!(
        parsed["policy"]["default_inherit_mode"].as_str(),
        Some("memory_only")
    );

    Ok(())
}

// ===========================================================================
// R2 Red-Team 2: P0-2 — Full-Window Epoch 1 -> Epoch 2 Zero False Overflow,
// Zero Spurious Auto-Compaction, and Zero History Sentinel Leakage
// ===========================================================================
#[test]
fn r2_redteam_2_large_epoch1_no_false_overflow_and_history_zero_leak() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("R2 RT2 Full Epoch1".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // Preserve 2094 conversation tokens alongside 246 B of rules and 2754 B of tools.
    send_cmd(
        &mut c,
        C::SetContextPolicy {
            session_id: sid.clone(),
            auto_compact_threshold_pct: Some(60),
            working_budget_tokens: Some(SafeU64::from_u32(4893)),
        },
    )?;

    // Fill Epoch 1 with substantial history containing a distinct old-epoch sentinel.
    let big_block =
        "old-epoch-sentinel-alpha architecture discussion and analysis notes. ".repeat(40);
    for idx in 1..=2 {
        mock.push(MockReply::Text(format!("e1-reply-{idx}: {big_block}")));
        send_msg(&mut c, &sid, &format!("e1-turn-{idx}: {big_block}"))?;
        wait_idle(&mut c, &sid)?;
        if idx == 1 {
            let mut body = mock
                .captured_since(0)
                .into_iter()
                .next()
                .ok_or("epoch1 request")?;
            let system = body["messages"][0]["content"].as_str().ok_or("system")?;
            assert_eq!(system.len(), 69 + 2 + 175);
            let rules = system.len().div_ceil(4) as u64;
            let bytes = body.to_string().len();
            body.as_object_mut()
                .and_then(|m| m.remove("tools"))
                .ok_or("tools")?;
            let tool_bytes = bytes - body.to_string().len();
            assert_eq!(tool_bytes, 2654 + 100);
            let tools = tool_bytes.div_ceil(4) as u64;
            assert_eq!((rules, tools), (62, 689));
            assert_eq!(body["max_tokens"], 2048);
            let R::SessionLoaded { snapshot } = send_query(
                &mut c,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq: None,
                    limit: Some(0),
                },
            )?
            else {
                return Err("session usage".into());
            };
            let usage = snapshot.context_usage.ok_or("context")?;
            let parts = usage.breakdown.ok_or("segments")?;
            assert_eq!(parts.system_rules.get(), rules + tools);
            assert_eq!(parts.output_reserve.get(), 2048);
            assert_eq!((parts.mcp_schemas.get(), parts.memory.get()), (0, 0));
            let budget = usage.working_budget_tokens.ok_or("budget")?.get();
            assert_eq!(budget, 4893);
            let available = budget - parts.system_rules.get() - parts.output_reserve.get();
            assert_eq!(available, 2094);
            assert_eq!(available, 4893 - 62 - 689 - 2048);
        }
    }

    // Rotate to Epoch 2 (`MemoryOnly` -> clean conversation segment, no old summary carried).
    let A::ContextEpochRotated {
        divider_seq,
        tokens_before,
        tokens_after,
        ..
    } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("RotateContextEpoch failed".into());
    };
    assert!(tokens_after.is_some());
    if let (Some(tb), Some(ta)) = (tokens_before, tokens_after) {
        assert!(
            ta.get() <= tb.get(),
            "tokens_after {ta:?} must not exceed tokens_before {tb:?}"
        );
    }

    // Send a turn in Epoch 2: must NOT hit ContextOverflow, must NOT trigger Epoch 2 compaction,
    // and must NOT leak `old-epoch-sentinel-alpha` into either Direct HTTP or HandoffSession history!
    let before_e2 = mock.captured_len();
    mock.push(MockReply::Text("epoch2 clean reply".into()));
    send_msg(&mut c, &sid, "fresh epoch2 question about new work")?;
    wait_idle(&mut c, &sid)?;

    let e2_req = mock
        .captured_since(before_e2)
        .first()
        .cloned()
        .ok_or("missing epoch2 request")?;
    assert!(
        !e2_req.to_string().contains("old-epoch-sentinel-alpha"),
        "Epoch 2 prompt must have ZERO leakage of Epoch 1 sentinel"
    );

    // Verify Epoch 2 compaction_count stayed 0 and no context_summaries row advanced past divider_seq.
    let R::ContextEpochList { epochs, .. } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    let e2 = active_epoch_for(&epochs, &bot_id)?;
    assert_eq!(e2.epoch_no, 2);
    assert_eq!(
        e2.compaction_count, 0,
        "Epoch 2 must NOT spuriously auto-compact due to Epoch 1 history"
    );
    {
        let db = Connection::open(daemon.db_path())?;
        let post_div_summaries: i64 = db.query_row(
            "SELECT COUNT(*) FROM context_summaries WHERE session=?1 AND bot=?2 AND through_seq>?3",
            params![sid.as_str(), bot_id.as_str(), divider_seq.get() as i64],
            |r| r.get(0),
        )?;
        assert_eq!(post_div_summaries, 0);
    }

    // Also verify `HandoffSession` (which calls `context::history`) contains ZERO Epoch 1 sentinel!
    let A::SessionHandedOff { capsule, .. } = send_cmd(
        &mut c,
        C::HandoffSession {
            command_id: CommandId::new(fresh_id()),
            session_id: sid,
            focus_hint: None,
        },
    )?
    else {
        return Err("HandoffSession failed".into());
    };
    let cap_json = serde_json::to_string(&capsule)?;
    assert!(
        !cap_json.contains("old-epoch-sentinel-alpha"),
        "context::history via HandoffSession must not leak prior-epoch sentinel: {cap_json}"
    );

    Ok(())
}

// ===========================================================================
// R2 Red-Team 3: P0-3 — RotateContextEpoch & UndoEpochRotation command_id
// Idempotency (No Double Divider, No Double Epoch Bump, No Re-Dispatched Carry)
// ===========================================================================
#[test]
fn r2_redteam_3_rotate_and_undo_command_id_idempotency() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("R2 RT3 Idempotency".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // 1. RotateContextEpoch with fixed command_id + carry_over_prompt.
    let rot_cmd_id = CommandId::new(fresh_id());
    let rot_cmd = C::RotateContextEpoch {
        command_id: rot_cmd_id,
        session_id: sid.clone(),
        scope: EpochRotationScope::SingleBot {
            bot_id: bot_id.clone(),
        },
        inherit_mode: EpochInheritMode::MemoryOnly,
        focus_hint: Some("Idempotent phase".into()),
        trigger_source: EpochTriggerSource::ManualUi,
        carry_over_prompt: Some("carry-once-only-prompt".into()),
    };
    mock.push(MockReply::Text("carry-once-reply".into()));
    let ack1 = send_cmd(&mut c, rot_cmd.clone())?;
    wait_idle(&mut c, &sid)?;

    // Replay the EXACT same RotateContextEpoch command_id.
    let ack2 = send_cmd(&mut c, rot_cmd)?;
    wait_idle(&mut c, &sid)?;
    assert_eq!(
        ack1, ack2,
        "replayed RotateContextEpoch must return identical ack"
    );

    // Verify strictly 1 divider, epoch_no == 2, and strictly 1 carry_over_prompt user message.
    let R::SessionLoaded { snapshot } = send_query(
        &mut c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(50),
        },
    )?
    else {
        return Err("LoadSession failed".into());
    };
    let dividers = snapshot
        .entries
        .iter()
        .filter(|e| matches!(e.kind, TimelineEntryKind::ContextEpochDivider { .. }))
        .count();
    assert_eq!(
        dividers, 1,
        "idempotent replay must NEVER write a second divider"
    );
    let carry_msgs = snapshot
        .entries
        .iter()
        .filter(|e| matches!(&e.kind, TimelineEntryKind::UserMessage { text, .. } if text == "carry-once-only-prompt"))
        .count();
    assert_eq!(
        carry_msgs, 1,
        "idempotent replay must NEVER re-dispatch carry_over_prompt"
    );

    let R::ContextEpochList { epochs, .. } = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?
    else {
        return Err("ListContextEpochs failed".into());
    };
    assert_eq!(active_epoch_for(&epochs, &bot_id)?.epoch_no, 2);

    // 2. Rotate to Epoch 3 (no messages after), then Undo with fixed command_id twice.
    let A::ContextEpochRotated { rotation_id, .. } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot { bot_id },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("second rotate failed".into());
    };
    let undo_cmd = C::UndoEpochRotation {
        command_id: CommandId::new(fresh_id()),
        session_id: sid,
        rotation_id,
    };
    let undo1 = send_cmd(&mut c, undo_cmd.clone())?;
    let undo2 = send_cmd(&mut c, undo_cmd)?;
    assert_eq!(
        undo1, undo2,
        "replayed UndoEpochRotation must return cached ContextEpochReverted, not Stale"
    );

    Ok(())
}

// ===========================================================================
// R2 Red-Team 4: P1-1 — LoadSession Dynamic ContextEpochDivider.undo_state
// Projection (Available -> Reverted / UnavailableHasNewMessages) + tokens_after
// ===========================================================================
#[test]
fn r2_redteam_4_load_session_dynamic_undo_state_and_tokens_after() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("R2 RT4 Dynamic UndoState".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // 1. Rotate -> rot_a: LoadSession projects Available & tokens_after.is_some().
    let A::ContextEpochRotated {
        rotation_id: rot_a,
        divider_seq: div_a,
        ..
    } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: Some("Phase A".into()),
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("rotate A failed".into());
    };
    let raw_before_undo: String = {
        let db = Connection::open(daemon.db_path())?;
        db.query_row(
            "SELECT body FROM wire_timeline WHERE session=?1 AND seq=?2",
            params![sid.as_str(), div_a.get() as i64],
            |r| r.get(0),
        )?
    };

    let load_divider =
        |c: &mut Client, target_rot: &str| -> Test<(EpochUndoState, Option<SafeU64>)> {
            let R::SessionLoaded { snapshot } = send_query(
                c,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq: None,
                    limit: Some(50),
                },
            )?
            else {
                return Err("LoadSession failed".into());
            };
            snapshot
                .entries
                .into_iter()
                .find_map(|e| match e.kind {
                    TimelineEntryKind::ContextEpochDivider {
                        rotation_id,
                        undo_state,
                        tokens_after,
                        ..
                    } if rotation_id == target_rot => Some((undo_state, tokens_after)),
                    _ => None,
                })
                .ok_or_else(|| format!("missing divider {target_rot}").into())
        };

    let (st_a1, ta_a1) = load_divider(&mut c, rot_a.as_str())?;
    assert_eq!(st_a1, EpochUndoState::Available);
    assert!(
        ta_a1.is_some(),
        "ContextEpochDivider must populate tokens_after"
    );

    // 2. Undo rot_a -> LoadSession projects Reverted while raw wire_timeline row stays byte-identical!
    send_cmd(
        &mut c,
        C::UndoEpochRotation {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            rotation_id: rot_a.clone(),
        },
    )?;
    let (st_a2, _) = load_divider(&mut c, rot_a.as_str())?;
    assert_eq!(st_a2, EpochUndoState::Reverted);
    let raw_after_undo: String = {
        let db = Connection::open(daemon.db_path())?;
        db.query_row(
            "SELECT body FROM wire_timeline WHERE session=?1 AND seq=?2",
            params![sid.as_str(), div_a.get() as i64],
            |r| r.get(0),
        )?
    };
    assert_eq!(
        raw_before_undo, raw_after_undo,
        "wire_timeline must stay strictly append-only (0 UPDATE)"
    );

    // 3. Rotate -> rot_b, then send a message -> LoadSession projects UnavailableHasNewMessages.
    let A::ContextEpochRotated {
        rotation_id: rot_b, ..
    } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot { bot_id },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("rotate B failed".into());
    };
    mock.push(MockReply::Text("reply after rot_b".into()));
    send_msg(&mut c, &sid, "new message locks rot_b")?;
    wait_idle(&mut c, &sid)?;

    let (st_b, ta_b) = load_divider(&mut c, rot_b.as_str())?;
    assert_eq!(st_b, EpochUndoState::UnavailableHasNewMessages);
    assert!(ta_b.is_some());

    Ok(())
}

// ===========================================================================
// R2 Red-Team 5: P1-2 & P1-3 — Archived Session Write Reject (All 4 Commands),
// Virtual Epoch 1 SnoozeReminder, ListContextEpochs <= 48 KiB Cap, and
// Unbound Direct HTTP read_file / run_shell Denied
// ===========================================================================
#[test]
fn r2_redteam_5_archived_reject_virtual_snooze_48kib_cap_and_unbound_tool_deny() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("R2 RT5 Guards".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;

    // 5A. Virtual Epoch 1 SnoozeReminder with random unmaterialized UUID writes snoozed_until_compaction = 1.
    send_cmd(
        &mut c,
        C::ManageContextEpoch {
            session_id: sid.clone(),
            context_epoch_id: UuidV7::new(fresh_id()),
            action: EpochManageAction::SnoozeReminder,
        },
    )?;
    {
        let db = Connection::open(daemon.db_path())?;
        let snoozed: Option<i64> = db.query_row(
            "SELECT snoozed_until_compaction FROM session_epoch_state WHERE session_id=?1",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            snoozed,
            Some(1),
            "virtual Epoch 1 SnoozeReminder must set 0 + 1 = 1"
        );
    }

    // 5B. Unbound Direct HTTP read_file & run_shell must be Denied (fail-closed) while hex_session_rotate works.
    mock.push(MockReply::ToolCall {
        call_id: "call-read-deny".into(),
        name: "read_file".into(),
        args: json!({"path": "/etc/hosts"}),
    });
    mock.push(MockReply::ToolCall {
        call_id: "call-shell-deny".into(),
        name: "run_shell".into(),
        args: json!({"command": "echo should_never_run"}),
    });
    mock.push(MockReply::Text("both workspace tools denied".into()));
    let before_unbound = mock.captured_len();
    send_msg(&mut c, &sid, "try unbound workspace tools")?;
    wait_idle(&mut c, &sid)?;
    let unbound_reqs = mock.captured_since(before_unbound);
    let combined = serde_json::to_string(&unbound_reqs)?;
    assert!(
        !combined.contains("127.0.0.1\tlocalhost") && !combined.contains("should_never_run"),
        "unbound Direct HTTP must NEVER execute read_file or run_shell"
    );

    // 5C. Rotate once (creates real capsule_id & rotation_id), seed 180 sealed rows -> ListContextEpochs <= 48 KiB.
    let A::ContextEpochRotated {
        rotation_id,
        active_epochs,
        ..
    } = send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot {
                bot_id: bot_id.clone(),
            },
            inherit_mode: EpochInheritMode::HandoffCapsule,
            focus_hint: Some("Keep active".into()),
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?
    else {
        return Err("rotate failed".into());
    };
    let active_e = active_epoch_for(&active_epochs, &bot_id)?;
    let active_cid = active_e.context_epoch_id.clone();
    let cap_id = active_e.capsule_id.clone().ok_or("missing capsule_id")?;

    {
        let db = Connection::open(daemon.db_path())?;
        let long_title = "Archived historical segment description ".repeat(3);
        for idx in 10..190u32 {
            db.execute(
                "INSERT INTO bot_context_epochs(context_epoch_id,session_id,bot_id,epoch_no,boundary_seq,inherit_mode,inject_memory,status,title,archived_in_ui,compaction_count,created_at_ms)
                 VALUES(?1,?2,?3,?4,0,'memory_only',1,'sealed',?5,0,0,?6)",
                params![fresh_id(), sid.as_str(), bot_id.as_str(), idx, long_title, i64::from(idx)],
            )?;
        }
    }
    let resp = send_query(
        &mut c,
        Q::ListContextEpochs {
            session_id: sid.clone(),
            include_archived: true,
        },
    )?;
    let resp_bytes = serde_json::to_vec(&resp)?.len();
    assert!(
        resp_bytes <= MAX_EPOCH_RESPONSE_PAYLOAD_BYTES,
        "ListContextEpochs payload {resp_bytes} exceeded 48 KiB hard cap {MAX_EPOCH_RESPONSE_PAYLOAD_BYTES}"
    );
    let R::ContextEpochList { epochs, .. } = resp else {
        return Err("expected ContextEpochList".into());
    };
    assert!(
        epochs
            .first()
            .is_some_and(|e| e.context_epoch_id == active_cid),
        "active epoch must be prioritized first before historical trimming"
    );
    assert!(
        epochs.len() < 180,
        "oversized history should be trimmed within 48 KiB"
    );

    // 5D. Archive the session -> ALL 4 write commands (plus Rotate) MUST fail closed!
    send_cmd(
        &mut c,
        C::UpdateSessionMeta {
            session_id: sid.clone(),
            title: None,
            pinned: None,
            archived: Some(true),
        },
    )?;
    let _ = send_cmd_expect_err(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            scope: EpochRotationScope::SingleBot { bot_id },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?;
    let _ = send_cmd_expect_err(
        &mut c,
        C::UndoEpochRotation {
            command_id: CommandId::new(fresh_id()),
            session_id: sid.clone(),
            rotation_id,
        },
    )?;
    let _ = send_cmd_expect_err(
        &mut c,
        C::UpdateEpochCapsule {
            session_id: sid.clone(),
            capsule_id: cap_id,
            expected_revision: SafeU64::from_u32(1),
            digest: EpochCapsuleDigest::default(),
        },
    )?;
    let _ = send_cmd_expect_err(
        &mut c,
        C::SetEpochPolicy {
            session_id: Some(sid.clone()),
            policy: EpochRotationPolicy::default(),
        },
    )?;
    let _ = send_cmd_expect_err(
        &mut c,
        C::ManageContextEpoch {
            session_id: sid,
            context_epoch_id: active_cid,
            action: EpochManageAction::Rename {
                title: "Blocked rename".into(),
            },
        },
    )?;

    Ok(())
}

// ===========================================================================
// R3 Regression: HandoffSession Child Keeps through_seq == 0 Summary in
// Virtual Epoch 1 (`boundary_seq == 0`) & Isolates It in Epoch 2 (`> 0`)
// ===========================================================================
#[test]
fn r3_handoff_child_keeps_through_zero_in_epoch1_and_isolates_in_epoch2() -> Test {
    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;

    let A::SessionCreated { session: parent } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("R3 Handoff Parent".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let parent_sid = parent.session_id;

    // Seed parent conversation with distinctive handoff marker and hand off into child session.
    mock.push(MockReply::Text(
        "emerald harbor report confirmed in summary".into(),
    ));
    send_msg(
        &mut c,
        &parent_sid,
        "preserve emerald harbor report in handoff",
    )?;
    wait_idle(&mut c, &parent_sid)?;

    let A::SessionHandedOff { summary: child, .. } = send_cmd(
        &mut c,
        C::HandoffSession {
            command_id: CommandId::new(fresh_id()),
            session_id: parent_sid,
            focus_hint: Some("Continue emerald harbor report work".into()),
        },
    )?
    else {
        return Err("HandoffSession failed".into());
    };
    let child_sid = child.session_id;

    // Verify child has `context_summaries.through_seq == 0`.
    {
        let db = Connection::open(daemon.db_path())?;
        let tseq: i64 = db.query_row(
            "SELECT through_seq FROM context_summaries WHERE session=?1 AND bot=?2",
            params![child_sid.as_str(), bot_id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(
            tseq, 0,
            "HandoffSession child stores parent summary at through_seq == 0"
        );
    }

    // Turn 1 in child Epoch 1 (`boundary_seq == 0`): parent handoff summary MUST be visible!
    let before_e1 = mock.captured_len();
    mock.push(MockReply::Text("child epoch1 ok".into()));
    send_msg(&mut c, &child_sid, "first turn in handoff child")?;
    wait_idle(&mut c, &child_sid)?;
    let e1_req = mock
        .captured_since(before_e1)
        .first()
        .cloned()
        .ok_or("missing child e1 request")?;
    assert!(
        e1_req.to_string().contains("emerald harbor report"),
        "HandoffSession child Epoch 1 must retain through_seq==0 parent summary: {e1_req}"
    );

    // Rotate child to Epoch 2 (`MemoryOnly`, `boundary_seq > 0`): old summary MUST be masked!
    send_cmd(
        &mut c,
        C::RotateContextEpoch {
            command_id: CommandId::new(fresh_id()),
            session_id: child_sid.clone(),
            scope: EpochRotationScope::SingleBot { bot_id },
            inherit_mode: EpochInheritMode::MemoryOnly,
            focus_hint: None,
            trigger_source: EpochTriggerSource::ManualUi,
            carry_over_prompt: None,
        },
    )?;
    let before_e2 = mock.captured_len();
    mock.push(MockReply::Text("child epoch2 clean".into()));
    send_msg(&mut c, &child_sid, "first turn in child epoch2")?;
    wait_idle(&mut c, &child_sid)?;
    let e2_req = mock
        .captured_since(before_e2)
        .first()
        .cloned()
        .ok_or("missing child e2 request")?;
    let e2_str = e2_req.to_string();
    assert!(
        !e2_str.contains("emerald harbor report"),
        "child Epoch 2 must completely isolate through_seq==0 prior summary: {e2_str}"
    );
    assert!(
        !e2_str.contains(r#"{"goal":"","outcome":"","focus":""}"#),
        "child Epoch 2 must not emit empty Digest JSON"
    );

    Ok(())
}

// ===========================================================================
// D57 P0 Regression: SessionControlLauncherGuard Trust-Root Placement,
// Native `hex-daemon --ade-mcp-stdio` Bridge, Concurrent Drop Isolation,
// Spaces in Home/Socket Paths, and Symlink / Mode Fail-Closed Guards
// ===========================================================================
#[test]
fn d57_p0_session_control_launcher_trust_bridge_concurrency_and_fail_closed() -> Test {
    use hex_daemon::{
        Error,
        mcp::{SessionControlLauncherGuard, is_verified_session_control_launcher},
    };
    use std::os::unix::{fs::symlink, net::UnixListener};
    use std::process::{Command, Stdio};

    let mock = MockOpenAiServer::start()?;
    let be_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::start(json!([mock.route_json(be_id.as_str())?]))?;
    let mut c = daemon.client()?;
    let bot_id = configure_default_bot(&mut c, &be_id)?;
    let A::SessionCreated { session } = send_cmd(
        &mut c,
        C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: WorkspaceScope::Unbound,
            title: Some("D57 Launcher Trust & Bridge".into()),
            is_instant: false,
        },
    )?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id;
    drop(c);
    let (_tmp_guard, data_root) = daemon.shutdown_keep_tmp()?;
    let store = Store::open(&data_root.join("run"))?;

    let tmp_root = tempfile::Builder::new()
        .prefix("d57-")
        .tempdir_in("/private/tmp")?;
    let base = tmp_root.path().canonicalize()?;
    let home_spaces = private_dir(&base, "home with spaces")?;
    let bin_dir = home_spaces.join(".local/bin");

    // 1. Start two concurrent guards in the same `<home with spaces>/.local/bin`
    //    (auto-creating missing `.local` and `.local/bin` with 0o700).
    let guard_a = SessionControlLauncherGuard::start(
        store.clone(),
        sid.clone(),
        Some(bot_id.clone()),
        &home_spaces,
    )?;
    let guard_b = SessionControlLauncherGuard::start(
        store.clone(),
        sid.clone(),
        Some(bot_id.clone()),
        &home_spaces,
    )?;

    let (path_a, digest_a) = guard_a.binding_pair();
    let (path_b, digest_b) = guard_b.binding_pair();
    assert_ne!(path_a, path_b, "concurrent guards must get distinct dirs");

    for (path, digest) in [(&path_a, digest_a), (&path_b, digest_b)] {
        assert!(
            path.starts_with(&bin_dir),
            "launcher must live under <home>/.local/bin, got: {}",
            path.display()
        );
        assert_eq!(
            path.file_name().and_then(|n| n.to_str()),
            Some("session-mcp")
        );
        let dir_name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .ok_or("missing launcher parent dir")?;
        assert!(
            dir_name.starts_with(".hx-sc-") && dir_name.len() == ".hx-sc-".len() + 32,
            "launcher dir must be .hx-sc-<32hex>, got: {dir_name}"
        );
        let body = fs::read_to_string(path)?;
        assert!(
            body.starts_with("#!/bin/sh\n"),
            "launcher must use #!/bin/sh shebang, got: {body}"
        );
        assert!(
            body.contains("--ade-mcp-stdio"),
            "launcher should resolve native hex-daemon --ade-mcp-stdio bridge, got: {body}"
        );
        assert!(
            is_verified_session_control_launcher(path, &digest),
            "launcher must be registered in verified_session_launchers"
        );
        // Directly exercises `hex_agent::live::native::trust::verify_path`.
        let verified = hex_agent::live::Installation::from_verified_path_with_home(
            "agy",
            home_spaces.clone(),
            path.clone(),
            digest,
            None,
        );
        assert!(
            verified.is_ok(),
            "launcher must pass hex_agent trust::verify_path, err: {:?}",
            verified.err()
        );
    }

    // 2. End-to-end stdio bridge round-trip by executing the real launcher script in
    //    `home with spaces` (clearing env so the wrapper script supplies socket + token).
    let mut child = Command::new(&path_a)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut stdin = child.stdin.take().ok_or("missing launcher stdin")?;
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}})
        )?;
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})
        )?;
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc":"2.0",
                "id":3,
                "method":"tools/call",
                "params":{
                    "name": TOOL_HEX_SESSION_ROTATE,
                    "arguments":{"inherit_mode":"handoff_capsule","reason":"d57 bridge test"}
                }
            })
        )?;
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc":"2.0",
                "id":4,
                "method":"tools/call",
                "params":{
                    "name":"browser_open",
                    "arguments":{"url":"http://127.0.0.1:8080"}
                }
            })
        )?;
        stdin.flush()?;
    }
    let out = child.wait_with_output()?;
    assert!(
        out.status.success(),
        "launcher bridge exited non-zero: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let resp_lines: Vec<Value> = String::from_utf8(out.stdout)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<_, _>>()?;
    assert_eq!(resp_lines.len(), 4, "expected 4 JSON-RPC responses");
    assert_eq!(resp_lines[0]["id"], 1);
    assert_eq!(
        resp_lines[0]["result"]["serverInfo"]["name"],
        "hexagon-ade-mcp"
    );
    let listed: Vec<&str> = resp_lines[1]["result"]["tools"]
        .as_array()
        .ok_or("tools array missing")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(listed, SESSION_CONTROL_MCP_TOOLS);
    assert_eq!(resp_lines[2]["result"]["isError"], false);
    assert!(
        resp_lines[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("confirm_suggested"),
        "expected hex_session_rotate confirm response, got: {}",
        resp_lines[2]
    );
    assert_eq!(resp_lines[3]["error"]["code"], -32003);

    // 3. Direct `CARGO_BIN_EXE_hex-daemon --ade-mcp-stdio` round-trip over a socket path
    //    containing spaces, plus fail-closed rejection of > 64 KiB stdin frames.
    let sock_space_dir = private_dir(&base, "sock with spaces")?;
    let sock_space_path = sock_space_dir.join("s");
    let space_server = Arc::new(AdeMcpServer::new_session_control(
        store.clone(),
        sid.clone(),
        Some(bot_id.clone()),
    )?);
    let space_token = space_server.auth_token().to_owned();
    let space_listener = UnixListener::bind(&sock_space_path)?;
    let srv_bg = Arc::clone(&space_server);
    let accept_h = thread::spawn(move || {
        if let Ok((stream, _)) = space_listener.accept()
            && let Ok(reader_stream) = stream.try_clone()
        {
            let _ = srv_bg.serve_stdio(BufReader::new(reader_stream), stream);
        }
    });
    let daemon_bin = env!("CARGO_BIN_EXE_hex-daemon");
    let mut direct_bridge = Command::new(daemon_bin)
        .arg("--ade-mcp-stdio")
        .env_clear()
        .env("HEX_ADE_MCP_SOCKET", &sock_space_path)
        .env("HEX_ADE_MCP_TOKEN", &space_token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut stdin = direct_bridge.stdin.take().ok_or("missing bridge stdin")?;
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":10,"method":"tools/list"})
        )?;
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc":"2.0",
                "id":11,
                "method":"tools/call",
                "params":{"name":"hex_proc_start","arguments":{"cmd":"id"}}
            })
        )?;
        stdin.flush()?;
    }
    let direct_out = direct_bridge.wait_with_output()?;
    let _ = accept_h.join();
    assert!(
        direct_out.status.success(),
        "direct --ade-mcp-stdio over space socket failed: stderr={}",
        String::from_utf8_lossy(&direct_out.stderr)
    );
    let direct_resps: Vec<Value> = String::from_utf8(direct_out.stdout)?
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<_, _>>()?;
    assert_eq!(direct_resps.len(), 2);
    assert_eq!(direct_resps[0]["id"], 10);
    assert_eq!(direct_resps[1]["error"]["code"], -32003);

    // Oversized > 64 KiB stdin frame must fail closed without OOM.
    let sock_over_path = sock_space_dir.join("o");
    let over_listener = UnixListener::bind(&sock_over_path)?;
    let over_h = thread::spawn(move || {
        let _ = over_listener.accept();
    });
    let mut over_bridge = Command::new(daemon_bin)
        .arg("--ade-mcp-stdio")
        .env_clear()
        .env("HEX_ADE_MCP_SOCKET", &sock_over_path)
        .env("HEX_ADE_MCP_TOKEN", &space_token)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    {
        let mut stdin = over_bridge.stdin.take().ok_or("missing over stdin")?;
        let oversized = "x".repeat(70 * 1024);
        let _ = writeln!(stdin, "{oversized}");
        let _ = stdin.flush();
    }
    let over_out = over_bridge.wait_with_output()?;
    let _ = over_h.join();
    assert!(
        !over_out.status.success(),
        "oversized >64 KiB bridge input must fail closed"
    );

    // 4. Independent Drop of concurrent guards leaves zero residual `.hx-sc-*` dirs
    //    and keeps `<home>/.local/bin` intact.
    drop(guard_a);
    assert!(
        !path_a.exists()
            && !path_a.parent().is_some_and(Path::exists)
            && !is_verified_session_control_launcher(&path_a, &digest_a),
        "dropped guard_a must remove its own launcher, dir, and registry entry"
    );
    assert!(
        path_b.exists() && is_verified_session_control_launcher(&path_b, &digest_b),
        "dropping guard_a must never disturb concurrent sibling guard_b"
    );
    drop(guard_b);
    assert!(
        !path_b.exists()
            && !path_b.parent().is_some_and(Path::exists)
            && !is_verified_session_control_launcher(&path_b, &digest_b),
        "dropped guard_b must remove its own launcher, dir, and registry entry"
    );
    assert!(
        bin_dir.is_dir(),
        "<home>/.local/bin must remain intact after guards drop"
    );
    let leftover: Vec<String> = fs::read_dir(&bin_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".hx-sc-"))
        .collect();
    assert!(
        leftover.is_empty(),
        "zero residual .hx-sc-* dirs may remain, found: {leftover:?}"
    );

    // 5. Fail-closed checks: symlinked or group/world-writable `.local/bin` / `direct_home`
    //    must return Err(Error::Denied).
    let real_target = private_dir(&base, "real_target")?;

    let home_sym_bin = private_dir(&base, "home_sym_bin")?;
    let local_sym_bin = private_dir(&home_sym_bin, ".local")?;
    symlink(&real_target, local_sym_bin.join("bin"))?;
    assert!(matches!(
        SessionControlLauncherGuard::start(
            store.clone(),
            sid.clone(),
            Some(bot_id.clone()),
            &home_sym_bin
        ),
        Err(Error::Denied)
    ));

    let home_sym_local = private_dir(&base, "home_sym_local")?;
    symlink(&real_target, home_sym_local.join(".local"))?;
    assert!(matches!(
        SessionControlLauncherGuard::start(
            store.clone(),
            sid.clone(),
            Some(bot_id.clone()),
            &home_sym_local
        ),
        Err(Error::Denied)
    ));

    let home_gwrite = private_dir(&base, "home_gwrite")?;
    private_dir(&home_gwrite, ".local")?;
    let gwrite_bin = private_dir(&home_gwrite, ".local/bin")?;
    fs::set_permissions(&gwrite_bin, fs::Permissions::from_mode(0o775))?;
    assert!(matches!(
        SessionControlLauncherGuard::start(
            store.clone(),
            sid.clone(),
            Some(bot_id.clone()),
            &home_gwrite
        ),
        Err(Error::Denied)
    ));

    let home_wwrite = private_dir(&base, "home_wwrite")?;
    private_dir(&home_wwrite, ".local")?;
    let wwrite_bin = private_dir(&home_wwrite, ".local/bin")?;
    fs::set_permissions(&wwrite_bin, fs::Permissions::from_mode(0o757))?;
    assert!(matches!(
        SessionControlLauncherGuard::start(
            store.clone(),
            sid.clone(),
            Some(bot_id.clone()),
            &home_wwrite
        ),
        Err(Error::Denied)
    ));

    let bad_home = private_dir(&base, "home_bad_mode")?;
    fs::set_permissions(&bad_home, fs::Permissions::from_mode(0o775))?;
    assert!(matches!(
        SessionControlLauncherGuard::start(store, sid, Some(bot_id), &bad_home),
        Err(Error::Denied)
    ));

    Ok(())
}
