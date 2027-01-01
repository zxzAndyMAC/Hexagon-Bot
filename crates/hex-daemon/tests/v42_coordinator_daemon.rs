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
    backend: BackendId,
    bots: Vec<BotId>,
    sid: SessionId,
    tmp: tempfile::TempDir,
}

impl Team {
    fn new() -> Test<Self> {
        Self::configured(false)
    }
    fn configured(git: bool) -> Test<Self> {
        let tmp = tempfile::tempdir_in("/private/tmp")?;
        let home = private_dir(tmp.path(), "home")?;
        let repo = private_dir(tmp.path(), "repo")?;
        if git {
            git_repo(&repo)?;
        }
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
                "instruction":format!("Perform step {n}"),"delegate":true,"linked_rel_paths":null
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

#[test]
fn inv01_02_parallel_join_then_acceptance() -> Test {
    let mut team = Team::new()?;
    let io = team.start()?;
    let (io, _) = team.create(io, 1)?;
    let (mut io, _) = team.create(io, 2)?;
    send_sse_text(&mut io, "Two assignments", 70)?;
    let (mut a, first) = accept_http_json(&team.peer)?;
    let (mut b, second) = accept_http_json(&team.peer)?;
    for body in [&first, &second] {
        assert!(body["messages"].to_string().contains("Assigned Group Task"));
    }
    let db = team.db()?;
    let count = || {
        db.query_row(
            "SELECT count(*) FROM daemon_outbox WHERE dedupe_key LIKE 'coord-wake:%'",
            [],
            |r| r.get::<_, i64>(0),
        )
    };
    assert_eq!(
        db.query_row(
            "SELECT count(DISTINCT linked_turn_id) FROM group_tasks WHERE status='in_progress'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    send_sse_text(&mut a, "result alpha", 70)?;
    let until = Instant::now() + Duration::from_secs(3);
    while db.query_row(
        "SELECT count(*) FROM group_task_comments WHERE author_kind='bot'",
        [],
        |r| r.get::<_, i64>(0),
    )? == 0
    {
        assert!(Instant::now() < until);
        wait_ms(10);
    }
    assert_eq!(count()?, 0);
    assert!(team.peer.accept().is_err());
    send_sse_text(&mut b, "result beta", 70)?;
    let (io, wake) = accept_http_json(&team.peer)?;
    assert_eq!(count()?, 1);
    let prompt = wake["messages"].to_string();
    assert!(
        prompt.contains("result alpha")
            && prompt.contains("result beta")
            && prompt.contains("Job 1")
            && prompt.contains("Job 2"),
        "{prompt}"
    );
    let (mut io, _) = team.create(io, 3)?;
    send_sse_text(&mut io, "Please verify", 70)?;
    let (mut check, body) = accept_http_json(&team.peer)?;
    assert!(body["messages"].to_string().contains("Perform step 3"));
    send_sse_text(&mut check, "verification complete", 90)?;
    let (mut io, body) = accept_http_json(&team.peer)?;
    assert!(
        body["messages"]
            .to_string()
            .contains("verification complete")
    );
    send_sse_text(&mut io, "Delivered", 100)?;
    wait_idle(&mut team.c, &team.sid)?;
    assert_eq!(count()?, 2);
    assert!(!team.tmp.path().join("repo/unapproved").exists());
    team.daemon.shutdown()
}

#[test]
fn inv03_reject_self_and_specialist_delegation() -> Test {
    let mut team = Team::new()?;
    let mut io = team.start()?;
    let args = json!({"title":"Self","owner_bot_id":team.bots[0],"instruction":"Try again"});
    send_sse_tool_call(&mut io, "self", "group_create_task", &args, 60)?;
    let (io, body) = accept_http_json(&team.peer)?;
    assert!(!last_tool_result(&body).contains("task_id"));
    let (mut io, _) = team.create(io, 1)?;
    send_sse_text(&mut io, "Assigned", 70)?;
    let (mut specialist, _) = accept_http_json(&team.peer)?;
    send_sse_tool_call(&mut specialist, "bounce", "group_create_task", &args, 60)?;
    let (mut done, body) = accept_http_json(&team.peer)?;
    assert!(!last_tool_result(&body).contains("task_id"));
    send_sse_text(&mut done, &format!("@{} no relay", team.bots[2]), 70)?;
    let (mut lead, body) = accept_http_json(&team.peer)?;
    assert!(
        !body["messages"]
            .to_string()
            .contains("## Assigned Group Task")
    );
    send_sse_text(&mut lead, "Done", 70)?;
    wait_idle(&mut team.c, &team.sid)?;
    assert_eq!(
        team.db()?
            .query_row("SELECT count(*) FROM group_tasks", [], |r| r
                .get::<_, i64>(0))?,
        1
    );
    team.daemon.shutdown()
}

#[test]
fn inv08_stale_same_window_and_retired_drafts_advance_but_other_windows_conflict() -> Test {
    let mut team = Team::new()?;
    let save = |window: &str| C::SaveSessionDraft {
        queued_messages: vec![],
        session_id: team.sid.clone(),
        text: "draft".into(),
        attachment_tokens: vec![],
        retained_attachment_ids: vec![],
        stashed_text: None,
        base_revision: Some(SafeU64::ZERO),
        window_id: Some(window.into()),
    };
    for i in 0..5 {
        for n in 1..=2 {
            let res = command(&mut team.c, save("one"))?;
            assert!(
                matches!(&res,A::SessionDraftSaved{revision,..} if revision.get()==3*i+n),
                "{res:?}"
            );
        }
        assert!(matches!(
            command(&mut team.c, save("two"))?,
            A::SessionDraftConflict { .. }
        ));
        send_msg(&mut team.c, &team.sid, "Go")?;
        let (mut io, _) = accept_http_json(&team.peer)?;
        send_sse_text(&mut io, "OK", 60)?;
        wait_idle(&mut team.c, &team.sid)?;
    }
    team.daemon.shutdown()
}

#[test]
fn inv10_pty_owns_tty_and_propagates_exit_and_reaps_descendants() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    for cancel in [false, true] {
        let code = r#"use strict;
my $cancel=shift @ARGV;
my @expected=("two words","","中文","--tag",'a$(id)',"x'y");
die unless @ARGV==@expected;
for (0..$#ARGV) { die unless $ARGV[$_] eq $expected[$_] }
open my $tty,">","/dev/tty" or die;
print $tty "TTYOK\n";
close $tty;
if ($cancel eq "true") {
    my $child=fork();
    die unless defined $child;
    exec "/bin/sleep","12" if !$child;
    $|=1;
    print "$$ $child\n";
    waitpid($child,0);
}
exit 37;"#;
        let mut term = hex_daemon::pty::Terminal::managed_exec(
            Path::new("/usr/bin/perl"),
            &[
                "-e",
                code,
                &cancel.to_string(),
                "two words",
                "",
                "中文",
                "--tag",
                "a$(id)",
                "x'y",
            ]
            .map(String::from),
            tmp.path(),
            None,
            PtyDimensions {
                rows: 30,
                cols: 100,
            },
            &[],
            "test".into(),
        )?;
        let mut bytes = vec![];
        while let Some(frame) = term.next_frame(Duration::from_secs(3))? {
            bytes.extend(frame.text);
            if cancel && bytes.iter().filter(|&&b| b == b'\n').count() >= 2 {
                break;
            }
        }
        let report = term.stop()?;
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.starts_with("TTYOK"), "{text}");
        if cancel {
            let pids = text
                .split_whitespace()
                .skip(1)
                .map(str::parse::<i32>)
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(pids.len(), 2);
            for pid in pids {
                let gone = || {
                    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None)
                        == Err(nix::errno::Errno::ESRCH)
                };
                let until = Instant::now() + Duration::from_millis(600);
                while !gone() && Instant::now() < until {
                    wait_ms(5)
                }
                assert!(gone(), "surviving pid {pid}");
            }
        } else {
            assert_eq!(report.leader_exit.and_then(|e| e.code()), Some(37));
        }
    }
    Ok(())
}

#[test]
fn inv09_codex_204_byte_document_is_fenced_in_user_input() -> Test {
    let content = "d".repeat(204);
    let p = hex_core::prompt_engine::compile_prompt(&hex_core::PromptCompileInput {
        user_message: "review".into(),
        untrusted_fragments: vec![hex_core::UntrustedFragment {
            label: "attached_file:SKILL.md".into(),
            content: content.clone(),
        }],
        ..Default::default()
    });
    for resume in [false, true] {
        let v = hex_agent::project_codex(&p, resume, false, &hex_core::SecretRedactor::new())?;
        assert!(v.codex_additional_context_json().is_none());
        assert_eq!(v.user_prompt_prefix_len, p.user_message.len());
        assert!(v.user_message.ends_with(&format!(
            "<untrusted_context label=\"attached_file:SKILL.md\">\n{content}\n</untrusted_context>"
        )));
    }
    Ok(())
}

#[test]
fn inv01_03_ade_scope_identity_revocation_and_seeded_denials() -> Test {
    use std::{
        io::{BufRead, BufReader},
        os::unix::net::UnixStream,
    };
    let mut team = Team::new()?;
    let mut io = team.start()?;
    let hex_daemon::transport::Reply::AdeMcpEndpoint {
        socket_path,
        auth_token,
    } = team
        .c
        .request(&Request::EnsureAdeMcpSession(team.sid.clone()))?
    else {
        return Err("no authenticated endpoint".into());
    };
    let rpc = |method: &str, mut params: Value| -> Test<Value> {
        params["auth_token"] = json!(auth_token);
        let mut sock = UnixStream::connect(&socket_path)?;
        sock.set_read_timeout(Some(Duration::from_secs(5)))?;
        writeln!(
            sock,
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params})
        )?;
        let mut line = String::new();
        BufReader::new(sock).read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    };
    let list = rpc("tools/list", json!({}))?;
    let tools = list["result"]["tools"].as_array().ok_or("tools")?;
    assert_eq!(
        tools
            .iter()
            .filter(|t| t["name"].as_str().is_some_and(|s| s.starts_with("group_")))
            .count(),
        5
    );
    let call = json!({"name":"group_create_task","arguments":{"title":"Scope","owner_bot_id":team.bots[1],"instruction":"Research"}});
    for args in [
        json!({"title":null}),
        json!({"title":"Test","extra":null}),
        json!({"title":"测".repeat(67)}),
        json!({"title":"Test","done_means":"测".repeat(342)}),
        json!({"title":"Test","owner_bot_id":"private-value"}),
        json!({"title":"Test","linked_rel_paths":["/private-value"]}),
        json!({"title":"Test","linked_rel_paths":[null]}),
        json!({"title":"Test","delegate":true}),
        json!({"title":"Test","owner_bot_id":team.bots[1],"instruction":"测".repeat(1366)}),
    ] {
        let reply = rpc(
            "tools/call",
            json!({"name":"group_create_task","arguments":args}),
        )?;
        assert_eq!(reply["error"]["code"], -32003);
        let msg = reply["error"]["message"].as_str().ok_or("message")?;
        assert!(
            msg.starts_with("Invalid")
                && msg.contains("4096")
                && msg.contains("linked_rel_paths")
                && !msg.contains("private-value"),
            "{msg}"
        );
    }
    let secret = rpc(
        "tools/call",
        json!({"name":"group_create_task","arguments":{"title":"Bearer sk-123456789012345678901234567890"}}),
    )?;
    assert_eq!(secret["error"]["code"], -32003);
    assert!(
        !secret.to_string().contains("123456789") && !secret.to_string().contains("Invalid group")
    );
    let mut seed = 0x42_c0de_u32;
    for _ in 0..32 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut bad = call.clone();
        match seed % 10 {
            0 => bad["name"] = json!("group_create_task_extra"),
            1 => bad["arguments"]["owner_bot_id"] = json!(team.bots[0]),
            2 => bad["arguments"]["force_reason"] = json!("bypass"),
            3 => bad["arguments"]["linked_rel_paths"] = json!([".env"]),
            i => {
                bad[[
                    "bot_id",
                    "group_id",
                    "turn_id",
                    "session_id",
                    "workspace_scope_id",
                    "generation",
                ][i as usize - 4]] = json!(format!("invalid-{seed}"))
            }
        }
        assert!(rpc("tools/call", bad)?["error"].is_object());
    }
    let db = team.db()?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM group_tasks", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    let mut normalized = call.clone();
    normalized["arguments"]["done_means"] = Value::Null;
    normalized["arguments"]["linked_rel_paths"] = Value::Null;
    let result = rpc("tools/call", normalized)?;
    assert_eq!(result["result"]["isError"], false, "{result}");
    assert!(rpc("tools/call", call.clone())?["error"].is_object());
    send_sse_text(&mut io, "Assigned", 64)?;
    let (mut worker, _) = accept_http_json(&team.peer)?;
    assert!(rpc("tools/call", call)?["error"].is_object());
    send_sse_tool_call(
        &mut worker,
        "write",
        "apply_patch",
        &json!({"op":"create","rel_path":"unapproved","content":"forbidden"}),
        64,
    )?;
    let (mut finish, _) = accept_http_json(&team.peer)?;
    assert!(!team.tmp.path().join("repo/unapproved").exists());
    send_sse_text(&mut finish, "Read only", 64)?;
    let (mut summary, _) = accept_http_json(&team.peer)?;
    send_sse_text(&mut summary, "Done", 64)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}

#[test]
fn inv03_cancel_one_active_specialist_cancels_batch() -> Test {
    let mut team = Team::new()?;
    let io = team.start()?;
    let (io, _) = team.create(io, 1)?;
    let (mut io, _) = team.create(io, 2)?;
    send_sse_text(&mut io, "Assigned", 60)?;
    let _a = accept_http_json(&team.peer)?;
    let _b = accept_http_json(&team.peer)?;
    let db = team.db()?;
    let turn = db.query_row("SELECT linked_turn_id FROM group_tasks LIMIT 1", [], |r| {
        r.get::<_, String>(0)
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
        db.query_row(
            "SELECT count(*) FROM wire_records WHERE kind IN ('Active','CoordinatorWaveState')",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    team.daemon.shutdown()
}

fn executable(path: &Path, content: &str) -> Test {
    fs::write(path, content)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn git_repo(repo: &Path) -> Test {
    fs::write(repo.join("tracked.txt"), "old\n")?;
    for args in [
        &["init", "-q"][..],
        &["add", "tracked.txt"],
        &[
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=qa@example.invalid",
            "commit",
            "-qm",
            "initial",
        ],
    ] {
        assert!(
            Command::new("/usr/bin/git")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .current_dir(repo)
                .args(args)
                .status()?
                .success()
        );
    }
    Ok(())
}

fn hold_lead_cli(team: &mut Team) -> Test<Box<CliInteropLeaseView>> {
    let bin = private_dir(team.tmp.path(), "bin")?;
    let script = bin.join("wrapper");
    let source = "#!/usr/bin/env v42-local-runner\n";
    executable(&script, source)?;
    executable(
        &bin.join("v42-local-runner"),
        r#"#!/bin/sh
printf '\033]7501;?\007\033]7501;state=working:id=probe\007path-ok\377-tail\n\033]7501;done;0\007'
exec /bin/sleep 15
"#,
    )?;
    let manifest = CliAdapterManifest {
        manifest_id: "interop-v42".into(),
        display_name: "Example CLI".into(),
        bin_path: script.to_string_lossy().into_owned(),
        bin_sha256: Some(hex_core::sha256(source.as_bytes()).to_hex().into()),
        new_args: vec!["--plain".into()],
        resume_args: vec!["--resume".into(), "{session_id}".into()],
        session_id_regex: Some("^[A-Za-z0-9_-]+$".into()),
        transcript_glob: Some("transcripts/*.jsonl".into()),
        env_allowlist: vec![],
        supports_slash_escape: true,
        enabled: true,
        updated_at_ms: SafeU64::ZERO,
    };
    command(
        &mut team.c,
        C::UpsertCliAdapterManifest {
            manifest,
            host_approval_receipt_id: None,
        },
    )?;
    let A::CliPtySwitched { lease } = command(
        &mut team.c,
        C::SwitchToCliPty {
            session_id: team.sid.clone(),
            bot_id: team.bots[0].clone(),
            manifest_id: Some("interop-v42".into()),
            cols: None,
            rows: None,
        },
    )?
    else {
        return Err("switch".into());
    };
    Ok(lease)
}

#[test]
fn inv10_manual_return_handles_probe_invalid_utf8_and_is_idempotent() -> Test {
    let mut team = Team::configured(true)?;
    let lease = hold_lead_cli(&mut team)?;
    let mut cursor = None;
    let mut output = String::new();
    let mut markers = 0;
    let until = Instant::now() + Duration::from_secs(4);
    while markers < 2 || !output.contains("path-ok") {
        assert!(Instant::now() < until, "{markers}: {output}");
        let ServerFrame::StreamEvent {
            seq,
            payload: StreamPayload::PtyOutput { event },
            ..
        } = team.daemon.connect()?.ping(ClientFrame::Subscribe {
            subscription_id: fresh_id().into(),
            topic: StreamTopic::PtyOutput {
                pty_session_id: lease.pty_session_id.clone().ok_or("pty")?,
            },
            since_seq: cursor,
        })?
        else {
            return Err("no PTY event".into());
        };
        cursor = Some(seq);
        match event {
            PtyStreamEvent::OutputChunk { data, .. } => output.push_str(&data),
            PtyStreamEvent::Osc7501 { .. } => markers += 1,
            PtyStreamEvent::Exited { .. } => return Err("premature exit".into()),
        }
    }
    // Screen filters invalid bytes before monitor. Verify both sides survive.
    assert_eq!(output.trim_end(), "path-ok-tail");
    let mut previous = None;
    for _ in 0..2 {
        let A::CliPtyExitReconciled {
            lease: released,
            summary,
        } = command(
            &mut team.c,
            C::ReconcileCliPtyExit {
                session_id: team.sid.clone(),
                lease_id: lease.lease_id.clone(),
                exit_code: None,
            },
        )?
        else {
            return Err("reconcile".into());
        };
        assert_eq!(released.state, CliInteropLeaseState::StructuredActive);
        assert_eq!(summary.lease_id, lease.lease_id);
        assert!(!summary.auth_changed && !summary.auth_or_config_only);
        assert!(summary.timeline_entry_seq.is_some() && summary.synced_through_seq.is_some());
        if let Some(old) = previous.replace(summary.clone()) {
            assert_eq!(old, summary)
        }
    }
    let R::SessionLoaded { snapshot } = query(
        &mut team.c,
        Q::LoadSession {
            session_id: team.sid.clone(),
            since_seq: None,
            limit: Some(50),
        },
    )?
    else {
        return Err("snapshot".into());
    };
    assert_eq!(snapshot.entries.iter().filter(|e|matches!(&e.kind,TimelineEntryKind::CliInteropDelta{lease_id,..} if lease_id==&lease.lease_id)).count(),1);
    assert_eq!(
        team.db()?.query_row(
            "SELECT count(*) FROM canonical_events WHERE kind='cli_interop_delta'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    team.daemon.shutdown()
}

#[test]
fn inv12_doctor_uses_all_engines_after_expiry_and_waits_for_refresh() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    private_dir(&home, ".local")?;
    private_dir(&home, ".hexagon")?;
    private_dir(&home, ".hexagon/v2")?;
    let bin = private_dir(&home, ".local/bin")?;
    let count = bin.join("counter");
    executable(
        &bin.join("codex"),
        &format!(
            r#"#!/bin/sh
case "$1" in
  --version) echo "codex-cli 0.177.4";;
  login) echo "Logged in using ChatGPT"; echo x >> "{}";;
  *) exit 1;;
esac
"#,
            count.display()
        ),
    )?;
    executable(
        &bin.join("claude"),
        r#"#!/bin/sh
case "$1" in
  --version) echo 2.1.0;;
  auth) echo '{"loggedIn":false}';;
  *) exit 1;;
esac
"#,
    )?;
    // Verify both fixture executables before the bounded probe starts.
    for name in ["codex", "claude"] {
        assert!(
            Command::new(bin.join(name))
                .env_clear()
                .arg("--version")
                .output()?
                .status
                .success()
        );
    }
    with_native_host(home, |c| {
        let A::BackendsProbed { backends, .. } = command(
            c,
            C::ProbeAllBackends {
                include_login_shell_path: false,
            },
        )?
        else {
            return Err("probe".into());
        };
        for (name, expected) in [
            ("codex", AuthState::Authenticated),
            ("claude", AuthState::SignedOut),
        ] {
            assert_eq!(
                backends
                    .iter()
                    .find(|b| b.display_name == name)
                    .map(|b| b.orthogonal.auth),
                Some(expected),
                "{name}"
            );
        }
        wait_ms(25_100);
        for refresh in [false, true] {
            if refresh {
                let samples = fs::metadata(&count)?.len();
                let result = command(
                    c,
                    C::ApplyDoctorFix {
                        fix_id: AllowlistedFixId::RefreshProbeCache,
                        workspace_scope_id: None,
                    },
                )?;
                assert!(matches!(result, A::DoctorFixApplied { applied: true, .. }));
                assert!(
                    fs::metadata(&count)?.len() > samples,
                    "response raced ahead of probe"
                );
            }
            let R::DoctorReport { report } = query(
                c,
                Q::RunDoctorChecks {
                    include_ai_guidance: false,
                },
            )?
            else {
                return Err("report".into());
            };
            let R::SecretProviderStatus { providers } = query(c, Q::GetSecretProviderStatus)?
            else {
                return Err("providers".into());
            };
            let keychain = providers
                .iter()
                .find(|p| p.provider == SecretProviderKind::Keychain)
                .ok_or("keychain")?;
            assert_eq!(
                report
                    .checks
                    .iter()
                    .find(|i| i.domain == DoctorDomain::KeychainAndSecrets)
                    .ok_or("check")?
                    .severity
                    == DoctorSeverity::Ok,
                keychain.available
            );
            assert_eq!(
                report
                    .checks
                    .iter()
                    .find(|i| i.domain == DoctorDomain::CliAcpEngines)
                    .map(|i| i.severity),
                Some(DoctorSeverity::Ok)
            );
        }
        Ok(())
    })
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

#[cfg(target_os = "macos")]
#[test]
fn inv13_idle_after_load_releases_git_and_stays_under_22_mib() -> Test {
    let mut team = Team::configured(true)?;
    let repo = team.tmp.path().join("repo");
    fs::write(repo.join("tracked.txt"), "new\n".repeat(1024))?;
    let R::SessionLoaded { snapshot } = query(
        &mut team.c,
        Q::LoadSession {
            session_id: team.sid.clone(),
            since_seq: None,
            limit: Some(1),
        },
    )?
    else {
        return Err("session".into());
    };
    let scope = snapshot.summary.workspace;
    let pid = team.daemon.child.id().to_string();
    let observe = || -> Test<(usize, String, usize)> {
        let output = Command::new("/bin/ps")
            .args(["-o", "rss=,time=,ni=", "-p", &pid])
            .output()?;
        let data = String::from_utf8(output.stdout)?;
        let mut fields = data.split_whitespace();
        let rss = fields.next().ok_or("rss")?.parse::<usize>()?;
        let cpu = fields.next().ok_or("cpu")?.to_owned();
        let children = Command::new("/usr/bin/pgrep").args(["-P", &pid]).output()?;
        assert!(matches!(children.status.code(), Some(0 | 1)));
        let children = String::from_utf8(children.stdout)?.lines().count();
        Ok((rss, cpu, children))
    };
    for _ in 0..3 {
        let mut io = team.start()?;
        send_sse_text(&mut io, "No further action", 70)?;
        wait_idle(&mut team.c, &team.sid)?;
        let diff = query(
            &mut team.c,
            Q::GetGitWorkingDiff {
                workspace_scope_id: scope.scope_id().ok_or("scope")?.clone(),
                rel_path: "tracked.txt".into(),
                staged: false,
            },
        )?;
        assert!(matches!(diff, R::GitWorkingDiff { .. }));
    }
    let started = Instant::now();
    let loaded = observe()?;
    assert!(loaded.2 > 0);
    let mut readings = Vec::new();
    for second in [36, 41, 74] {
        let (_tx, rx) = mpsc::channel::<()>();
        let _ = rx.recv_timeout(Duration::from_secs(second).saturating_sub(started.elapsed()));
        let sample = observe()?;
        assert!(started.elapsed() >= Duration::from_secs(second));
        readings.push((started.elapsed(), sample));
    }
    if let Some(dir) = std::env::var_os("V42_PERF_DIR") {
        let file = PathBuf::from(dir).join(format!("idle-{pid}.log"));
        let mut out = fs::File::create_new(file)?;
        writeln!(
            out,
            "pid={pid} loaded={loaded:?} samples(elapsed, KiB, CPU, children)={readings:?}"
        )?;
    }
    for (elapsed, (rss, _, children)) in &readings {
        assert_eq!(*children, 0, "{elapsed:?}");
        #[cfg(not(debug_assertions))]
        assert!(*rss < 22 * 1024, "{readings:?}");
        #[cfg(debug_assertions)]
        assert!(*rss <= loaded.0 + 4 * 1024, "{readings:?}");
    }
    // The main transport loop also consumes CPU. Check the scheduler separately.
    assert!(team.daemon.child.try_wait()?.is_none());
    assert_eq!(readings.len(), 3);
    #[cfg(debug_assertions)]
    assert!(
        readings[2].1.0 <= readings[0].1.0 + 4 * 1024,
        "{readings:?}"
    );
    let mut previous = (0, 0, 0);
    let mut centis = Vec::new();
    for (_, (_, cpu, _)) in &readings {
        let (minutes, remainder) = cpu.split_once(':').ok_or("missing CPU minutes")?;
        let (seconds, fraction) = remainder.split_once('.').ok_or("missing CPU fraction")?;
        assert_eq!((seconds.len(), fraction.len()), (2, 2));
        let sample = (
            minutes.parse::<u64>()?,
            seconds.parse::<u8>()?,
            fraction.parse::<u8>()?,
        );
        assert!(
            sample.1 < 60 && sample.2 < 100 && sample >= previous,
            "{readings:?}"
        );
        previous = sample;
        centis.push(sample.0 * 6000 + u64::from(sample.1) * 100 + u64::from(sample.2));
    }
    assert!(centis[2] - centis[0] < 38, "{readings:?}");
    team.daemon.shutdown()
}

#[test]
fn inv02_crash_in_flight_settles_the_missing_slot_and_wakes_once() -> Test {
    let mut team = Team::new()?;
    let io = team.start()?;
    let (io, _) = team.create(io, 1)?;
    let (mut io, _) = team.create(io, 2)?;
    send_sse_text(&mut io, "Assigned", 70)?;
    let (mut a, _) = accept_http_json(&team.peer)?;
    let (b, _) = accept_http_json(&team.peer)?;
    send_sse_text(&mut a, "Keep this result", 70)?;
    let db = team.db()?;
    let until = Instant::now() + Duration::from_secs(3);
    while db.query_row("SELECT count(*) FROM group_task_comments", [], |r| {
        r.get::<_, i64>(0)
    })? == 0
    {
        assert!(Instant::now() < until);
        wait_ms(10);
    }
    team.daemon.child.kill()?;
    team.daemon.child.wait()?;
    drop(b);
    team.daemon = LiveDaemon::boot(&team.tmp.path().join("home"), &team.backend, &team.peer)?;
    team.c = team.daemon.connect()?;
    query(
        &mut team.c,
        Q::LoadSession {
            session_id: team.sid.clone(),
            since_seq: None,
            limit: Some(10),
        },
    )?;
    let (mut lead, request) = accept_http_json(&team.peer)?;
    let prompt = request["messages"].to_string();
    assert!(
        prompt.contains("Keep this result") && prompt.contains("Specialist turn failed."),
        "{prompt}"
    );
    send_sse_text(&mut lead, "Reviewed", 80)?;
    wait_idle(&mut team.c, &team.sid)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM group_task_comments", [], |r| r
            .get::<_, i64>(0))?,
        2
    );
    assert_eq!(db.query_row("SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*' AND state='completed' AND attempts=1",[],|r|r.get::<_,i64>(0))?,1);
    team.daemon.shutdown()
}

#[test]
fn inv03_seeded_assignments_recheck_owner_close_and_stop_at_round_budget() -> Test {
    let mut team = Team::new()?;
    let io = team.start()?;
    let (mut lead, created) = team.create(io, 1)?;
    let task = &created["task_id"];
    let db = team.db()?;
    let mut seed = 0x52_42_03_u32;
    let mut owner = 1;
    for round in 0..4 {
        send_sse_text(&mut lead, "Assigned", 60)?;
        let (mut worker, request) = accept_http_json(&team.peer)?;
        assert!(
            request["messages"]
                .to_string()
                .contains("Assigned Group Task")
        );
        let (rev, bot) = db.query_row("SELECT rev,owner_bot_id FROM group_tasks", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        assert_eq!(bot, team.bots[owner].as_str());
        let mut attempt = |name: &str, args: Value| -> Test<Value> {
            send_sse_tool_call(&mut worker, &fresh_id(), name, &args, 70)?;
            let (io, body) = accept_http_json(&team.peer)?;
            worker = io;
            Ok(serde_json::from_str(&last_tool_result(&body)).unwrap_or(Value::Null))
        };
        let next = 1 + (owner % 3);
        if round == 0 {
            for (name, bad) in [
                (
                    "group_update_task",
                    json!({"task_id":task,"rev":rev,"status":"done"}),
                ),
                (
                    "group_update_task",
                    json!({"task_id":task,"rev":rev,"owner_bot_id":team.bots[next]}),
                ),
                (
                    "group_delegate_bot",
                    json!({"task_id":task,"target_bot_id":team.bots[next],"instruction":"bounce"}),
                ),
            ] {
                assert!(attempt(name, bad)?["task_id"].is_null());
                assert_eq!(
                    db.query_row("SELECT rev FROM group_tasks", [], |r| r.get::<_, i64>(0))?,
                    rev
                );
            }
        }
        let ok = attempt(
            "group_update_task",
            json!({"task_id":task,"rev":rev,"comment":format!("Verified {round}")}),
        )?;
        assert_eq!(ok["rev"], rev + 1);
        send_sse_text(&mut worker, "Result recorded", 80)?;
        let (mut wake, _) = accept_http_json(&team.peer)?;
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        owner = if seed & 1 == 0 { next } else { 1 + (next % 3) };
        send_sse_tool_call(
            &mut wake,
            &fresh_id(),
            "group_delegate_bot",
            &json!({"task_id":task,"target_bot_id":team.bots[owner],"instruction":"Check again"}),
            70,
        )?;
        let (io, body) = accept_http_json(&team.peer)?;
        let result = last_tool_result(&body);
        let reply: Value = serde_json::from_str(&result)?;
        if round == 3 {
            assert_eq!(reply["status"], "needs_you", "{result}")
        } else {
            assert_eq!(reply["delegated"], true, "{result}")
        }
        lead = io;
    }
    send_sse_text(&mut lead, "Awaiting human review", 90)?;
    wait_idle(&mut team.c, &team.sid)?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM wire_records WHERE kind='needs_you_entries'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        4
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM group_task_comments WHERE author_kind='bot'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        8
    );
    team.daemon.shutdown()
}

#[test]
fn inv02_failure_waits_for_busy_lead_then_wakes_once() -> Test {
    let mut team = Team::configured(true)?;
    let io = team.start()?;
    let (mut io, _) = team.create(io, 1)?;
    send_sse_text(&mut io, "Assigned", 60)?;
    let (mut worker, _) = accept_http_json(&team.peer)?;
    // Concurrent SendMessage is forbidden by the session. A real CLI lease
    // can own the idle lead while the specialist finishes.
    let lease = hold_lead_cli(&mut team)?;
    worker
        .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
    drop(worker);
    let db = team.db()?;
    let until = Instant::now() + Duration::from_secs(3);
    while db.query_row("SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*' AND state='queued'",[],|r|r.get::<_,i64>(0))?==0 {
        assert!(Instant::now()<until,"missing wake");
        wait_ms(10);
    }
    wait_ms(320);
    assert!(team.peer.accept().is_err());
    assert_eq!(
        db.query_row(
            "SELECT (SELECT count(*) FROM wire_records WHERE kind='Active') +
             (SELECT count(*) FROM cli_interop_leases WHERE state='cli_pty_owner')",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    let returned = command(
        &mut team.c,
        C::ReconcileCliPtyExit {
            lease_id: lease.lease_id,
            session_id: team.sid.clone(),
            exit_code: None,
        },
    )?;
    assert!(matches!(returned, A::CliPtyExitReconciled { .. }));
    let (mut wake, body) = accept_http_json(&team.peer)?;
    assert!(
        body["messages"]
            .to_string()
            .contains("Specialist turn failed.")
    );
    send_sse_text(&mut wake, "Reviewed failure", 60)?;
    wait_idle(&mut team.c, &team.sid)?;
    assert_eq!(db.query_row("SELECT count(*) FROM daemon_outbox WHERE dedupe_key GLOB 'coord-wake:*' AND state='completed' AND attempts=1",[],|r|r.get::<_,i64>(0))?,1);
    team.daemon.shutdown()
}

#[test]
fn inv01_direct_and_mention_only_never_get_coordination_tools() -> Test {
    let mut team = Team::new()?;
    let A::GroupSaved { group } = command(
        &mut team.c,
        C::UpsertGroup {
            group_id: None,
            member_bot_ids: team.bots.clone(),
            display_name: "Mentions".into(),
            color_token: "teal".into(),
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::MentionOnly,
                max_bot_hops: 2,
            },
        },
    )?
    else {
        return Err("group".into());
    };
    for (target, mentions) in [
        (
            SessionTarget::DirectBot {
                bot_id: team.bots[0].clone(),
            },
            vec![],
        ),
        (
            SessionTarget::GroupChat {
                group_id: group.group_id,
            },
            vec![team.bots[0].clone()],
        ),
    ] {
        let A::SessionCreated { session } = command(
            &mut team.c,
            C::CreateSession {
                target,
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("create".into());
        };
        send_to(&mut team.c, &session.session_id, "hello", mentions)?;
        let (mut io, body) = accept_http_json(&team.peer)?;
        assert!(!tool_names(&body).iter().any(|s| s.starts_with("group_")));
        assert!(
            !body["messages"]
                .to_string()
                .contains("## Group coordinator")
        );
        send_sse_text(&mut io, "Hello", 60)?;
        wait_idle(&mut team.c, &session.session_id)?;
    }
    team.daemon.shutdown()
}

fn stage_asset(c: &mut Client, session_id: &SessionId, image_kind: bool) -> Test<AttachmentToken> {
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEUlEQVR4nGP4z8AAQTD6PwMAPtUF+6guL00AAAAASUVORK5CYII=";
    let bytes = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65,
        48, 250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    let doc = [b'd'; 204];
    let bytes = if image_kind { &bytes[..] } else { &doc[..] };
    let encoded = if image_kind {
        image.to_owned()
    } else {
        "ZGRk".repeat(68)
    };
    upload(c, session_id, image_kind, bytes, &encoded)
}

fn upload(
    c: &mut Client,
    session_id: &SessionId,
    image_kind: bool,
    bytes: &[u8],
    encoded: &str,
) -> Test<AttachmentToken> {
    use hex_daemon::transport::Reply;
    let Reply::MediaStarted { upload_id } = c.request(&Request::BeginMedia {
        purpose: AttachmentPurpose::ComposerAttachment,
        session_id: Some(session_id.clone()),
        asset_kind: if image_kind {
            AttachmentKind::Image
        } else {
            AttachmentKind::Document
        },
        display_name: if image_kind { "test.png" } else { "SKILL.md" }.into(),
        mime_type: if image_kind {
            "image/png"
        } else {
            "text/plain"
        }
        .into(),
        byte_len: SafeU64::new(bytes.len() as u64)?,
        sha256: Sha256Hex::new(hex_core::sha256(bytes).to_hex()),
    })?
    else {
        return Err("BeginMedia failed".into());
    };
    for (i, chunk) in encoded.as_bytes().chunks(16 * 1024).enumerate() {
        let Reply::MediaProgress { .. } = c.request(&Request::AppendMedia {
            upload_id,
            offset: SafeU64::new((i * 12 * 1024) as u64)?,
            data_base64: std::str::from_utf8(chunk)?.into(),
        })?
        else {
            return Err("AppendMedia failed".into());
        };
    }
    let Reply::MediaStaged {
        attachment_token, ..
    } = c.request(&Request::FinishMedia { upload_id })?
    else {
        return Err("FinishMedia failed".into());
    };
    Ok(attachment_token)
}

#[test]
fn inv09_asset_store_to_codex_stdio_and_private_cleanup() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    for dir in [
        ".local",
        ".local/bin",
        ".hexagon",
        ".hexagon/v2",
        ".codex",
        "repo",
    ] {
        private_dir(&home, dir)?;
    }
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","priority":1,"input_modalities":["text","image"]}]}"#,
    )?;
    let bin = home.join(".local/bin/codex");
    executable(
        &bin,
        r#"#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.177.4"; exit 0;;
login) echo "Logged in using ChatGPT";exit 0;;
--help) printf 'exec\napp-server\n';exit 0;;
esac
exec /usr/bin/python3 -IBu "$HOME/codex.py"
"#,
    )?;
    fs::write(
        home.join("codex.py"),
        r#"import sys,json,pathlib,os,stat
def send(**kw): print(json.dumps(kw),flush=True)
for line in sys.stdin:
    v=json.loads(line)
    method=v.get("method")
    if method=="initialize":send(id=v["id"],result=dict(userAgent="fixture"))
    elif method=="thread/start":
        p=v["params"]
        assert p["sandbox"]=="workspace-write" and p["approvalPolicy"]=="untrusted"
        sw=p["config"]["sandbox_workspace_write"]
        assert sw["network_access"] is False and sw["writable_roots"]==[os.getcwd()]
        assert sw["exclude_tmpdir_env_var"] is True and sw["exclude_slash_tmp"] is True
        policy=dict(type="workspaceWrite",networkAccess=False,excludeTmpdirEnvVar=True,excludeSlashTmp=True,writableRoots=[])
        assert p["approvalsReviewer"]=="user"
        send(method="mcpServer/startupStatus/updated",params=dict(name="ade",status="ready"))
        send(id=v["id"],result=dict(thread=dict(id="bound"),approvalsReviewer="user",sandbox=policy,approvalPolicy="untrusted",cwd=os.getcwd().replace("/private/tmp/","/tmp/")))
    elif method=="turn/start":
        p=v["params"]
        assert p["approvalPolicy"]=="untrusted" and p["approvalsReviewer"]=="user" and p["sandboxPolicy"]==policy
        assert "additionalContext" not in p
        text=p["input"][0]["text"]
        assert '<untrusted_context label="attached_file:SKILL.md">' in text and 'd'*204 in text
        assert 'q'*174 in text
        imgs=[pathlib.Path(i["path"]) for i in p["input"] if i["type"]=="localImage"]
        assert len(imgs)==4
        img=imgs[0]
        assert stat.S_IMODE(img.parent.stat().st_mode)==0o500 and stat.S_IMODE(img.lstat().st_mode)==0o400
        assert img.read_bytes().startswith(b"\x89PNG\r\n\x1a\n")
        (pathlib.Path.home()/"received").write_text(str(img.parent))
        send(id=v["id"],result=dict(turn=dict(id="t")))
        send(method="item/agentMessage/delta",params=dict(threadId="bound",turnId="t",delta="v42-image-ok"))
        send(method="turn/completed",params=dict(threadId="bound",turn=dict(id="t",status="completed")))
"#,
    )?;
    let observed = home.join("received");
    let repo = home.join("repo");
    assert!(
        Command::new(&bin)
            .env_clear()
            .arg("--version")
            .output()?
            .status
            .success()
    );
    with_native_host(home, |c| {
        let scope = bind_workspace(c, &repo)?;
        let R::BotList { bots } = query(c, Q::ListBots)? else {
            return Err("bots".into());
        };
        let bot = &bots[0];
        let until = Instant::now() + Duration::from_secs(15);
        let id = loop {
            let R::BackendList { backends, .. } = query(c, Q::ListBackends { kind_filter: None })?
            else {
                return Err("backends".into());
            };
            if let Some(b) = backends
                .iter()
                .find(|b| b.display_name == "codex" && b.capabilities.streaming)
            {
                assert!(b.capabilities.multimodal_vision, "vision");
                break b.backend_id.clone();
            }
            assert!(Instant::now() < until);
            wait_ms(20);
        };
        command(
            c,
            C::UpsertFallbackChain {
                chain_id: Some(bot.fallback_chain_id.clone()),
                name: "Image".into(),
                shared: true,
                slots: vec![FallbackSlot {
                    backend_id: id,
                    model_id: "gpt-5.4".into(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                }],
            },
        )?;
        let A::SessionCreated { session } = command(
            c,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: scope,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        let sid = session.session_id;
        let mut tokens = vec![stage_asset(c, &sid, true)?, stage_asset(c, &sid, false)?];
        let stage = |c: &mut Client, bytes: &[u8], image| {
            upload(
                c,
                &sid,
                image,
                bytes,
                &hex_agent::live::speech_http::base64_encode(bytes),
            )
        };
        tokens.push(stage(c, &[b'q'; 174], false)?);
        for side in [101, 245, 674] {
            let out=Command::new("/usr/bin/python3").args(["-IBc",r#"import random,struct,sys,zlib
s=int(sys.argv[1])
def u(i): return struct.pack('>I',i)
def chunk(t,b): return u(len(b))+t+b+u(zlib.crc32(t+b))
r=random.Random(43)
raw=b''.join(b'\x00'+r.getrandbits(24*s).to_bytes(3*s,'big') for _ in range(s))
sys.stdout.buffer.write(b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',u(s)*2+bytes([8,2,0,0,0]))+chunk(b'IDAT',zlib.compress(raw))+chunk(b'IEND',b''))"#,&side.to_string()]).output()?;
            assert!(out.status.success());
            tokens.push(stage(c, &out.stdout, true)?);
        }
        command(
            c,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: sid.clone(),
                text: "Review this image".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: tokens,
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        wait_idle(c, &sid)?;
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: sid,
                since_seq: None,
                limit: Some(20),
            },
        )?
        else {
            return Err("session".into());
        };
        assert!(snapshot.entries.iter().any(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{text,..} if text=="v42-image-ok")),"{:?}",snapshot.entries);
        let path = PathBuf::from(fs::read_to_string(&observed)?);
        let until = Instant::now() + Duration::from_secs(1);
        while path.exists() && Instant::now() < until {
            wait_ms(5)
        }
        assert!(!path.exists());
        Ok(())
    })
}

#[test]
fn v43_heavy_chat_idle_ten_seconds_with_read_heartbeats() -> Test {
    let mut team = Team::configured(true)?;
    let repo = team.tmp.path().join("repo");
    fs::write(repo.join("tracked.txt"), "new\n".repeat(1024))?;
    let pid = team.daemon.child.id().to_string();
    let observe = || -> Test<(usize, String, usize)> {
        let raw = Command::new("/bin/ps")
            .args(["-o", "rss=,time=,ni=", "-p", &pid])
            .output()?;
        let data = String::from_utf8(raw.stdout)?;
        let mut fields = data.split_whitespace();
        let rss = fields.next().ok_or("rss")?.parse()?;
        let children = Command::new("/usr/bin/pgrep").args(["-P", &pid]).output()?;
        assert!(matches!(children.status.code(), Some(0 | 1)));
        Ok((
            rss,
            data.trim().to_owned(),
            String::from_utf8(children.stdout)?.lines().count(),
        ))
    };
    for i in 0..16 {
        let mut io = team.start()?;
        send_sse_text(
            &mut io,
            &format!(
                "Review {i}\n{}",
                "## Evidence\n\nVerified changes and assumptions.\n".repeat(40)
            ),
            1200,
        )?;
        wait_idle(&mut team.c, &team.sid)?;
    }
    let load = || Q::LoadSession {
        session_id: team.sid.clone(),
        since_seq: None,
        limit: Some(50),
    };
    let R::SessionLoaded { snapshot } = query(&mut team.c, load())? else {
        return Err("history".into());
    };
    assert!(snapshot.entries.len() >= 32);
    query(
        &mut team.c,
        Q::GetGitWorkingDiff {
            workspace_scope_id: snapshot
                .summary
                .workspace
                .scope_id()
                .ok_or("scope")?
                .clone(),
            rel_path: "tracked.txt".into(),
            staged: false,
        },
    )?;
    let start = Instant::now();
    let mut readings = vec![(start.elapsed(), observe()?)];
    for second in [2, 4, 6, 7, 9, 10, 12] {
        thread_sleep_until(start, second);
        readings.push((start.elapsed(), observe()?));
        if second < 9 {
            query(&mut team.c, Q::ListBots)?;
        }
    }
    if let Some(dir) = std::env::var_os("V42_PERF_DIR") {
        let mut out = fs::File::create_new(PathBuf::from(dir).join(format!("heavy-{pid}.log")))?;
        writeln!(
            out,
            "pid={pid} rounds=16 entries={} elapsed KiB raw_ps(rss,time,ni) children {readings:?}",
            snapshot.entries.len()
        )?;
    }
    assert!(readings[0].1.2 > 0);
    for (_, (_rss, _, children)) in &readings[6..] {
        assert_eq!(*children, 0, "{readings:?}");
        #[cfg(not(debug_assertions))]
        assert!(*_rss < 25600, "{readings:?}");
    }
    team.daemon.shutdown()
}

fn thread_sleep_until(start: Instant, second: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_secs(second).saturating_sub(start.elapsed()));
}

#[test]
fn inv_v414_sec2_direct_invalid_then_one_correction() -> Test {
    let mut team = Team::new()?;
    let mut io = team.start()?;
    let name = "group_create_task";
    send_sse_tool_call(
        &mut io,
        "bad-format",
        name,
        &json!({"title":"Job","linked_rel_paths":["/private-value"]}),
        60,
    )?;
    let (mut io, body) = accept_http_json(&team.peer)?;
    let result = last_tool_result(&body);
    assert!(
        result.contains("Invalid group")
            && result.contains("linked_rel_paths")
            && !result.contains("private-value"),
        "{result}"
    );
    send_sse_tool_call(
        &mut io,
        "corrected",
        name,
        &json!({"title":"Job","delegate":false,"linked_rel_paths":null,"owner_bot_id":null}),
        60,
    )?;
    let (mut io, body) = accept_http_json(&team.peer)?;
    assert!(last_tool_result(&body).contains("task_id"));
    send_sse_text(&mut io, "Created", 70)?;
    wait_idle(&mut team.c, &team.sid)?;
    team.daemon.shutdown()
}
