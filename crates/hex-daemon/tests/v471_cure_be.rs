#![forbid(unsafe_code)]
//! Real UDS commands and a loopback DirectLlm peer, following the W33 live fixture.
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
    backend: BackendId,
    bots: Vec<BotId>,
    sid: SessionId,
    tmp: tempfile::TempDir,
}

impl Team {
    fn new() -> Test<Self> {
        let tmp = tempfile::tempdir()?;
        let home = private_dir(tmp.path(), "home")?;
        let repo = private_dir(tmp.path(), "repo")?;
        let peer = TcpListener::bind("127.0.0.1:0")?;
        let backend = BackendId::new(fresh_id());
        let daemon = LiveDaemon::boot(&home, &backend, &peer)?;
        let mut c = daemon.connect()?;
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
        for role in ["Research", "Build", "Inspect"] {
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
                    group_id: group.group_id,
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
            backend,
            bots,
            sid: session.session_id,
            tmp,
        })
    }

    fn start(&mut self) -> Test<TcpStream> {
        send_msg(
            &mut self.c,
            &self.sid,
            "Assign independent work and verify results",
        )?;
        Ok(accept_http_json(&self.peer)?.0)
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

    fn db(&self) -> Test<Connection> {
        Ok(Connection::open_with_flags(
            self.daemon.v2_root.join("db/main.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?)
    }
}

impl Team {
    fn dispatch(&mut self, count: usize) -> Test<Vec<TcpStream>> {
        let mut lead = self.start()?;
        for n in 1..=count {
            lead = self.create(lead, n)?.0;
        }
        send_sse_text(&mut lead, "Assigned", 60)?;
        (0..count)
            .map(|_| Ok(accept_http_json(&self.peer)?.0))
            .collect()
    }

    fn reboot(&mut self, kill: bool, workers: Vec<TcpStream>) -> Test {
        if kill {
            self.daemon.child.kill()?;
        } else {
            self.c.request(&Request::Shutdown)?;
        }
        assert_ne!(self.daemon.child.wait()?.success(), kill);
        drop(workers);
        self.daemon = LiveDaemon::boot(&self.tmp.path().join("home"), &self.backend, &self.peer)?;
        self.c = self.daemon.connect()?;
        query(
            &mut self.c,
            Q::LoadSession {
                session_id: self.sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?;
        Ok(())
    }

    fn count(&self, sql: &str) -> Test<i64> {
        Ok(self.db()?.query_row(sql, [], |r| r.get(0))?)
    }
}

// INV-V47-SEC2-01..03. Hold HTTP bodies open across shutdown so cancellation owns the race.
fn interrupted_batch(kill: bool) -> Test {
    let mut team = Team::new()?;
    let workers = team.dispatch(2)?;
    // Legacy rows have no interruption field.
    if kill {
        let db = Connection::open(team.daemon.v2_root.join("db/main.sqlite"))?;
        assert_eq!(
            db.execute(
                "UPDATE wire_records SET body=json_remove(body,'$.interrupted')
            WHERE kind='CoordinatorWaveState'",
                []
            )?,
            1
        );
    }
    team.reboot(kill, workers)?;
    let (mut lead, request) = accept_http_json(&team.peer)?;
    let prompt = request["messages"].to_string();
    assert!(
        prompt.contains("Interrupted during daemon restart.")
            && prompt.contains("redispatch")
            && prompt.contains("policy")
            && prompt.contains("interrupted"),
        "{prompt}"
    );
    for bot in &team.bots[1..=2] {
        assert!(prompt.contains(bot.as_str()));
    }
    assert_eq!(
        team.count("SELECT count(*) FROM group_tasks WHERE status='waiting'")?,
        2
    );
    assert_eq!(
        team.count("SELECT count(*) FROM wire_timeline WHERE body LIKE '%stale_attempt_epoch%'")?,
        0
    );
    assert_eq!(team.count("SELECT count(*) FROM wire_timeline WHERE body LIKE '%Interrupted during daemon restart.%' AND body LIKE '%info%'")?, 2);
    assert_eq!(
        team.count(
            "SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*' AND attempts=1"
        )?,
        1
    );
    send_sse_text(&mut lead, "Reviewed", 80)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}

#[test]
fn inv_v47_sec2_01_shutdown() -> Test {
    interrupted_batch(false)
}

#[test]
fn inv_v47_sec2_02_03_sigkill_and_recover() -> Test {
    interrupted_batch(true)
}

#[test]
fn inv_v47_sec2_03_real_failure_is_not_restart() -> Test {
    let mut team = Team::new()?;
    let mut workers = team.dispatch(1)?;
    let mut worker = workers.pop().ok_or("specialist")?;
    worker
        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    drop(worker);
    let (mut lead, request) = accept_http_json(&team.peer)?;
    let prompt = request["messages"].to_string();
    assert!(
        prompt.contains("Specialist turn failed. Cause: "),
        "{prompt}"
    );
    assert!(!prompt.contains("Interrupted during daemon restart."));
    assert_eq!(
        team.count("SELECT count(*) FROM group_tasks WHERE status='waiting'")?,
        1
    );
    send_sse_text(&mut lead, "Reviewed failure", 80)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}

#[test]
fn inv_v47_sec2_04_draining_effect_requires_review() -> Test {
    for kill in [false, true] {
        let mut team = Team::new()?;
        let workers = team.dispatch(1)?;
        // Seed the persisted native terminal at the gap before cleanup confirmation.
        let db = Connection::open(team.daemon.v2_root.join("db/main.sqlite"))?;
        db.execute(
            "INSERT INTO live_grants(request,run,turn,attempt,draft,fingerprint,phase,origin)
            SELECT ?,?,linked_turn_id,?,0,'fp','draining','{}' FROM group_tasks",
            [fresh_id(), fresh_id(), fresh_id()],
        )?;
        drop(db);
        team.reboot(kill, workers)?;
        assert_eq!(
            team.count("SELECT count(*) FROM live_grants WHERE phase='review'")?,
            1
        );
        assert_eq!(team.count("SELECT count(*) FROM wire_records WHERE kind='Active' AND body LIKE '%paused_unknown_side_effect%'")?, 1);
        assert_eq!(
            team.count("SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*'")?,
            0
        );
        team.daemon.shutdown()?;
    }
    Ok(())
}

#[test]
fn inv_v47_sec2_03_restart_preserves_reassigned_and_settled_tasks() -> Test {
    let mut team = Team::new()?;
    let workers = team.dispatch(3)?;
    let db = Connection::open(team.daemon.v2_root.join("db/main.sqlite"))?;
    db.execute(
        "UPDATE group_tasks SET owner_bot_id=? WHERE title='Job 1'",
        [team.bots[0].as_str()],
    )?;
    db.execute(
        "UPDATE group_tasks SET status='done' WHERE title='Job 2'",
        [],
    )?;
    db.execute(
        "UPDATE group_tasks SET status='needs_you' WHERE title='Job 3'",
        [],
    )?;
    drop(db);
    team.reboot(true, workers)?;
    let (mut lead, _) = accept_http_json(&team.peer)?;
    assert_eq!(
        team.count(
            "SELECT count(*) FROM group_tasks WHERE title='Job 1' AND status='in_progress'"
        )?,
        1
    );
    assert_eq!(
        team.count("SELECT count(*) FROM group_tasks WHERE title='Job 2' AND status='done'")?,
        1
    );
    assert_eq!(
        team.count("SELECT count(*) FROM group_tasks WHERE title='Job 3' AND status='needs_you'")?,
        1
    );
    send_sse_text(&mut lead, "Review board", 80)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}

#[test]
fn inv_v47_sec2_05_cancel_all_active_assignments() -> Test {
    let mut team = Team::new()?;
    let _workers = team.dispatch(2)?;
    let turn: String =
        team.db()?
            .query_row("SELECT linked_turn_id FROM group_tasks LIMIT 1", [], |r| {
                r.get(0)
            })?;
    command(
        &mut team.c,
        C::CancelTurn {
            session_id: team.sid.clone(),
            turn_id: turn.into(),
        },
    )?;
    wait_idle(&mut team.c, &team.sid)?;
    assert_eq!(
        team.count("SELECT count(*) FROM group_tasks WHERE status='waiting'")?,
        2
    );
    team.daemon.shutdown()
}

#[test]
fn inv_v47_sec2_05_cancel_only_matching_active_assignments() -> Test {
    let mut team = Team::new()?;
    let _workers = team.dispatch(3)?;
    let db = Connection::open(team.daemon.v2_root.join("db/main.sqlite"))?;
    let turn: String = db.query_row(
        "SELECT linked_turn_id FROM group_tasks WHERE title='Job 1'",
        [],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE group_tasks SET status='needs_you' WHERE title='Job 2'",
        [],
    )?;
    db.execute(
        "UPDATE group_tasks SET linked_turn_id=? WHERE title='Job 3'",
        [fresh_id()],
    )?;
    command(
        &mut team.c,
        C::CancelTurn {
            session_id: team.sid.clone(),
            turn_id: turn.into(),
        },
    )?;
    wait_idle(&mut team.c, &team.sid)?;
    assert_eq!(
        team.count("SELECT count(*) FROM group_tasks WHERE title='Job 1' AND status='waiting'")?,
        1
    );
    assert_eq!(
        team.count("SELECT count(*) FROM group_tasks WHERE title='Job 2' AND status='needs_you'")?,
        1
    );
    assert_eq!(
        team.count(
            "SELECT count(*) FROM group_tasks WHERE title='Job 3' AND status='in_progress'"
        )?,
        1
    );
    assert_eq!(
        team.count("SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*'")?,
        0
    );
    team.daemon.shutdown()
}
fn with_native_host(home: PathBuf, run_test: impl FnOnce(&mut Client) -> Test) -> Test {
    use hex_daemon::transport::{HostServices, serve_host};
    let run = private_dir(&home, ".hexagon/v2/run")?;
    let sock = run.join("daemon.sock");
    let server = std::thread::spawn(move || {
        serve_host(&run, [73; 32], HostServices::default().with_home_dir(home))
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut c = loop {
        match Client::connect(&sock, &AppKey::new([73; 32])) {
            Ok(c) => break c,
            Err(_) if Instant::now() < deadline => wait_ms(10),
            Err(e) => return Err(e.into()),
        }
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_test(&mut c)));
    let _ = c.request(&Request::Shutdown)?;
    server.join().map_err(|_| "daemon panic")??;
    result.unwrap_or_else(|e| std::panic::resume_unwind(e))
}

// Private HOME. Only fixture-supplied rg argv can run, never shell text.
const CODEX: &str = r#"import json,sys,os,pathlib,subprocess,random,traceback
sys.excepthook=lambda *exc: sys.stderr.write(''.join(traceback.format_exception(*exc)))
home=pathlib.Path.home()
root=pathlib.Path.cwd()
rw=root.parent/'timbre-atlas'
ro=root.parent/'docs'
atlas=root.parent/'orbit-atlas'
ctx=dict(threadId='bound',turnId='active')
def send(**kw): print(json.dumps(dict(jsonrpc='2.0',**kw)),flush=True)
serial=0
def ask(method,**params):
    global serial
    serial+=1
    send(method=method,id=serial,params=dict(ctx,**params))
    reply=json.loads(next(sys.stdin))
    assert reply['id']==serial,reply
    return reply['result']
def approve(cmd,ok=True,source='agent',cwd=root,actions=None,rg_args=None,**extra):
    key='cmd-'+str(serial)
    if actions is None: actions=[dict(type='unknown',command=cmd)]
    item=dict(id=key,type='commandExecution',source=source,command=cmd,cwd=str(cwd),
              commandActions=actions,status='inProgress',processId=None,aggregatedOutput=None,
              exitCode=None,durationMs=None)
    send(method='item/started',params=dict(ctx,item=item))
    result=ask('item/commandExecution/requestApproval',itemId=key,command=cmd,cwd=str(cwd),
               commandActions=actions,**extra)
    if rg_args and result==dict(decision='accept'):
        if not ok: (home/'unexpected-dispatch').touch()
        out=subprocess.check_output([(home/'rg-path').read_text(),*rg_args],env={},timeout=5)
        if not ok: (home/'unexpected-output').write_bytes(out)
        assert b'R1_visible' in out and b'R1_private' not in out
    assert result==dict(decision='accept' if ok else 'decline'),(cmd,source,actions,result)
    item.update(status='completed' if ok else 'declined',exitCode=0 if ok else None)
    send(method='item/completed',params=dict(ctx,item=item))
def probe(cmd,path,ok=True,kind='listFiles',action=None,**extra):
    approve(cmd,ok,actions=[dict(type=kind,command=action or cmd,path=path)],**extra)
def rg_selection(allowed):
    import shlex
    for d in (root/'rg-tree',atlas):
        for glob in (['*.rs'] if allowed else ['*.gitignore','*.DS_Store']):
            argv=['-g',glob,'R1_',str(d)]
            probe('rg '+shlex.join(argv),d.name,allowed,kind='search',rg_args=argv)
        if not allowed:
            for glob in ('*.gitignore','*.DS_Store'):
                argv=['--files','--glob='+glob,str(d)]
                probe('rg '+shlex.join(argv),d.name,False,rg_args=argv)
def atlas_reads():
    rg_selection(True)
    # INV-V417-SEC1-01/02/04: short_display_path is scoped to a verified segment.
    for op in ('ls -la ', 'rg --files ', 'rg needle '):
        probe(op+str(atlas),atlas.name,kind='search' if op=='rg needle ' else 'listFiles')
    probe('cd '+str(atlas)+' && ls -la',atlas.name,action='ls -la')
    probe('ls '+str(atlas),'atlas')
    for d in (atlas/'docs',root/'a/b/c'):
        probe('ls '+str(d),d.name)
        probe('cat '+str(d/'manual.md'),'manual.md',kind='read')
def atlas_denials():
    # INV-V417-SEC1-07/08: even a matching display hint cannot confer authority.
    for cmd in ('ls /etc','ls ..','ls atlas://','ls alias','ls .env','ls .git','ls '+str(root.parent/'unbound'),
                'touch '+str(atlas/'out'),'echo ok > '+str(atlas/'out')):
        probe(cmd,atlas.name,False)
    cmd='ls '+str(atlas)
    for extra in (dict(grantRoot=str(atlas)),dict(networkApprovalContext=dict(host='example.invalid')),
                  dict(additionalPermissions=dict(network=dict(enabled=True)))):
        probe(cmd,atlas.name,False,**extra)
    for bad in ('other','README.md','atlas://','..','.env','hooks.json'):
        probe(cmd,bad,False)
    probe('ls '+str(atlas/'docs'),'atlas',False)
    probe('cat '+str(root/'a/b/c/manual.md'),'README.md',False,kind='read')
def matrix():
    if atlas.exists(): atlas_denials()
    # INV-V416-SEC1-01..03: inactive permission fields and verified aliases only.
    for key in ('macos','macOs'):
        for value in (None,{},dict(accessibility=False,automation=None)):
            approve('ls .',grantRoot='',additionalPermissions={key:value})
        for value in (True,dict(accessibility=True),dict(automation=['x']),dict(extra={})):
            approve('ls .',False,additionalPermissions={key:value})
    for path in ('../docs',str(root/'../docs'),'/etc'):
        approve('ls',False,additionalPermissions=dict(fileSystem=dict(read=[path])))
    approve('ls --color never README.md',False)
    approve('ls --color=never README.md')
    approve('ls --color never .',False,cwd=ro)
    rng=random.Random(0x41601)
    flags=['--almost-all','--human-readable','--classify','--group-directories-first','--reverse','--size','--color=never']
    for _ in range(8):
        rng.shuffle(flags)
        for d in (root,ro):
            cmd='ls '+' '.join(flags)+' '+str(d)
            approve(cmd)
            approve(cmd, d==ro, actions=[dict(type='listFiles',command=cmd,path='docs')])
    for c in ('ls ..','cd .. && ls','ls /etc','ls docs://','ls .env','ls .git','ls alias','ls --color always .'):
        approve(c,False)
    for flag in ('-L','-alL','-H','--dereference'):
        for d in (root,ro):
            approve('ls '+flag+' '+str(d),False)
    # INV-V47-SEC1-01
    for s in ('agent','userShell','unifiedExecStartup','unifiedExecInteraction'):
        approve('ls -la',source=s)
    for s in ('/etc/passwd','Agent','agent ',None,{'path':'agent'}):
        approve('ls -la',False,source=s)
    approve('ls',False,metadata=dict(item=dict(type='commandExecution',source='agent')))
    approve('ls',False,metadata=dict(source='agent'))
    approve('ls',False,rawInput=dict(source='agent'))
    approve('ls',False,actions=[dict(type='read',command='ls',path='.',source='agent')])
    # INV-V47-SEC1-02
    parts=['ls -la','cat README.md','cat ../timbre-atlas/SPEC.md']
    actions=[dict(type='listFiles',command=parts[0],path='.'),
             dict(type='read',command=parts[1],name='README.md',path='README.md'),
             dict(type='read',command=parts[2],name='SPEC.md',path=str(rw/'SPEC.md'))]
    cmd=' && '.join(parts)
    approve(cmd,actions=actions)
    approve("/bin/zsh -lc '"+cmd+"'",actions=actions)
    for fake in ['cat .env','cat READ','README.md','cat README.md && id','','cat /etc/passwd']:
        approve(cmd,False,actions=[actions[0],dict(actions[1],command=fake),actions[2]])
    for path in ['/etc','SPEC.md','']:
        approve(cmd,False,actions=[actions[0],dict(actions[1],path=path),actions[2]])
    approve(cmd,False,actions=list(reversed(actions)))
    approve('ls',False,actions=[dict(type='write',command='ls')])
    approve(cmd,False,actions=[dict(actions[0],path='README.md'),*actions[1:]])
    for hidden in ('.env','.git/config','.ssh/config','hooks.json'):
        approve('rg "foo '+hidden+'" README.md',False)
    approve("rg -q '</html>' README.md")
    approve("rg -q 'http://www.w3.org/2000/svg' README.md")
    approve('git push',False,actions=[dict(type='read',command='git push')])
    approve("echo 'cat README.md'",False,actions=[actions[1]])
    # INV-V47-SEC1-03
    approve('echo ok > out',cwd=rw)
    approve('echo ok > '+str(rw/'out'))
    approve('ls '+str(ro)+' && echo ok > '+str(rw/'out'))
    approve('cat SPEC.md',cwd=ro)
    approve('cd ../docs && cat SPEC.md')
    for c in ('ls 2>&1','ls 2>/dev/null'):
        approve(c,cwd=ro)
    for c in ('echo ok > out','touch out','ls > out','sort -oout SPEC.md','ls 1>&2','ls >> out'):
        approve(c,False,cwd=ro)
    for c in ('echo x > ','tee ','touch ','sort -o','uniq README.md '):
        approve(c+str(ro/'out'),False)
    # INV-V47-SEC1-04. Reproducible cross product of roots, read heads and forbidden operands.
    rng=random.Random(0x47104)
    for forbidden in ('.env','.git/config','.hexagon/hooks.json','alias/../SPEC.md','hard','.ssh/id_rsa'):
        for d in (root,rw,ro):
            approve(rng.choice(['cat ','head ','wc -l '])+forbidden,False,cwd=d)
    approve("find . -not -path '*/.*'",False)
    for c in ("sed -n '/^# /p' README.md","find clean -not -path '*/.*'",
              'cat ../timbre-atlas/SPEC.md 2>/dev/null','ls 2>&1',
              'cd ../timbre-atlas && cat SPEC.md | head -n 1',
              "echo hello && printf '%s\\n' ok", 'basename README.md && dirname README.md',
              'sort -u README.md | uniq -c | cut -d : -f 1 | tr a b',
              'diff -u README.md ../timbre-atlas/SPEC.md','cmp README.md README.md',
              'shasum -a 256 README.md && sha256sum README.md','true && false',
              'sort -k1,1 README.md | uniq -f1 | cut -d: -f1 | head -n10'):
        approve(c)
    for c in ('cat ../outside','cat ../outside/../timbre-atlas/SPEC.md','git push','rm -rf dir','cat hooks.json',
              'find . -exec id +','sort --compress-program=sh README.md','sort -oout README.md',
              'uniq README.md out','sha256sum -c README.md','rg --pre=sh foo README.md',
              'diff --to-file=/etc/passwd README.md','printf -v var x','ls 2>/dev/null.bad'):
        approve(c,False)
    approve('ls',False,networkApprovalContext=dict(host='example.invalid'))
    approve('ls',False,grantRoot=str(root))
    # INV-V47-SEC1-05
    def entry(path,access='read',kind='path'):
        return dict(access=access,path=dict(type=kind,path=str(path)))
    good=entry(rw/'SPEC.md')
    def perms(entries):
        return dict(fileSystem=dict(entries=entries,globScanMaxDepth=None),network=None)
    def grant(entries):
        r=ask('item/permissions/requestApproval',itemId='perm',permissions=perms(entries))
        assert r['scope']=='turn'
        return r['permissions']
    assert grant([good])['fileSystem']['entries']==[good]
    approve('ls',additionalPermissions=perms([good]))
    assert grant([good]*65)=={}
    approve('ls',False,additionalPermissions=dict(fileSystem=dict(entries=[good],write=[str(root)])))
    approve('ls',False,additionalPermissions=dict(perms([good]),network=dict(enabled=True)))
    for bad in [entry(root,'write'),entry(root,'deny'),entry(root,kind='glob_pattern'),
                entry(root,kind='special'),entry('/etc'),entry(root/'.env'),entry(root/'hard'),
                entry(root/'alias'),entry(root/'../outside'),dict(good,extra=True)]:
        assert grant([good,bad])=={}
        assert grant([bad,good])=={}
        approve('ls',False,additionalPermissions=perms([good,bad]))
    # INV-V47-SEC1-06
    skill='.hexagon/skills/demo/SKILL.md'
    approve('cat '+str(rw/skill))
    approve('cat '+str(ro/skill))
    approve('cat ../timbre-atlas/'+skill)
    approve('cat '+str(rw/'.hexagon/hooks.json'),False)
    approve('cat '+str(rw/skill)+' README.md',False)
    approve('cat '+str(rw/skill)+' | wc README.md',False)
    approve('echo x > '+str(ro/skill),False)
    for path,ok in [('.hexagon/hooks.json',False),(skill,True)]:
        key='edit-'+str(serial)
        item=dict(type='fileChange',id=key,changes=[dict(path=path,kind=dict(type='update'),diff='safe')])
        send(method='item/started',params=dict(ctx,item=item))
        r=ask('item/fileChange/requestApproval',itemId=key)
        assert r['decision']==('accept' if ok else 'decline')
        item['status']='completed' if ok else 'declined'
        send(method='item/completed',params=dict(ctx,item=item))
direct=(home/'direct').read_text() if (home/'direct').exists() else ''
for line in sys.stdin:
    v=json.loads(line)
    if 'id' not in v: continue
    p=v.get('params',{})
    if v['method']=='initialize':
        send(id=v['id'],result=dict(userAgent='codex-cli 0.180.0'))
    elif v['method'] in ('thread/start','thread/resume'):
        ade=p['config']['mcp_servers']['ade']['command']
        resumed=v['method']=='thread/resume'
        if direct: assert v['method']=='thread/start'
        if direct=='plan':
            policy=dict(type='readOnly',networkAccess=False)
            assert p['approvalPolicy']=='on-request'
            send(id=v['id'],result=dict(thread=dict(id='bound'),approvalPolicy='on-request',approvalsReviewer='user',sandbox=policy))
            send(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='bound',status='ready'))
            continue
        assert p['approvalPolicy']=='untrusted' and p['approvalsReviewer']=='user'
        assert p['config']['sandbox_workspace_write']==dict(writable_roots=[str(root),str(rw)],
            network_access=False,exclude_tmpdir_env_var=True,exclude_slash_tmp=True)
        policy=dict(type='workspaceWrite',writableRoots=[str(rw)],networkAccess=False,
                    excludeTmpdirEnvVar=True,excludeSlashTmp=True)
        send(id=v['id'],result=dict(thread=dict(id='bound'),approvalPolicy='untrusted',
                                    approvalsReviewer='user',sandbox=policy))
        send(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='bound',status='ready'))
    elif v['method']=='turn/start':
        assert p['sandboxPolicy']==policy
        send(id=v['id'],result=dict(turn=dict(id='active')))
        if not direct:
            send(method='item/agentMessage/delta',params=dict(ctx,delta='先核对关联仓。'))
            for n,c,o,r in [(12000,2000,150,80),(13000,12000,40,10)]:
                last=dict(inputTokens=n,cachedInputTokens=c,outputTokens=o,reasoningOutputTokens=r)
                total=last.copy() if n==12000 else dict(inputTokens=25000,cachedInputTokens=14000,outputTokens=190,reasoningOutputTokens=90)
                if resumed: total['inputTokens']+=25000
                send(method='thread/tokenUsage/updated',params=dict(ctx,tokenUsage=dict(last=last,total=total)))
        def group_call(name,args):
            req=dict(jsonrpc='2.0',id=1,method='tools/call',params=dict(name=name,arguments=args))
            reply=json.loads(subprocess.check_output([ade],input=json.dumps(req)+'\n',text=True,timeout=20))
            return json.loads(reply['result']['content'][0]['text'])
        if direct:
            req=dict(jsonrpc='2.0',id=2,method='tools/list')
            r=json.loads(subprocess.check_output([ade],input=json.dumps(req)+'\n',text=True,timeout=10))
            assert {t['name'] for t in r['result']['tools']}=={'hex_session_rotate','hex_session_policy_set','ask_question'},r
            if direct=='plan':
                questions=[dict(question_id=i,header='Pick',prompt='Choose?',options=[dict(option_id='one',label='First'),dict(option_id='two',label='Second')]) for i in ['a','b']]
                (home/'asking').touch()
                assert 'one' in str(group_call('ask_question',dict(questions=questions,timeout_ms=800)))
            else:
                approve('ls',actions=[dict(type='listFiles',command='ls',path='.')])
                approve("rg -q '</html>' README.md")
                approve("rg -q 'http://www.w3.org/2000/svg' README.md")
            (home/direct).touch()
        elif not (home/'assigned').exists():
            # INV-V416-SEC1-06: one corrected probe before delegation.
            if atlas.exists():
                atlas_reads()
            else:
                approve('ls ..',False)
                approve('ls -la '+str(ro))
            args=dict(title='Review',delegate=True,owner_bot_id=(home/'owner').read_text(),instruction='Read both')
            assert group_call('group_create_task',args)['delegated']
            (home/'assigned').touch()
        elif not (home/'verified').exists():
            tasks=group_call('group_list_tasks',{})
            assert any(t['owner_bot_id']==(home/'owner').read_text() and t['status']=='in_progress' for t in tasks)
            if (home/'unattended').exists():
                import time
                start=time.monotonic()
                approve("npx --offline playwright --version",False)
                elapsed=time.monotonic()-start
                assert 59 <= elapsed < 65,elapsed
                item=dict(type='fileChange',id='resumed',changes=[dict(path='README.md',kind=dict(type='update'),diff='safe')])
                send(method='item/started',params=dict(ctx,item=item))
                assert ask('item/fileChange/requestApproval',itemId='resumed')['decision']=='accept'
                item['status']='completed'
                send(method='item/completed',params=dict(ctx,item=item))
                approve('git commit -m "feat; drag"')
            else:
                matrix()
            (home/'verified').touch()
        elif not (home/'joined').exists():
            tasks=group_call('group_list_tasks',{})
            [task]=[t for t in tasks if t['owner_bot_id']==(home/'owner').read_text()]
            result=group_call('group_update_task',dict(task_id=task['task_id'],rev=task['rev'],status='done'))
            assert result['status']=='done',result
            (home/'joined').touch()
        else:
            assert resumed, 'contiguous follow-up must resume'
            if atlas.exists(): rg_selection(False)
            (home/'continued').touch()
        send(method='item/agentMessage/delta',params=dict(ctx,delta='reviewed'))
        send(method='turn/completed',params=dict(threadId='bound',turn=dict(id='active',status='completed')))
"#;
fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}

#[cfg(target_os = "macos")]
#[test]
fn inv_v47_sec1_05_only_system_aliases() {
    for (raw, expected) in [
        ("/tmp/repo/file", "/private/tmp/repo/file"),
        ("/var/folders/a", "/private/var/folders/a"),
        (
            "/tmp/repo/symlink/../file",
            "/private/tmp/repo/symlink/../file",
        ),
        ("/tmpx/file", "/tmpx/file"),
    ] {
        assert_eq!(
            hex_agent::live::NativeBinding::workspace_path(Path::new(raw)).as_ref(),
            Path::new(expected)
        );
    }
}

// INV-V47-SEC1-07. Lead -> durable coord-dispatch -> native specialist -> single join.
#[test]
fn inv_v47_sec1_01_through_07_coord_dispatch() -> Test {
    native_peer(false, false, false)
}

#[test]
fn inv_d57_ask_01_02_and_sec1b_hot_switch() -> Test {
    native_peer(true, false, false)
}

#[test]
fn inv_v417_sec1_atlas_coord_dispatch() -> Test {
    native_peer(false, true, false)
}

#[test]
fn inv_v418_sec2_01_to_05_delegated_timeout_then_commit() -> Test {
    native_peer(false, false, true)
}

fn native_peer(direct: bool, atlas: bool, unattended: bool) -> Test {
    use hex_daemon::transport::Reply;
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    for dir in [
        ".",
        ".local",
        ".local/bin",
        ".codex",
        ".hexagon",
        ".hexagon/v2",
    ] {
        private_dir(home, dir)?;
    }
    if atlas {
        private_dir(home, "unbound")?;
        let rg = std::env::split_paths(&std::env::var_os("PATH").ok_or("PATH")?)
            .map(|dir| dir.join("rg"))
            .find(|path| path.is_absolute() && path.is_file())
            .ok_or("rg")?;
        fs::write(home.join("rg-path"), rg.as_os_str().as_encoded_bytes())?;
        for dir in ["orbit-atlas", "repo/rg-tree"] {
            let path = private_dir(home, dir)?;
            fs::write(path.join(".gitignore"), "# R1_private\ntarget/\n")?;
            fs::write(path.join(".DS_Store"), "R1_private")?;
            fs::write(path.join("visible.rs"), "R1_visible")?;
        }
        for dir in ["orbit-atlas/docs", "repo/a/b/c"] {
            let path = private_dir(home, dir)?;
            fs::write(path.join("manual.md"), "needle")?;
        }
    }
    for dir in ["repo", "timbre-atlas", "docs"] {
        let root = private_dir(home, dir)?;
        private_dir(&root, "clean")?;
        fs::write(root.join("README.md"), "hello")?;
        fs::write(root.join("SPEC.md"), "# Spec")?;
        fs::write(root.join("source"), "linked")?;
        fs::hard_link(root.join("source"), root.join("hard"))?;
        std::os::unix::fs::symlink(home, root.join("alias"))?;
        if dir == "repo" {
            std::os::unix::fs::symlink(home, root.join("never"))?;
            for args in [vec!["--color", "never"], vec!["--color=never"]] {
                let output = std::process::Command::new("/bin/ls")
                    .current_dir(&root)
                    .args(&args)
                    .arg("README.md")
                    .output()?;
                assert!(output.status.success());
                let listing = String::from_utf8(output.stdout)?;
                assert!(listing.contains("README.md"));
                assert_eq!(listing.contains("never"), args.len() == 2, "{listing}");
            }
        } else {
            fs::write(root.join("never"), "safe")?;
        }
        let skill = private_dir(&root, ".hexagon/skills/demo")?;
        fs::write(skill.join("SKILL.md"), "safe")?;
    }
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#,
    )?;
    if unattended {
        fs::write(home.join("unattended"), "")?;
    }
    fs::write(home.join("peer.py"), CODEX)?;
    let bin = home.join(".local/bin/codex");
    fs::write(
        &bin,
        r#"#!/bin/sh
case "$1" in
--version) echo 'codex-cli 0.180.0'; exit 0;;
login) echo 'Logged in using ChatGPT'; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
esac
exec /usr/bin/python3 -IBu "$HOME/peer.py" 2>>"$HOME/errors"
"#,
    )?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    assert!(
        Command::new(bin)
            .env_clear()
            .arg("--version")
            .output()?
            .status
            .success()
    );
    with_native_host(home.to_owned(), |c| {
        macro_rules! attest {
            ($kind:expr,$target:expr,$rev:expr,$resource:expr,$decision:expr) => {{
                let Reply::ApprovalAttested(grant) = c.request(&Request::AttestHumanApproval {
                    kind: $kind.into(),
                    target_id: $target.into(),
                    expected_rev_or_pin: $rev,
                    resource_digest: $resource,
                    decision_digest: digest(&$decision)?,
                })?
                else {
                    return Err("attestation denied".into());
                };
                ApprovalReceiptId::new(grant.to_string())
            }};
        }
        let deadline = Instant::now() + Duration::from_secs(25);
        let backend_id = loop {
            let R::BackendList { backends, .. } = query(c, Q::ListBackends { kind_filter: None })?
            else {
                return Err("backends".into());
            };
            if let Some(b) = backends
                .iter()
                .find(|b| b.display_name == "codex" && b.capabilities.streaming)
            {
                break b.backend_id.clone();
            }
            assert!(Instant::now() < deadline, "{backends:?}");
            wait_ms(25);
        };
        let scope = bind_workspace(c, &home.join("repo"))?;
        let mut linked_roots = Vec::new();
        let mut roots = vec![
            (
                "timbre-atlas",
                if atlas { "timbre" } else { "atlas" },
                false,
            ),
            ("docs", "docs", true),
        ];
        if atlas {
            roots.push(("orbit-atlas", "atlas", true));
        }
        for (name, alias, read_only) in roots {
            let linked = bind_workspace(c, &home.join(name))?;
            linked_roots.push(LinkedWorkspaceRoot {
                alias: alias.into(),
                display_name: name.into(),
                read_only,
                workspace_scope_id: linked.scope_id().ok_or("linked scope")?.clone(),
            });
        }
        command(
            c,
            C::UpsertWorkspaceSet {
                set_id: None,
                display_name: "Atlas".into(),
                linked_roots,
                primary_scope_id: scope.scope_id().ok_or("primary scope")?.clone(),
            },
        )?;
        let A::FallbackChainSaved { chain } = command(
            c,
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
        let mut bots = vec![];
        let names = ["Lead", "Review", "Build", "Audit", "Verify"];
        for name in names.into_iter().take(if direct { 2 } else { 5 }) {
            let A::BotSaved { bot } = command(
                c,
                C::UpsertBot {
                    bot_id: None,
                    display_name: name.into(),
                    color_token: "teal".into(),
                    soul_markdown: format!("Identity {name}"),
                    fallback_chain_id: chain.chain_id.clone(),
                    tool_permissions: ToolPermissionProfile::StandardWorkspace,
                    default_workspace_id: None,
                    capability_overrides: None,
                    look_around: None,
                },
            )?
            else {
                return Err("bot".into());
            };
            bots.push(bot.bot_id);
        }
        if direct {
            let A::SessionCreated { session } = command(
                c,
                C::CreateSession {
                    target: SessionTarget::DirectBot {
                        bot_id: bots[0].clone(),
                    },
                    workspace: scope,
                    title: None,
                    is_instant: false,
                },
            )?
            else {
                return Err("direct".into());
            };
            let sid = session.session_id;
            for (mode, step) in [
                (SessionPermissionMode::ReadOnlyPlan, "plan"),
                (SessionPermissionMode::ControlledApproval, "read"),
            ] {
                fs::write(home.join("direct"), step)?;
                command(
                    c,
                    C::SetSessionPermissionMode {
                        session_id: sid.clone(),
                        mode,
                        host_approval_receipt_id: None,
                    },
                )?;
                send_msg(c, &sid, step)?;
                if step == "plan" {
                    let started = Instant::now();
                    while !home.join("asking").exists() {
                        let errors = fs::read_to_string(home.join("errors")).unwrap_or_default();
                        assert!(
                            errors.is_empty() && started.elapsed() < Duration::from_secs(25),
                            "{errors}"
                        );
                        wait_ms(10);
                    }
                    let w = poll_wizard(c, &sid, AskWizardState::Pending)?;
                    let expired = poll_wizard(c, &sid, AskWizardState::ExpiredToNeedsYou)?;
                    assert_eq!(w.wizard_id, expired.wizard_id);
                    assert!(expired.needs_you_item_id.is_some());
                    command(
                        c,
                        C::SubmitAskWizard {
                            wizard_id: w.wizard_id,
                            answers: ["a", "b"]
                                .map(|id| AskWizardDraftAnswer {
                                    question_id: id.into(),
                                    selected_option_ids: vec!["one".into()],
                                    custom_text: None,
                                })
                                .to_vec(),
                        },
                    )?;
                }
                wait_idle(c, &sid)?;
                assert!(
                    home.join(step).exists(),
                    "{:?}",
                    fs::read_to_string(home.join("errors"))
                );
            }
            return Ok(());
        }
        fs::write(home.join("owner"), bots[1].as_str())?;
        let A::GroupSaved { group } = command(
            c,
            C::UpsertGroup {
                group_id: None,
                display_name: "Team".into(),
                color_token: "indigo".into(),
                policy: GroupPolicy {
                    routing_mode: GroupRoutingMode::LeadBot {
                        lead_bot_id: bots[0].clone(),
                    },
                    max_bot_hops: 2,
                },
                member_bot_ids: bots,
            },
        )?
        else {
            return Err("group".into());
        };
        let A::SessionCreated { session } = command(
            c,
            C::CreateSession {
                target: SessionTarget::GroupChat {
                    group_id: group.group_id,
                },
                workspace: scope,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        let sid = session.session_id.clone();
        let R::AppSettings { settings, .. } = query(c, Q::GetAppSettings)? else {
            return Err("settings".into());
        };
        let patch = AppSettingsPatch {
            default_autonomy_tier: Some(AutonomyTier::L2),
            ..Default::default()
        };
        let k = "UpdateAppSettings";
        let d = digest(&settings)?;
        let pin = hex_core::ContentDigest::from_bytes(d).to_hex();
        let grant = attest!(k, "global_app_settings", pin, d, (k, &patch));
        command(
            c,
            C::UpdateAppSettings {
                patch,
                host_approval_receipt_id: Some(grant),
            },
        )?;
        let k = "SetSessionPermissionMode";
        let m = SessionPermissionMode::WorkspaceAuto;
        let rev = session.updated_at_ms.get().to_string();
        let hash = digest(&(
            &sid,
            &session.target,
            &session.workspace,
            session.permission_mode,
        ))?;
        let grant = attest!(k, sid.as_str(), rev, hash, (k, &sid, m));
        command(
            c,
            C::SetSessionPermissionMode {
                session_id: sid.clone(),
                mode: m,
                host_approval_receipt_id: Some(grant),
            },
        )?;
        if unattended {
            command(c, C::SetDebugLogging { enabled: true })?;
        }
        let first_turn = send_msg(c, &sid, "Delegate review")?;
        if unattended {
            let until = Instant::now() + Duration::from_secs(75);
            let mut seen = false;
            while !home.join("joined").exists() {
                let errors = fs::read_to_string(home.join("errors")).unwrap_or_default();
                assert!(errors.is_empty() && Instant::now() < until, "{errors}");
                let R::NeedsYouList { entries, .. } = query(
                    c,
                    Q::ListNeedsYou {
                        workspace_scope_id: None,
                        include_resolved: false,
                    },
                )?
                else {
                    return Err("needs you".into());
                };
                for e in entries {
                    if let NeedsYouDetail::ToolApproval { target, .. } = e.detail {
                        assert!(target.contains("npx"), "{target}");
                        seen = true;
                    }
                }
                wait_ms(200);
            }
            wait_idle(c, &sid)?;
            assert!(seen && home.join("verified").exists());
            let R::NeedsYouList { entries, .. } = query(
                c,
                Q::ListNeedsYou {
                    workspace_scope_id: None,
                    include_resolved: false,
                },
            )?
            else {
                return Err("needs you".into());
            };
            assert!(
                !entries
                    .iter()
                    .any(|e| matches!(e.detail, NeedsYouDetail::ToolApproval { .. }))
            );
            let A::DebugBundleExported { archive_path, .. } = command(
                c,
                C::ExportDebugBundle {
                    workspace_scope_id: None,
                },
            )?
            else {
                return Err("export".into());
            };
            let events = fs::read_to_string(archive_path)?;
            for label in [
                "npx_l2",
                "\"delegated_specialist\":true",
                "\"state\":\"timeout\"",
                "resumed_human",
                "allow_scoped",
                "lock_acquired",
            ] {
                assert!(events.contains(label), "{label}");
            }
            assert!(!events.contains("Delegate review") && !events.contains("playwright"));
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_secs(45);
        let mut approved = false;
        while !home.join("joined").exists() {
            let errors = fs::read_to_string(home.join("errors")).unwrap_or_default();
            assert!(errors.is_empty() && Instant::now() < deadline, "{errors}");
            let R::NeedsYouList { entries, .. } = query(
                c,
                Q::ListNeedsYou {
                    workspace_scope_id: None,
                    include_resolved: false,
                },
            )?
            else {
                return Err("needs you".into());
            };
            for e in entries {
                let NeedsYouDetail::ToolApproval {
                    approval_id,
                    target,
                    ..
                } = &e.detail
                else {
                    continue;
                };
                assert!(
                    !approved && target.contains(".hexagon/skills/demo/SKILL.md"),
                    "{target}"
                );
                assert!(e.requires_host_approval_receipt);
                assert_eq!(e.severity, NeedsYouSeverity::High);
                let res = ToolApprovalResolution::ApprovedOnce;
                let resolve = |receipt| C::ResolveToolApproval {
                    session_id: sid.clone(),
                    approval_id: approval_id.clone(),
                    resolution: res,
                    note: None,
                    host_approval_receipt_id: receipt,
                };
                assert!(matches!(
                    c.ping(cmd_frame(resolve(None)))?,
                    ServerFrame::Error { .. }
                ));
                let k = "ResolveToolApproval";
                let choice = (k, &sid, approval_id, res, None::<&String>);
                let receipt = attest!(
                    k,
                    approval_id.as_str(),
                    e.rev.get().to_string(),
                    digest(&e)?,
                    choice
                );
                command(c, resolve(Some(receipt.clone())))?;
                assert!(matches!(
                    c.ping(cmd_frame(resolve(Some(receipt))))?,
                    ServerFrame::Error { .. }
                ));
                approved = true;
            }
            wait_ms(20);
        }
        wait_idle(c, &sid)?;
        assert!(approved && home.join("verified").exists());
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("missing team timeline".into());
        };
        assert!(snapshot.entries.iter().any(|e| matches!(&e.kind,
            TimelineEntryKind::AssistantMessage { text, .. } if text.contains("先核对关联仓"))));
        assert!(snapshot.entries.iter().any(|e| matches!(&e.kind,
            TimelineEntryKind::AssistantMessage { tool_receipts, .. }
                if tool_receipts.iter().any(|r| r.tool_name == "native_permission_denied"
                    && r.status == ToolExecutionStatus::Failed))));
        if atlas {
            let lead = snapshot
                .entries
                .iter()
                .find_map(|entry| match &entry.kind {
                    TimelineEntryKind::AssistantMessage {
                        turn_id,
                        tool_receipts,
                        ..
                    } if turn_id == &first_turn => Some(tool_receipts),
                    _ => None,
                })
                .ok_or("missing lead turn")?;
            assert!(lead.iter().any(|r| r.tier == ToolExecutionTier::ReadChip
                && r.status == ToolExecutionStatus::Committed));
            assert!(
                !lead
                    .iter()
                    .any(|r| r.tool_name == "native_permission_denied")
            );
        }
        let db = Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let count: i64 = db.query_row("SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-dispatch:*' AND state='completed'", [], |r| r.get(0))?;
        assert_eq!(count, 1);
        // Intervening specialist entries can invalidate the lead watermark.
        // The next contiguous message must actually use thread/resume.
        let followup = send_msg(c, &sid, "Confirm closure")?;
        wait_idle(c, &sid)?;
        if atlas {
            assert!(!home.join("unexpected-dispatch").exists());
            assert!(!home.join("unexpected-output").exists());
            let R::SessionLoaded { snapshot } = query(
                c,
                Q::LoadSession {
                    session_id: sid.clone(),
                    since_seq: None,
                    limit: None,
                },
            )?
            else {
                return Err("followup".into());
            };
            assert!(!serde_json::to_string(&snapshot)?.contains("R1_private"));
            let mut denied = false;
            for entry in &snapshot.entries {
                if let TimelineEntryKind::AssistantMessage {
                    turn_id,
                    tool_receipts,
                    ..
                } = &entry.kind
                    && turn_id == &followup
                {
                    denied |= tool_receipts
                        .iter()
                        .any(|r| r.tool_name == "native_permission_denied");
                    assert!(
                        !tool_receipts
                            .iter()
                            .any(|r| r.tier == ToolExecutionTier::ReadChip)
                    );
                }
            }
            assert!(denied);
        }
        assert!(
            home.join("continued").exists(),
            "{:?}",
            fs::read_to_string(home.join("errors"))
        );
        Ok(())
    })
}

// INV-V47-SEC1-08. Run alongside perm_rearch_d57 and v42_tos_compliance (INV-TOS-01..11).
#[test]
fn inv_v47_sec1_08_production_budgets() {
    let prod = |src: &str| {
        src.split("#[cfg(test)]\nmod ")
            .next()
            .unwrap_or_default()
            .lines()
            .count()
    };
    let intent = prod(include_str!(
        "../src/transport/wire/turns/live/native/action_intent.rs"
    ));
    assert!(intent <= 380);
    assert!(
        intent
            + prod(include_str!(
                "../src/transport/wire/turns/live/native/approval_parse.rs"
            ))
            <= 450
    );
    assert!(
        include_str!("../../hex-agent/src/live/native/engine_policy.rs")
            .lines()
            .count()
            <= 220
    );
    assert!(
        prod(include_str!(
            "../src/transport/wire/turns/live/tools/shell_risk.rs"
        )) <= 450
    );
    assert!(
        include_str!("../../hex-agent/src/live/native/codex_app_server.rs")
            .lines()
            .count()
            <= 450
    );
}

#[test]
fn inv_d57_draft_01_02_retire_preserves_independent_writer_only() -> Test {
    let mut t = Team::new()?;
    for (text, stash, expected) in [
        ("draft", None, true),
        ("", Some("stash"), true),
        ("", None, false),
    ] {
        let A::SessionCreated { session } = command(
            &mut t.c,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: t.bots[0].clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        let sid = session.session_id;
        let save = |window: &str, base: u64, queue: Value| {
            serde_json::from_value::<C>(
                json!({"op":"save_session_draft","session_id":sid,"text":text,"stashed_text":stash,"base_revision":base,"window_id":window,"queued_messages":queue}),
            )
        };
        command(
            &mut t.c,
            save(
                "writer",
                0,
                json!([{"id":"q","text":"one","mentions":[],"created_at_ms":42}]),
            )?,
        )?;
        command(
            &mut t.c,
            serde_json::from_value(
                json!({"op":"send_message","session_id":sid,"text":"one","retire_queued_item_id":"q","attachments":[],"mentions":[]}),
            )?,
        )?;
        let R::SessionDraft { draft } = query(
            &mut t.c,
            Q::GetSessionDraft {
                session_id: sid.clone(),
            },
        )?
        else {
            return Err("draft".into());
        };
        if expected {
            let d = draft.ok_or("lost draft")?;
            assert_eq!(d.revision.get(), 2);
            assert!(!d.writer_window_id.is_empty());
            assert!(matches!(
                command(&mut t.c, save("other", 1, json!([]))?)?,
                A::SessionDraftConflict { .. }
            ));
            assert!(matches!(
                command(&mut t.c, save("writer", 1, json!([]))?)?,
                A::SessionDraftSaved { .. }
            ));
        } else {
            assert!(draft.is_none_or(|d| d.writer_window_id.is_empty()));
        }
        let (mut io, _) = accept_http_json(&t.peer)?;
        send_sse_text(&mut io, "Done", 50)?;
        wait_idle(&mut t.c, &sid)?;
    }
    t.daemon.shutdown()
}

#[test]
fn inv_d57_i18n_02_display_and_identity_are_separate() -> Test {
    use hex_daemon::store::runtime::coalesce::{FyiCoalescer, FyiNotice, GroupNoticeKind};
    let mut queue = FyiCoalescer::default();
    for (id, title) in [
        ("private-id", "Review CLI"),
        ("private-id", "review cli"),
        ("other-id", "Review CLI"),
    ] {
        queue.push(
            FyiNotice {
                bot_id: id.into(),
                bot_display_name: "画面".into(),
                title: title.into(),
                detail: "".into(),
                kind: GroupNoticeKind::LookAroundSuggestion,
                timestamp_ms: 0,
            },
            0,
        );
    }
    let batch = queue.poll_due(2000).ok_or("no batch")?;
    assert_eq!(batch.items.len(), 2);
    assert_eq!(
        batch.merged_summary,
        "[画面] Review CLI (x2)\n[画面] Review CLI"
    );
    Ok(())
}
fn sample_manifest(id: &str, bin: &Path, sha: Sha256Hex) -> CliAdapterManifest {
    CliAdapterManifest {
        manifest_id: id.into(),
        display_name: "Tier 0 Test CLI".into(),
        bin_path: bin.to_string_lossy().into_owned(),
        bin_sha256: Some(sha),
        new_args: vec!["--plain".into()],
        resume_args: vec!["--resume".into(), "{session_id}".into()],
        session_id_regex: Some("^[A-Za-z0-9_-]+$".into()),
        transcript_glob: Some("transcripts/*.jsonl".into()),
        env_allowlist: vec!["LANG".into()],
        supports_slash_escape: true,
        enabled: true,
        updated_at_ms: SafeU64::ZERO,
    }
}
#[test]
fn inv_d57_cli_01_exact_validation_and_zero_writes() -> Test {
    let mut t = Team::new()?;
    let dir = private_dir(t.tmp.path(), "山泉")?;
    let file = dir.join("适配器");
    let mut check = |path: &Path, reason: &str| -> Test {
        let mut manifest = sample_manifest("missing", path, "0".repeat(64).into());
        manifest.enabled = false;
        let ServerFrame::Error { error, .. } =
            t.c.ping(cmd_frame(C::UpsertCliAdapterManifest {
                manifest,
                host_approval_receipt_id: None,
            }))?
        else {
            return Err("accepted invalid executable".into());
        };
        assert_eq!(error.code, ErrorCode::ValidationFailed);
        assert_eq!(error.message, reason);
        Ok(())
    };
    let link = t.tmp.path().join("alias");
    std::os::unix::fs::symlink(&dir, &link)?;
    let alias = link.join("适配器");
    check(
        &alias,
        "Executable file does not exist at the specified path.",
    )?;
    fs::write(&file, "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    check(
        &file,
        "Check executable file permissions and ensure it is not group or world writable.",
    )?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
    check(
        &alias,
        "Use a canonical absolute executable path without symbolic links.",
    )?;
    check(&file, "Executable SHA-256 digest does not match.")?;
    assert!(
        matches!(query(&mut t.c,Q::ListCliAdapterManifests)?,R::CliAdapterManifestList{manifests} if manifests.is_empty())
    );
    t.daemon.shutdown()
}
fn poll_wizard(c: &mut Client, sid: &SessionId, state: AskWizardState) -> Test<AskWizardView> {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if let R::AskWizardList { wizards, .. } = query(
            c,
            Q::ListAskWizards {
                session_id: sid.clone(),
                include_terminal: true,
            },
        )? && let Some(w) = wizards.into_iter().find(|w| w.state == state)
        {
            return Ok(w);
        }
        wait_ms(10);
    }
    Err(format!("missing wizard state {state:?}").into())
}

#[test]
fn v48_reopens_v47_schema_and_rejects_downgrade() -> Test {
    use hex_daemon::upgrade::{self, System};
    let temp = tempfile::tempdir()?;
    let run = private_dir(temp.path(), "run")?;
    let schema = || -> Test<Vec<String>> {
        let db = Connection::open_with_flags(
            temp.path().join("db/main.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut stmt = db.prepare("SELECT sql FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    drop(upgrade::open_for_version(&run, &System, "4.7.0")?);
    let before = schema()?;
    assert!(!before.is_empty());
    let upgraded = upgrade::open(&run, &System)?;
    assert_eq!(
        upgrade::status(&upgraded)?.current_version,
        option_env!("HEX_APP_VERSION").unwrap_or("4.19.0")
    );
    drop(upgraded);
    assert!(before == schema()?);
    assert!(matches!(
        upgrade::open_for_version(&run, &System, "4.7.0"),
        Err(hex_daemon::Error::Denied)
    ));
    Ok(())
}
