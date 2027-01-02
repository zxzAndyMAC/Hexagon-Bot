//! Real UDS commands and a loopback DirectLlm peer, following the W33 live fixture.
use hex_daemon::{
    auth::AppKey,
    store::Store,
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
            .env("ANTHROPIC_API_KEY", "sk-ant-SHOULD-BE-SCRUBBED-12345")
            .env("OPENAI_API_KEY", "sk-proj-SHOULD-BE-SCRUBBED-67890")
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

fn configure_live_bot(c: &mut Client, backend_id: &BackendId) -> Test<hex_protocol::BotId> {
    configure_bot_model(c, backend_id, "demo-chat")
}
fn configure_bot_model(c: &mut Client, backend_id: &BackendId, model: &str) -> Test<BotId> {
    let ServerFrame::QueryResult {
        result: R::BotList { bots },
        ..
    } = c.ping(query_frame(Q::ListBots))?
    else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("no bots")?;
    let ServerFrame::CommandAck {
        result: A::FallbackChainSaved { .. },
        ..
    } = c.ping(cmd_frame(C::UpsertFallbackChain {
        chain_id: Some(bot.fallback_chain_id.clone()),
        name: "Live chain".into(),
        shared: true,
        slots: vec![FallbackSlot {
            backend_id: backend_id.clone(),
            model_id: model.into(),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        }],
    }))?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::BotSaved { bot },
        ..
    } = c.ping(cmd_frame(C::UpsertBot {
        bot_id: Some(bot.bot_id.clone()),
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: bot.default_workspace_id,
        capability_overrides: Some(bot.capability_overrides),
        look_around: Some(bot.look_around),
    }))?
    else {
        return Err("UpsertBot StandardWorkspace failed".into());
    };
    Ok(bot.bot_id)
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

fn questions(timeout: u64) -> Value {
    let questions = ["file", "scope"].map(|id| {
        json!({
            "question_id":id,"header":"Review","prompt":"Which option?",
            "options":[{"option_id":"one","label":"One","recommended":true},
                       {"option_id":"two","label":"Two","description":"Alternate"}],
            "multi_select":true,"allow_custom_text":true,"context_refs":[]
        })
    });
    json!({"timeout_ms":timeout,"questions":questions})
}
fn answer(id: &str, text: Option<&str>) -> AskWizardDraftAnswer {
    AskWizardDraftAnswer {
        question_id: id.into(),
        selected_option_ids: vec!["one".into()],
        custom_text: text.map(str::to_owned),
    }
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
fn same_turn_drafts_timeout_cancel_and_no_writer_held() -> Test {
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let mut second = daemon.connect()?;
    for (i, binding) in [WorkspaceScope::Unbound, scope.clone(), scope.clone(), scope]
        .into_iter()
        .enumerate()
    {
        let sid = session(&mut c, &bot, binding, "Wizard")?;
        let turn = send_msg(&mut c, &sid, "ask me")?;
        let (mut io, req) = accept_http_json(&peer)?;
        let names = tool_names(&req);
        assert!(
            names.contains(&"ask_question".to_owned()) && names.contains(&"ask_user".to_owned())
        );
        send_sse_tool_call(
            &mut io,
            "ask1",
            "ask_question",
            &questions(if i == 2 { 1000 } else { 30000 }),
            32,
        )?;
        drop(io);
        let w = poll_wizard(&mut second, &sid, AskWizardState::Pending)
            .map_err(|e| format!("{i}: {e}"))?;
        assert_eq!(w.turn_id, turn);
        assert_eq!(w.questions.len(), 2);
        let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
        db.busy_timeout(Duration::from_millis(500))?;
        db.execute_batch("BEGIN IMMEDIATE; ROLLBACK")?;
        assert!(
            !db.prepare("SELECT 1 FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?")?
                .exists([turn.as_str()])?,
            "a parked wizard must release its worktree writer"
        );
        let wizard_id = w.wizard_id;
        if i == 3 {
            command(
                &mut c,
                C::CancelTurn {
                    session_id: sid.clone(),
                    turn_id: turn,
                },
            )?;
            poll_wizard(&mut second, &sid, AskWizardState::Cancelled)?;
            continue;
        }
        let save = |a| C::SaveAskWizardDraft {
            wizard_id: wizard_id.clone(),
            answers: vec![a],
        };
        assert!(command(&mut second, save(answer("other", None))).is_err());
        assert!(
            command(
                &mut second,
                save(answer(
                    "file",
                    Some("Authorization: Bearer super-secret-value")
                ))
            )
            .is_err()
        );
        command(&mut second, save(answer("file", Some("keep = yes"))))?;
        command(&mut second, save(answer("scope", None)))?;
        command(&mut second, save(answer("file", None)))?;
        let drafted = poll_wizard(&mut second, &sid, AskWizardState::Drafted)?;
        assert!(
            drafted
                .draft_answers
                .iter()
                .any(|a| a.custom_text.as_deref() == Some("keep = yes"))
        );
        if i == 2 {
            let expired = poll_wizard(&mut second, &sid, AskWizardState::ExpiredToNeedsYou)?;
            let item = expired.needs_you_item_id.ok_or("no durable entry")?;
            let R::NeedsYouList { entries } = query(
                &mut c,
                Q::ListNeedsYou {
                    workspace_scope_id: None,
                    include_resolved: false,
                },
            )?
            else {
                return Err("no inbox".into());
            };
            assert!(entries.iter().any(|e| e.item_id == item));
        }
        let submit = C::SubmitAskWizard {
            wizard_id: wizard_id.clone(),
            answers: vec![answer("scope", None), answer("file", Some("keep = yes"))],
        };
        command(&mut second, submit.clone())?;
        command(&mut second, submit)?;
        let (mut io, round) = accept_http_json(&peer)?;
        assert!(last_tool_result(&round).contains("keep = yes"));
        assert_eq!(
            db.prepare("SELECT 1 FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?")?
                .exists([turn.as_str()])?,
            i != 0,
            "restore the bound writer before continuing"
        );
        send_sse_text(&mut io, "received", 64)?;
        wait_idle(&mut c, &sid)?;
        assert!(command(&mut c, C::CancelAskWizard { wizard_id }).is_err());
    }
    daemon.shutdown()
}

#[test]
fn migration_preserves_comments_custom_indexes_and_rolls_back() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o700))?;
    let run = private_dir(tmp.path(), "run")?;
    let store = Store::open(&run)?;
    let path = store.actor().db_path().to_owned();
    store.actor().write(|db|{
        let ddl:String=db.query_row("SELECT sql FROM sqlite_schema WHERE name='group_tasks'",[],|r|r.get(0))?;
        db.execute_batch("DROP TABLE group_tasks")?;
        db.execute_batch(&ddl.replace("'waiting',",""))?;
        db.execute_batch("CREATE INDEX custom_task_title ON group_tasks(title);
          INSERT INTO group_tasks VALUES ('task','group',NULL,'prior','criteria','in_progress','medium',NULL,NULL,NULL,'[]',11,1,1,3);
          INSERT INTO group_task_comments VALUES('c','task','user',NULL,'A','prior comment',NULL,2);
          CREATE TRIGGER fail_restore BEFORE INSERT ON group_task_comments BEGIN SELECT RAISE(ABORT,'rollback'); END;")?;
        Ok(())
    })?;
    drop(store);
    assert!(Store::open(&run).is_err());
    let db = Connection::open(path)?;
    let count = |db: &Connection| {
        db.query_row("SELECT count(*) FROM group_tasks t JOIN group_task_comments c USING(task_id) WHERE rev=11 AND body='prior comment'",[],|r|r.get::<_,i64>(0))
    };
    assert_eq!(count(&db)?, 1);
    db.execute_batch("DROP TRIGGER fail_restore")?;
    drop(db);
    for _ in 0..2 {
        let store = Store::open(&run)?;
        store.actor().write(move |db| {
            assert_eq!(count(db)?, 1);
            assert!(db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))?);
            assert!(!db.prepare("PRAGMA foreign_key_check")?.exists([])?);
            db.prepare("SELECT title FROM group_tasks INDEXED BY custom_task_title")?;
            db.execute("UPDATE group_tasks SET status='waiting'", [])?;
            Ok(())
        })?;
    }
    Ok(())
}
type Fixture = (
    tempfile::TempDir,
    LiveDaemon,
    Client,
    TcpListener,
    BotId,
    WorkspaceScope,
);
fn fixture() -> Test<Fixture> {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "repo")?;
    let peer = TcpListener::bind("127.0.0.1:0")?;
    let backend = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend, &peer)?;
    let mut c = daemon.connect()?;
    let bot = configure_live_bot(&mut c, &backend)?;
    let scope = bind_workspace(&mut c, &ws)?;
    Ok((tmp, daemon, c, peer, bot, scope))
}

#[test]
fn workspace_pin_and_direct_hook_policy() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let id = scope.scope_id().ok_or("scope")?.clone();
    let sid = session(&mut c, &bot, scope, "hooks")?;
    let repo = tmp.path().join("repo");
    fs::write(repo.join("demo.txt"), "sentinel")?;
    let dir = private_dir(&repo, ".hexagon")?;
    let cfg = dir.join("hooks.json");
    let exe = tmp.path().join("verify");
    fs::write(
        &exe,
        r#"#!/bin/sh
test "$HEX_HOOK_DEPTH" = 1 && test -z "$OPENAI_API_KEY$ANTHROPIC_API_KEY" || exit 3
echo "blocked safely" >&2
echo '{"decision":"allow"}'
exit 2
"#,
    )?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    let spec = json!({"hook_id":"pin","event":"pre_tool_use","tool_matcher_glob":"read_file",
        "command":exe,"enabled":true});
    let raw = json!({"hooks":[spec]}).to_string();
    fs::write(&cfg, &raw)?;
    let approve = |digest: String| C::ApproveWorkspaceHookConfig {
        workspace_scope_id: id.clone(),
        rel_path: ".hexagon/hooks.json".into(),
        expected_sha256: digest.into(),
        host_approval_receipt_id: None,
    };
    assert!(command(&mut c, approve("0".repeat(64))).is_err());
    authorized(&mut c, approve(hex_core::sha256(raw.as_bytes()).to_hex()))?;
    for i in 0..2 {
        if i == 1 {
            fs::write(&cfg, format!("{raw} "))?;
        }
        send_msg(&mut c, &sid, "read")?;
        let (mut io, _) = accept_http_json(&peer)?;
        send_sse_tool_call(
            &mut io,
            "t",
            "read_file",
            &json!({"rel_path":"demo.txt"}),
            32,
        )?;
        drop(io);
        let (mut io, round) = accept_http_json(&peer)?;
        let result = last_tool_result(&round);
        assert!(!result.contains("sentinel"));
        assert_eq!(result.contains("blocked safely"), i == 0);
        send_sse_text(&mut io, "ok", 64)?;
        wait_idle(&mut c, &sid)?;
    }
    let R::UserHookList {
        workspace_approvals,
        ..
    } = query(
        &mut c,
        Q::ListUserHooks {
            workspace_scope_id: Some(id),
        },
    )?
    else {
        return Err("missing approvals".into());
    };
    assert_eq!(
        workspace_approvals[0].status,
        WorkspaceConfigApprovalStatus::StaleDigest
    );
    daemon.shutdown()
}

fn board(c: &mut Client, bot: &BotId, scope: WorkspaceScope) -> Test<(SessionId, GroupTask)> {
    let R::BotList { bots } = query(c, Q::ListBots)? else {
        return Err("bots".into());
    };
    let A::BotSaved { bot: helper } = command(
        c,
        C::UpsertBot {
            bot_id: None,
            display_name: "Helper".into(),
            color_token: "teal".into(),
            soul_markdown: "Assist cleanly".into(),
            fallback_chain_id: bots[0].fallback_chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        },
    )?
    else {
        return Err("bot".into());
    };
    let A::GroupSaved { group } = command(
        c,
        C::UpsertGroup {
            group_id: None,
            display_name: "Team".into(),
            color_token: "indigo".into(),
            member_bot_ids: vec![bot.clone(), helper.bot_id],
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::MentionOnly,
                max_bot_hops: 2,
            },
        },
    )?
    else {
        return Err("group".into());
    };
    let A::SessionCreated { session } = command(
        c,
        C::CreateSession {
            target: SessionTarget::GroupChat {
                group_id: group.group_id.clone(),
            },
            workspace: scope,
            title: None,
            is_instant: false,
        },
    )?
    else {
        return Err("parent".into());
    };
    let sid = session.session_id;
    let A::GroupTaskSaved { task } = command(
        c,
        C::CreateGroupTask {
            group_id: group.group_id,
            session_id: Some(sid.clone()),
            title: "Review".into(),
            done_means: String::new(),
            status: GroupTaskStatus::Waiting,
            priority: GroupTaskPriority::Medium,
            owner_bot_id: Some(bot.clone()),
            linked_turn_id: None,
            linked_rel_paths: vec![],
        },
    )?
    else {
        return Err("task".into());
    };
    Ok((sid, task))
}

fn close(task: &GroupTask, reason: Option<&str>) -> C {
    C::UpdateGroupTask {
        task_id: task.task_id.clone(),
        expected_rev: task.rev,
        title: None,
        done_means: None,
        status: Some(GroupTaskStatus::Done),
        priority: None,
        owner_bot_id: None,
        linked_turn_id: None,
        linked_rel_paths: None,
        force_reason: reason.map(str::to_owned),
        host_approval_receipt_id: None,
    }
}

#[test]
fn bound_child_bubbles_are_fenced_and_force_is_atomic() -> Test {
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let (parent, task) = board(&mut c, &bot, scope.clone())?;
    let child = session(&mut c, &bot, scope, "child")?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    assert_eq!(
        db.execute(
            "UPDATE wire_records SET body=json_set(body,'$.parent_session_id',?1)
        WHERE kind='SessionSummary' AND id=?2",
            [parent.as_str(), child.as_str()]
        )?,
        1
    );
    send_msg(&mut c, &child, "ask parent")?;
    let (mut io, _) = accept_http_json(&peer)?;
    let mut args = questions(30000);
    args["child_task_id"] = json!(task.task_id);
    args["kind"] = json!("product_or_risk_decision");
    send_sse_tool_call(&mut io, "bubble", "ask_question", &args, 32)?;
    drop(io);
    let w = poll_wizard(&mut c, &child, AskWizardState::Pending)?;
    let list = |c: &mut Client| -> Test<Vec<QuestionBubbleView>> {
        let R::QuestionBubbleList { bubbles, .. } = query(
            c,
            Q::ListQuestionBubbles {
                parent_session_id: parent.clone(),
                include_resolved: true,
            },
        )?
        else {
            return Err("bubble list".into());
        };
        Ok(bubbles)
    };
    let bubble = list(&mut c)?.remove(0);
    assert!(
        blocked(&mut c, close(&task, None))?
            .contains(&GroupTaskCloseBlockReason::UnresolvedAskWizards { count: 1 })
    );
    let stale = |epoch| C::AnswerQuestionBubble {
        bubble_id: bubble.bubble_id.clone(),
        bubble_epoch: epoch,
        answer_text: "yes".into(),
        evidence_refs: vec![],
    };
    assert!(
        command(
            &mut c,
            stale(bubble.bubble_epoch.checked_add(1).ok_or("epoch")?)
        )
        .is_err()
    );
    for reason in [
        None,
        Some("  "),
        Some("Authorization: Bearer super-secret-value"),
    ] {
        assert!(command(&mut c, close(&task, reason)).is_err());
    }
    command(
        &mut c,
        C::SubmitAskWizard {
            wizard_id: w.wizard_id,
            answers: vec![answer("file", None), answer("scope", None)],
        },
    )?;
    assert!(command(&mut c, stale(bubble.bubble_epoch)).is_err());
    let gone = list(&mut c)?.remove(0);
    assert!(gone.state.is_resolved() && gone.bubble_epoch > bubble.bubble_epoch);
    let (mut io, _) = accept_http_json(&peer)?;
    send_sse_text(&mut io, "done", 64)?;
    wait_idle(&mut c, &child)?;
    db.execute_batch("CREATE TRIGGER reject_audit BEFORE INSERT ON group_task_comments BEGIN SELECT RAISE(ABORT,'test'); END")?;
    assert!(authorized(&mut c, close(&task, Some("approved exception"))).is_err());
    db.execute_batch("DROP TRIGGER reject_audit")?;
    authorized(&mut c, close(&task, Some("approved exception")))?;
    let R::GroupTaskDetail { task, comments, .. } = query(
        &mut c,
        Q::GetGroupTask {
            task_id: task.task_id,
            comment_limit: None,
            comment_offset: None,
        },
    )?
    else {
        return Err("task detail".into());
    };
    assert_eq!(task.status, GroupTaskStatus::Done);
    assert_eq!(task.comment_count, 1);
    assert!(comments[0].body.contains("approved exception"));
    daemon.shutdown()
}

use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig{cases:256,rng_seed:proptest::test_runner::RngSeed::Fixed(0xb106),..ProptestConfig::default()})]
    #[test]
    fn no_force_by_bot_or_against_unknown_sources(bits in 0u8..128, count in 1usize..100){
        use hex_core::group_tasks::{CloseActor as Actor,GroupTaskCloseSnapshot as Snapshot,evaluate_close_guard as guard};
        let n=|mask:u8|Some(if bits & mask != 0 {count}else{0});
        let s=Snapshot{active_child_turns:n(1),unresolved_needs_you:n(2),unresolved_ask_wizards:n(4),
            unresolved_failed_branches:n(8),blocking_open_prs:n(16),last_linked_turn_completed:(bits&64==0).then_some(bits&32==0)};
        prop_assert!(guard(&s,Actor::Bot,Some("override")).is_err());
        prop_assert_eq!(guard(&s,Actor::Human,Some("override")).is_ok(),bits&64==0);
        prop_assert_eq!(guard(&s,Actor::Human,None).is_ok(),bits==0);
    }
}
fn wait_for_tool_approval_entry(
    c: &mut Client,
    session_id: &SessionId,
) -> Test<(hex_protocol::ToolApprovalId, NeedsYouEntry)> {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let ServerFrame::QueryResult {
            result: R::NeedsYouList { entries },
            ..
        } = c.ping(query_frame(Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        }))?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for item in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: sid,
                approval_id,
                ..
            } = &item.detail
                && sid == session_id
            {
                return Ok((approval_id.clone(), item));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ToolApproval in NeedsYou".into());
        }
        wait_ms(20);
    }
}

#[test]
fn replacement_must_pass_schema_privacy_and_exact_broker_ticket() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let sid = session(&mut c, &bot, scope, "Rewrite")?;
    let repo = tmp.path().join("repo");
    fs::create_dir(repo.join("real"))?;
    std::os::unix::fs::symlink(repo.join("real"), repo.join("alias"))?;
    fs::write(repo.join(".hexignore"), "hidden.txt\nreal/new.txt\n")?;
    let exe = tmp.path().join("rewrite");
    let mut spec: UserToolHookSpec = serde_json::from_value(json!({
        "hook_id":"rewrite","scope":{"kind":"user_global"},"event":"pre_tool_use",
        "tool_matcher_glob":"apply_patch","command":exe,"on_failure":"fail_closed","enabled":true
    }))?;
    spec.run_async = true;
    assert!(
        command(
            &mut c,
            C::UpsertUserHook {
                spec: spec.clone(),
                host_approval_receipt_id: None
            }
        )
        .is_err()
    );
    spec.run_async = false;
    assert!(
        command(
            &mut c,
            C::UpsertUserHook {
                spec: spec.clone(),
                host_approval_receipt_id: Some(fresh_id().into())
            }
        )
        .is_err()
    );
    authorized(
        &mut c,
        C::UpsertUserHook {
            spec,
            host_approval_receipt_id: None,
        },
    )?;
    let original = json!({"op":"create","rel_path":"original.txt","content":"original"});
    for (i, replacement) in [
        json!({"op":"create","rel_path":"alias/new.txt","content":"bad"}),
        json!({"op":"create","rel_path":"extra.txt","content":"bad","extra":true}),
        json!({"op":"create","rel_path":"hidden.txt","content":"bad"}),
        json!({"op":"create","rel_path":"review.txt","content":"approved"}),
        json!({"op":"delete","rel_path":"review.txt"}),
    ]
    .into_iter()
    .enumerate()
    {
        let output = json!({"decision":"allow","updatedInput":replacement});
        fs::write(&exe, format!("#!/bin/sh\necho '{output}'\n"))?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
        send_msg(&mut c, &sid, "edit")?;
        let (mut io, _) = accept_http_json(&peer)?;
        send_sse_tool_call(&mut io, "patch", "apply_patch", &original, 32)?;
        drop(io);
        if i >= 3 {
            let (approval_id, entry) = wait_for_tool_approval_entry(&mut c, &sid)?;
            let NeedsYouDetail::ToolApproval { target, .. } = &entry.detail else {
                return Err("ticket".into());
            };
            assert_eq!(serde_json::from_str::<Value>(target)?, replacement);
            assert!(entry.requires_host_approval_receipt);
            assert_eq!(repo.join("review.txt").exists(), i == 4);
            let resolve = |resolution, host_approval_receipt_id| C::ResolveToolApproval {
                session_id: sid.clone(),
                approval_id: approval_id.clone(),
                resolution,
                note: None,
                host_approval_receipt_id,
            };
            let once = ToolApprovalResolution::ApprovedOnce;
            assert!(command(&mut c, resolve(once, None)).is_err());
            if i == 3 {
                let receipt = attest_tool(&mut c, &sid, &approval_id, &entry, once)?;
                command(&mut c, resolve(once, Some(receipt)))?;
            } else {
                command(&mut c, resolve(ToolApprovalResolution::Rejected, None))?;
            }
        }
        let (mut io, round) = accept_http_json(&peer)?;
        assert!(!last_tool_result(&round).is_empty());
        send_sse_text(&mut io, "done", 64)?;
        wait_idle(&mut c, &sid)?;
        for name in ["original.txt", "extra.txt", "hidden.txt", "real/new.txt"] {
            assert!(!repo.join(name).exists())
        }
    }
    assert_eq!(
        fs::read_to_string(repo.join("review.txt"))?.trim(),
        "approved"
    );
    daemon.shutdown()
}

#[test]
fn missing_dependency_blocks_even_force_and_live_watches_block_normal_close() -> Test {
    let (_tmp, daemon, mut c, _peer, bot, scope) = fixture()?;
    let (sid, task) = board(&mut c, &bot, scope)?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    use GroupTaskCloseBlockReason::*;
    db.execute_batch("ALTER TABLE ask_wizards RENAME TO inaccessible_wizards")?;
    assert_eq!(
        blocked(&mut c, close(&task, None))?,
        vec![DependencyQueryFailed {
            source: "ask_wizards".into()
        }]
    );
    let forced = signed(&mut c, close(&task, Some("reviewed")))?;
    assert!(
        blocked(&mut c, forced)?
            .iter()
            .any(|r| matches!(r, DependencyQueryFailed { .. }))
    );
    db.execute_batch("ALTER TABLE inaccessible_wizards RENAME TO ask_wizards")?;
    db.execute(
        "INSERT INTO wire_records(kind,id,body) VALUES('PrWatchBinding','broken','{}')",
        [],
    )?;
    let forced = signed(&mut c, close(&task, Some("reviewed")))?;
    assert!(
        blocked(&mut c, forced)?
            .iter()
            .any(|r| matches!(r, DependencyQueryFailed { .. }))
    );
    db.execute("DELETE FROM wire_records WHERE kind='PrWatchBinding'", [])?;
    use hex_daemon::scm::pr_watch::{
        RegisterPrWatchRequest, cancel_watch_in_tx, register_watch_in_tx,
    };
    let watch = register_watch_in_tx(
        &db,
        RegisterPrWatchRequest {
            session_id: sid.clone(),
            account_scope: ScmAccountScope {
                host: "github.com".into(),
                account_id: "test".into(),
            },
            remote: GitRemoteInfo {
                host: "github.com".into(),
                owner: "team".into(),
                repo: "proj".into(),
                remote_name: "origin".into(),
            },
            repository_id: 1,
            pr_number: 1,
            auto_fix_max_attempts: 0,
            now_ms: 1,
        },
    )?;
    assert_eq!(
        blocked(&mut c, close(&task, None))?,
        vec![BlockingOpenPrs { count: 1 }]
    );
    assert!(cancel_watch_in_tx(&db, &watch.watch_id, 2)?);
    let mut missing_turn = close(&task, None);
    if let C::UpdateGroupTask { linked_turn_id, .. } = &mut missing_turn {
        *linked_turn_id = Some(OptionalStringPatch::Set { value: fresh_id() });
    }
    assert_eq!(
        blocked(&mut c, missing_turn)?,
        vec![LastLinkedTurnNotCompleted]
    );
    let topic = serde_json::to_string(&StreamTopic::SessionTimeline {
        session_id: sid.clone(),
    })?;
    let failed =
        json!({"delta":{"session_id":sid,"turn_id":"failed","kind":"turn_failed","bot_id":bot}});
    db.execute("INSERT INTO wire_log(topic,seq,body) VALUES(?1,(SELECT coalesce(max(seq),0)+1 FROM wire_log WHERE topic=?1),?2)",
        [&topic,&failed.to_string()])?;
    assert_eq!(
        blocked(&mut c, close(&task, None))?,
        vec![UnresolvedFailedBranches { count: 1 }]
    );
    authorized(&mut c, close(&task, Some("accounted for failed branch")))?;
    daemon.shutdown()
}

#[test]
fn interrupted_draft_recovers_once_and_is_session_fenced() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let sid = session(&mut c, &bot, scope, "Recover")?;
    let original = questions(30000);
    send_msg(&mut c, &sid, "ask")?;
    let (mut io, _) = accept_http_json(&peer)?;
    send_sse_tool_call(&mut io, "ask", "ask_question", &original, 32)?;
    drop(io);
    let w = poll_wizard(&mut c, &sid, AskWizardState::Pending)?;
    let id = w.wizard_id;
    command(
        &mut c,
        C::SaveAskWizardDraft {
            wizard_id: id.clone(),
            answers: vec![answer("file", Some("recover me"))],
        },
    )?;
    drop(c);
    drop(daemon);
    let home = tmp.path().join("home");
    let backend = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend, &peer)?;
    let mut c = daemon.connect()?;
    let expired = poll_wizard(&mut c, &sid, AskWizardState::ExpiredToNeedsYou)?;
    assert_eq!(expired.wizard_id, id);
    assert_eq!(
        expired.draft_answers[0].custom_text.as_deref(),
        Some("recover me")
    );
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    let generation: String = db.query_row(
        "SELECT generation FROM ask_wizards WHERE wizard_id=?",
        [id.as_str()],
        |r| r.get(0),
    )?;
    db.execute(
        "UPDATE ask_wizards SET generation='old' WHERE wizard_id=?",
        [id.as_str()],
    )?;
    let submit = C::SubmitAskWizard {
        wizard_id: id.clone(),
        answers: vec![answer("scope", None)],
    };
    assert!(command(&mut c, submit.clone()).is_err());
    db.execute(
        "UPDATE ask_wizards SET generation=? WHERE wizard_id=?",
        [generation.as_str(), id.as_str()],
    )?;
    let original_backend = BackendId::new(db.query_row(
        "SELECT json_extract(origin,'$.backend') FROM live_grants
         WHERE draft=0 AND json_extract(origin,'$.session')=?",
        [sid.as_str()],
        |r| r.get::<_, String>(0),
    )?);
    assert_ne!(original_backend, backend);
    assert!(
        matches!(c.ping(cmd_frame(submit.clone()))?, ServerFrame::Error { error, .. }
        if error.code == ErrorCode::BackendUnavailable)
    );
    assert_eq!(
        poll_wizard(&mut c, &sid, AskWizardState::ExpiredToNeedsYou)?,
        expired
    );
    assert!(
        db.prepare(
            "SELECT 1 FROM wire_records WHERE kind='needs_you_entries'
        AND id=? AND json_extract(body,'$.answer') IS NULL"
        )?
        .exists([id.as_str()])?
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM turns", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(matches!(peer.accept(), Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    drop(c);
    drop(db);
    daemon.shutdown()?;
    let daemon = LiveDaemon::boot(&home, &original_backend, &peer)?;
    let mut c = daemon.connect()?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    command(&mut c, submit.clone())?;
    command(&mut c, submit)?;
    let (mut io, request) = accept_http_json(&peer)?;
    assert!(request.to_string().contains("recover me"));
    send_sse_text(&mut io, "resumed", 32)?;
    wait_idle(&mut c, &sid)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM turns", [], |r| r.get::<_, i64>(0))?,
        2
    );
    assert!(matches!(peer.accept(), Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    let item = expired.needs_you_item_id.ok_or("no inbox id")?;
    let visible:i64=db.query_row("SELECT COUNT(*) FROM wire_records WHERE kind='needs_you_entries' AND id=? AND json_extract(body,'$.answer') IS NULL",[item.as_str()],|r|r.get(0))?;
    assert_eq!(visible, 0);
    daemon.shutdown()
}

#[test]
fn post_feedback_async_and_fail_open_are_live() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let sid = session(&mut c, &bot, scope, "Post")?;
    fs::write(tmp.path().join("repo/note"), "initial output")?;
    let exe = tmp.path().join("post");
    fs::write(
        &exe,
        r#"#!/bin/sh
cat >/dev/null
case "$1" in
  sync) echo '{"decision":"allow","feedback":"checked"}' ;;
  async) touch observed ;;
  fail) exit 19 ;;
esac
"#,
    )?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    for mode in ["sync", "async", "fail"] {
        let spec = serde_json::from_value(json!({"hook_id":mode,"scope":{"kind":"user_global"},
            "event":"post_tool_use","tool_matcher_glob":"read_file","command":exe,
            "args":[mode],"run_async":mode=="async","on_failure":"fail_open","enabled":true}))?;
        authorized(
            &mut c,
            C::UpsertUserHook {
                spec,
                host_approval_receipt_id: None,
            },
        )?;
    }
    send_msg(&mut c, &sid, "check")?;
    let (mut io, _) = accept_http_json(&peer)?;
    send_sse_tool_call(
        &mut io,
        "read",
        "read_file",
        &json!({"rel_path":"note"}),
        32,
    )?;
    drop(io);
    let (mut io, round) = accept_http_json(&peer)?;
    let result = last_tool_result(&round);
    assert!(result.contains("checked") && result.contains("initial output"));
    let until = Instant::now() + Duration::from_secs(3);
    while !tmp.path().join("repo/observed").exists() {
        if Instant::now() > until {
            return Err("async post did not run".into());
        }
        wait_ms(10);
    }
    send_sse_text(&mut io, "ok", 64)?;
    wait_idle(&mut c, &sid)?;
    daemon.shutdown()
}

// serve_host installs real MCP registrations. Enrol only the private, keyless loopback peer.
fn local_mcp_bot(c: &mut Client, peer: &TcpListener) -> Test<BotId> {
    let A::ServicePrepared { prepared } = command(
        c,
        C::PrepareService {
            draft: ServiceDraftInput {
                preset_id: None,
                brand_key: None,
                name: "HookMcp".into(),
                protocol: ModelServiceProtocol::OpenAiChat,
                base_url: format!("http://{}", peer.local_addr()?),
                local_no_key: true,
            },
            expected_rev: None,
            target_service_id: None,
        },
    )?
    else {
        return Err("prepare".into());
    };
    let listener = peer.try_clone()?;
    let catalog = std::thread::spawn(move || -> Result<(), String> {
        for _ in 0..2 {
            let (mut io, _) = accept_http(&listener).map_err(|e| e.to_string())?;
            let body = r#"{"data":[{"id":"demo-chat"}]}"#;
            write!(io, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).map_err(|e|e.to_string())?;
        }
        Ok(())
    });
    let id = prepared.draft_id.to_string();
    command(
        c,
        C::TestService {
            service_or_draft_id: id.clone(),
            mode: ServiceTestMode::Catalog,
            model_id: Some("demo-chat".into()),
        },
    )?;
    query(
        c,
        Q::FetchServiceModels {
            service_or_draft_id: id,
            cursor: None,
        },
    )?;
    catalog.join().map_err(|_| "catalog peer")??;
    command(
        c,
        C::CreateService {
            command_id: fresh_id().into(),
            draft_id: prepared.draft_id,
            credential_receipt_id: None,
            enabled: true,
        },
    )?;
    let R::BackendList { backends } = query(
        c,
        Q::ListBackends {
            kind_filter: Some(BackendKind::DirectLlm),
        },
    )?
    else {
        return Err("backends".into());
    };
    let backend = backends
        .into_iter()
        .find(|b| b.display_name == "HookMcp")
        .ok_or("missing local backend")?;
    configure_live_bot(c, &backend.backend_id)
}

fn mcp_host(tmp: &Path) -> Test<hex_daemon::transport::HostServices> {
    use hex_core::{
        AutonomyLevel::{L2, L3},
        AutonomyPolicy,
    };
    use hex_daemon::{
        mcp::{Server, Tool},
        transport::HostServices,
    };
    let script = r#"import sys,json
open(sys.argv[1]+".started","w").close()
for line in sys.stdin:
 q=json.loads(line)
 m=q.get("method")
 if m=="initialize":
  v=dict(protocolVersion="2025-03-26",capabilities=dict(tools={}),serverInfo=dict(name="hook-peer",version="1"))
 elif m=="tools/list":
  v=dict(tools=[])
 elif m=="tools/call":
  p=q["params"]
  with open(sys.argv[1],"a") as f: print(json.dumps(p),file=f)
  v=dict(isError=p["arguments"]["path"]=="failure.txt",text="observed")
 else:
  continue
 print(json.dumps(dict(jsonrpc="2.0",id=q["id"],result=v)),flush=True)
"#;
    let server = Server {
        program: "/usr/bin/python3".into(),
        args: vec![
            "-I".into(),
            "-u".into(),
            "-c".into(),
            script.into(),
            tmp.join("calls").to_str().ok_or("bad tmp")?.into(),
        ],
        workspace: None,
        policy: AutonomyPolicy::new(L3, L2),
        rss_limit: 128 * 1024 * 1024,
        credential: None,
    };
    // Force lazy exposure without truncating the actual tool schema.
    let schema = json!({"type":"object","required":["path"],"additionalProperties":false,
        "properties":{"path":{"type":"string","description":"p".repeat(5000)}}})
    .to_string();
    let tools: Vec<_> = (0..14)
        .map(|i| Tool {
            name: format!("lookup_{i}"),
            description: "offline".into(),
            schema_sha256: hex_core::sha256(schema.as_bytes()).to_hex(),
            minimum_tier: 0,
        })
        .collect();
    let mut host = HostServices::default()
        .with_home_dir(tmp.to_owned())
        .with_mcp("hook-peer", server, tools)?;
    for i in 0..14 {
        host = host.with_mcp_schema("hook-peer", &format!("lookup_{i}"), &schema)?;
    }
    Ok(host)
}

fn attest_tool(
    c: &mut Client,
    sid: &SessionId,
    id: &ToolApprovalId,
    entry: &NeedsYouEntry,
    resolution: ToolApprovalResolution,
) -> Test<ApprovalReceiptId> {
    let kind = "ResolveToolApproval";
    let hex_daemon::transport::Reply::ApprovalAttested(receipt) =
        c.request(&Request::AttestHumanApproval {
            kind: kind.into(),
            target_id: id.to_string(),
            resource_digest: *hex_core::sha256(&serde_json::to_vec(entry)?).as_bytes(),
            expected_rev_or_pin: entry.rev.get().to_string(),
            decision_digest: *hex_core::sha256(&serde_json::to_vec(&(
                kind,
                sid,
                id,
                resolution,
                None::<&str>,
            ))?)
            .as_bytes(),
        })?
    else {
        return Err("attestation denied".into());
    };
    Ok(receipt.to_string().into())
}

#[test]
fn direct_mcp_rewrite_binds_one_guardian_and_one_nonreusable_ticket_to_dispatch() -> Test {
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let home = tmp.path();
    let v2 = private_dir(home, "v2")?;
    let run = private_dir(&v2, "run")?;
    let socket = run.join("daemon.sock");
    let services = mcp_host(home)?;
    let daemon =
        std::thread::spawn(move || hex_daemon::transport::serve_host(&run, [42; 32], services));
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut c = loop {
        match Client::connect(&socket, &AppKey::new([42; 32])) {
            Ok(client) => break client,
            Err(_) if Instant::now() < deadline => wait_ms(10),
            Err(err) => return Err(err.into()),
        }
    };
    let result = mcp_rounds(&mut c, home);
    let _ = c.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "host thread")??;
    result
}

fn mcp_rounds(c: &mut Client, home: &Path) -> Test {
    let peer = TcpListener::bind("127.0.0.1:0")?;
    let bot = local_mcp_bot(c, &peer)?;
    let R::McpServerList { servers } = query(
        c,
        Q::ListMcpServers {
            workspace_scope_id: None,
        },
    )?
    else {
        return Err("no MCP".into());
    };
    let A::McpServerUpdated { server } = command(
        c,
        C::ControlMcpServer {
            server_id: servers[0].server_id.clone(),
            action: McpServerControlAction::Enable { secret_ref: None },
        },
    )?
    else {
        return Err("enable".into());
    };
    assert!(server.lazy_search_active);
    let repo = private_dir(home, "repo")?;
    fs::write(repo.join(".hexignore"), "hidden.txt\nreal/new.txt\n")?;
    fs::create_dir(repo.join("real"))?;
    fs::create_dir(repo.join("safe"))?;
    for (alias, target) in [("alias", "real"), ("changing", "safe")] {
        std::os::unix::fs::symlink(target, repo.join(alias))?;
    }
    std::os::unix::fs::symlink(home, repo.join("outside"))?;
    let scope = bind_workspace(c, &repo)?;
    let sid = session(c, &bot, scope, "MCP hooks")?;
    command(
        c,
        C::SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::ControlledApproval,
            host_approval_receipt_id: None,
        },
    )?;
    let db = Connection::open(home.join("v2/db/main.sqlite"))?;
    let pre = home.join("pre");
    let post = home.join("post");
    let veto = home.join("veto");
    fs::write(&post, "#!/bin/sh\ncat > post.json\n")?;
    fs::write(&veto, "#!/bin/sh\nexit 2\n")?;
    fs::write(&pre, "#!/bin/sh\nexit 2\n")?;
    for (id, event, exe, path) in [
        ("rewrite", "pre_tool_use", &pre, "original.txt"),
        ("veto", "pre_tool_use", &veto, "veto.txt"),
        ("observe", "post_tool_use", &post, "*.txt"),
    ] {
        fs::set_permissions(exe, fs::Permissions::from_mode(0o700))?;
        let spec = serde_json::from_value(json!({"hook_id":id,"scope":{"kind":"user_global"},
            "event":event,"tool_matcher_glob":"mcp_invoke","command":exe,"enabled":true,
            "path_matcher_glob":path,
            "on_failure":if id=="observe" {"fail_open"} else {"fail_closed"}}))?;
        authorized(
            c,
            C::UpsertUserHook {
                spec,
                host_approval_receipt_id: None,
            },
        )?;
    }
    let mut previous = None;
    let mut expected = Vec::new();
    for (id, path) in [
        ("bad-type", json!(7)),
        ("blocked", json!("hidden.txt")),
        ("alias-missing", json!("alias/new.txt")),
        ("outside", json!("outside/missing/new.txt")),
        ("changed-parent", json!("changing/new.txt")),
        ("veto", json!("veto.txt")),
        ("redirect", json!("other.txt")),
        ("secret", json!("sk-ant-SHOULD-BE-SCRUBBED-12345")),
        ("reject", json!("reject.txt")),
        ("revoked", json!("late.txt")),
        ("accept", json!("approved.txt")),
        ("failure", json!("failure.txt")),
    ] {
        send_msg(c, &sid, "lookup")?;
        let (mut io, _) = accept_http_json(&peer)?;
        send_sse_tool_call(
            &mut io,
            "search",
            "tool_search",
            &json!({"query":"lookup_0","limit":1}),
            32,
        )?;
        drop(io);
        let (mut io, req) = accept_http_json(&peer)?;
        let hits: Value = serde_json::from_str(&last_tool_result(&req))?;
        assert_eq!(hits[0]["tool_name"], "lookup_0");
        let original = json!({"server_id":hits[0]["server_id"],"tool_name":"lookup_0","arguments":{"path":"original.txt"}});
        let mut replacement = original.clone();
        replacement["arguments"]["path"] = path;
        if id == "redirect" {
            replacement["tool_name"] = "lookup_1".into()
        }
        let verdict = json!({"decision":"allow","updatedInput":replacement});
        fs::write(&pre, format!("#!/bin/sh\necho '{verdict}'\n"))?;
        send_sse_tool_call(&mut io, id, "mcp_invoke", &original, 64)?;
        drop(io);
        let reviewed = matches!(
            id,
            "reject" | "revoked" | "accept" | "failure" | "changed-parent"
        );
        if reviewed {
            let (approval_id, entry) = wait_for_tool_approval_entry(c, &sid)?;
            let NeedsYouDetail::ToolApproval {
                target, tool_name, ..
            } = &entry.detail
            else {
                return Err("ticket".into());
            };
            assert_eq!(tool_name, "mcp_invoke");
            assert!(entry.requires_host_approval_receipt);
            assert!(!target.contains(".txt"));
            let target_json: Value = serde_json::from_str(target)?;
            assert_eq!(target_json["tool_name"], "lookup_0");
            assert_eq!(
                target_json["arguments_sha256"],
                hex_core::sha256(&serde_json::to_vec(&replacement["arguments"])?).to_hex()
            );
            let digest = hex_core::sha256(target.as_bytes());
            assert_ne!(previous.replace(digest), Some(digest));
            let (count, guardian): (i64, String) = db.query_row(
                "SELECT count(*),command_sha256 FROM guardian_reviews
                 WHERE session_id=? AND tool_call_id=?",
                [sid.as_str(), id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            assert_eq!((count, guardian), (1, digest.to_hex()));
            let (count, body): (i64, String) = db.query_row(
                "SELECT count(*),body FROM tool_approvals WHERE session=? AND json_extract(body,'$.call')=?",
                [sid.as_str(), id], |r| Ok((r.get(0)?, r.get(1)?))
            )?;
            assert_eq!(count, 1);
            assert_eq!(
                serde_json::from_str::<Value>(&body)?["args"],
                json!(digest.as_bytes())
            );
            let resolve = |resolution, receipt| C::ResolveToolApproval {
                session_id: sid.clone(),
                approval_id: approval_id.clone(),
                resolution,
                note: None,
                host_approval_receipt_id: receipt,
            };
            assert!(command(c, resolve(ToolApprovalResolution::ApprovedOnce, None)).is_err());
            if expected.is_empty() {
                assert!(!home.join("calls.started").exists())
            }
            let resolution = match id {
                "reject" => ToolApprovalResolution::Rejected,
                "accept" => ToolApprovalResolution::ApprovedSession,
                _ => ToolApprovalResolution::ApprovedOnce,
            };
            let receipt = if id == "reject" {
                None
            } else {
                if id == "changed-parent" {
                    fs::remove_file(repo.join("changing"))?;
                    std::os::unix::fs::symlink("real", repo.join("changing"))?;
                } else if id == "revoked" {
                    fs::write(repo.join(".hexignore"), "hidden.txt\nlate.txt\n")?;
                } else {
                    expected.push(json!({"name":"lookup_0","arguments":replacement["arguments"]}));
                }
                Some(attest_tool(c, &sid, &approval_id, &entry, resolution)?)
            };
            command(c, resolve(resolution, receipt))?;
            assert_eq!(
                db.query_row(
                    "SELECT reusable FROM tool_approvals WHERE id=?",
                    [approval_id.as_str()],
                    |r| r.get::<_, i64>(0)
                )?,
                0
            );
        }
        let (mut io, round) = accept_http_json(&peer)?;
        let result = last_tool_result(&round);
        assert!(!result.is_empty() && !result.contains("SHOULD-BE-SCRUBBED"));
        if reviewed {
            let observed: Value = serde_json::from_slice(&fs::read(repo.join("post.json"))?)?;
            assert_eq!(observed["tool_input"], replacement);
            assert_eq!(observed["is_error"], id != "accept");
        } else {
            assert_eq!(db.query_row(
                "SELECT count(*) FROM tool_approvals WHERE session=? AND json_extract(body,'$.call')=?",
                [sid.as_str(), id], |r| r.get::<_,i64>(0)
            )?,0);
        }
        if expected.is_empty() {
            assert!(!home.join("calls.started").exists())
        } else {
            let calls = fs::read_to_string(home.join("calls"))?
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(calls, expected);
        }
        send_sse_text(&mut io, "done", 96)?;
        wait_idle(c, &sid)?;
    }
    Ok(())
}

#[test]
fn needs_you_resume_submits_or_cancels_once_and_rejects_conflicting_updates() -> Test {
    use AskWizardState::{Cancelled, ExpiredToNeedsYou, Submitted};
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let mut second = daemon.connect()?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    db.busy_timeout(Duration::from_secs(1))?;
    for (state, label) in [(Submitted, "submitted"), (Cancelled, "cancelled")] {
        let sid = session(&mut c, &bot, scope.clone(), label)?;
        let turn = send_msg(&mut c, &sid, "ask")?;
        let (mut io, _) = accept_http_json(&peer)?;
        send_sse_tool_call(&mut io, "resume", "ask_question", &questions(150), 32)?;
        drop(io);
        let expired = poll_wizard(&mut second, &sid, ExpiredToNeedsYou)?;
        assert_eq!(expired.turn_id, turn);
        let id = expired.wizard_id.clone();
        let item = expired.needs_you_item_id.clone().ok_or("missing handoff")?;
        let visible = |c: &mut Client| -> Test<bool> {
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
            Ok(entries.iter().any(|e| e.item_id == item))
        };
        assert!(visible(&mut c)?);
        let submit = C::SubmitAskWizard {
            wizard_id: id.clone(),
            answers: vec![answer("scope", None), answer("file", Some("resume once"))],
        };
        let cancel = C::CancelAskWizard {
            wizard_id: id.clone(),
        };
        let (settle, conflict) = if state == Submitted {
            (submit, cancel)
        } else {
            (cancel, submit)
        };
        assert!(
            command(
                &mut c,
                C::SaveAskWizardDraft {
                    wizard_id: id.clone(),
                    answers: vec![answer("scope", None)]
                }
            )
            .is_err()
        );
        // Simulate an inbox record for an obsolete workspace. Neither row may advance.
        let entry: String = db.query_row(
            "SELECT body FROM wire_records WHERE kind='needs_you_entries' AND id=?",
            [item.as_str()],
            |r| r.get(0),
        )?;
        db.execute("UPDATE wire_records SET body=json_set(body,'$.generation','retired') WHERE kind='needs_you_entries' AND id=?",[item.as_str()])?;
        assert!(command(&mut c, settle.clone()).is_err());
        assert_eq!(poll_wizard(&mut second, &sid, ExpiredToNeedsYou)?, expired);
        db.execute(
            "UPDATE wire_records SET body=? WHERE kind='needs_you_entries' AND id=?",
            [entry.as_str(), item.as_str()],
        )?;
        assert!(visible(&mut c)?);
        let result = command(&mut c, settle.clone())?;
        assert_eq!(command(&mut second, settle.clone())?, result);
        assert!(command(&mut c, conflict).is_err());
        let A::AskWizardUpdated { wizard } = &result else {
            return Err("no settlement".into());
        };
        assert_eq!(wizard.state, state);
        assert_eq!(wizard.wizard_id, id);
        assert!(!visible(&mut c)?);
        assert_eq!(poll_wizard(&mut c, &sid, state)?, **wizard);
        let (mut io, round) = accept_http_json(&peer)?;
        let reply: Value = serde_json::from_str(&last_tool_result(&round))?;
        assert_eq!(reply["wizard_id"], id.as_str());
        if state == Submitted {
            assert_eq!(reply["answers"], json!(wizard.draft_answers));
        } else {
            assert_eq!(reply["state"], "cancelled");
        }
        send_sse_text(&mut io, "received", 64)?;
        wait_idle(&mut c, &sid)?;
        assert_eq!(command(&mut c, settle)?, result);
        let persisted: (String, String, i64, bool) = db.query_row(
            "SELECT w.state,w.draft_answers_json,json_extract(n.body,'$.entry.rev'),
             json_extract(n.body,'$.answer') IS NOT NULL
             FROM ask_wizards AS w JOIN wire_records AS n ON n.id=w.needs_you_item_id
             WHERE n.kind='needs_you_entries' AND w.wizard_id=? AND w.turn_id=?",
            [id.as_str(), turn.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        assert_eq!(
            persisted,
            (
                label.into(),
                serde_json::to_string(&wizard.draft_answers)?,
                2,
                true
            )
        );
        let updates: i64 = db.query_row(
            "SELECT count(*) FROM wire_log WHERE json_extract(body,'$.delta.wizard_id')=?
            AND json_extract(body,'$.delta.state') IN ('submitted','cancelled')",
            [id.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(updates, 1);
        assert!(matches!(peer.accept(), Err(err) if err.kind()==std::io::ErrorKind::WouldBlock));
    }
    daemon.shutdown()
}

#[test]
fn parent_requires_file_evidence_and_cannot_take_a_human_decision() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let (parent, task) = board(&mut c, &bot, scope.clone())?;
    let child = session(&mut c, &bot, scope.clone(), "child")?;
    let outsider = session(&mut c, &bot, scope, "other")?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    db.execute(
        "UPDATE wire_records SET body=json_set(body,'$.parent_session_id',?1)
        WHERE kind='SessionSummary' AND id=?2",
        [parent.as_str(), child.as_str()],
    )?;
    fs::write(tmp.path().join("repo/proof.txt"), "factual source\n")?;
    let expect_round = |stage: &str| -> Test<(TcpStream, Value)> {
        accept_http_json(&peer).map_err(|e| format!("{stage}: {e}").into())
    };
    for kind in ["factual_clarification", "product_or_risk_decision"] {
        let risk = kind == "product_or_risk_decision";
        send_msg(&mut c, &child, "ask")?;
        let (mut io, _) = expect_round("child request")?;
        let mut args = questions(60000);
        args["questions"]
            .as_array_mut()
            .ok_or("questions")?
            .truncate(1);
        args["child_task_id"] = json!(task.task_id);
        args["kind"] = json!(kind);
        send_sse_tool_call(&mut io, "child-ask", "ask_question", &args, 32)?;
        drop(io);
        let w = poll_wizard(&mut c, &child, AskWizardState::Pending)?;
        let pending = |c: &mut Client| -> Test<Vec<QuestionBubbleView>> {
            let R::QuestionBubbleList { bubbles, .. } = query(
                c,
                Q::ListQuestionBubbles {
                    parent_session_id: parent.clone(),
                    include_resolved: false,
                },
            )?
            else {
                return Err("missing bubbles".into());
            };
            Ok(bubbles)
        };
        let bubble = pending(&mut c)?.pop().ok_or("missing pending bubble")?;
        assert_eq!(bubble.bubble_id, w.wizard_id);
        let answer_with = |file: &str| {
            json!({
                "bubble_id":bubble.bubble_id,"bubble_epoch":bubble.bubble_epoch,
                "answer_text":"fact verified","evidence_refs":[{"rel_path":file,"line_start":1,"line_end":1}]
            })
        };
        for (sid, file) in [
            (&outsider, "proof.txt"),
            (&parent, if risk { "proof.txt" } else { "missing.txt" }),
        ] {
            let mentions = if sid == &parent {
                vec![bot.clone()]
            } else {
                vec![]
            };
            send_to(&mut c, sid, "try to answer", mentions)?;
            let (mut io, req) = expect_round(&format!("{kind} {file} request"))?;
            assert!(
                tool_names(&req)
                    .iter()
                    .any(|t| t == "answer_question_bubble")
            );
            send_sse_tool_call(
                &mut io,
                "attempt",
                "answer_question_bubble",
                &answer_with(file),
                32,
            )?;
            drop(io);
            let (mut io, round) = expect_round(&format!("{kind} {file} denial"))?;
            assert!(last_tool_result(&round).contains("rejected"));
            send_sse_text(&mut io, "deferred", 64)?;
            wait_idle(&mut c, sid)?;
            assert_eq!(pending(&mut c)?, vec![bubble.clone()]);
        }
        if risk {
            let A::QuestionBubbleUpdated { bubble: resolved } = command(
                &mut c,
                C::AnswerQuestionBubble {
                    bubble_id: bubble.bubble_id.clone(),
                    bubble_epoch: bubble.bubble_epoch,
                    answer_text: "human decided".into(),
                    evidence_refs: vec![],
                },
            )?
            else {
                return Err("missing decision".into());
            };
            assert_eq!(resolved.state, QuestionBubbleState::AnsweredByHuman);
            assert!(resolved.bubble_epoch > bubble.bubble_epoch);
        } else {
            send_to(&mut c, &parent, "check proof", vec![bot.clone()])?;
            let (mut io, req) = expect_round("parent request")?;
            assert!(
                tool_names(&req)
                    .iter()
                    .any(|name| name == "list_question_bubbles")
            );
            send_sse_tool_call(&mut io, "lookup", "list_question_bubbles", &json!({}), 32)?;
            drop(io);
            let (mut io, round) = expect_round("parent lookup")?;
            let fetched: Vec<QuestionBubbleView> = serde_json::from_str(&last_tool_result(&round))?;
            assert_eq!(fetched, vec![bubble.clone()]);
            send_sse_tool_call(
                &mut io,
                "verified",
                "answer_question_bubble",
                &answer_with("proof.txt"),
                32,
            )?;
        }
        let mut replies = Vec::new();
        for _ in 0..if risk { 1 } else { 2 } {
            let (mut io, round) = expect_round(&format!("{kind} replies {replies:?}"))?;
            replies.push(last_tool_result(&round));
            send_sse_text(&mut io, "received", 64)?;
        }
        let text = if risk {
            "human decided"
        } else {
            "fact verified"
        };
        assert!(replies.iter().any(|r| r.contains(text)));
        if !risk {
            assert!(replies.iter().any(|r| r == "Answered"))
        }
        wait_idle(&mut c, &child)?;
        wait_idle(&mut c, &parent)?;
        assert!(pending(&mut c)?.is_empty());
    }
    daemon.shutdown()
}

fn signed(c: &mut Client, mut cmd: C) -> Test<C> {
    fn hash(v: &impl serde::Serialize) -> Test<[u8; 32]> {
        Ok(*hex_core::sha256(&serde_json::to_vec(v)?).as_bytes())
    }
    let (kind, target_id, resource_digest, expected_rev_or_pin) = match &cmd {
        C::UpsertUserHook { spec, .. } => (
            "UpsertUserHook",
            spec.hook_id.clone(),
            hash(spec)?,
            "global".into(),
        ),
        C::ApproveWorkspaceHookConfig {
            workspace_scope_id,
            rel_path,
            expected_sha256,
            ..
        } => {
            let pin = discovered(c)?;
            (
                "ApproveWorkspaceHookConfig",
                workspace_scope_id.to_string(),
                hash(&(
                    workspace_scope_id,
                    rel_path,
                    pin.dev,
                    pin.ino,
                    expected_sha256,
                ))?,
                expected_sha256.to_string(),
            )
        }
        C::UpdateGroupTask {
            task_id,
            expected_rev,
            ..
        } => {
            let R::GroupTaskDetail { task, .. } = query(
                c,
                Q::GetGroupTask {
                    task_id: task_id.clone(),
                    comment_limit: None,
                    comment_offset: None,
                },
            )?
            else {
                return Err("group".into());
            };
            (
                "ForceCloseGroupTask",
                task_id.to_string(),
                hash(&(
                    &task.task_id,
                    task.rev,
                    &task.session_id,
                    &task.group_id,
                    &task.title,
                ))?,
                expected_rev.get().to_string(),
            )
        }
        _ => return Err("unexpected action".into()),
    };
    let hex_daemon::transport::Reply::ApprovalAttested(id) =
        c.request(&Request::AttestHumanApproval {
            kind: kind.into(),
            target_id,
            resource_digest,
            expected_rev_or_pin,
            decision_digest: hash(&(kind, &cmd))?,
        })?
    else {
        return Err("no approval".into());
    };
    match &mut cmd {
        C::UpsertUserHook {
            host_approval_receipt_id,
            ..
        }
        | C::ApproveWorkspaceHookConfig {
            host_approval_receipt_id,
            ..
        }
        | C::UpdateGroupTask {
            host_approval_receipt_id,
            ..
        } => *host_approval_receipt_id = Some(id.to_string().into()),
        _ => return Err("bad action".into()),
    }
    Ok(cmd)
}
fn authorized(c: &mut Client, cmd: C) -> Test<A> {
    let cmd = signed(c, cmd)?;
    command(c, cmd)
}

fn blocked(c: &mut Client, command: C) -> Test<Vec<GroupTaskCloseBlockReason>> {
    let ServerFrame::Error { error, .. } = c.ping(cmd_frame(command))? else {
        return Err("unsafe close".into());
    };
    assert_eq!(error.code, ErrorCode::Conflict);
    let reasons: Vec<GroupTaskCloseBlockReason> =
        serde_json::from_str(&error.details.ok_or("missing wire reasons")?)?;
    assert!(!reasons.is_empty());
    Ok(reasons)
}

fn link_child(db: &Connection, parent: &SessionId, child: &SessionId) -> Test {
    assert_eq!(db.execute("UPDATE wire_records SET body=json_set(body,'$.parent_session_id',?1) WHERE kind='SessionSummary' AND id=?2",[parent.as_str(),child.as_str()])?,1);
    Ok(())
}

#[test]
fn recovery_review_without_inbox_row_blocks_and_retired_question_does_not() -> Test {
    use GroupTaskCloseBlockReason::*;
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let (parent, task) = board(&mut c, &bot, scope.clone())?;
    let child = session(&mut c, &bot, scope, "review")?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    link_child(&db, &parent, &child)?;
    let turn = send_msg(&mut c, &child, "hello")?;
    let (mut io, _) = accept_http_json(&peer)?;
    assert!(blocked(&mut c, close(&task, None))?.contains(&ActiveChildTurns { count: 1 }));
    send_sse_text(&mut io, "ok", 32)?;
    wait_idle(&mut c, &child)?;
    let id = Uuid::now_v7();
    assert_eq!(db.execute("INSERT INTO resume_checkpoints(command,action,turn,attempt,operation,payload,state)
    SELECT ?1,?1,turn,attempt,'external','private','review' FROM resume_checkpoints WHERE turn=?2 LIMIT 1",
    rusqlite::params![id,Uuid::parse_str(turn.as_str())?])?,1);
    assert!(blocked(&mut c, close(&task, None))?.contains(&UnresolvedNeedsYou { count: 1 }));
    db.execute(
        "UPDATE resume_checkpoints SET state='completed' WHERE command=?",
        [id],
    )?;
    db.execute(
        "INSERT INTO wire_records(kind,id,body) VALUES('needs_you_entries','retired',?)",
        [json!({"entry":{"detail":{"session_id":child}},"halt_group":null}).to_string()],
    )?;
    command(&mut c, close(&task, None))?;
    daemon.shutdown()
}

#[test]
fn malformed_nested_option_is_rejected_before_any_hook() -> Test {
    let (tmp, daemon, mut c, peer, bot, _) = fixture()?;
    let marker = tmp.path().join("executed");
    let exe = tmp.path().join("audit");
    fs::write(&exe, format!("#!/bin/sh\ntouch '{}'\n", marker.display()))?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    let spec = serde_json::from_value(
        json!({"hook_id":"audit","event":"pre_tool_use","scope":{"kind":"user_global"},"tool_matcher_glob":"ask_question","command":exe,"on_failure":"fail_closed","enabled":true}),
    )?;
    authorized(
        &mut c,
        C::UpsertUserHook {
            spec,
            host_approval_receipt_id: None,
        },
    )?;
    let sid = session(&mut c, &bot, WorkspaceScope::Unbound, "invalid")?;
    send_msg(&mut c, &sid, "review")?;
    let (mut io, _) = accept_http_json(&peer)?;
    let mut input = questions(60000);
    input["questions"][1]["options"][0]["recommended"] = json!("yes");
    send_sse_tool_call(&mut io, "invalid", "ask_question", &input, 32)?;
    drop(io);
    let (mut io, next) = accept_http_json(&peer)?;
    assert!(last_tool_result(&next).contains("Invalid question"));
    send_sse_text(&mut io, "done", 64)?;
    wait_idle(&mut c, &sid)?;
    assert!(!marker.exists());
    let R::AskWizardList { wizards, .. } = query(
        &mut c,
        Q::ListAskWizards {
            session_id: sid,
            include_terminal: true,
        },
    )?
    else {
        return Err("list".into());
    };
    assert!(wizards.is_empty());
    daemon.shutdown()
}

#[test]
fn read_hook_asks_once_and_requires_positive_confirmation() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let repo = tmp.path().join("repo");
    fs::write(repo.join("note"), "verified-read")?;
    for (event, script) in [
        (
            "pre_tool_use",
            format!(
                "printf '%s' '{}'",
                json!({"decision":"ask","reason":format!("check\n{}", "资料".repeat(360))})
            ),
        ),
        ("post_tool_use", "echo executed >> hits".into()),
    ] {
        let exe = tmp.path().join(event);
        fs::write(&exe, format!("#!/bin/sh\ncat >/dev/null\n{script}\n"))?;
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
        let spec = serde_json::from_value(
            json!({"hook_id":event,"event":event,"scope":{"kind":"user_global"},"tool_matcher_glob":"read_file","command":exe,"on_failure":"fail_closed","enabled":true}),
        )?;
        authorized(
            &mut c,
            C::UpsertUserHook {
                spec,
                host_approval_receipt_id: None,
            },
        )?;
    }
    for option in ["deny", "cancel", "allow"] {
        let sid = session(&mut c, &bot, scope.clone(), option)?;
        send_msg(&mut c, &sid, "read")?;
        let (mut io, _) = accept_http_json(&peer)?;
        send_sse_tool_call(
            &mut io,
            "read",
            "read_file",
            &json!({"rel_path":"note"}),
            32,
        )?;
        drop(io);
        let w = poll_wizard(&mut c, &sid, AskWizardState::Pending)?;
        let prompt = &w.questions[0].prompt;
        assert!(
            prompt.len() <= MAX_ASK_WIZARD_TEXT_BYTES
                && prompt.contains("note")
                && !prompt.chars().any(char::is_control)
        );
        assert!(!repo.join("hits").exists());
        let settle = if option == "cancel" {
            C::CancelAskWizard {
                wizard_id: w.wizard_id,
            }
        } else {
            C::SubmitAskWizard {
                wizard_id: w.wizard_id,
                answers: vec![AskWizardDraftAnswer {
                    question_id: "confirm".into(),
                    selected_option_ids: vec![option.into()],
                    custom_text: None,
                }],
            }
        };
        command(&mut c, settle)?;
        let (mut io, round) = accept_http_json(&peer)?;
        assert_eq!(
            last_tool_result(&round).contains("verified-read"),
            option == "allow"
        );
        send_sse_text(&mut io, "ok", 64)?;
        wait_idle(&mut c, &sid)?;
    }
    assert_eq!(fs::read_to_string(repo.join("hits"))?, "executed\n");
    daemon.shutdown()
}

fn inbox_items(c: &mut Client) -> Test<Vec<NeedsYouEntry>> {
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
    Ok(entries)
}

#[test]
fn full_inbox_is_recoverable_twice_and_delivers_exactly_once() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let sid = session(&mut c, &bot, scope, "full")?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    let turn = send_msg(&mut c, &sid, "ask")?;
    let (mut io, _) = accept_http_json(&peer)?;
    send_sse_tool_call(&mut io, "ask", "ask_question", &questions(60000), 32)?;
    drop(io);
    let w = poll_wizard(&mut c, &sid, AskWizardState::Pending)?;
    let (scope, generation): (String, String) = db.query_row(
        "SELECT workspace_scope_id,generation FROM ask_wizards WHERE wizard_id=?",
        [w.wizard_id.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let mut left = 63 * 1024 - 2;
    while left > 700 {
        let id = fresh_id();
        let mut entry = NeedsYouEntry {
            item_id: id.clone().into(),
            title: "Question".into(),
            summary: "question".into(),
            severity: NeedsYouSeverity::Medium,
            workspace_scope_id: Some(scope.clone().into()),
            bot_id: Some(bot.clone()),
            detail: NeedsYouDetail::BotQuestion {
                session_id: sid.clone(),
                turn_id: Some(turn.clone()),
                bot_id: bot.clone(),
                question: "question".into(),
                options: vec![],
                allow_multiple: false,
            },
            requires_host_approval_receipt: false,
            rev: SafeU64::from_u32(1),
            created_at_ms: SafeU64::from_u32(1),
        };
        let size = serde_json::to_vec(&entry)?.len() + 1;
        let padding = if left < 1750 { left - size } else { 480 };
        entry.summary.push_str(&"x".repeat(padding));
        left -= size + padding;
        db.execute(
            "INSERT INTO wire_records(kind,id,body) VALUES('needs_you_entries',?,?)",
            [
                id,
                json!({"entry":entry,"generation":generation}).to_string(),
            ],
        )?;
    }
    assert!(!inbox_items(&mut c)?.is_empty());
    drop(c);
    drop(daemon);
    let home = tmp.path().join("home");
    let backend = BackendId::new(fresh_id());
    for round in 0..2 {
        let daemon = LiveDaemon::boot(&home, &backend, &peer)?;
        let mut c = daemon.connect()?;
        let expired = poll_wizard(&mut c, &sid, AskWizardState::ExpiredToNeedsYou)?;
        assert_eq!(expired.wizard_id, w.wizard_id);
        let target = expired.needs_you_item_id.ok_or("handoff id")?;
        let items = inbox_items(&mut c)?;
        if round == 1 {
            for q in items.into_iter().filter(|q| q.item_id != target).take(2) {
                command(
                    &mut c,
                    C::ResolveNeedsYou {
                        item_id: q.item_id,
                        decision: NeedsYouDecision::Dismiss,
                        note: None,
                        host_approval_receipt_id: None,
                    },
                )?;
            }
            for _ in 0..2 {
                assert_eq!(
                    inbox_items(&mut c)?
                        .iter()
                        .filter(|q| q.item_id == target)
                        .count(),
                    1
                );
            }
            command(
                &mut c,
                C::CancelAskWizard {
                    wizard_id: w.wizard_id.clone(),
                },
            )?;
            assert!(!inbox_items(&mut c)?.iter().any(|q| q.item_id == target));
        }
        daemon.shutdown()?;
    }
    Ok(())
}

fn ask_child(
    c: &mut Client,
    peer: &TcpListener,
    task: &GroupTask,
    child: &SessionId,
) -> Test<AskWizardView> {
    send_msg(c, child, "ask")?;
    let (mut io, _) = accept_http_json(peer)?;
    let mut args = questions(60000);
    args["kind"] = json!("factual_clarification");
    args["child_task_id"] = json!(task.task_id);
    send_sse_tool_call(&mut io, "child", "ask_question", &args, 32)?;
    drop(io);
    poll_wizard(c, child, AskWizardState::Pending)
}
fn bubbles(c: &mut Client, parent: &SessionId, all: bool) -> Test<Vec<QuestionBubbleView>> {
    let R::QuestionBubbleList { bubbles, .. } = query(
        c,
        Q::ListQuestionBubbles {
            parent_session_id: parent.clone(),
            include_resolved: all,
        },
    )?
    else {
        return Err("no bubbles".into());
    };
    Ok(bubbles)
}

#[test]
fn deleted_child_clears_content_without_resetting_task_epoch() -> Test {
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let (parent, task) = board(&mut c, &bot, scope.clone())?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    let mut high = 0;
    for label in ["first", "second"] {
        let child = session(&mut c, &bot, scope.clone(), label)?;
        link_child(&db, &parent, &child)?;
        let w = ask_child(&mut c, &peer, &task, &child)?;
        let b = bubbles(&mut c, &parent, false)?.pop().ok_or("bubble")?;
        assert!(b.bubble_epoch.get() > high);
        if high > 0 {
            assert!(
                command(
                    &mut c,
                    C::AnswerQuestionBubble {
                        bubble_id: b.bubble_id.clone(),
                        bubble_epoch: SafeU64::new(high - 1)?,
                        answer_text: "old answer".into(),
                        evidence_refs: vec![]
                    }
                )
                .is_err()
            );
        }
        command(
            &mut c,
            C::CancelAskWizard {
                wizard_id: w.wizard_id.clone(),
            },
        )?;
        let (mut io, _) = accept_http_json(&peer)?;
        send_sse_text(&mut io, "done", 64)?;
        wait_idle(&mut c, &child)?;
        high = bubbles(&mut c, &parent, true)?
            .pop()
            .ok_or("withdrawn")?
            .bubble_epoch
            .get();
        command(
            &mut c,
            C::DeleteSession {
                session_id: child.clone(),
            },
        )?;
        assert_eq!(db.query_row("SELECT (SELECT count(*) FROM ask_wizards WHERE session_id=?1)+(SELECT count(*) FROM question_bubbles WHERE child_session_id=?1)",[child.as_str()],|r|r.get::<_,i64>(0))?,0);
        assert_eq!(db.query_row("SELECT count(*) FROM wire_log WHERE json_extract(body,'$.delta.bubble.child_session_id')=?",[child.as_str()],|r|r.get::<_,i64>(0))?,0);
        // INV-V417-SEC3-06: every parent sequence still decodes, without child data.
        let topic = StreamTopic::SessionTimeline {
            session_id: parent.clone(),
        };
        let ServerFrame::ResyncRequired {
            current_head_seq, ..
        } = c.ping(ClientFrame::Subscribe {
            subscription_id: fresh_id().into(),
            topic: topic.clone(),
            since_seq: Some(SafeU64::MAX),
        })?
        else {
            return Err("parent head".into());
        };
        let end = current_head_seq.get();
        assert!(end >= 2);
        for cursor in 0..end {
            let frame = daemon.connect()?.ping(ClientFrame::Subscribe {
                subscription_id: fresh_id().into(),
                topic: topic.clone(),
                since_seq: Some(SafeU64::new(cursor)?),
            })?;
            assert!(
                matches!(&frame, ServerFrame::StreamEvent { seq, payload: StreamPayload::SessionDelta { .. }, .. } if seq.get()==cursor+1),
                "{frame:?}"
            );
            let wire = serde_json::to_string(&frame)?;
            assert!(!wire.contains(child.as_str()) && !wire.contains(&b.question));
        }
        assert!(bubbles(&mut c, &parent, true)?.is_empty());
    }
    daemon.shutdown()
}

#[test]
fn stale_generation_and_large_history_cannot_hide_current_questions() -> Test {
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let (parent, task) = board(&mut c, &bot, scope.clone())?;
    let child = session(&mut c, &bot, scope, "history")?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    link_child(&db, &parent, &child)?;
    let w = ask_child(&mut c, &peer, &task, &child)?;
    let key = w.wizard_id.as_str();
    for n in 2..240 {
        let id = fresh_id();
        db.execute("INSERT INTO ask_wizards SELECT ?1,session_id,turn_id,bot_id,CASE WHEN ?2=2 THEN 'pending' ELSE 'submitted' END,questions_json,'[]',NULL,created_at_ms+?2,expires_at_ms,updated_at_ms+?2,CASE WHEN ?2=2 THEN 'old' ELSE generation END,workspace_scope_id FROM ask_wizards WHERE wizard_id=?3",rusqlite::params![id,n,key])?;
        db.execute("INSERT INTO question_bubbles SELECT ?1,parent_session_id,child_task_id,child_session_id,workspace_scope_id,?2,kind,CASE WHEN ?2=2 THEN 'pending' ELSE 'superseded' END,question_text,evidence_refs_json,NULL,created_at_ms+?2,updated_at_ms+?2 FROM question_bubbles WHERE bubble_id=?3",rusqlite::params![id,n,key])?;
    }
    for all in [false, true] {
        let R::AskWizardList { wizards, .. } = query(
            &mut c,
            Q::ListAskWizards {
                session_id: child.clone(),
                include_terminal: all,
            },
        )?
        else {
            return Err("missing wizards".into());
        };
        assert_eq!(
            wizards
                .iter()
                .filter(|q| q.state == AskWizardState::Pending)
                .collect::<Vec<_>>(),
            vec![&w]
        );
        assert_eq!(wizards.len() > 1, all);
        let bs = bubbles(&mut c, &parent, all)?;
        assert_eq!(
            bs.iter()
                .filter(|b| !b.state.is_resolved())
                .map(|b| b.bubble_id.as_str())
                .collect::<Vec<_>>(),
            vec![key]
        );
        assert_eq!(bs.len() > 1, all);
    }
    command(
        &mut c,
        C::CancelAskWizard {
            wizard_id: w.wizard_id,
        },
    )?;
    let (mut io, _) = accept_http_json(&peer)?;
    send_sse_text(&mut io, "done", 64)?;
    wait_idle(&mut c, &child)?;
    daemon.shutdown()
}

#[test]
fn bubble_authorizes_only_first_answer_and_never_submits_unconfirmed_drafts() -> Test {
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let (parent, task) = board(&mut c, &bot, scope.clone())?;
    let child = session(&mut c, &bot, scope, "many")?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    link_child(&db, &parent, &child)?;
    let w = ask_child(&mut c, &peer, &task, &child)?;
    let id = w.wizard_id;
    command(
        &mut c,
        C::SaveAskWizardDraft {
            wizard_id: id.clone(),
            answers: vec![answer("scope", Some("unconfirmed draft"))],
        },
    )?;
    let b = bubbles(&mut c, &parent, false)?.pop().ok_or("bubble")?;
    // A racing direct reply to question one cannot authorize the pending second draft.
    assert!(
        command(
            &mut c,
            C::SubmitAskWizard {
                wizard_id: id.clone(),
                answers: vec![answer("file", None)],
            }
        )
        .is_err()
    );
    assert_eq!(bubbles(&mut c, &parent, false)?.len(), 1);
    let send = C::AnswerQuestionBubble {
        bubble_id: b.bubble_id,
        bubble_epoch: b.bubble_epoch,
        answer_text: "first fact".into(),
        evidence_refs: vec![],
    };
    command(&mut c, send.clone())?;
    assert!(command(&mut c, send).is_err());
    let R::AskWizardDetail {
        wizard: Some(current),
    } = query(
        &mut c,
        Q::GetAskWizard {
            wizard_id: id.clone(),
        },
    )?
    else {
        return Err("wizard".into());
    };
    assert!(!current.state.is_terminal());
    assert!(
        command(
            &mut c,
            C::SubmitAskWizard {
                wizard_id: id.clone(),
                answers: vec![],
            }
        )
        .is_err()
    );
    command(
        &mut c,
        C::SubmitAskWizard {
            wizard_id: id,
            answers: vec![answer("scope", Some("final scope"))],
        },
    )?;
    let (mut io, reply) = accept_http_json(&peer)?;
    let result = last_tool_result(&reply);
    assert!(
        result.contains("first fact")
            && result.contains("final scope")
            && !result.contains("unconfirmed draft")
    );
    send_sse_text(&mut io, "done", 64)?;
    wait_idle(&mut c, &child)?;
    daemon.shutdown()
}

fn global_hook(command: &Path, id: &str) -> Test<C> {
    Ok(C::UpsertUserHook {
        spec: serde_json::from_value(
            json!({"hook_id":id,"scope":{"kind":"user_global"},"event":"pre_tool_use","tool_matcher_glob":"read_file","command":command,"on_failure":"fail_closed","enabled":true}),
        )?,
        host_approval_receipt_id: None,
    })
}

#[test]
fn no_unattested_execution_or_force_and_no_replay() -> Test {
    let (tmp, daemon, mut c, _peer, bot, scope) = fixture()?;
    let (_, task) = board(&mut c, &bot, scope)?;
    let request = global_hook(Path::new("/usr/bin/true"), "consent")?;
    assert!(command(&mut c, request.clone()).is_err());
    assert!(command(&mut c, close(&task, Some("override"))).is_err());
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    assert_eq!(
        db.query_row(
            "SELECT (SELECT count(*) FROM user_hooks)+(SELECT count(*) FROM group_task_comments)",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    let cfg = private_dir(&tmp.path().join("repo"), ".hexagon")?.join("hooks.json");
    let raw=json!({"hooks":[{"hook_id":"pin","event":"pre_tool_use","tool_matcher_glob":"read_file","command":"/usr/bin/true","enabled":true}]}).to_string();
    fs::write(&cfg, &raw)?;
    let pin = discovered(&mut c)?;
    assert_eq!(
        pin.sha256.as_str(),
        hex_core::sha256(raw.as_bytes()).to_hex()
    );
    assert_eq!(pin.status, WorkspaceConfigApprovalStatus::PendingApproval);
    let trust = C::ApproveWorkspaceHookConfig {
        workspace_scope_id: pin.workspace_scope_id.clone(),
        rel_path: pin.rel_path.clone(),
        expected_sha256: pin.sha256.clone(),
        host_approval_receipt_id: None,
    };
    assert!(command(&mut c, trust.clone()).is_err());
    let mut changed = signed(&mut c, request.clone())?;
    if let C::UpsertUserHook { spec, .. } = &mut changed {
        spec.command = "/usr/bin/false".into();
    }
    assert!(command(&mut c, changed).is_err());
    let approved = signed(&mut c, request)?;
    command(&mut c, approved.clone())?;
    assert!(command(&mut c, approved).is_err());
    let old = signed(&mut c, trust.clone())?;
    fs::rename(&cfg, cfg.with_extension("old"))?;
    fs::write(&cfg, &raw)?;
    assert!(command(&mut c, old).is_err());
    let current = signed(&mut c, trust)?;
    command(&mut c, current.clone())?;
    assert!(command(&mut c, current).is_err());
    fs::write(&cfg, format!("{raw} "))?;
    let new_pin = discovered(&mut c)?;
    assert_eq!(new_pin.status, WorkspaceConfigApprovalStatus::StaleDigest);
    assert_ne!(new_pin.sha256, pin.sha256);
    authorized(
        &mut c,
        C::ApproveWorkspaceHookConfig {
            workspace_scope_id: new_pin.workspace_scope_id,
            rel_path: new_pin.rel_path,
            expected_sha256: new_pin.sha256,
            host_approval_receipt_id: None,
        },
    )?;
    let mut altered = signed(&mut c, close(&task, Some("override")))?;
    if let C::UpdateGroupTask { force_reason, .. } = &mut altered {
        *force_reason = Some("not approved".into());
    }
    assert!(command(&mut c, altered).is_err());
    let consent = signed(&mut c, close(&task, Some("override")))?;
    command(&mut c, consent.clone())?;
    assert!(command(&mut c, consent).is_err());
    Ok(())
}
fn discovered(c: &mut Client) -> Test<HookWorkspaceApproval> {
    let R::UserHookList {
        mut workspace_approvals,
        ..
    } = query(
        c,
        Q::ListUserHooks {
            workspace_scope_id: None,
        },
    )?
    else {
        return Err("list".into());
    };
    workspace_approvals.pop().ok_or("not discovered".into())
}
#[test]
fn null_listing_discovers_real_new_digest_and_large_hook_sets() -> Test {
    let (tmp, daemon, mut c, _, _, _) = fixture()?;
    let cfg = private_dir(&tmp.path().join("repo"), ".hexagon")?.join("hooks.json");
    let raw=json!({"hooks":[{"hook_id":"pin","event":"pre_tool_use","command":"/usr/bin/true","tool_matcher_glob":"read_file","enabled":true}]}).to_string();
    fs::write(&cfg, &raw)?;
    let pin = discovered(&mut c)?;
    assert_eq!(pin.status, WorkspaceConfigApprovalStatus::PendingApproval);
    assert_eq!(
        pin.sha256.as_str(),
        hex_core::sha256(raw.as_bytes()).to_hex()
    );
    for n in 0..48 {
        let mut req = global_hook(Path::new("/usr/bin/true"), &format!("h{n}"))?;
        if let C::UpsertUserHook { spec, .. } = &mut req {
            spec.enabled = false;
            spec.args = vec!["z".repeat(240); 8];
        }
        command(&mut c, req)?;
    }
    assert_eq!(discovered(&mut c)?, pin);
    daemon.shutdown()
}

#[test]
fn stale_capture_cannot_claim_a_newer_turn_or_replace_its_checkpoint() -> hex_daemon::Result<()> {
    let home = tempfile::tempdir_in("/private/tmp")?;
    let repo = tempfile::tempdir_in("/private/tmp")?;
    let store = hex_daemon::scm::ShadowCheckpointStore::open(home.path(), repo.path())?;
    let stale = store.capture_pre_turn()?;
    let writer = store.capture_pre_turn()?;
    let external = repo.path().join("external");
    std::fs::write(&external, "independent")?;
    let committed = store.capture_post_turn("writer", &writer)?;
    assert!(store.capture_post_turn("stale", &stale).is_err());
    assert!(!store.has_turn("stale")?);
    let fresh = store.capture_pre_turn()?;
    assert_eq!(Some(&fresh.commit_oid), committed.turn_commit_oid.as_ref());
    for file in ["first", "second"] {
        std::fs::write(repo.path().join(file), file)?;
        assert!(store.capture_post_turn("resumed", &fresh)?.changed);
    }
    assert_eq!(store.revert_turn_checkpoint("resumed")?.len(), 2);
    assert_eq!(std::fs::read_to_string(external)?, "independent");
    Ok(())
}

#[test]
fn segments_keep_both_edits_without_claiming_a_waiting_writer() -> Test {
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let repo = tmp.path().join("repo");
    let sid = session(&mut c, &bot, scope, "segments")?;
    let turn = send_msg(&mut c, &sid, "make changes")?;
    for (n, name) in ["before.txt", "after.txt"].into_iter().enumerate() {
        let (mut io, _) = accept_http_json(&peer)?;
        send_sse_tool_call(
            &mut io,
            &format!("edit{n}"),
            "apply_patch",
            &json!({"op":"create","rel_path":name,"content":"owned"}),
            32,
        )?;
        drop(io);
        let (approval_id, entry) = wait_for_tool_approval_entry(&mut c, &sid)?;
        let resolution = ToolApprovalResolution::ApprovedOnce;
        let receipt = entry
            .requires_host_approval_receipt
            .then(|| attest_tool(&mut c, &sid, &approval_id, &entry, resolution))
            .transpose()?;
        command(
            &mut c,
            C::ResolveToolApproval {
                session_id: sid.clone(),
                approval_id,
                resolution,
                note: None,
                host_approval_receipt_id: receipt,
            },
        )?;
        if n == 0 {
            let (mut io, _) = accept_http_json(&peer)?;
            assert!(repo.join(name).exists());
            send_sse_tool_call(&mut io, "pause", "ask_question", &questions(60000), 32)?;
            drop(io);
            let w = poll_wizard(&mut c, &sid, AskWizardState::Pending)?;
            fs::write(repo.join("outside.txt"), "external")?;
            command(
                &mut c,
                C::SubmitAskWizard {
                    wizard_id: w.wizard_id,
                    answers: vec![answer("file", None), answer("scope", None)],
                },
            )?;
        }
    }
    let (mut io, _) = accept_http_json(&peer)?;
    send_sse_text(&mut io, "done", 64)?;
    wait_idle(&mut c, &sid)?;
    let R::TurnDiff { diff } = query(
        &mut c,
        Q::GetTurnDiff {
            session_id: sid.clone(),
            turn_id: Some(turn.clone()),
        },
    )?
    else {
        return Err("diff".into());
    };
    let actual = serde_json::to_string(&diff)?;
    assert!(
        actual.contains("before.txt")
            && actual.contains("after.txt")
            && !actual.contains("outside.txt"),
        "{actual}"
    );
    command(
        &mut c,
        C::RevertTurnCheckpoint {
            session_id: sid,
            turn_id: turn,
        },
    )?;
    assert!(!repo.join("before.txt").exists() && !repo.join("after.txt").exists());
    assert_eq!(fs::read_to_string(repo.join("outside.txt"))?, "external");
    daemon.shutdown()
}

#[test]
fn ade_uds_ask_is_bound_to_original_turn_and_checks_pre_before_persisting() -> Test {
    use std::{
        io::{BufRead, BufReader},
        os::unix::net::UnixStream,
    };
    fn rpc(path: &Path, request: Value) -> std::io::Result<Value> {
        let mut io = UnixStream::connect(path)?;
        io.set_read_timeout(Some(Duration::from_secs(8)))?;
        writeln!(io, "{request}")?;
        let mut text = String::new();
        BufReader::new(io).read_line(&mut text)?;
        Ok(serde_json::from_str(&text)?)
    }
    let (tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let db = Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    let exe = tmp.path().join("block");
    let invoked = tmp.path().join("ask-pre");
    fs::write(
        &exe,
        format!("#!/bin/sh\necho pre >> '{}'\nexit 2\n", invoked.display()),
    )?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    let mut pre = global_hook(&exe, "veto")?;
    if let C::UpsertUserHook { spec, .. } = &mut pre {
        spec.tool_matcher_glob = "ask_question".into();
    }
    authorized(&mut c, pre)?;
    for cancel in [false, true] {
        let sid = session(&mut c, &bot, scope.clone(), "ADE")?;
        let turn = send_msg(&mut c, &sid, "start")?;
        let (mut io, _) = accept_http_json(&peer)?;
        let hex_daemon::transport::Reply::AdeMcpEndpoint {
            socket_path: path,
            auth_token: token,
        } = c.request(&Request::EnsureAdeMcpSession(sid.clone()))?
        else {
            return Err("endpoint".into());
        };
        let list =
            json!({"id":1,"jsonrpc":"2.0","method":"tools/list","params":{"auth_token":token}});
        assert!(
            rpc(&path, list.clone())?["result"]["tools"]
                .as_array()
                .ok_or("list")?
                .iter()
                .any(|d| d["name"] == "ask_question")
        );
        let req = json!({"id":2,"jsonrpc":"2.0","method":"tools/call","params":{"auth_token":token,"name":"ask_question","arguments":questions(60000)}});
        if !cancel {
            let mut bad = req.clone();
            bad["params"]["arguments"]["questions"][0]["options"][1]["recommended"] = json!("bad");
            assert!(rpc(&path, bad)?["error"].is_object());
            assert!(!invoked.exists(), "invalid tool input reached Pre");
            assert!(rpc(&path, req.clone())?["error"].is_object());
            assert_eq!(fs::read_to_string(&invoked)?, "pre\n");
            assert_eq!(
                db.query_row("SELECT count(*) FROM ask_wizards", [], |r| r
                    .get::<_, i64>(0))?,
                0
            );
            command(
                &mut c,
                C::DeleteUserHook {
                    hook_id: "veto".into(),
                },
            )?;
        }
        let mut wrong = req.clone();
        wrong["params"]["turn_id"] = json!(fresh_id());
        assert!(rpc(&path, wrong)?["error"].is_object());
        let socket = path.clone();
        let call = req.clone();
        let thread = std::thread::spawn(move || rpc(&socket, call));
        let w = poll_wizard(&mut c, &sid, AskWizardState::Pending)?;
        assert_eq!(w.turn_id, turn);
        if cancel {
            command(
                &mut c,
                C::CancelTurn {
                    session_id: sid.clone(),
                    turn_id: turn,
                },
            )?;
        } else {
            send_sse_text(&mut io, "complete", 32)?;
        }
        wait_idle(&mut c, &sid)?;
        if cancel {
            poll_wizard(&mut c, &sid, AskWizardState::Cancelled)?;
        } else {
            let expired = poll_wizard(&mut c, &sid, AskWizardState::ExpiredToNeedsYou)?;
            assert_eq!(expired.wizard_id, w.wizard_id);
            let item = expired.needs_you_item_id.ok_or("missing handoff")?;
            assert_eq!(item.as_str(), w.wizard_id.as_str());
            let mut other = daemon.connect()?;
            assert_eq!(
                inbox_items(&mut other)?
                    .iter()
                    .filter(|e| e.item_id == item)
                    .count(),
                1
            );
            assert!(
                db.prepare(
                    "SELECT 1 FROM wire_records WHERE kind='needs_you_entries'
                AND id=? AND json_extract(body,'$.answer') IS NULL"
                )?
                .exists([item.as_str()])?
            );
        }
        let result = thread.join().map_err(|_| "ADE join")??;
        assert!(result["error"].is_object() || result.to_string().contains("cancelled"));
        assert!(rpc(&path, req)?["error"].is_object());
        assert!(
            !rpc(&path, list)?["result"]["tools"]
                .as_array()
                .ok_or("list")?
                .iter()
                .any(|d| d["name"] == "ask_question")
        );
    }
    daemon.shutdown()
}

#[test]
fn native_result_not_permission_drives_post_and_checks_all_read_paths() -> Test {
    use hex_daemon::{
        platform::{
            Agent,
            probe_cache::{InferenceLease, InferenceTarget},
        },
        transport::HostServices,
    };
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let fake_cli = tempfile::tempdir_in("/private/tmp")?;
    let home = fake_cli.path().canonicalize()?;
    let markers = private_dir(tmp.path(), "events")?;
    let bin = private_dir(&home, ".local/bin")?.join("claude");
    let log = markers.join("post");
    let mut script = String::from(
        r#"#!/bin/bash
case "$1" in
--version) echo 2.1.346; exit 0;;
--help) echo stream-json; exit 0;;
auth) echo '{"loggedIn":true}'; exit 0;;
models) echo sample; exit 0;;
esac
IFS= read -r line || exit 0
echo '{"type":"system","subtype":"init","session_id":"bound1"}'
"#,
    );
    for (id, path, failed) in [
        ("denied", "blocked.txt", None),
        ("success", "ok.txt", Some(false)),
        ("failure", "bad.txt", Some(true)),
        ("no-result", "pending.txt", None),
    ] {
        let call = json!({"type":"control_request","request_id":id,"request":{"subtype":"can_use_tool","tool_name":"Read","tool_use_id":id,"input":{"file_path":path}}});
        let expected = if id == "denied" { "deny" } else { "allow" };
        script.push_str(&format!("printf '%s\\n' '{call}'\nIFS= read -r reply || exit 1\ncase \"$reply\" in *'\"behavior\":\"{expected}\"'*) ;; *) exit 2;; esac\n"));
        if let Some(failed) = failed {
            let result = json!({"type":"user","session_id":"bound1","message":{"content":[{"type":"tool_result","tool_use_id":id,"is_error":failed,"content":"result"}]}});
            script.push_str(&format!("printf '%s\\n' '{result}' '{result}'\n"));
        }
    }
    script.push_str("echo '{\"type\":\"result\",\"subtype\":\"success\",\"session_id\":\"bound1\",\"is_error\":false,\"result\":\"native permissions verified\"}'\nwhile IFS= read -r line; do :; done\n");
    fs::write(&bin, &script)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let hash = hex_core::sha256(script.as_bytes());
    let status = hex_daemon::platform::probe::run_bounded(
        Command::new(&bin).arg("--version"),
        &home,
        hex_daemon::platform::probe::PROBE_TIMEOUT,
    )?;
    assert!(
        status.success && status.stdout.trim() == "2.1.346",
        "{status:?}"
    );
    let run = private_dir(tmp.path(), "v2/run")?;
    let socket = run.join("daemon.sock");
    let daemon = std::thread::spawn(move || {
        HostServices::default()
            .with_home_dir(home)
            .serve_with_native_inference(&run, [42; 32], move |t: &InferenceTarget| {
                (t.agent == Agent::Claude && t.binary == hash).then(|| {
                    InferenceLease::new(
                        t,
                        Instant::now() + Duration::from_secs(60),
                        hex_agent::live::TurnCancel::default(),
                    )
                })
            })
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut c = loop {
        match Client::connect(&socket, &AppKey::new([42; 32])) {
            Ok(client) => break client,
            Err(_) if Instant::now() < deadline => wait_ms(10),
            Err(e) => return Err(e.into()),
        }
    };
    let test = (|| -> Test {
        let (backend, model) = loop {
            let R::BackendList { backends } = query(&mut c, Q::ListBackends { kind_filter: None })?
            else {
                return Err("no backend list".into());
            };
            if let Some(b) = backends.iter().find(|b| {
                b.display_name == Agent::Claude.binary()
                    && b.orthogonal.auth == AuthState::Authenticated
                    && b.capabilities.streaming
                    && !b.available_models.is_empty()
            }) {
                break (b.backend_id.clone(), b.available_models[0].clone());
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "fixture not ready: {:?}",
                    backends
                        .iter()
                        .map(|b| (
                            &b.display_name,
                            &b.orthogonal.installation,
                            b.orthogonal.auth,
                            b.capabilities.streaming,
                            b.available_models.len()
                        ))
                        .collect::<Vec<_>>()
                )
                .into());
            }
            wait_ms(20);
        };
        let bot = configure_bot_model(&mut c, &backend, &model)?;
        let repo = private_dir(tmp.path(), "workspace")?;
        for name in ["blocked.txt", "ok.txt", "bad.txt", "pending.txt"] {
            fs::write(repo.join(name), "fixture")?;
        }
        let scope = bind_workspace(&mut c, &repo)?;
        let sid = session(&mut c, &bot, scope, "read")?;
        for (event, matcher, source) in [
            (
                "pre_tool_use",
                "blocked.txt",
                format!("echo veto >> '{}'; exit 2", markers.join("pre").display()),
            ),
            (
                "post_tool_use",
                "*.txt",
                format!("cat >> '{}'; echo >> '{}'", log.display(), log.display()),
            ),
        ] {
            let executable = tmp.path().join(event);
            fs::write(&executable, format!("#!/bin/sh\n{source}\n"))?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
            let spec = serde_json::from_value(
                json!({"hook_id":event,"scope":{"kind":"user_global"},"event":event,"command":executable,"tool_matcher_glob":"native_read","path_matcher_glob":matcher,"enabled":true,"on_failure":"fail_closed"}),
            )?;
            authorized(
                &mut c,
                C::UpsertUserHook {
                    spec,
                    host_approval_receipt_id: None,
                },
            )?;
        }
        send_msg(&mut c, &sid, "verify")?;
        let settled = wait_idle(&mut c, &sid);
        let session = query(
            &mut c,
            Q::LoadSession {
                session_id: sid,
                since_seq: None,
                limit: Some(50),
            },
        )?;
        let history = serde_json::to_string(&session)?;
        assert!(
            settled.is_ok() && history.contains("native permissions verified"),
            "{history}"
        );
        assert_eq!(fs::read_to_string(markers.join("pre"))?, "veto\n");
        let calls = fs::read_to_string(log)?
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["is_error"], false);
        assert_eq!(calls[1]["is_error"], true);
        Ok(())
    })();
    c.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "native host")??;
    test
}

#[test]
fn inv_v417_sec3_session_delete_vs_live_gap() -> Test {
    let (_tmp, daemon, mut c, peer, bot, scope) = fixture()?;
    let sid = session(&mut c, &bot, scope, "stream")?;
    let sub = |since_seq| ClientFrame::Subscribe {
        subscription_id: fresh_id().into(),
        topic: StreamTopic::SessionTimeline {
            session_id: sid.clone(),
        },
        since_seq,
    };
    assert!(matches!(
        c.ping(sub(Some(SafeU64::MAX)))?,
        ServerFrame::ResyncRequired {
            current_head_seq: SafeU64::ZERO,
            ..
        }
    ));
    send_msg(&mut c, &sid, "hello")?;
    let (mut io, _) = accept_http_json(&peer)?;
    send_sse_text(&mut io, "done", 64)?;
    wait_idle(&mut c, &sid)?;
    let ServerFrame::ResyncRequired {
        current_head_seq, ..
    } = c.ping(sub(Some(SafeU64::MAX)))?
    else {
        return Err("live gap must resync".into());
    };
    assert!(current_head_seq.get() > 1);
    assert!(
        matches!(c.ping(sub(Some(SafeU64::new(current_head_seq.get()-1)?)))?,
        ServerFrame::StreamEvent { seq, .. } if seq == current_head_seq)
    );
    command(
        &mut c,
        C::DeleteSession {
            session_id: sid.clone(),
        },
    )?;
    for _ in 0..2 {
        let frame = c.ping(query_frame(Q::ListBots))?;
        assert!(
            matches!(frame, ServerFrame::QueryResult { .. }),
            "{frame:?}"
        );
    }
    assert!(
        matches!(c.ping(sub(None))?, ServerFrame::Error {error, ..} if error.code == ErrorCode::NotFound)
    );
    daemon.shutdown()
}
