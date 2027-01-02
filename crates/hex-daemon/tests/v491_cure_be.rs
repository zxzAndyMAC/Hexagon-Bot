#![forbid(unsafe_code)]
//! Public UDS, loopback model and native stdio fixtures. No proposed command is executed.
//! SEC2-08/09 and SEC3-07/08 stop at protocol keys, receipts and query results.
//! SEC2-10 covers protocol stability here. Workspace and UI gates run separately.
use hex_daemon::{
    auth::AppKey,
    transport::{Client, Request},
};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as R, *,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use uuid::Uuid;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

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
    let path = parent.join(name);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

// Avoid launching multiple cold daemons while a native fixture verifies its CLI.
static BOOT: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct LiveDaemon {
    child: Child,
    socket: PathBuf,
    v2_root: PathBuf,
}

impl Drop for LiveDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl LiveDaemon {
    fn boot(home: &Path, backend_id: &BackendId, listener: &TcpListener) -> Test<Self> {
        let v2_root = home.join(".hexagon/v2");
        let run = v2_root.join("run");
        fs::create_dir_all(&v2_root)?;
        fs::set_permissions(&v2_root, fs::Permissions::from_mode(0o700))?;
        let providers = json!([{
            "id": backend_id,
            "model": "demo-chat",
            "api": "chat",
            "address": listener.local_addr()?,
            "composer": true
        }]);
        let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&run)
            .arg("--loopback-v1")
            .env_clear()
            .env("HOME", home)
            .env("TMPDIR", std::env::temp_dir())
            .stdin(Stdio::piped())
            .spawn()?;
        {
            let mut input = child.stdin.take().ok_or("missing stdin")?;
            input.write_all(&[42; 32])?;
            input.write_all(&serde_json::to_vec(&providers)?)?;
        }
        Ok(Self {
            child,
            socket: run.join("daemon.sock"),
            v2_root,
        })
    }

    fn connect(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            match Client::connect(&self.socket, &AppKey::new([42; 32])) {
                Ok(client) => return Ok(client),
                Err(_) if Instant::now() < deadline => wait_ms(10),
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn shutdown(mut self) -> Test {
        let mut client = self.connect()?;
        let _ = client.request(&Request::Shutdown)?;
        let status = self.child.wait()?;
        assert!(status.success());
        Ok(())
    }
}

fn accept_http(listener: &TcpListener) -> Test<(TcpStream, String)> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut stream = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < deadline => wait_ms(5),
            Err(err) => return Err(err.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") && header.len() < 16384 {
        let mut b = [0_u8; 1];
        stream.read_exact(&mut b)?;
        header.push(b[0]);
    }
    Ok((stream, String::from_utf8(header)?))
}

fn accept_http_json(listener: &TcpListener) -> Test<(TcpStream, Value)> {
    let (mut stream, header) = accept_http(listener)?;
    let content_len = header
        .to_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .ok_or("missing content-length")?
        .trim()
        .parse::<usize>()?;
    let mut body = vec![0_u8; content_len];
    stream.read_exact(&mut body)?;
    let json_val: Value = serde_json::from_slice(&body)?;
    Ok((stream, json_val))
}

fn send_sse_tool_call(
    stream: &mut TcpStream,
    call_id: &str,
    name: &str,
    args: &Value,
    prompt_toks: u64,
) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":10}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn send_sse_text(stream: &mut TcpStream, text: &str, prompt_toks: u64) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": { "content": text }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":6}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn wait_idle(c: &mut Client, session_id: &SessionId) -> Test {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = c.ping(query_frame(Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        }))?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for idle session".into());
        }
        wait_ms(15);
    }
}

fn send_msg(c: &mut Client, session_id: &SessionId, text: &str) -> Test<TurnId> {
    send_to(c, session_id, text, Vec::new())
}
fn send_to(
    c: &mut Client,
    session_id: &SessionId,
    text: &str,
    mentions: Vec<BotId>,
) -> Test<TurnId> {
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            mut dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: text.into(),
        attachments: vec![],
        mentions,
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage failed".into());
    };
    Ok(dispatched_turn_ids.remove(0))
}

fn tool_names(req_body: &Value) -> Vec<String> {
    req_body["tools"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn last_tool_result(req_body: &Value) -> String {
    req_body["messages"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .rev()
                .find(|m| m["role"] == "tool")
                .and_then(|m| m["content"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_default()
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

struct Team {
    daemon: LiveDaemon,
    c: Client,
    peer: TcpListener,
    bots: Vec<BotId>,
    group: GroupId,
    sid: SessionId,
    _tmp: tempfile::TempDir,
}

impl Team {
    fn new() -> Test<Self> {
        let tmp = tempfile::tempdir_in("/private/tmp")?;
        let home = private_dir(tmp.path(), "home")?;
        let repo = private_dir(tmp.path(), "repo")?;
        let peer = TcpListener::bind("127.0.0.1:0")?;
        let backend = BackendId::new(fresh_id());
        let boot = BOOT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let daemon = LiveDaemon::boot(&home, &backend, &peer)?;
        let mut c = daemon.connect()?;
        drop(boot);
        let R::BotList { bots } = query(&mut c, Q::ListBots)? else {
            return Err("bots".into());
        };
        let lead = &bots[0];
        command(
            &mut c,
            C::UpsertFallbackChain {
                chain_id: Some(lead.fallback_chain_id.clone()),
                name: "Team".into(),
                shared: true,
                slots: vec![FallbackSlot {
                    backend_id: backend.clone(),
                    model_id: "demo-chat".into(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                }],
            },
        )?;
        let mut bots = vec![lead.bot_id.clone()];
        for role in ["Research", "Build", "Inspect", "Review"] {
            let A::BotSaved { bot } = command(
                &mut c,
                C::UpsertBot {
                    bot_id: None,
                    display_name: role.into(),
                    color_token: "teal".into(),
                    soul_markdown: format!("{role} thoroughly"),
                    fallback_chain_id: lead.fallback_chain_id.clone(),
                    tool_permissions: ToolPermissionProfile::ReadOnly,
                    default_workspace_id: None,
                    capability_overrides: None,
                    look_around: None,
                },
            )?
            else {
                return Err("specialist".into());
            };
            bots.push(bot.bot_id);
        }
        let A::GroupSaved { group } = command(
            &mut c,
            C::UpsertGroup {
                group_id: None,
                display_name: "Design".into(),
                color_token: "indigo".into(),
                member_bot_ids: bots.clone(),
                policy: GroupPolicy {
                    routing_mode: GroupRoutingMode::LeadBot {
                        lead_bot_id: bots[0].clone(),
                    },
                    max_bot_hops: 2,
                },
            },
        )?
        else {
            return Err("group".into());
        };
        let workspace = bind_workspace(&mut c, &repo)?;
        let A::SessionCreated { session } = command(
            &mut c,
            C::CreateSession {
                target: SessionTarget::GroupChat {
                    group_id: group.group_id.clone(),
                },
                workspace,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        Ok(Self {
            daemon,
            c,
            peer,
            bots,
            group: group.group_id,
            sid: session.session_id,
            _tmp: tmp,
        })
    }

    fn start(&mut self) -> Test<TcpStream> {
        send_msg(
            &mut self.c,
            &self.sid,
            "Assign independent work and verify results",
        )?;
        let (io, body) = accept_http_json(&self.peer)?;
        let names = tool_names(&body);
        let mut groups: Vec<_> = names
            .iter()
            .filter(|n| n.starts_with("group_"))
            .map(String::as_str)
            .collect();
        groups.sort();
        assert_eq!(
            groups,
            [
                "group_create_task",
                "group_delegate_bot",
                "group_list_members",
                "group_list_tasks",
                "group_update_task"
            ]
        );
        let prompt = body["messages"].to_string();
        assert!(
            self.bots.iter().all(|id| prompt.contains(id.as_str()))
                && prompt.contains("Research thoroughly"),
            "{prompt}"
        );
        Ok(io)
    }

    fn create(&self, mut io: TcpStream, n: usize) -> Test<(TcpStream, Value)> {
        send_sse_tool_call(
            &mut io,
            &format!("call{n}"),
            "group_create_task",
            &json!({
                "title":format!("Job {n}"),"done_means":"Evidence supplied","owner_bot_id":self.bots[n],
                "instruction":format!("Perform step {n}"),"delegate":true
            }),
            60,
        )?;
        let (io, body) = accept_http_json(&self.peer)?;
        let result = last_tool_result(&body);
        assert!(result.contains("task_id"), "{result}");
        Ok((io, serde_json::from_str(&result)?))
    }

    fn tasks(&mut self) -> Test<Vec<GroupTask>> {
        let R::GroupTaskList {
            tasks, total_count, ..
        } = query(
            &mut self.c,
            Q::ListGroupTasks {
                group_id: None,
                session_id: Some(self.sid.clone()),
                include_closed: true,
                limit: None,
                offset: None,
            },
        )?
        else {
            return Err("tasks".into());
        };
        assert_eq!(tasks.len() as u64, total_count.get());
        Ok(tasks)
    }
}

fn queue(c: &mut Client) -> Test<Vec<RecoveryCheckpointSummary>> {
    let R::RecoveryCheckpointList { queue } = query(
        c,
        Q::ListRecoveryCheckpoints {
            include_terminal: false,
        },
    )?
    else {
        return Err("queue".into());
    };
    assert_eq!(
        queue.entries.len(),
        queue.human_review_required_count as usize
    );
    Ok(queue.entries)
}

fn inbox(c: &mut Client) -> Test<Vec<RecoveryCheckpointSummary>> {
    let R::NeedsYouList { entries } = query(
        c,
        Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )?
    else {
        return Err("inbox".into());
    };
    Ok(entries
        .into_iter()
        .filter_map(|item| match item.detail {
            NeedsYouDetail::RecoveryCheckpoint { entry } => Some(entry),
            _ => None,
        })
        .collect())
}

fn placeholder(db: &Connection, turn: Uuid, kind: &str) -> rusqlite::Result<Uuid> {
    let id = Uuid::now_v7();
    let (session, attempt): (Uuid, Uuid) = db.query_row(
        "SELECT session_id,a.id FROM turns t JOIN attempts a ON a.turn_id=t.id
         WHERE t.id=? AND a.fenced=0",
        [turn],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let seq: i64 = db.query_row(
        "INSERT INTO canonical_events SELECT ?,?,coalesce(max(seq),0)+1,?,?,'' FROM
         canonical_events WHERE session_id=? RETURNING seq",
        rusqlite::params![Uuid::now_v7(), session, attempt, kind, session],
        |r| r.get(0),
    )?;
    db.execute(
        "INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload)
                VALUES(?,?,?,?,'external','')",
        [id, id, turn, attempt],
    )?;
    db.execute(
        "INSERT INTO command_receipts VALUES(?,?,?)",
        rusqlite::params![id, session, seq],
    )?;
    db.execute(
        "INSERT INTO outbox_effects VALUES(?,?)",
        rusqlite::params![id, kind],
    )?;
    Ok(id)
}

#[test]
fn inv_v49_sec3_02_restart_cancels_only_orphan_commands() -> Test {
    use hex_daemon::{
        ids,
        store::{Store, Target},
        upgrade::RecoveryStatus,
    };
    let root = tempfile::tempdir()?;
    let db = Store::open(root.path())?;
    let bot = db.bot(&[ids::BackendId::fresh()])?;
    let fence = db.begin(db.session(Target::Direct(bot), None)?, bot)?;
    let action = ids::ActionId::fresh();
    db.intent(fence, action)?;
    let pause = ids::ActionId::fresh();
    let markers = db.actor().write(move |db| {
        let mut keys = vec![];
        for kind in ["live_start", "live_switch", "live_cancel"] {
            keys.push(ids::ActionId::try_from(placeholder(
                db,
                fence.turn.into(),
                kind,
            )?)?);
        }
        db.execute(
            "INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload)
                    VALUES(?,?,?,?,'external','upgrade_restart_pause')",
            rusqlite::params![Uuid::now_v7(), pause, fence.turn, fence.attempt],
        )?;
        Ok(keys)
    })?;
    drop(db);
    let db = Store::open(root.path())?;
    for key in markers {
        assert_eq!(db.recovery(fence, key)?, (RecoveryStatus::Cancelled, 0));
    }
    for key in [action, pause] {
        assert_eq!(db.recovery(fence, key)?, (RecoveryStatus::Review, 0));
    }
    Ok(())
}

// SEC3-07/08 consume these exact keys and a fresh list after settlement in the UI.
#[test]
fn inv_v49_sec3_01_06_07_08_internal_commands_never_mask_real_effects() -> Test {
    assert_eq!(PROTOCOL_VERSION, 1);
    let mut team = Team::new()?;
    let mut io = team.start()?;
    let db = Connection::open(team.daemon.v2_root.join("db/main.sqlite"))?;
    let turn: Uuid = db.query_row("SELECT id FROM turns WHERE status='live'", [], |r| r.get(0))?;
    for kind in ["live_start", "live_switch", "live_cancel"] {
        placeholder(&db, turn, kind)?;
    }
    assert!(queue(&mut team.c)?.is_empty());
    assert!(inbox(&mut team.c)?.is_empty());
    let id = Uuid::now_v7();
    db.execute(
        "INSERT INTO effects SELECT ?,turn_id,id,?,'OutcomeUnknown',NULL
                FROM attempts WHERE turn_id=? AND fenced=0",
        [id, id, turn],
    )?;
    db.execute("INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state)
                SELECT id,action_key,turn_id,attempt_id,'external','','review' FROM effects WHERE id=?", [id])?;
    let rows = queue(&mut team.c)?;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].has_unknown_external_write);
    assert_eq!(
        rows[0].summary,
        "Live external write requires reconciliation"
    );
    assert_eq!(inbox(&mut team.c)?, rows);
    db.execute(
        "UPDATE resume_checkpoints SET state='completed' WHERE command=?",
        [id],
    )?;
    db.execute(
        "UPDATE effects SET status='Committed',digest=zeroblob(32) WHERE id=?",
        [id],
    )?;
    send_sse_text(&mut io, "Done", 80)?;
    wait_idle(&mut team.c, &team.sid)?;
    assert!(queue(&mut team.c)?.is_empty());
    db.execute(
        "INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state)
                SELECT ?,?,turn_id,id,'external','upgrade_restart_pause','review'
                FROM attempts WHERE turn_id=?",
        [Uuid::now_v7(), Uuid::now_v7(), turn],
    )?;
    let rows = queue(&mut team.c)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].summary, "External write requires reconciliation");
    team.daemon.shutdown()
}

fn tool(peer: &TcpListener, io: &mut TcpStream, name: &str, args: Value) -> Test<String> {
    send_sse_tool_call(io, &fresh_id(), name, &args, 70)?;
    let (next, body) = accept_http_json(peer)?;
    *io = next;
    Ok(last_tool_result(&body))
}

#[test]
fn inv_v49_sec2_05_07_sec3_01_four_way_join_and_redispatch_preserve_ids() -> Test {
    let mut team = Team::new()?;
    let mut lead = team.start()?;
    let mut ids = vec![];
    for i in 1..=4 {
        let (next, task) = team.create(lead, i)?;
        ids.push(task["task_id"].clone());
        lead = next;
    }
    send_sse_text(&mut lead, "Assigned", 60)?;
    let mut workers = Vec::new();
    for _ in 0..4 {
        workers.push(accept_http_json(&team.peer)?);
    }
    assert_eq!(team.tasks()?.len(), 4);
    assert!(queue(&mut team.c)?.is_empty() && inbox(&mut team.c)?.is_empty());
    for (mut worker, body) in workers {
        if body["messages"].to_string().contains("Perform step 1") {
            send_sse_text(&mut worker, "Verified result", 70)?;
        } else {
            worker.write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )?;
        }
    }
    let (mut lead, body) = accept_http_json(&team.peer)?;
    let messages = body["messages"].to_string();
    assert!(messages.contains("group_delegate_bot") && messages.contains("waiting"));
    let tasks = team.tasks()?;
    assert_eq!(
        tasks
            .iter()
            .filter(|t| t.status == GroupTaskStatus::Waiting)
            .count(),
        3
    );
    for task in &tasks {
        assert!(messages.contains(task.task_id.as_str()));
        let close = json!({"task_id":task.task_id,"rev":task.rev,"status":"done"});
        let result = tool(&team.peer, &mut lead, "group_update_task", close)?;
        if task.status == GroupTaskStatus::Waiting {
            assert!(!result.contains("\"status\":\"done\""));
            let args = json!({"task_id":task.task_id,"target_bot_id":task.owner_bot_id,
                              "instruction":"Retry this assignment","rev":task.rev});
            let reply = tool(&team.peer, &mut lead, "group_delegate_bot", args)?;
            assert_eq!(serde_json::from_str::<Value>(&reply)?["delegated"], true);
        } else {
            assert_eq!(serde_json::from_str::<Value>(&result)?["status"], "done");
        }
    }
    send_sse_text(&mut lead, "Retrying", 80)?;
    let mut peers = Vec::new();
    for _ in 0..3 {
        peers.push(accept_http_json(&team.peer)?.0);
    }
    let tasks = team.tasks()?;
    assert_eq!(tasks.len(), 4);
    assert!(tasks.iter().all(|t| ids.contains(&json!(t.task_id))));
    assert_eq!(
        tasks
            .iter()
            .filter(|t| t.status == GroupTaskStatus::InProgress)
            .count(),
        3
    );
    for mut worker in peers {
        send_sse_text(&mut worker, "Verified", 90)?;
    }
    let (mut lead, _) = accept_http_json(&team.peer)?;
    send_sse_text(&mut lead, "Done", 90)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}

fn mcp_update_error(team: &mut Team, args: Value) -> Test<String> {
    use std::{
        io::{BufRead, BufReader},
        os::unix::net::UnixStream,
    };
    let hex_daemon::transport::Reply::AdeMcpEndpoint {
        socket_path,
        auth_token,
    } = team
        .c
        .request(&Request::EnsureAdeMcpSession(team.sid.clone()))?
    else {
        return Err("endpoint".into());
    };
    let mut sock = UnixStream::connect(socket_path)?;
    sock.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(
        sock,
        "{}",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "auth_token":auth_token,"name":"group_update_task","arguments":args}})
    )?;
    let mut line = String::new();
    BufReader::new(sock).read_line(&mut line)?;
    let result: Value = serde_json::from_str(&line)?;
    assert_eq!(result["error"]["code"], -32003);
    Ok(line)
}

#[test]
fn inv_v49_sec2_05_06_08_sec2b_01_specialist_may_comment_but_cannot_close() -> Test {
    let mut team = Team::new()?;
    let io = team.start()?;
    let (mut lead, _) = team.create(io, 1)?;
    send_sse_text(&mut lead, "Assigned", 60)?;
    let (mut worker, _) = accept_http_json(&team.peer)?;
    let task = team.tasks()?.pop().ok_or("task")?;
    let request = json!({"task_id":task.task_id,"rev":task.rev,"status":"done"});
    let line = mcp_update_error(&mut team, request)?;
    assert!(
        line.contains("comment") && line.contains("coordinator"),
        "{line}"
    );
    assert!(!line.contains("The current permissions do not allow this operation."));
    assert_eq!(team.tasks()?[0].rev, task.rev);
    let comment = json!({"task_id":task.task_id,"rev":task.rev,"comment":"Verified"});
    let result = tool(&team.peer, &mut worker, "group_update_task", comment)?;
    assert_eq!(
        serde_json::from_str::<Value>(&result)?["rev"],
        task.rev.get() + 1
    );
    send_sse_text(&mut worker, "Done", 80)?;
    let (mut lead, _) = accept_http_json(&team.peer)?;
    let latest = team.tasks()?.pop().ok_or("updated task")?;
    let update = json!({"task_id":latest.task_id, "rev":latest.rev, "status":"done"});
    let reply = tool(&team.peer, &mut lead, "group_update_task", update)?;
    assert_eq!(serde_json::from_str::<Value>(&reply)?["status"], "done");
    send_sse_text(&mut lead, "Received", 90)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}

use hex_daemon::transport::{HostServices, serve_host};
use std::thread;
static PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[track_caller]
fn until<T>(mut read: impl FnMut() -> Test<Option<T>>) -> Test<T> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(value) = read()? {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "native fixture timed out at {}",
                std::panic::Location::caller()
            )
            .into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}

fn attest(
    ctl: &mut Client,
    kind: &str,
    target: &str,
    rev: String,
    resource: [u8; 32],
    decision: &impl serde::Serialize,
) -> Test<ApprovalReceiptId> {
    use hex_daemon::transport::Reply;
    let Reply::ApprovalAttested(grant) = ctl.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: target.into(),
        expected_rev_or_pin: rev,
        resource_digest: resource,
        decision_digest: digest(decision)?,
    })?
    else {
        return Err("attestation".into());
    };
    Ok(ApprovalReceiptId::new(grant.to_string()))
}

fn configure_mode(
    c: &mut Client,
    ctl: &mut Client,
    sid: &SessionId,
    tier: AutonomyTier,
    mode: SessionPermissionMode,
) -> Test {
    let R::AppSettings { settings } = query(c, Q::GetAppSettings)? else {
        return Err("settings".into());
    };
    if settings.default_autonomy_tier != tier {
        let patch = AppSettingsPatch {
            default_autonomy_tier: Some(tier),
            ..Default::default()
        };
        let d = digest(&settings)?;
        let k = "UpdateAppSettings";
        let pin = hex_core::ContentDigest::from_bytes(d).to_hex();
        let grant = attest(ctl, k, "global_app_settings", pin, d, &(k, &patch))?;
        command(
            c,
            C::UpdateAppSettings {
                patch,
                host_approval_receipt_id: Some(grant),
            },
        )?;
    }
    let R::SessionLoaded { snapshot } = query(
        c,
        Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: Some(0),
        },
    )?
    else {
        return Err("load".into());
    };
    let s = snapshot.summary;
    let receipt = if mode == SessionPermissionMode::WorkspaceAuto {
        let k = "SetSessionPermissionMode";
        let hash = digest(&(sid, &s.target, &s.workspace, s.permission_mode))?;
        Some(attest(
            ctl,
            k,
            sid.as_str(),
            s.updated_at_ms.get().to_string(),
            hash,
            &(k, sid, mode),
        )?)
    } else {
        None
    };
    command(
        c,
        C::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode,
            host_approval_receipt_id: receipt,
        },
    )?;
    Ok(())
}

struct Native {
    c: Client,
    sid: SessionId,
    home: tempfile::TempDir,
    server: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
}

impl Drop for Native {
    fn drop(&mut self) {
        if self.c.request(&Request::Shutdown).is_ok()
            && let Some(handle) = self.server.take()
        {
            let _ = handle.join();
        }
    }
}

impl Native {
    fn new(linked: bool) -> Test<Self> {
        let boot = BOOT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let home = tempfile::tempdir_in("/tmp")?;
        let dir = home.path().canonicalize()?;
        for name in [
            ".",
            ".local",
            ".local/bin",
            ".codex",
            ".hexagon",
            ".hexagon/v2",
            ".hexagon/v2/run",
        ] {
            let path = dir.join(name);
            fs::create_dir_all(&path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
        for name in ["repo", "constituent-atlas"] {
            let root = dir.join(name);
            fs::create_dir(&root)?;
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
            assert!(
                std::process::Command::new("/usr/bin/git")
                    .env_clear()
                    .env("HOME", &dir)
                    .current_dir(&root)
                    .args(["init", "-q"])
                    .status()?
                    .success()
            );
            fs::write(root.join("README.md"), "readable")?;
        }
        assert_eq!(fs::read_to_string(dir.join("repo/README.md"))?, "readable");
        fs::write(
            dir.join(".codex/models_cache.json"),
            r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#,
        )?;
        fs::write(dir.join("peer.py"), REVIEW_PEER)?;
        let bin = dir.join(".local/bin/codex");
        fs::write(
            &bin,
            r#"#!/bin/sh
    case "$1" in
    --version) echo 'codex-cli 0.180.0'; exit 0;;
    login) if [ -f "$HOME/signed_out" ]; then echo "Not logged in"; exit 1; fi; echo 'Logged in using ChatGPT'; exit 0;;
    --help) printf 'exec\napp-server\n'; exit 0;;
    esac
    exec /usr/bin/python3 -IBu "$HOME/peer.py" 2>>"$HOME/errors"
    "#,
        )?;
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700))?;
        let root = dir.join(".hexagon/v2/run");
        let path = root.join("daemon.sock");
        let host = HostServices::default().with_home_dir(dir.clone());
        let server = thread::spawn(move || serve_host(&root, [42; 32], host));
        let mut c = until(|| Ok(Client::connect(&path, &AppKey::new([42; 32])).ok()))?;
        let mut ctl = Client::connect(&path, &AppKey::new([42; 32]))?;
        let backend_id = until(|| {
            let R::BackendList { backends, .. } =
                query(&mut c, Q::ListBackends { kind_filter: None })?
            else {
                return Err("backends".into());
            };
            Ok(backends
                .into_iter()
                .find(|b| b.display_name == "codex" && b.capabilities.streaming)
                .map(|b| b.backend_id))
        })?;
        drop(boot);
        let mut bind = |name: &str| -> Test<WorkspaceScope> {
            let A::WorkspaceBound { scope } = command(
                &mut c,
                C::BindWorkspacePath {
                    raw_path: dir.join(name).to_string_lossy().into_owned(),
                },
            )?
            else {
                return Err("bind".into());
            };
            Ok(scope)
        };
        let workspace = bind("repo")?;
        if linked {
            let name = "constituent-atlas";
            let scope = bind(name)?;
            command(
                &mut c,
                C::UpsertWorkspaceSet {
                    set_id: None,
                    display_name: "Review".into(),
                    linked_roots: vec![LinkedWorkspaceRoot {
                        alias: name.into(),
                        display_name: name.into(),
                        read_only: false,
                        workspace_scope_id: scope.scope_id().ok_or("scope")?.clone(),
                    }],
                    primary_scope_id: workspace.scope_id().ok_or("root")?.clone(),
                },
            )?;
        }
        let A::FallbackChainSaved { chain } = command(
            &mut c,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "Native".into(),
                shared: true,
                slots: vec![FallbackSlot {
                    backend_id,
                    model_id: "gpt-5.4".into(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                }],
            },
        )?
        else {
            return Err("chain".into());
        };
        let A::BotSaved { bot } = command(
            &mut c,
            C::UpsertBot {
                bot_id: None,
                display_name: "Reviewer".into(),
                color_token: "teal".into(),
                soul_markdown: "Review decisions".into(),
                fallback_chain_id: chain.chain_id,
                tool_permissions: ToolPermissionProfile::StandardWorkspace,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("bot".into());
        };
        let A::SessionCreated { session } = command(
            &mut c,
            C::CreateSession {
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        let sid = session.session_id;

        configure_mode(
            &mut c,
            &mut ctl,
            &sid,
            AutonomyTier::L2,
            SessionPermissionMode::WorkspaceAuto,
        )?;
        Ok(Self {
            c,
            sid,
            home,
            server: Some(server),
        })
    }

    #[cfg(target_os = "macos")]
    fn sibling(&mut self, profile: ToolPermissionProfile) -> Test<SessionId> {
        let R::SessionLoaded { snapshot } = query(
            &mut self.c,
            Q::LoadSession {
                session_id: self.sid.clone(),
                since_seq: None,
                limit: Some(0),
            },
        )?
        else {
            return Err("session".into());
        };
        let SessionTarget::DirectBot { bot_id } = snapshot.summary.target else {
            return Err("target".into());
        };
        let R::BotList { bots } = query(&mut self.c, Q::ListBots)? else {
            return Err("roster".into());
        };
        let original = bots.iter().find(|b| b.bot_id == bot_id).ok_or("bot")?;
        let A::BotSaved { bot } = command(
            &mut self.c,
            C::UpsertBot {
                bot_id: None,
                display_name: fresh_id()[18..].into(),
                color_token: "teal".into(),
                soul_markdown: "Review".into(),
                fallback_chain_id: original.fallback_chain_id.clone(),
                tool_permissions: profile,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("sibling".into());
        };
        let A::SessionCreated { session } = command(
            &mut self.c,
            C::CreateSession {
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: snapshot.summary.workspace,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        let sid = session.session_id;
        let path = self.home.path().join(".hexagon/v2/run/daemon.sock");
        let mut ctl = Client::connect(&path, &AppKey::new([42; 32]))?;
        configure_mode(
            &mut self.c,
            &mut ctl,
            &sid,
            AutonomyTier::L2,
            SessionPermissionMode::WorkspaceAuto,
        )?;
        Ok(sid)
    }

    fn start(&mut self, cases: &[(&str, &str)]) -> Test<TurnId> {
        fs::write(self.home.path().join("cases"), serde_json::to_vec(cases)?)?;
        send_msg(&mut self.c, &self.sid, "Review these requests")
    }

    fn pending(&mut self) -> Test<ToolApprovalId> {
        until(|| {
            let R::NeedsYouList { entries } = query(
                &mut self.c,
                Q::ListNeedsYou {
                    workspace_scope_id: None,
                    include_resolved: false,
                },
            )?
            else {
                return Err("inbox".into());
            };
            Ok(entries.into_iter().find_map(|e| match e.detail {
                NeedsYouDetail::ToolApproval { approval_id, .. } => Some(approval_id),
                _ => None,
            }))
        })
    }

    fn terminal_events(&self) -> Test<(Vec<ToolReceiptSummary>, Option<ErrorCode>)> {
        self.events_with_error()
            .map(|(events, err)| (events, err.map(|e| e.code)))
    }
    fn events_with_error(&self) -> Test<(Vec<ToolReceiptSummary>, Option<ProtocolError>)> {
        let path = self.home.path().join(".hexagon/v2/run/daemon.sock");
        let mut since_seq = None;
        let mut receipts = Vec::new();
        for _ in 0..64 {
            let event =
                Client::connect(&path, &AppKey::new([42; 32]))?.ping(ClientFrame::Subscribe {
                    subscription_id: fresh_id().into(),
                    topic: StreamTopic::SessionTimeline {
                        session_id: self.sid.clone(),
                    },
                    since_seq,
                })?;
            let ServerFrame::StreamEvent {
                seq,
                payload: StreamPayload::SessionDelta { delta },
                ..
            } = event
            else {
                return Err("missing session event".into());
            };
            since_seq = Some(seq);
            match delta {
                StreamDeltaEvent::ToolEvent { receipt, .. } => receipts.push(receipt),
                StreamDeltaEvent::TurnFailed { error, .. } => {
                    return Ok((receipts, Some(error)));
                }
                StreamDeltaEvent::TurnCompleted { .. } | StreamDeltaEvent::TurnCancelled { .. } => {
                    return Ok((receipts, None));
                }
                _ => {}
            }
        }
        Err("missing terminal event".into())
    }

    fn transcript(&mut self) -> Test<String> {
        wait_idle(&mut self.c, &self.sid)?;
        let R::SessionLoaded { snapshot } = query(
            &mut self.c,
            Q::LoadSession {
                session_id: self.sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("load".into());
        };
        Ok(serde_json::to_string(&snapshot)?)
    }
}

const REVIEW_PEER: &str = r#"import json,sys,pathlib
home=pathlib.Path.home()
if (home/'capture').exists(): (home/'native-started').touch()
root=pathlib.Path.cwd()
ctx=dict(threadId='bound',turnId='active')
def send(**kw): print(json.dumps(dict(jsonrpc='2.0',**kw)),flush=True)
for line in sys.stdin:
    v=json.loads(line)
    if 'id' not in v: continue
    if v['method']=='initialize':
        send(id=v['id'],result=dict(userAgent='codex-cli 0.180.0'))
    elif v['method'] in ('thread/start','thread/resume'):
        if (home/'capture').exists():
            (home/'thread.json').write_text(json.dumps(v['params']))
        if v['params']['sandbox']=='read-only':
            policy=dict(type='readOnly',networkAccess=False)
            send(id=v['id'],result=dict(thread=dict(id='bound'),approvalPolicy='on-request',
                                        approvalsReviewer='user',sandbox=policy))
            send(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='bound',status='ready'))
            continue
        policy=dict(type='workspaceWrite',writableRoots=v['params']['config']['sandbox_workspace_write']['writable_roots'][1:],networkAccess=False,
                    excludeTmpdirEnvVar=True,excludeSlashTmp=True)
        send(id=v['id'],result=dict(thread=dict(id='bound'),approvalPolicy='untrusted',
                                    approvalsReviewer='user',sandbox=policy))
        send(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='bound',status='ready'))
    elif v['method']=='turn/start':
        send(id=v['id'],result=dict(turn=dict(id='active')))
        if policy['type']=='readOnly':
            assert v['params']['sandboxPolicy']==policy
            send(method='item/agentMessage/delta',params=dict(ctx,delta='read complete'))
            send(method='turn/completed',params=dict(threadId='bound',turn=dict(id='active',status='completed')))
            continue
        cases=json.loads((home/'cases').read_text())
        if cases[0][0]=='refusal':
            send(method='turn/completed',params=dict(threadId='bound',turn=dict(id='active',status='failed',error=dict(code=403,message='fixture-only-private-detail'))))
            continue
        if cases[0][0]=='settle':
            import signal,sqlite3
            db=sqlite3.connect(str(home/'.hexagon/v2/db/main.sqlite'))
            def race(*_):
                db.execute('UPDATE native_turns SET pending=0 WHERE pending=1')
                db.commit()
                (home/'raced').touch()
                sys.exit(0)
            signal.signal(signal.SIGTERM,race)
            send(method='turn/completed',params=dict(threadId='bound',turn=dict(id='active',status='completed')))
            signal.pause()
        for i,(kind,raw) in enumerate(cases,1):
            key='case-'+str(i)
            actions=[dict(type='unknown',command=raw)]
            item=dict(id=key,type='commandExecution',source='agent',command=raw,cwd=str(root),
                          commandActions=actions,status='inProgress',processId=None,aggregatedOutput=None,
                          exitCode=None,durationMs=None)
            params=dict(ctx,itemId=key,command=raw,cwd=str(root),commandActions=actions)
            (home/'pending').write_text(str(i))
            send(method='item/started',params=dict(ctx,item=item))
            send(id=i,method='item/'+item['type']+'/requestApproval',params=params)
            r=json.loads(next(sys.stdin))

            assert r['id']==i and r['result']['decision']==('decline' if kind=='reject' else 'accept'),raw
            if kind in ['unchanged','edited','skipped','linked','mcp']:
                if kind=='edited': (root/'changed').write_text('changed')
                if kind=='skipped': (root/'node_modules').mkdir()
                (home/'interrupted').touch()
                send(method='turn/completed',params=dict(threadId='bound',turn=dict(id='active',status='interrupted')))
                break
            if kind in ['crash','write','foreign']:
                if kind=='write': (root/'changed').write_text('changed')
                if kind=='foreign':
                    send(method='item/completed',params=dict(ctx,turnId='foreign',item=dict(item,status='completed',exitCode=0)))
                sys.exit(1)
            item.update(status='declined' if kind=='reject' else 'completed',exitCode=0)
            if kind=='receipt':
                detail=f"NSPOSIXErrorDomain Code=5\nfatal: {root}/README.md {root.parent}/constituent-atlas/README.md /private/var/folders/ab/opaqueid/T/error /Volumes/QA Drive/foo /Users/enduser"
                item.update(exitCode=128,aggregatedOutput=detail)
            if kind=='failure': item.update(exitCode=128,aggregatedOutput='fatal: real detail')
            send(method='item/completed',params=dict(ctx,item=item))
        if (home/'interrupted').exists(): continue
        send(method='item/agentMessage/delta',params=dict(ctx,delta='review finished'))
        send(method='turn/completed',params=dict(threadId='bound',turn=dict(id='active',
             status='interrupted' if kind=='reject' else 'completed')))
"#;

fn doctor(c: &mut Client) -> Test {
    let result = command(
        c,
        C::ApplyDoctorFix {
            fix_id: AllowlistedFixId::RefreshProbeCache,
            workspace_scope_id: None,
        },
    )?;
    assert!(matches!(result, A::DoctorFixApplied { applied: true, .. }));
    Ok(())
}

#[test]
fn inv_v49_sec2_01_02_03_04_doctor_preserves_pending_node_review() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(false)?;
    native.start(&[("reject", "node -p 42"), ("reject", "node --print 43")])?;
    for _ in 0..2 {
        let approval_id = native.pending()?;
        doctor(&mut native.c)?;
        assert_eq!(native.pending()?, approval_id);
        command(
            &mut native.c,
            C::ResolveToolApproval {
                session_id: native.sid.clone(),
                approval_id,
                resolution: ToolApprovalResolution::Rejected,
                note: None,
                host_approval_receipt_id: None,
            },
        )?;
    }
    let result = native.transcript()?;
    assert!(result.contains("review finished"), "{result}");
    let (events, error) = native.terminal_events()?;
    assert_eq!(error, None);
    assert_eq!(
        events
            .iter()
            .filter(|r| r.summary == "User denied tool execution")
            .count(),
        2
    );
    assert!(queue(&mut native.c)?.is_empty());
    Ok(())
}

#[test]
fn inv_v49_sec2_04_09_sec3_04_revocation_and_cancel_close_without_consent() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for cause in ["cancel", "logout", "binary"] {
        let mut native = Native::new(false)?;
        let turn_id = native.start(&[("reject", "node -p 42")])?;
        native.pending()?;
        match cause {
            "logout" => {
                fs::write(native.home.path().join("signed_out"), "")?;
                doctor(&mut native.c)?;
            }
            "binary" => {
                fs::rename(
                    native.home.path().join(".local/bin/codex"),
                    native.home.path().join("retired"),
                )?;
            }
            _ => {
                command(
                    &mut native.c,
                    C::CancelTurn {
                        session_id: native.sid.clone(),
                        turn_id,
                    },
                )?;
            }
        }
        let result = native.transcript()?;
        assert!(!result.contains("review finished"));
        let (events, error) = native.terminal_events()?;
        assert!(
            !events
                .iter()
                .any(|r| r.summary == "User denied tool execution")
        );
        if cause != "cancel" {
            assert_eq!(error, Some(ErrorCode::AuthExpired));
            assert!(
                events
                    .iter()
                    .any(|r| r.summary == "Approval closed without authorization")
            );
        } else {
            assert_eq!(error, None);
        }
        assert!(queue(&mut native.c)?.is_empty());
    }
    Ok(())
}

#[test]
fn inv_v49_sec3_03_05_unconfirmed_effects_require_review() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (linked, kind) in [(false, "crash"), (true, "foreign"), (false, "write")] {
        let mut native = Native::new(linked)?;
        native.start(&[(kind, "make test")])?;
        let rows = until(|| {
            let rows = queue(&mut native.c)?;
            Ok((!rows.is_empty()).then_some(rows))
        })?;
        assert!(rows.iter().any(|r| r.has_unknown_external_write));
        assert!(!inbox(&mut native.c)?.is_empty());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn inv_v49_sec3_04_stale_after_quiescence_consumes_the_boundary() -> Test {
    use hex_daemon::transport::shadow_checkpoint_counters;
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(false)?;
    let (pre, post, interrupted) = shadow_checkpoint_counters();
    native.start(&[("settle", "")])?;
    let result = native.transcript()?;
    assert!(native.home.path().join("raced").exists());
    assert!(result.contains("StaleAttemptEpoch") || result.contains("stale_attempt_epoch"));
    assert_eq!(
        shadow_checkpoint_counters(),
        (pre + 1, post + 1, interrupted)
    );
    assert!(queue(&mut native.c)?.is_empty());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn inv_v49_sec3_05_only_proven_unchanged_local_commands_avoid_review() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for kind in ["unchanged", "edited", "skipped", "linked", "mcp"] {
        let mut native = Native::new(kind == "linked")?;
        let bin = native.home.path().join(".local/bin");
        // The test executable stays readable, but no local MCP launcher can be installed.
        if kind != "mcp" {
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o500))?;
        }
        native.start(&[(kind, "make test")])?;
        until(|| {
            Ok(native
                .home
                .path()
                .join("interrupted")
                .exists()
                .then_some(()))
        })?;
        if kind == "unchanged" {
            let result = native.transcript()?;
            assert!(result.contains("StaleAttemptEpoch") || result.contains("stale_attempt_epoch"));
            assert!(queue(&mut native.c)?.is_empty());
        } else {
            until(|| Ok((!queue(&mut native.c)?.is_empty()).then_some(())))?;
        }
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[test]
fn fix15_failed_native_receipt_stays_symbolic() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(true)?;
    let dir = native.home.path().canonicalize()?;
    let cmd = format!("node -p 42 {}/repo/README.md", dir.display());
    native.start(&[("receipt", &cmd)])?;
    let approval_id = native.pending()?;
    let R::NeedsYouList { entries } = query(
        &mut native.c,
        Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        },
    )?
    else {
        return Err("inbox".into());
    };
    let e=entries.iter().find(|e|matches!(&e.detail,NeedsYouDetail::ToolApproval{approval_id:id,target,..} if id==&approval_id && target==&cmd)).ok_or("authorization must retain exact command")?;
    let resolution = ToolApprovalResolution::ApprovedOnce;
    let k = "ResolveToolApproval";
    let mut ctl = Client::connect(
        &dir.join(".hexagon/v2/run/daemon.sock"),
        &AppKey::new([42; 32]),
    )?;
    let receipt = attest(
        &mut ctl,
        k,
        approval_id.as_str(),
        e.rev.get().to_string(),
        digest(e)?,
        &(k, &native.sid, &approval_id, resolution, None::<&String>),
    )?;
    command(
        &mut native.c,
        C::ResolveToolApproval {
            session_id: native.sid.clone(),
            approval_id,
            resolution,
            note: None,
            host_approval_receipt_id: Some(receipt),
        },
    )?;
    let loaded = native.transcript()?;
    let (events, error) = native.terminal_events()?;
    assert_eq!(error, None);
    let failed = events
        .iter()
        .find(|r| r.status == ToolExecutionStatus::Failed)
        .ok_or("missing failure")?;
    assert!(
        failed.summary.contains("exit_code=128")
            && failed.summary.contains("<linked:constituent-atlas>"),
        "{failed:?}"
    );
    let R::SessionMarkdownChunk {
        markdown_chunk,
        done: true,
        ..
    } = query(
        &mut native.c,
        Q::ExportSessionMarkdown {
            session_id: native.sid.clone(),
            include_tool_summaries: true,
            offset: None,
            max_bytes: None,
        },
    )?
    else {
        return Err("export".into());
    };
    let db = Connection::open(dir.join(".hexagon/v2/db/main.sqlite"))?;
    let bodies = |table: &str| {
        db.query_row(
            &format!("SELECT group_concat(body) FROM {table} WHERE body LIKE '%native_command%'"),
            [],
            |row| row.get::<_, String>(0),
        )
    };
    for text in [
        bodies("wire_log")?,
        bodies("wire_timeline")?,
        loaded,
        markdown_chunk,
        serde_json::to_string(&events)?,
    ] {
        assert!(text.contains("exit_code=128"), "{text}");
        for forbidden in [
            dir.to_str().ok_or("path")?,
            "opaqueid",
            "/private/var/folders/",
            "/Volumes/",
            "Drive/",
            "enduser",
            "NSPOSIXErrorDomain",
        ] {
            assert!(!text.contains(forbidden), "leaked {forbidden}");
        }
    }
    let shown = "node -p 42 <workspace>/README.md";
    assert_eq!(failed.affected_target.as_deref(), Some(shown));
    assert!(
        matches!(&failed.payload,Some(ToolReceiptPayload::Approval{target,..}) if target==shown)
    );
    Ok(())
}

#[test]
fn inv_v49_sec5_01_02_linked_display_options_and_exit_code() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(true)?;
    native.start(&[
        (
            "auto",
            "git -C ../constituent-atlas -c core.quotePath=false status --short --branch",
        ),
        (
            "auto",
            "git -c color.ui=never -c color.diff=false diff --stat",
        ),
        ("auto", "git -c color.status=false status"),
        ("auto", "git -c i18n.logoutputencoding=utf-8 log --oneline"),
        ("failure", "make test"),
    ])?;
    let result = native.transcript()?;
    assert!(
        result.contains("Native command failed (exit_code=128): fatal: real detail"),
        "{result}"
    );
    assert!(result.contains("review finished"));
    Ok(())
}

#[test]
fn inv_v49_sec5_03_seeded_git_overrides_cannot_auto_approve() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(true)?;
    let mut seed = 0x4915_0003_u32;
    let mut commands = vec![];
    for key in [
        "core.fsmonitor",
        "core.sshCommand",
        "core.hooksPath",
        "core.pager",
        "core.editor",
        "diff.external",
        "alias.x",
        "credential.helper",
        "http.proxy",
        "include.path",
        "filter.x.clean",
    ] {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        commands.push(format!("git -c color.ui=auto -c {key}=bad{seed} status"));
        commands.push(format!(
            "git -c {key}=bad{seed} -c core.quotepath=true status"
        ));
    }
    for suffix in [
        "add README.md",
        "branch topic",
        "branch -m old new",
        "branch -df topic",
        "branch -C old new",
        "diff --output=out",
        "show --ext-diff",
        "log --textconv",
        "status -c bad",
        "--config-env=alias.x=USER status",
        "--git-dir=repo status",
    ] {
        commands.push(format!("git -c color.ui=false {suffix}"));
    }
    let cases: Vec<_> = commands.iter().map(|s| ("reject", s.as_str())).collect();
    native.start(&cases)?;
    until(|| {
        let R::NeedsYouList { entries } = query(
            &mut native.c,
            Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            },
        )?
        else {
            return Err("inbox".into());
        };
        for e in entries {
            if let NeedsYouDetail::ToolApproval { approval_id, .. } = e.detail {
                command(
                    &mut native.c,
                    C::ResolveToolApproval {
                        session_id: native.sid.clone(),
                        approval_id,
                        resolution: ToolApprovalResolution::Rejected,
                        note: None,
                        host_approval_receipt_id: None,
                    },
                )?;
            }
        }
        let R::SessionLoaded { snapshot } = query(
            &mut native.c,
            Q::LoadSession {
                session_id: native.sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("session".into());
        };
        Ok((!snapshot.summary.is_running).then_some(snapshot))
    })
    .and_then(|snapshot| {
        assert!(serde_json::to_string(&snapshot)?.contains("review finished"));
        Ok(())
    })
}

#[cfg(target_os = "macos")]
#[test]
fn inv_v49_sec2_10_sec3_01_readers_finish_while_four_writers_wait() -> Test {
    use hex_daemon::transport::shadow_checkpoint_counters;
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(false)?;
    let reader = native.sibling(ToolPermissionProfile::ReadOnly)?;
    let mut writers = Vec::new();
    for _ in 0..4 {
        writers.push(native.sibling(ToolPermissionProfile::StandardWorkspace)?);
    }
    let before = shadow_checkpoint_counters();
    let turn = native.start(&[("reject", "node -p 1")])?;
    native.pending()?;
    let mut queued = vec![];
    for sid in writers {
        let id = send_msg(&mut native.c, &sid, "Wait for the writer")?;
        queued.push((sid, id));
    }
    send_msg(&mut native.c, &reader, "Read concurrently")?;
    wait_idle(&mut native.c, &reader)?;
    let R::SessionLoaded { snapshot } = query(
        &mut native.c,
        Q::LoadSession {
            session_id: reader,
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("reader".into());
    };
    assert!(serde_json::to_string(&snapshot)?.contains("read complete"));
    assert_eq!(shadow_checkpoint_counters().0, before.0 + 1);
    assert!(queue(&mut native.c)?.is_empty() && inbox(&mut native.c)?.is_empty());
    for (session_id, turn_id) in queued {
        command(
            &mut native.c,
            C::CancelTurn {
                session_id,
                turn_id,
            },
        )?;
    }
    command(
        &mut native.c,
        C::CancelTurn {
            session_id: native.sid.clone(),
            turn_id: turn,
        },
    )?;
    wait_idle(&mut native.c, &native.sid)?;
    assert!(queue(&mut native.c)?.is_empty());
    Ok(())
}

mod protocol {
    use super::*;
    use hex_agent::{
        AgentError as E, Result as AgentResult,
        live::{
            GroupExit, Installation, NativeAuthority, NativeBinding, NativeCall, NativeHost,
            NativeProtocol, NativeReceipt, NativeTurn, TurnCancel, native_mailbox,
        },
    };
    use hex_core::{ContentDigest, SecretRedactor, SessionPermissionMode as Mode, ToolRiskClass};
    use std::{
        os::unix::fs::MetadataExt,
        sync::{
            OnceLock,
            atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        },
    };

    struct Host {
        binding: NativeBinding,
        redactor: SecretRedactor,
        fault: E,
        driver_error: OnceLock<E>,
        callbacks: AtomicUsize,
        checks: AtomicUsize,
        unresolved: AtomicBool,
    }

    impl NativeHost for Host {
        fn binding(&self) -> AgentResult<NativeBinding> {
            if self.binding.root.join("fault").exists() {
                let checks = self.checks.fetch_add(1, SeqCst);
                if self.fault == E::Stale {
                    let mut changed = self.binding.clone();
                    changed.generation += 1;
                    return Ok(changed);
                }
                if self.fault != E::Conflict || checks == 0 {
                    return Err(self.fault);
                }
            }
            Ok(self.binding.clone())
        }
        fn redactor(&self) -> &SecretRedactor {
            &self.redactor
        }
        fn register(&self, _: &NativeBinding, _: &TurnCancel) -> AgentResult<()> {
            Ok(())
        }
        fn launch(&self, _: &NativeBinding, mut cmd: Command) -> AgentResult<Child> {
            cmd.spawn().map_err(|_| E::Unavailable)
        }
        fn resume(&self, _: &NativeBinding, _: &str) -> AgentResult<()> {
            Err(E::Denied)
        }
        fn begin_turn(&self, _: &NativeBinding, _: u64, _: ContentDigest) -> AgentResult<()> {
            Ok(())
        }
        fn quiesce(&self, _: &NativeBinding, _: u64) -> AgentResult<()> {
            Ok(())
        }
        fn classify(&self, _: &Value) -> AgentResult<(ToolRiskClass, bool)> {
            Ok((ToolRiskClass::CommandExec, false))
        }
        async fn review(&self, call: &NativeCall, _: &Value) -> AgentResult<Option<NativeReceipt>> {
            self.callbacks.fetch_add(1, SeqCst);
            Ok(Some(NativeReceipt {
                call: call.clone(),
                expires: self.binding.expires,
                authority: NativeAuthority::Human,
            }))
        }
        async fn review_decision(
            &self,
            call: &NativeCall,
            request: &Value,
        ) -> AgentResult<hex_agent::live::NativeDecision> {
            use hex_agent::live::AcpRejectionReason::{PolicyDenied, UserDeclined};
            match request["item"]["id"].as_str() {
                Some("declined") => Ok(Err(UserDeclined)),
                Some("expired") => Ok(Err(PolicyDenied {
                    reason: "Approval expired",
                })),
                _ => Ok(self.review(call, request).await?.ok_or(UserDeclined)),
            }
        }
        fn consume(&self, _: NativeReceipt) -> AgentResult<()> {
            Ok(())
        }
        fn finish(&self, _: &NativeBinding, _: Option<GroupExit>, _: bool) {}
        fn on_driver_error(&self, error: E) {
            let _ = self.driver_error.set(error);
        }
        fn set_unresolved_direct_effects(&self, pending: bool) {
            self.unresolved.store(pending, SeqCst);
        }
        fn on_tool_result(&self, _: &str, _: bool) -> AgentResult<()> {
            self.callbacks.fetch_add(1, SeqCst);
            Ok(())
        }
        fn on_direct_effect_settled(&self, _: &str) {
            self.callbacks.fetch_add(1, SeqCst);
        }
        fn on_failed_effect(&self, _: &str, _: &str) -> AgentResult<()> {
            self.callbacks.fetch_add(1, SeqCst);
            Ok(())
        }
    }

    const SCRIPT: &str = r#"#!/bin/sh
set -eu
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r thread
echo '{"id":2,"result":{"approvalsReviewer":"user","approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true},"thread":{"id":"th"}}}'
read -r turn
echo '{"id":3,"result":{"turn":{"id":"tu"}}}'
"#;
    const START: &str = r#"echo '{"method":"item/started","params":{"threadId":"th","turnId":"tu","item":{"type":"commandExecution","id":"job"}}}'
"#;
    const APPROVE: &str = r#"echo '{"method":"item/commandExecution/requestApproval","id":7,"params":{"threadId":"th","turnId":"tu","itemId":"job"}}'
read -r reply
"#;
    const END: &str = r#"echo '{"method":"turn/completed","params":{"threadId":"th","turn":{"id":"tu","status":"completed"}}}'
"#;

    fn run(body: &str, fault: E) -> Test<Host> {
        let dir = tempfile::tempdir_in("/tmp")?;
        let home = dir.path().canonicalize()?;
        let root = private_dir(&home, "ws")?;
        let private_home = private_dir(&home, "private")?;
        let bin = private_dir(&private_dir(&home, ".local")?, "bin")?.join("codex");
        let script = format!("{SCRIPT}{body}\nread -r done || true\n");
        fs::write(&bin, &script)?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
        let binary = hex_core::sha256(script.as_bytes());
        let install = Installation::from_verified_path_with_home("codex", home, bin, binary, None)
            .map_err(|_| "fixture installation")?;
        let meta = root.metadata()?;
        let host = Host {
            binding: NativeBinding {
                linked_roots: vec![],
                account_home_override: None,
                subject: hex_core::BotId::from_uuid(hex_core::UuidV7::from_parts(3, 0, [3; 8])),
                session: hex_core::SessionId::from_uuid(hex_core::UuidV7::from_parts(4, 0, [4; 8])),
                generation: 1,
                root,
                identity: (meta.dev(), meta.ino()),
                private_home,
                protocol: NativeProtocol::CodexAppServer,
                binary,
                requested: Mode::WorkspaceAuto,
                ancestor: Mode::WorkspaceAuto,
                organization: Mode::WorkspaceAuto,
                capability: Mode::WorkspaceAuto,
                workspace_bound: true,
                expires: Instant::now() + Duration::from_secs(5),
                ade: None,
            },
            redactor: SecretRedactor::new(),
            fault,
            driver_error: OnceLock::new(),
            callbacks: AtomicUsize::new(0),
            checks: AtomicUsize::new(0),
            unresolved: AtomicBool::new(false),
        };
        let (tx, rx) = native_mailbox();
        let (turn, _steer, _done) = NativeTurn::prepare("test".into());
        tx.try_send(turn).map_err(|_| "mailbox")?;
        drop(tx);
        let result = install.serve_blocking(&host, None, rx, TurnCancel::default());
        assert_eq!(
            result.is_ok(),
            host.driver_error.get().is_none(),
            "{result:?}"
        );
        Ok(host)
    }

    #[test]
    fn inv_v49_sec8_05_retry_notice_may_omit_turn_but_cannot_change_identity() -> Test {
        for (thread, turn, expected) in [
            ("th", None, None),
            ("th", Some(Value::Null), None),
            ("th", Some(json!("tu")), None),
            ("th", Some(json!("other")), Some(E::Stale)),
            ("other", None, Some(E::Stale)),
        ] {
            let mut params = json!({"threadId":thread,"willRetry":true,"error":{"code":503}});
            if let Some(id) = turn {
                params["turnId"] = id;
            }
            let frame = json!({"method":"error","params":params});
            let host = run(&format!("echo '{frame}'\n{END}"), E::Denied)?;
            assert_eq!(host.driver_error.get().copied(), expected);
        }
        Ok(())
    }

    #[test]
    fn inv_v49_sec2_02_interrupted_requires_a_current_rejection_and_no_writes() -> Test {
        let interrupted = END.replace("\"status\":\"completed\"", "\"status\":\"interrupted\"");
        for id in ["declined", "expired"] {
            let reject = format!("{START}{APPROVE}").replace("job", id);
            let host = run(&format!("{reject}{interrupted}"), E::Denied)?;
            assert!(host.driver_error.get().is_none());
            let approve = APPROVE.replace("\"id\":7", "\"id\":8");
            for body in [
                format!("{START}{approve}{reject}{interrupted}"),
                format!("{reject}{START}{approve}{interrupted}"),
            ] {
                let host = run(&body, E::Denied)?;
                assert_eq!(host.driver_error.get(), Some(&E::Stale));
                assert!(host.unresolved.load(SeqCst));
            }
        }
        let host = run(&interrupted, E::Denied)?;
        assert_eq!(host.driver_error.get(), Some(&E::Stale));
        Ok(())
    }

    #[test]
    fn inv_v49_sec2_02_03_frame_limits_and_watchdog_errors() -> Test {
        for body in [
            START.repeat(2),
            (0..17)
                .map(|i| START.replace("job", &format!("job{i}")))
                .collect(),
        ] {
            assert_eq!(
                run(&body, E::Denied)?.driver_error.get(),
                Some(&E::InvalidFrame)
            );
        }
        let duplicate = format!("{START}{APPROVE}{APPROVE}");
        assert_eq!(
            run(&duplicate, E::Denied)?.driver_error.get(),
            Some(&E::InvalidFrame)
        );
        for err in [E::Denied, E::Unavailable, E::Stale, E::Conflict] {
            let host = run(&format!(": > fault\n/bin/sleep 0.7\n{END}"), err)?;
            let expected = (err != E::Conflict).then_some(err);
            assert_eq!(host.driver_error.get().copied(), expected);
            assert!((1..=8).contains(&host.checks.load(SeqCst)));
        }
        Ok(())
    }

    #[test]
    fn inv_v49_sec3_05_stale_drain_is_correlated_bounded_and_passive() -> Test {
        let mut seed = 0x4913_0005_u32;
        for (thread, turn, key, pad, pending) in [
            ("th", "tu", "job", 0, false),
            ("th", "tu", "job", 63, false),
            ("th", "tu", "job", 64, true),
            ("th", "other", "job", 0, true),
            ("other", "tu", "job", 0, true),
            ("th", "tu", "other", 0, true),
        ] {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            // Keep the whole block below PIPE_BUF so the peer publishes one buffered write.
            let noise = "{}\n".repeat(pad);
            let end = json!({"seed":seed,"method":"item/completed","params":{"threadId":thread,"turnId":turn,
                "item":{"type":"commandExecution","id":key,"status":"completed","exitCode":0}}});
            let batch = format!("{noise}{end}\n");
            assert!(batch.len() <= 512);
            let body = format!(
                r#"{START}{APPROVE}/usr/bin/python3 -IB -c 'import os,sys
payload = sys.argv[1].encode()
open("fault", "w").close()
assert os.write(1, payload) == len(payload)' '{batch}'
"#
            );
            let host = run(&body, E::Stale)?;
            assert_eq!(host.driver_error.get(), Some(&E::Stale));
            assert_eq!(host.unresolved.load(SeqCst), pending, "seed={seed}");
            assert_eq!(host.callbacks.load(SeqCst), 1);
        }
        Ok(())
    }
}

#[test]
fn inv_v49_sec2b_02_03_04_same_owner_independent_outcomes_and_real_barriers() -> Test {
    let mut team = Team::new()?;
    let io = team.start()?;
    let (mut lead, first) = team.create(io, 1)?;
    send_sse_text(&mut lead, "Assigned A", 70)?;
    let (mut worker, _) = accept_http_json(&team.peer)?;
    send_sse_text(&mut worker, "Success A", 80)?;
    let (mut lead, _) = accept_http_json(&team.peer)?;
    let args = json!({"title":"Second job", "owner_bot_id":team.bots[1],
                      "delegate":true,"instruction":"Independent B"});
    let second: Value =
        serde_json::from_str(&tool(&team.peer, &mut lead, "group_create_task", args)?)?;
    send_sse_text(&mut lead, "Assigned B", 70)?;
    let (mut worker, _) = accept_http_json(&team.peer)?;
    worker
        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    drop(worker);
    let (mut wake, body) = accept_http_json(&team.peer)?;
    let messages = body["messages"].to_string();
    assert!(
        messages.matches("Before the final report").count() >= 2,
        "{messages}"
    );
    let tasks = team.tasks()?;
    let a = tasks
        .iter()
        .find(|t| first["task_id"] == t.task_id.as_str())
        .ok_or("A")?;
    let b = tasks
        .iter()
        .find(|t| second["task_id"] == t.task_id.as_str())
        .ok_or("B")?;
    assert_eq!(a.owner_bot_id, b.owner_bot_id);
    assert_eq!(b.status, GroupTaskStatus::Waiting);
    assert!(a.linked_turn_id.is_some() && a.linked_turn_id != b.linked_turn_id);
    let db = Connection::open(team.daemon.v2_root.join("db/main.sqlite"))?;
    let turn: Uuid = db.query_row("SELECT id FROM turns WHERE status='live'", [], |r| r.get(0))?;
    for kind in ["live_start", "live_cancel", "live_switch"] {
        placeholder(&db, turn, kind)?;
    }
    assert!(inbox(&mut team.c)?.is_empty());
    let stale = json!({"task_id":a.task_id, "rev":a.rev.get() + 1, "status":"done"});
    assert!(mcp_update_error(&mut team, stale)?.contains("group_list_tasks"));
    let failed = json!({"task_id":b.task_id, "rev":b.rev, "status":"done"});
    assert!(mcp_update_error(&mut team, failed)?.contains("LastLinkedTurnNotCompleted"));
    let mut update = |task: &GroupTask, rev: u64, status: &str| {
        tool(
            &team.peer,
            &mut wake,
            "group_update_task",
            json!({"task_id":task.task_id, "rev":rev, "status":status}),
        )
    };
    let stale = update(a, a.rev.get() + 1, "done")?;
    assert!(
        stale.contains("group_list_tasks") && stale.contains("rev"),
        "{stale}"
    );
    let failed = update(b, b.rev.get(), "done")?;
    assert!(failed.contains("LastLinkedTurnNotCompleted"), "{failed}");
    let ok = update(a, a.rev.get(), "done")?;
    assert_eq!(serde_json::from_str::<Value>(&ok)?["status"], "done");
    let id = Uuid::now_v7();
    db.execute(
        "INSERT INTO effects SELECT ?,turn_id,id,?,'OutcomeUnknown',NULL
                FROM attempts WHERE turn_id=? AND fenced=0",
        [id, id, turn],
    )?;
    db.execute("INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state)
                SELECT id,action_key,turn_id,attempt_id,'external','','review' FROM effects WHERE id=?", [id])?;
    let blocked = update(b, b.rev.get(), "cancelled")?;
    assert!(blocked.contains("UnresolvedNeedsYou"), "{blocked}");
    db.execute(
        "UPDATE resume_checkpoints SET state='completed' WHERE command=?",
        [id],
    )?;
    db.execute(
        "UPDATE effects SET status='Committed',digest=zeroblob(32) WHERE id=?",
        [id],
    )?;
    let cancelled = update(b, b.rev.get(), "cancelled")?;
    assert_eq!(
        serde_json::from_str::<Value>(&cancelled)?["status"],
        "cancelled"
    );
    let tasks = team.tasks()?;
    assert_eq!(tasks.len(), 2);
    assert!(
        tasks
            .iter()
            .any(|t| t.task_id == a.task_id && t.status == GroupTaskStatus::Done)
    );
    assert!(
        tasks
            .iter()
            .any(|t| t.task_id == b.task_id && t.status == GroupTaskStatus::Cancelled)
    );
    send_sse_text(&mut wake, "Verified A, cancelled B", 90)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}

#[test]
fn inv_v49_sec2b_05_nine_task_board_and_final_report_instructions() -> Test {
    let mut team = Team::new()?;
    let mut ids = vec![];
    for i in 1..=9 {
        let A::GroupTaskSaved { task } = command(
            &mut team.c,
            C::CreateGroupTask {
                group_id: team.group.clone(),
                session_id: Some(team.sid.clone()),
                title: format!("Verification assignment {i}"),
                done_means: "Observed".into(),
                status: GroupTaskStatus::Planned,
                priority: GroupTaskPriority::Medium,
                owner_bot_id: Some(team.bots[1].clone()),
                linked_turn_id: None,
                linked_rel_paths: vec![],
            },
        )?
        else {
            return Err("create task".into());
        };
        ids.push(task.task_id);
    }
    send_msg(&mut team.c, &team.sid, "Verify the board")?;
    let (mut io, body) = accept_http_json(&team.peer)?;
    let messages = body["messages"].to_string();
    let (_, board) = messages.split_once("Task board:").ok_or("board")?;
    assert!(ids.iter().all(|id| board.contains(id.as_str())), "{board}");
    let schema = body["tools"].to_string();
    for word in [
        "Before the final report",
        "group_list_tasks",
        "group_update_task",
        "group_delegate_bot",
        "rev",
        "done",
        "cancelled",
    ] {
        assert!(messages.contains(word) && schema.contains(word), "{word}");
    }
    send_sse_text(&mut io, "No verified results", 70)?;
    wait_idle(&mut team.c, &team.sid)?;
    assert!(
        team.tasks()?
            .iter()
            .all(|t| t.status == GroupTaskStatus::Planned)
    );
    team.daemon.shutdown()
}

fn add_unborn_checkout(home: &Path) -> Test<PathBuf> {
    let repo = home.join("repo");
    let sibling = private_dir(home, "lab")?.join("tide49");
    for args in [
        &["symbolic-ref", "HEAD", "refs/heads/main"][..],
        &["commit", "-q", "--allow-empty", "-m", "baseline"],
        &["worktree", "add", "-q", "--detach", "../lab/tide49", "HEAD"],
        &[
            "-C",
            "../lab/tide49",
            "checkout",
            "-q",
            "--orphan",
            "qa49-unborn",
        ],
    ] {
        assert!(
            Command::new("/usr/bin/git")
                .env_clear()
                .env("HOME", home)
                .current_dir(&repo)
                .args([
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "core.hooksPath=/dev/null"
                ])
                .args(args)
                .status()?
                .success()
        );
    }
    Ok(sibling)
}

#[test]
fn inv_v49_sec7_01_07_requery_and_chunked_cas_after_switch() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(false)?;
    let home = native.home.path().canonicalize()?;
    let repo = home.join("repo");
    let source = private_dir(&repo, "main-only/nested")?.join("notes.md");
    let old = "old\n".repeat(15 * 1024);
    fs::write(&source, &old)?;
    let c = &mut native.c;
    let scope = bind_workspace(c, &repo)?;
    let id = scope.scope_id().ok_or("scope")?;
    let trees = Q::ListWorktrees {
        workspace_scope_id: id.clone(),
    };
    let R::WorktreeList { worktrees, .. } = query(c, trees.clone())? else {
        return Err("initial worktree".into());
    };
    assert_eq!(worktrees.len(), 1);
    let sibling = add_unborn_checkout(&home)?;
    assert_eq!(bind_workspace(c, &sibling)?.scope_id(), Some(id));
    let R::WorktreeList { worktrees, .. } = query(c, trees)? else {
        return Err("refresh".into());
    };
    assert_eq!(worktrees.len(), 2);
    assert_ne!(worktrees[0].worktree_id, worktrees[1].worktree_id);
    assert!(
        worktrees
            .iter()
            .any(|w| w.branch_name == "main" && w.head_oid.is_some())
    );
    assert!(
        worktrees
            .iter()
            .any(|w| w.branch_name == "qa49-unborn" && w.head_oid.is_none())
    );

    let body = "abc".repeat(5 * 4096);
    let sha = |s: &str| Sha256Hex::new(hex_core::sha256(s.as_bytes()).to_hex());
    for expected in [Some(sha(&old)), None] {
        let session_id = native.sid.clone();
        let A::WorkspaceFileWriteBegun { upload_id, .. } = command(
            c,
            C::BeginWorkspaceFileWrite {
                session_id: session_id.clone(),
                workspace_scope_id: id.clone(),
                rel_path: "main-only/nested/notes.md".into(),
                total_bytes: SafeU64::from_u32(60 * 1024),
                expected_sha256: expected.clone(),
            },
        )?
        else {
            return Err("begin upload".into());
        };
        for i in 0..5 {
            command(
                c,
                C::AppendWorkspaceFileChunk {
                    session_id: session_id.clone(),
                    upload_id: upload_id.clone(),
                    offset_bytes: SafeU64::from_u32(i * 12 * 1024),
                    chunk_base64: "YWJj".repeat(4096),
                },
            )?;
        }
        let commit = C::CommitWorkspaceFileWrite {
            session_id,
            upload_id,
            expected_sha256: None,
            content_sha256: sha(&body),
        };
        if expected.is_some() {
            for code in [ErrorCode::Conflict, ErrorCode::NotFound] {
                let response = c.ping(cmd_frame(commit.clone()))?;
                assert!(matches!(response, ServerFrame::Error { error, .. } if error.code == code));
                assert!(!sibling.join("main-only").try_exists()?);
            }
        } else {
            assert!(matches!(
                command(c, commit)?,
                A::WorkspaceFileWriteCommitted { .. }
            ));
            assert_eq!(
                fs::read_to_string(sibling.join("main-only/nested/notes.md"))?,
                body
            );
        }
        assert_eq!(fs::read_to_string(&source)?, old);
    }
    Ok(())
}

#[test]
fn inv_v49_sec8_01_02_03_first_read_uses_only_the_selected_checkout_generation() -> Test {
    use hex_daemon::transport::Reply;
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for case in ["sibling", "primary", "rebound"] {
        let mut native = Native::new(true)?;
        let home = native.home.path().canonicalize()?;
        let c = &mut native.c;
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: native.sid.clone(),
                since_seq: None,
                limit: Some(0),
            },
        )?
        else {
            return Err("source session".into());
        };
        let scope = snapshot
            .summary
            .workspace
            .scope_id()
            .ok_or("scope")?
            .clone();
        if case == "rebound" {
            command(
                c,
                C::UnbindWorkspace {
                    workspace_scope_id: scope.clone(),
                },
            )?;
        }
        let root = if case == "sibling" {
            add_unborn_checkout(&home)?
        } else {
            home.join("repo")
        };
        let workspace = bind_workspace(c, &root)?;
        assert_eq!(workspace.scope_id(), Some(&scope));
        let A::SessionCreated { session } = command(
            c,
            C::CreateSession {
                target: snapshot.summary.target,
                workspace,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("new chat".into());
        };
        native.sid = session.session_id;
        command(
            c,
            C::SetSessionPermissionMode {
                session_id: native.sid.clone(),
                mode: SessionPermissionMode::ReadOnlyPlan,
                host_approval_receipt_id: None,
            },
        )?;
        let link = home.join("constituent-atlas");
        let preview = c.request(&Request::ResolveLocalPreviewTarget {
            session_id: native.sid.clone(),
            scope_id: scope,
            path: link.join("README.md"),
        })?;
        if case == "primary" {
            assert!(matches!(
                preview,
                Reply::WorkspaceTargetResolved { is_dir: false, .. }
            ));
        } else {
            assert!(matches!(preview, Reply::Rejected));
        }
        fs::write(home.join("capture"), "")?;
        send_msg(c, &native.sid, "Read the selected checkout")?;
        let transcript = native.transcript()?;
        assert!(transcript.contains("read complete"), "{case}: {transcript}");
        assert_eq!(native.terminal_events()?.1, None);
        let params: Value = serde_json::from_slice(&fs::read(home.join("thread.json"))?)?;
        assert_eq!(params["cwd"], json!(root));
        assert_eq!(params["sandbox"], "read-only");
        let (_, links) = params["developerInstructions"]
            .as_str()
            .ok_or("instructions")?
            .rsplit_once("linked_roots=")
            .ok_or("missing linked roots")?;
        let expected = if case == "primary" {
            json!([{"alias":"constituent-atlas","root":link,"read_only":true}])
        } else {
            json!([])
        };
        assert_eq!(serde_json::from_str::<Value>(links)?, expected);
    }
    Ok(())
}

#[test]
fn inv_v49_sec8_04_replacing_either_root_during_review_revokes_access() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for name in ["repo", "constituent-atlas"] {
        let mut native = Native::new(true)?;
        native.start(&[("reject", "node -p 42")])?;
        native.pending()?;
        let home = native.home.path();
        fs::rename(home.join(name), home.join("retired"))?;
        let replacement = private_dir(home, name)?;
        assert!(!native.transcript()?.contains("review finished"));
        let (events, error) = native.terminal_events()?;
        assert!(error.is_some());
        assert!(
            !events
                .iter()
                .any(|r| r.summary == "User denied tool execution")
        );
        assert!(fs::read_dir(replacement)?.next().is_none());
    }
    Ok(())
}

#[test]
fn inv_v49_sec8_04_06_invalid_grants_and_shield_fail_before_launch() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for case in ["duplicate", "lost-link", "shield"] {
        let mut native = Native::new(case != "shield")?;
        let home = native.home.path();
        match case {
            "duplicate" => {
                let R::WorkspaceSetList { mut sets } = query(&mut native.c, Q::ListWorkspaceSets)?
                else {
                    return Err("workspace sets".into());
                };
                let set = sets.pop().ok_or("set")?;
                command(
                    &mut native.c,
                    C::UpsertWorkspaceSet {
                        set_id: None,
                        display_name: "Duplicate".into(),
                        primary_scope_id: set.primary_scope_id,
                        linked_roots: set.linked_roots,
                    },
                )?;
            }
            "lost-link" => fs::rename(home.join("constituent-atlas"), home.join("retired"))?,
            _ => fs::write(home.join("repo/.hexignore"), "private/**\n")?,
        }
        fs::write(home.join("capture"), "")?;
        native.start(&[("settle", "")])?;
        wait_idle(&mut native.c, &native.sid)?;
        let expected = if case == "lost-link" {
            ErrorCode::StaleAttemptEpoch
        } else {
            ErrorCode::PolicyHardRefusal
        };
        assert_eq!(native.terminal_events()?.1, Some(expected), "{case}");
        assert!(!native.home.path().join("native-started").try_exists()?);
    }
    Ok(())
}

#[test]
fn inv_v415_sec6_03_04_private_native_failure_before_launch() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for (rules, kind) in [(b"private/**\n".as_slice(), "active"), (&[0xff], "error")] {
        let mut native = Native::new(false)?;
        fs::write(native.home.path().join("capture"), "")?;
        fs::write(native.home.path().join("repo/.hexignore"), rules)?;
        native.start(&[("settle", "")])?;
        wait_idle(&mut native.c, &native.sid)?;
        let (events, error) = native.events_with_error()?;
        let error = error.ok_or("unexpected success")?;
        assert_eq!(error.code, ErrorCode::PolicyHardRefusal);
        assert!(events.is_empty() && !native.home.path().join("native-started").try_exists()?);
        assert_eq!(
            error.details,
            Some(format!("native_hexignore_{kind}:codex"))
        );
        assert_eq!(
            error.recovery_action,
            if kind == "active" {
                ErrorRecoveryAction::SwitchBackend {
                    session_id: native.sid.clone(),
                }
            } else {
                ErrorRecoveryAction::None
            }
        );
    }
    Ok(())
}

#[test]
fn inv_v415_sec1_03_codex_refusal_has_only_a_fixed_cause() -> Test {
    let _guard = PROBE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut native = Native::new(false)?;
    native.start(&[("refusal", "")])?;
    wait_idle(&mut native.c, &native.sid)?;
    let (_, error) = native.events_with_error()?;
    let error = error.ok_or("refusal expected")?;
    assert_eq!(error.code, ErrorCode::PolicyHardRefusal);
    assert_eq!(error.details.as_deref(), Some("[cause=acp_stop:refusal]"));
    assert!(!error.message.contains("fixture-only-private-detail"));
    Ok(())
}
