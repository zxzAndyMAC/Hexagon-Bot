#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, Request, Transport},
};
use hex_protocol::{ClientFrame, ServerFrame, StreamPayload};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::{PermissionsExt, symlink},
    os::unix::net::UnixStream,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Daemon(Child, std::path::PathBuf);
impl Drop for Daemon {
    fn drop(&mut self) {
        if Client::connect(&self.1.join("v2/run/daemon.sock"), &AppKey::new([43; 32]))
            .and_then(|mut c| c.request(&Request::Shutdown))
            .is_err()
        {
            let _ = self.0.kill();
        }
        let stopped = self.0.wait();
        if !thread::panicking() {
            assert!(stopped.is_ok_and(|s| s.success()));
        }
    }
}
// Same authenticated UDS transport as the desktop, including its 30s execution budget.
struct Peer(UnixStream);
impl Peer {
    fn ping(&mut self, frame: ClientFrame) -> hex_daemon::Result<ServerFrame> {
        self.0.transmit(&serde_json::to_vec(&frame).map_err(|_| hex_daemon::Error::Invalid)?)?;
        serde_json::from_slice(&self.0.receive()?).map_err(|_| hex_daemon::Error::Invalid)
    }
}
fn connect(home: &Path) -> Test<Peer> {
    use ring::hmac;
    let mut s = UnixStream::connect(home.join("v2/run/daemon.sock"))?;
    s.set_read_timeout(Some(Duration::from_secs(30)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[43; 32]);
    let (mut nonce, client, mut ack) = ([0; 32], [17; 32], [0; 32]);
    s.read_exact(&mut nonce)?;
    s.write_all(hmac::sign(&key, &nonce).as_ref())?;
    s.write_all(&client)?;
    s.read_exact(&mut ack)?;
    hmac::verify(&key, &[b"ready".as_slice(), &client, &nonce].concat(), &ack)
        .map_err(|_| "server proof")?;
    Ok(Peer(s))
}
fn launch(home: &Path) -> Test<(Daemon, Peer, Value, Value)> {
    let root = home.join("repo");
    fs::create_dir_all(&root)?;
    fs::create_dir(home.join("v2"))?;
    fs::set_permissions(home.join("v2"), fs::Permissions::from_mode(0o700))?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hex-daemon"));
    cmd.env_clear().env("HOME", home).arg(home.join("v2/run")).stdin(Stdio::piped());
    let mut d = Daemon(cmd.spawn()?, home.into());
    d.0.stdin.take().ok_or("key pipe")?.write_all(&[43; 32])?;
    let start = Instant::now();
    while !home.join("v2/run/daemon.sock").exists()
        && d.0.try_wait()?.is_none()
        && start.elapsed() < Duration::from_secs(60)
    {
        thread::sleep(Duration::from_millis(10));
    }
    let mut c = connect(home)?;
    let sc = rpc(&mut c, "command", json!({"op":"bind_workspace_path","raw_path":root}))?["scope"]
        .take();
    let bot = rpc(&mut c, "query", json!({"op":"list_bots"}))?["bots"][0]["bot_id"].take();
    let sid = rpc(
        &mut c,
        "command",
        json!({"op":"create_session","workspace":sc,
        "target":{"kind":"direct_bot","bot_id":bot},"title":"V43"}),
    )?["session"]["session_id"]
        .take();
    Ok((d, c, sc["scope_id"].clone(), sid))
}
fn frame(kind: &str, body: Value) -> Test<ClientFrame> {
    Ok(serde_json::from_value(
        json!({"type":kind,"request_id":uuid::Uuid::now_v7().to_string(),(kind):body}),
    )?)
}
fn rpc(c: &mut Peer, kind: &str, body: Value) -> Test<Value> {
    let op = body["op"].clone();
    match c.ping(frame(kind, body)?).map_err(|e| format!("{op}: {e:?}"))? {
        ServerFrame::CommandAck { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::QueryResult { result, .. } => Ok(serde_json::to_value(result)?),
        other => Err(format!("{op}: {other:?}").into()),
    }
}

fn status(home: &Path, sid: &Value) -> Test<hex_protocol::BrowserStatusEvent> {
    let sub = json!({"type":"subscribe","subscription_id":"frames",
        "topic":{"kind":"browser_status","session_id":sid}});
    match connect(home)?.ping(serde_json::from_value(sub)?)? {
        ServerFrame::StreamEvent { payload: StreamPayload::BrowserStatus { event }, .. } => {
            Ok(event)
        }
        other => Err(format!("{other:?}").into()),
    }
}
// Observe the published frame only. An explicit capture would hide a stale preview.
fn image(c: &mut Peer, home: &Path, sid: &Value) -> Test<(Value, String)> {
    let event = status(home, sid)?;
    assert_eq!(event.reason, None);
    let f = event.latest_frame.ok_or("missing published frame")?;
    let key = serde_json::to_value(f.frame_id)?;
    let chunk = rpc(
        c,
        "query",
        json!({"op":"read_browser_frame_chunk","session_id":sid,
        "sequence":key["sequence"],"offset":0,"max_bytes":32768}),
    )?;
    let mut decoder = Command::new("/usr/bin/base64")
        .arg("-d")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    decoder
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(chunk["data_base64"].as_str().ok_or("png")?.as_bytes())?;
    let out = decoder.wait_with_output()?;
    assert!(out.status.success());
    assert_eq!(out.stdout.len() as u64, f.png_byte_len.get());
    Ok((key, hex_core::sha256(&out.stdout).to_hex()))
}
#[test]
fn chrome_write_observations_and_manual_selected_bundle() -> Test {
    let tmp = tempfile::Builder::new().prefix("v").tempdir()?;
    let home = &tmp.path().canonicalize()?;
    let (_daemon, mut client, _, sid) = launch(home)?;
    let c = &mut client;
    let load = json!({"op":"load_session","session_id":sid});
    let before = rpc(c, "query", load.clone())?["snapshot"]["summary"]["last_seq"].take();
    assert!(before.is_number());
    rpc(c, "command", json!({"op":"open_browser_session","session_id":sid}))?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/", listener.local_addr()?);
    let server = thread::spawn(move || -> std::io::Result<()> {
        let (mut socket, _) = listener.accept()?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        assert!(socket.read(&mut [0; 8192])? > 0);
        let body = "<!doctype html><link rel=icon href=data:,><style>body{margin:0;display:flex}button{height:80px;width:80px;border:none}button:focus{color:red}</style><button id=a>A</button><button id=b style='background-color:red;'>B</button><button id=c>C</button>";
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: script-src 'none'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    });
    rpc(
        c,
        "command",
        json!({"op":"navigate_browser","session_id":sid,"action":{"kind":"navigate","url":url}}),
    )?;
    server.join().map_err(|_| "page")??;
    let (initial, _) = image(c, home, &sid)?;
    let point = |x: u32| json!({"x":x,"y":40,"width":800,"height":600});
    let click = |id: &Value| {
        json!({"op":"dispatch_browser_input","session_id":sid,
        "action":{"kind":"click","point":point(40),"frame_id":id}})
    };
    rpc(c, "command", click(&initial))?;
    let (key, original) = image(c, home, &sid)?;
    let seq = |v: &Value| v["sequence"].as_u64().unwrap_or_default();
    assert_eq!(seq(&key), seq(&initial) + 1);
    let epoch = &key["document_epoch"];
    let mut picks = vec![];
    for x in [40, 120, 200] {
        picks.push(
            rpc(
                c,
                "command",
                json!({"op":"pick_browser_element","session_id":sid,
            "frame_id":key,"point":point(x)}),
            )?["element"]
                .take(),
        );
    }
    let mut patch = rpc(
        c,
        "command",
        json!({"op":"preview_browser_css_edits","session_id":sid,
        "expected_document_epoch":epoch,"edits":[{"ref_index":2,"selector":"#b",
        "property":"background-color","value":"blue"}]}),
    )?["patch"]
        .take();
    let (edited, blue) = image(c, home, &sid)?;
    assert_eq!(seq(&edited), seq(&key) + 1);
    assert_ne!(blue, original);
    patch["entries"][0]["ref_index"] = json!(1);
    let chosen = json!([picks[1], picks[2]]);
    let mut submit = json!({"op":"submit_visual_annotation_bundle","session_id":sid,
        "human_confirmed":true,"bundle":{"document_epoch":epoch,"elements":chosen,"css_diffs":patch}});
    assert_eq!(rpc(c, "command", submit.clone())?["element_count"], 2);
    rpc(
        c,
        "command",
        json!({"op":"revert_browser_css_edits","session_id":sid,
        "expected_document_epoch":epoch,"target":{"kind":"single","ref_index":2,"property":"background-color"}}),
    )?;
    let (restored, digest) = image(c, home, &sid)?;
    assert_eq!(seq(&restored), seq(&edited) + 1);
    assert_eq!(digest, original);
    let samples: Vec<_> = (0..200)
        .map(|i| {
            json!({"t_ms":if i<3 {i/2} else {i*50},
        "x_permille":20,"y_permille":10,"kind":if i==1 {"click"}else{"move"}})
        })
        .collect();
    let keys: Vec<_> = [25600, 25601, 35599]
        .map(|t| json!({"t_ms":t-25600,"reason":"click","asset_ref":digest}))
        .into();
    submit["bundle"] = json!({"document_epoch":epoch,"elements":chosen,
        "cursor_trace":{"document_epoch":epoch,"samples":samples,"keyframes":keys},
        "brush":{"document_epoch":epoch,"screenshot_ref":digest,"strokes":[
        {"kind":{"kind":"freehand"},"points":[{"x_permille":20,"y_permille":30}],"anchored_element_indices":[1]}]}});
    let wire = frame("command", submit.clone())?;
    let bytes = serde_json::to_vec(&wire)?;
    assert!(bytes.len() < 56 * 1024 && !String::from_utf8(bytes)?.contains("target_ref_idx"));
    assert_eq!(rpc(c, "command", submit.clone())?["element_count"], 2);
    let mut oversized = submit.clone();
    let mut stroke = oversized["bundle"]["brush"]["strokes"][0].take();
    stroke["points"] = json!(vec![json!({"x_permille":20,"y_permille":30}); 256]);
    oversized["bundle"]["brush"]["strokes"] = json!(vec![stroke; 9]);
    let oversized = frame("command", oversized)?;
    assert!(serde_json::to_vec(&oversized)?.len() > 64 * 1024);
    assert!(matches!(c.ping(oversized), Err(hex_daemon::Error::Invalid)));
    for (path, bad) in [
        ("/bundle/elements", json!([picks[1], picks[1]])),
        ("/bundle/elements", json!([picks[2], picks[1]])),
        ("/bundle/elements/0/tag", json!("forged")),
        ("/bundle/brush/screenshot_ref", json!(blue)),
        ("/bundle/brush/strokes/0/anchored_element_indices", json!([3])),
        ("/bundle/cursor_trace/samples/1/target_ref_idx", json!(3)),
        ("/bundle/cursor_trace/samples/4/t_ms", json!(5)),
        ("/bundle/cursor_trace/keyframes/1/t_ms", json!(0)),
        ("/bundle/cursor_trace/keyframes/2/t_ms", json!(10000)),
        ("/bundle/cursor_trace/keyframes/2/asset_ref", json!("0".repeat(64))),
        ("/bundle/cursor_trace/document_epoch", json!(99999)),
    ] {
        let mut invalid = submit.clone();
        let (parent, field) = path.rsplit_once('/').ok_or("field")?;
        invalid.pointer_mut(parent).ok_or("fixture")?[field] = bad;
        assert!(matches!(c.ping(frame("command", invalid)?)?, ServerFrame::Error { .. }), "{path}");
    }
    submit["bundle"]["elements"] = json!([]);
    submit["bundle"]["brush"]["strokes"][0]["anchored_element_indices"] = json!([]);
    assert_eq!(rpc(c, "command", submit.clone())?["element_count"], 0);
    submit["human_confirmed"] = json!(false);
    assert!(matches!(c.ping(frame("command", submit)?)?, ServerFrame::Error { .. }));
    assert_eq!(rpc(c, "query", load)?["snapshot"]["summary"]["last_seq"], before);
    rusqlite::Connection::open(home.join("v2/db/main.sqlite"))?.execute_batch(
        "CREATE TRIGGER fault BEFORE UPDATE ON wire_records WHEN old.kind='BrowserFrameCounter'
         BEGIN SELECT RAISE(ABORT,'capture fault'); END",
    )?;
    let last = frame("command", click(&restored))?;
    assert!(matches!(c.ping(last.clone())?, ServerFrame::CommandAck { .. }));
    let event = status(home, &sid)?;
    assert!(event.latest_frame.is_none());
    assert_eq!(event.reason.as_deref(), Some("capture_failed"));
    assert!(matches!(c.ping(last)?, ServerFrame::Error { .. }));
    assert_eq!(
        rpc(c, "command", json!({"op":"close_browser_session","session_id":sid}))?["cleanup"],
        "confirmed"
    );
    Ok(())
}

#[test]
fn nested_project_and_lexical_families() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = &tmp.path().canonicalize()?;
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    let root = home.join("repo");
    let rel = "nested/src/main.rs";
    fs::create_dir_all(root.join("nested/src"))?;
    fs::write(root.join("nested/Cargo.toml"), "[package]\nname='nested'\nversion='0.1.0'\n")?;
    fs::write(
        root.join(rel),
        "fn synth() {}\nfn main() { synth(); }\nstruct Lamp;\nconst N:u8=1;\nstatic FLAG:bool=true;\nimpl Lamp { fn hidden() {} }\n// fn hidden()\nconst S:&'static str=\"fn hidden()\";",
    )?;
    for args in [vec!["init", "-q"], vec!["add", "."], vec!["commit", "-qm", "seed"]] {
        let mut git = Command::new("/usr/bin/git");
        git.env_clear()
            .current_dir(&root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        git.args(["-c", "user.name=test", "-c", "user.email=test@example.invalid"]);
        git.args(["-c", "core.hooksPath=/dev/null"]);
        assert!(git.args(args).status()?.success());
    }
    let (_daemon, mut client, sc, sid) = launch(home)?;
    let c = &mut client;
    let map = rpc(
        c,
        "query",
        json!({"op":"get_repo_map","workspace_scope_id":sc,"session_id":sid,"mentioned_paths":[]}),
    )?["snapshot"]
        .take();
    let text = map["static_segment"]["content"].as_str().ok_or("map")?;
    assert!((1..=1024).contains(&map["total_estimated_tokens"].as_u64().ok_or("budget")?));
    for sig in ["fn synth()", "fn main()", "struct Lamp", "const N", "static FLAG"] {
        assert!(text.contains(sig), "{text}");
    }
    assert!(!text.contains("hidden") && !text.contains("static str"));
    let q = |op: &str, path: &str, col: u32| json!({"op":op,"workspace_scope_id":sc,"rel_path":path,"position":{"line":0,"character":col}});
    symlink(root.join(rel), root.join("link.rs"))?;
    fs::write(root.join(".hexignore"), "blocked.rs\n")?;
    fs::write(root.join("blocked.rs"), "fn synth() {}")?;
    for name in ["blocked.rs", "link.rs", "../other.rs"] {
        assert!(matches!(
            c.ping(frame("query", q("lsp_hover", name, 4))?)?,
            ServerFrame::Error { .. }
        ));
    }
    let status = json!({"op":"get_lsp_host_status"});
    for (file, name, decl, call) in [
        (rel, "rust-analyzer", "fn synth()", ""),
        ("test.swift", "sourcekit-lsp", "func synth()", " {}\nsynth()"),
        ("test.py", "pyright-langserver", "def synth()", ": pass\nsynth()"),
        ("test.go", "gopls", "func synth()", " {}\nsynth()"),
        ("test.ts", "typescript-language-server", "function synth()", " {}\nsynth()"),
        ("test.cpp", "clangd", "struct synth", " {};\nsynth x;"),
    ] {
        let exe = bin.join(if file == rel { "rustup" } else { name });
        if file == rel {
            symlink("rustup", bin.join(name))?;
        }
        fs::write(&exe, "#!/bin/sh\necho run >> \"$HOME/starts\"\nexit 1\n")?;
        fs::set_permissions(exe, fs::Permissions::from_mode(0o700))?;
        if file != rel {
            fs::write(root.join(file), format!("{decl}{call}"))?;
        }
        let query = |op| q(op, file, decl.find("synth").unwrap_or_default() as u32);
        let info = rpc(c, "query", query("lsp_hover"))?;
        assert_eq!(info["result"]["contents_markdown"], decl);
        let loc = rpc(c, "query", query("lsp_goto_definition"))?;
        assert_eq!(loc["locations"][0]["rel_path"], file);
        let mut refs = query("lsp_find_references");
        refs["include_declaration"] = json!(false);
        let hits = rpc(c, "query", refs)?["locations"].take();
        assert_eq!(hits.as_array().ok_or("hits")?.len(), 1);
        assert_eq!(hits[0]["range"]["start"]["line"], 1);
    }
    assert_eq!(fs::read_to_string(home.join("starts"))?.lines().count(), 6);
    assert_eq!(rpc(c, "query", status)?["status"]["active_count"], 0);
    Ok(())
}

#[test]
fn content_modified_reuses_one_warm_server() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = &tmp.path().canonicalize()?;
    fs::create_dir_all(home.join(".cargo/bin"))?;
    let exe = home.join(".cargo/bin/rust-analyzer");
    fs::write(
        &exe,
        r#"#!/usr/bin/python3 -IS
import sys,json,os
s=sys.stdin.buffer
i=0
while head:=s.readline():
    size=int(head.split(b':')[1])
    assert s.readline()==b'\r\n'
    msg=json.loads(s.read(size))
    method=msg['method']
    if method=='exit':break
    if 'id' not in msg:continue
    reply={'id':msg['id'],'jsonrpc':'2.0','result':None}
    if method=='initialize':
        assert msg['params']['initializationOptions']['linkedProjects']==[os.getcwd()+'/inner/Cargo.toml']
        reply['result']={'capabilities':{}}
    elif method=='textDocument/hover':
        i+=1
        if i<=2 or 3<i<=7:
            del reply['result']
            reply['error']={'code':-32802 if i==2 else -32801,'message':'indexing'}
        elif i!=9: reply['result']={'contents':'warm '+str(i)}
    elif method=='textDocument/definition': reply['result']=[]
    raw=json.dumps(reply).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n'%len(raw)+raw)
    sys.stdout.flush()
"#,
    )?;
    fs::set_permissions(exe, fs::Permissions::from_mode(0o700))?;
    let (_daemon, mut client, sc, _) = launch(home)?;
    let c = &mut client;
    let root = home.join("repo");
    fs::create_dir_all(root.join("inner/src"))?;
    fs::write(root.join("inner/Cargo.toml"), "[package]\nname='inner'\nversion='0.1.0'")?;
    fs::write(root.join("inner/src/main.rs"), "fn main() {}")?;
    let mut query = json!({"op":"lsp_hover","workspace_scope_id":sc,"rel_path":"inner/src/main.rs","position":{"line":0,"character":4}});
    let linked = root.join("inner/src/Cargo.toml");
    symlink(home.join("outside"), &linked)?;
    assert!(matches!(c.ping(frame("query", query.clone())?)?, ServerFrame::Error { .. }));
    fs::remove_file(linked)?;
    for expected in ["warm 3", "fn main()", "warm 8", "fn main()"] {
        let res = rpc(c, "query", query.clone())?;
        assert_eq!(res["result"]["contents_markdown"], expected);
    }
    query["op"] = json!("lsp_goto_definition");
    assert_eq!(rpc(c, "query", query)?["locations"][0]["rel_path"], "inner/src/main.rs");
    let status = rpc(c, "query", json!({"op":"get_lsp_host_status"}))?;
    assert_eq!(status["status"]["instances"][0]["state"], "warm");
    Ok(())
}
