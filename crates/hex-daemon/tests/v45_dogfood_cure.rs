#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::*;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn v45_queue_and_active_runs() -> Test {
    let home = tempfile::tempdir_in("/private/tmp")?;
    let run = home.path().join(".hexagon/v2/run");
    for path in [
        home.path().to_path_buf(),
        home.path().join(".hexagon"),
        home.path().join(".hexagon/v2"),
        run.clone(),
    ] {
        fs::create_dir_all(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let services = HostServices::default().with_home_dir(home.path().to_owned());
    let key = [42; 32];
    let handle = thread::spawn(move || serve_host(&run, key, services));
    let start = Instant::now();
    let mut one = loop {
        match Client::connect(&sock, &AppKey::new(key)) {
            Ok(c) => break c,
            Err(_) if start.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    };
    let mut two = Client::connect(&sock, &AppKey::new(key))?;
    let id = || RequestId::new(uuid::Uuid::now_v7().to_string());
    let ServerFrame::QueryResult {
        result: QueryResponse::BotList { bots },
        ..
    } = one.ping(ClientFrame::Query {
        request_id: id(),
        query: QueryRequest::ListBots,
    })?
    else {
        return Err("bots".into());
    };
    let target = SessionTarget::DirectBot {
        bot_id: bots[0].bot_id.clone(),
    };
    let cmd = |command| ClientFrame::Command {
        request_id: id(),
        command,
    };
    let ServerFrame::CommandAck {
        result: CommandResponse::SessionCreated { session, .. },
        ..
    } = one.ping(cmd(CommandRequest::CreateSession {
        target,
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("session".into());
    };
    let sid = session.session_id;
    let query = |query| ClientFrame::Query {
        request_id: id(),
        query,
    };
    assert!(
        matches!(one.ping(query(QueryRequest::ListActiveRuns))?,ServerFrame::QueryResult{result:QueryResponse::ActiveRunList{runs,..},..} if runs.is_empty())
    );
    let mut sub = Client::connect(&sock, &AppKey::new(key))?;
    let event=sub.ping(serde_json::from_value(serde_json::json!({"type":"subscribe","subscription_id":"active","topic":{"kind":"active_runs"}}))?)?;
    let ServerFrame::StreamEvent {
        payload:
            StreamPayload::ActiveRunsChanged {
                runs,
                snapshot_at_ms,
            },
        ..
    } = event
    else {
        return Err("missing active snapshot".into());
    };
    assert!(runs.is_empty());
    let queued = |key: &str, text: &str| serde_json::json!({"id":key,"text":text,"mentions":[],"created_at_ms":42});
    let save = |base: u32, items: serde_json::Value| -> Test<ClientFrame> {
        Ok(cmd(serde_json::from_value(
            serde_json::json!({"op":"save_session_draft","session_id":sid,"text":"draft","stashed_text":"stash","base_revision":base,"window_id":"writer","queued_messages":items}),
        )?))
    };
    let items = serde_json::json!([queued("a", "one"), queued("b", "two")]);
    for bad in [
        serde_json::json!([queued("a", "ghp_1234567890abcdefghijklmnop")]),
        serde_json::json!([queued("a", "one"), queued("a", "two")]),
        serde_json::json!([queued("a", &"x".repeat(16385))]),
    ] {
        assert!(!matches!(
            one.ping(save(0, bad)?)?,
            ServerFrame::CommandAck { .. }
        ));
    }
    assert!(matches!(
        one.ping(save(0, items.clone())?)?,
        ServerFrame::CommandAck {
            result: CommandResponse::SessionDraftSaved { cleared: false, .. },
            ..
        }
    ));
    assert!(
        matches!(sub.ping(query(QueryRequest::ListActiveRuns))?,ServerFrame::QueryResult{result:QueryResponse::ActiveRunList{snapshot_at_ms:t,..},..} if snapshot_at_ms==t)
    );
    drop(sub);
    let conflict = serde_json::to_value(two.ping(save(0, items.clone())?)?)?;
    assert_eq!(
        conflict["result"]["conflict"]["server_queued_messages"],
        items
    );
    let mut stale = serde_json::to_value(save(1, json!([]))?)?;
    stale["command"]["base_revision"] = Value::Null;
    assert!(matches!(
        two.ping(serde_json::from_value(stale)?)?,
        ServerFrame::CommandAck {
            result: CommandResponse::SessionDraftConflict { .. },
            ..
        }
    ));
    let send = cmd(serde_json::from_value(
        serde_json::json!({"op":"send_message","session_id":sid,"text":"one","retire_queued_item_id":"a","attachments":[],"mentions":[]}),
    )?);
    assert!(matches!(
        one.ping(send)?,
        ServerFrame::CommandAck {
            result: CommandResponse::MessageAccepted { .. },
            ..
        }
    ));
    let draft = serde_json::to_value(one.ping(query(QueryRequest::GetSessionDraft {
        session_id: sid.clone(),
    }))?)?;
    let row = &draft["result"]["draft"];
    assert_eq!(row["revision"], 2);
    assert_eq!(row["text"], "draft");
    assert_eq!(row["stashed_text"], "stash");
    assert_eq!(
        row["queued_messages"],
        serde_json::json!([queued("b", "two")])
    );
    assert!(matches!(
        one.ping(save(1, items)?)?,
        ServerFrame::CommandAck {
            result: CommandResponse::SessionDraftConflict { .. },
            ..
        }
    ));
    let start = Instant::now();
    while !matches!(one.ping(query(QueryRequest::ListActiveRuns))?,ServerFrame::QueryResult{result:QueryResponse::ActiveRunList{runs,..},..} if runs.is_empty())
    {
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        one.ping(cmd(CommandRequest::DeleteSession {
            session_id: sid.clone()
        }))?,
        ServerFrame::CommandAck {
            result: CommandResponse::SessionDeleted { .. },
            ..
        }
    ));
    assert!(matches!(
        one.ping(query(QueryRequest::GetSessionDraft { session_id: sid }))?,
        ServerFrame::QueryResult {
            result: QueryResponse::SessionDraft { draft: None },
            ..
        } | ServerFrame::Error { .. }
    ));
    preview(&mut one, home.path())?;
    drop(two);
    one.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "daemon exit")??;
    Ok(())
}

#[test]
fn v45_protocol_boundaries() -> Test {
    let id = || uuid::Uuid::now_v7().to_string();
    let mut msg = serde_json::json!({"op":"send_message","session_id":id(),"text":"one","attachments":[],"mentions":[]});
    for old in [true, false] {
        if !old {
            msg["retire_queued_item_id"] = serde_json::Value::Null;
        }
        let req: CommandRequest = serde_json::from_value(msg.clone())?;
        assert!(
            serde_json::to_value(req)?
                .get("retire_queued_item_id")
                .is_none()
        );
    }
    let key = "木".repeat(21) + "a";
    assert!(valid_queue_id(&key));
    msg["retire_queued_item_id"] = key.clone().into();
    let req: CommandRequest = serde_json::from_value(msg.clone())?;
    assert_eq!(serde_json::to_value(req)?["retire_queued_item_id"], key);
    for bad in ["", "a\n", &(key + "a")] {
        assert!(!valid_queue_id(bad));
    }
    let mut q = PersistedQueuedMessage {
        id: "q".into(),
        text: "x".repeat(16384),
        mentions: vec![],
        created_at_ms: SafeU64::ZERO,
    };
    assert!(valid_draft_queue(
        &"x".repeat(32768),
        None,
        std::slice::from_ref(&q)
    ));
    assert!(!valid_draft_queue(
        &"x".repeat(32768),
        Some("a"),
        std::slice::from_ref(&q)
    ));
    q.mentions = vec![BotId::new(id()); 17];
    assert!(!valid_draft_queue("", None, &[q]));
    Ok(())
}

use serde_json::{Value, json};
fn rpc(c: &mut Client, kind: &str, body: Value) -> Test<Value> {
    let frame = json!({"type":kind,"request_id":uuid::Uuid::now_v7().to_string(),(kind):body});
    match c.ping(serde_json::from_value(frame)?)? {
        ServerFrame::CommandAck { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::QueryResult { result, .. } => Ok(serde_json::to_value(result)?),
        other => Err(format!("{other:?}").into()),
    }
}
fn preview(c: &mut Client, home: &std::path::Path) -> Test {
    use hex_daemon::transport::Reply;
    let repo = home.join("repo");
    let link = home.join("docs");
    let mut bind = |path: &std::path::Path| -> Test<Value> {
        fs::create_dir(path)?;
        fs::write(path.join("ok.md"), "doc")?;
        Ok(rpc(
            c,
            "command",
            json!({"op":"bind_workspace_path","raw_path":path}),
        )?["scope"]
            .take())
    };
    let sc = bind(&repo)?;
    let doc = bind(&link)?;
    let bot = rpc(c, "query", json!({"op":"list_bots"}))?["bots"][0]["bot_id"].take();
    let sid=rpc(c,"command",json!({"op":"create_session","target":{"kind":"direct_bot","bot_id":bot},"workspace":sc,"title":"V45"}))?["session"]["session_id"].take();
    let scope = sc["scope_id"].clone();
    let id=rpc(c,"command",json!({"op":"upsert_workspace_set","display_name":"set","primary_scope_id":scope,"linked_roots":[{"alias":"docs","workspace_scope_id":doc["scope_id"],"read_only":true}]}))?["set"]["set_id"].take();
    let preview = |path, scope_id: &Value| -> Test<Request> {
        Ok(Request::ResolveLocalPreviewTarget {
            session_id: serde_json::from_value(sid.clone())?,
            scope_id: serde_json::from_value(scope_id.clone())?,
            path,
        })
    };
    for root in [&repo, &link] {
        assert!(matches!(
            c.request(&preview(root.join("ok.md"), &scope)?)?,
            Reply::WorkspaceTargetResolved { is_dir: false, .. }
        ));
    }
    std::os::unix::fs::symlink(&link, repo.join("alias"))?;
    for req in [
        preview(repo.join("alias/ok.md"), &scope)?,
        preview(link.join("ok.md"), &doc["scope_id"])?,
        preview(home.join("out.md"), &scope)?,
        Request::ResolveWorkspaceTarget {
            session_id: serde_json::from_value(sid.clone())?,
            scope_id: serde_json::from_value(scope.clone())?,
            rel_path: link.join("ok.md").display().to_string(),
        },
    ] {
        assert!(!matches!(
            c.request(&req)?,
            Reply::WorkspaceTargetResolved { .. }
        ));
    }
    rpc(
        c,
        "command",
        json!({"op":"delete_workspace_set","set_id":id}),
    )?;
    assert!(!matches!(
        c.request(&preview(link.join("ok.md"), &scope)?)?,
        Reply::WorkspaceTargetResolved { .. }
    ));
    browser(c, home, &sid)?;
    Ok(())
}

fn browser(c: &mut Client, home: &std::path::Path, sid: &Value) -> Test {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        process::{Command, Stdio},
    };
    rpc(
        c,
        "command",
        json!({"op":"open_browser_session","session_id":sid}),
    )?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/", listener.local_addr()?);
    let server = thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        assert!(socket.read(&mut [0; 8192])? > 0);
        let body = "<!doctype html><link rel=icon href=data:,><style>@keyframes fade{to{opacity:.1}}body{animation:fade 1s infinite}</style>V45";
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    });
    rpc(
        c,
        "command",
        json!({"op":"navigate_browser","session_id":sid,"action":{"kind":"navigate","url":url}}),
    )?;
    server.join().map_err(|_| "page")??;
    let status = || -> Test<BrowserStatusEvent> {
        let mut stream = Client::connect(
            &home.join(".hexagon/v2/run/daemon.sock"),
            &AppKey::new([42; 32]),
        )?;
        let sub = json!({"type":"subscribe","subscription_id":"frames","topic":{"kind":"browser_status","session_id":sid}});
        match stream.ping(serde_json::from_value(sub)?)? {
            ServerFrame::StreamEvent {
                payload: StreamPayload::BrowserStatus { event },
                ..
            } => Ok(event),
            other => Err(format!("{other:?}").into()),
        }
    };
    let start = Instant::now();
    let (epoch, data) = loop {
        let event = status()?;
        assert_eq!(event.screencast_active, Some(true));
        let frame = event.latest_frame.ok_or("frame")?.frame_id;
        let chunk = rpc(
            c,
            "query",
            json!({"op":"read_browser_frame_chunk","session_id":sid,"sequence":frame.sequence,"offset":0,"max_bytes":32768}),
        )?;
        if chunk["mime_type"] == "image/jpeg" {
            assert_eq!(chunk["done"], true);
            break (frame.document_epoch, chunk["data_base64"].clone());
        }
        assert!(start.elapsed() < Duration::from_secs(5), "missing JPEG");
        thread::sleep(Duration::from_millis(50));
    };
    let mut decoder = Command::new("/usr/bin/base64")
        .arg("-d")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    decoder
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(data.as_str().ok_or("jpeg")?.as_bytes())?;
    let out = decoder.wait_with_output()?;
    assert!(out.status.success() && out.stdout.starts_with(&[255, 216, 255]));
    let digest = hex_core::sha256(&out.stdout).to_hex();
    let bundle = json!({"op":"submit_visual_annotation_bundle","session_id":sid,
        "human_confirmed":true,"bundle":{"document_epoch":epoch,"elements":[],
        "requires_human_confirmation":true,"brush":{"document_epoch":epoch,
        "requires_human_confirmation":true,"screenshot_ref":digest,"strokes":[
            {"kind":{"kind":"freehand"},"points":[{"x_permille":100,"y_permille":150},
            {"x_permille":200,"y_permille":300}],"anchored_element_indices":[]}]}}});
    rpc(c, "command", bundle)?;
    assert_eq!(status()?.screencast_active, Some(false));
    for active in [true, true, false] {
        let ack = rpc(
            c,
            "command",
            json!({"op":"set_browser_screencast","session_id":sid,"active":active}),
        )?;
        assert_eq!(ack["active"], active);
        assert_eq!(status()?.screencast_active, Some(active));
    }
    assert_eq!(
        rpc(
            c,
            "command",
            json!({"op":"close_browser_session","session_id":sid})
        )?["cleanup"],
        "confirmed"
    );
    Ok(())
}
