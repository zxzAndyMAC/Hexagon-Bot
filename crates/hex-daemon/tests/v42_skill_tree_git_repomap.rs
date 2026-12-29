#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{ErrorCode, ServerFrame};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SKILL: &str = ".hexagon/skills/forest-bell/SKILL.md";
const DIR: &str = ".hexagon/skills/forest-bell";

struct Daemon(Client, Option<thread::JoinHandle<hex_daemon::Result<()>>>);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.request(&Request::Shutdown);
        if let Some(task) = self.1.take() {
            let _ = task.join();
        }
    }
}

fn daemon(home: &Path) -> Test<Daemon> {
    let run = home.join("v2/run");
    for dir in [home, &home.join("v2"), &run] {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let key = [42; 32];
    let services = HostServices::default().with_home_dir(home.to_owned());
    let task = thread::spawn(move || serve_host(&run, key, services));
    let start = Instant::now();
    loop {
        match Client::connect(&sock, &AppKey::new(key)) {
            Ok(c) => return Ok(Daemon(c, Some(task))),
            Err(_) if start.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn send(c: &mut Client, kind: &str, body: Value) -> Test<ServerFrame> {
    let frame = json!({"type":kind,"request_id":uuid::Uuid::now_v7().to_string(),(kind):body});
    Ok(c.ping(serde_json::from_value(frame)?)?)
}

fn rpc(c: &mut Client, kind: &str, body: Value) -> Test<Value> {
    let op = body["op"].to_string();
    match send(c, kind, body)? {
        ServerFrame::CommandAck { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::QueryResult { result, .. } => Ok(serde_json::to_value(result)?),
        other => Err(format!("{op}: {other:?}").into()),
    }
}

fn denied(c: &mut Client, kind: &str, body: Value) -> Test {
    let response = send(c, kind, body)?;
    assert!(
        matches!(&response,ServerFrame::Error{error,..} if matches!(error.code,
        ErrorCode::Unauthorized | ErrorCode::ValidationFailed)),
        "{response:?}"
    );
    Ok(())
}

fn reject_bundle(c: &mut Client, body: Value, expected: ErrorCode) -> Test {
    match send(c, "command", body)? {
        ServerFrame::Error { error, .. } => assert_eq!(error.code, expected),
        other => return Err(format!("accepted invalid bundle: {other:?}").into()),
    }
    Ok(())
}

fn session(c: &mut Client, repo: &Path) -> Test<(Value, Value)> {
    fs::create_dir_all(repo)?;
    let sc = rpc(
        c,
        "command",
        json!({"op":"bind_workspace_path","raw_path":repo}),
    )?["scope"]
        .take();
    let bot = rpc(c, "query", json!({"op":"list_bots"}))?["bots"][0]["bot_id"].take();
    let session = rpc(
        c,
        "command",
        json!({"op":"create_session","workspace":sc,
        "target":{"kind":"direct_bot","bot_id":bot},"title":"V42"}),
    )?;
    Ok((
        sc["scope_id"].clone(),
        session["session"]["session_id"].clone(),
    ))
}

fn git(root: &Path, args: &[&str]) -> Test<String> {
    let out = Command::new("/usr/bin/git")
        .current_dir(root)
        .env_clear()
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()?;
    assert!(out.status.success(), "{:?}", out.stderr);
    Ok(String::from_utf8(out.stdout)?)
}

#[test]
fn human_skill_tree_chunked_write_untracked_hunk_first_commit_and_symbols() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let repo = home.join("repo");
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-qb", "main"])?;
    git(&repo, &["config", "user.name", "Fixture"])?;
    git(&repo, &["config", "user.email", "fixture@example.invalid"])?;
    let mut d = daemon(&home)?;
    let c = &mut d.0;
    let (sc, sid) = session(c, &repo)?;
    let create = |p: &str, kind: &str| {
        json!({"op":"create_workspace_entry","session_id":sid,
        "scope_id":sc,"rel_path":p,"kind":kind})
    };
    let rename = |from: &str, to: &str| {
        json!({"op":"rename_workspace_entry","session_id":sid,
        "scope_id":sc,"from_rel_path":from,"to_rel_path":to})
    };
    for path in [".hexagon", ".hexagon/skills", DIR] {
        rpc(c, "command", create(path, "directory"))?;
        assert!(repo.join(path).is_dir());
    }
    rpc(c, "command", create(SKILL, "file"))?;
    assert_eq!(fs::metadata(repo.join(SKILL))?.len(), 0);
    let text = "---\nname: forest-bell\ndescription: Weather\n---\nCheck wind.\n";
    let empty = hex_core::sha256(b"").to_hex();
    let sha = hex_core::sha256(text.as_bytes()).to_hex();
    let upload = rpc(
        c,
        "command",
        json!({"op":"begin_workspace_file_write","session_id":sid,
        "workspace_scope_id":sc,"rel_path":SKILL,"total_bytes":text.len(),"expected_sha256":empty}),
    )?["upload_id"]
        .take();
    rpc(
        c,
        "command",
        json!({"op":"append_workspace_file_chunk","session_id":sid,"upload_id":upload,
        "offset_bytes":0,"chunk_base64":"LS0tCm5hbWU6IGZvcmVzdC1iZWxsCmRlc2NyaXB0aW9uOiBXZWF0aGVyCi0tLQpDaGVjayB3aW5kLgo="}),
    )?;
    rpc(
        c,
        "command",
        json!({"op":"commit_workspace_file_write","session_id":sid,"upload_id":upload,
        "expected_sha256":empty,"content_sha256":sha}),
    )?;
    rpc(c, "command", rename(DIR, ".hexagon/skills/moved"))?;
    rpc(c, "command", rename(".hexagon/skills/moved", DIR))?;
    assert_eq!(fs::read_to_string(repo.join(SKILL))?, text);
    let read = json!({"op":"read_workspace_file_chunk","session_id":sid,"workspace_scope_id":sc,
        "rel_path":SKILL,"offset_bytes":0,"max_bytes":256});
    assert_eq!(rpc(c, "query", read.clone())?["sha256"], sha);
    let inspect = |p: &str| {
        json!({"op":"inspect_workspace_entry_for_trash","session_id":sid,
        "scope_id":sc,"rel_path":p})
    };
    assert_eq!(
        rpc(c, "query", inspect(DIR))?["info"]["descendant_count"],
        1
    );
    assert_eq!(
        git(&repo, &["ls-files", "--others", "--exclude-standard"])?.trim(),
        SKILL
    );
    let diff = json!({"op":"get_git_working_diff","workspace_scope_id":sc,"rel_path":SKILL,"staged":false});
    let entry = rpc(c, "query", diff.clone())?["entry"].take();
    assert_eq!(entry["added_lines"], 5);
    assert_eq!(entry["hunks"][0]["header"], "@@ -0,0 +1,5 @@");
    assert_eq!(entry["hunks"][0]["lines"][4]["text"], "Check wind.");
    fs::write(
        repo.join("weather.js"),
        "function noteCount() { return 8; }\n",
    )?;
    let stage =
        |paths: Value| json!({"op":"stage_git_paths","workspace_scope_id":sc,"rel_paths":paths});
    rpc(c, "command", stage(json!([SKILL, "weather.js"])))?;
    assert_eq!(
        git(&repo, &["diff", "--cached", "--name-only"])?
            .lines()
            .collect::<Vec<_>>(),
        [SKILL, "weather.js"]
    );
    rpc(
        c,
        "command",
        json!({"op":"create_git_commit","workspace_scope_id":sc,"message":"First note",
        "amend":false,"skip_hooks":false}),
    )?;
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"])?.trim(), "1");
    assert_eq!(git(&repo, &["show", &format!("HEAD:{SKILL}")])?, text);
    let map = rpc(
        c,
        "query",
        json!({"op":"get_repo_map","workspace_scope_id":sc,
        "session_id":sid,"mentioned_paths":[SKILL,"weather.js"]}),
    )?["snapshot"]
        .take();
    assert!(
        map["static_segment"]["content"]
            .as_str()
            .ok_or("missing symbols")?
            .contains("weather.js:1: function noteCount()"),
        "{map}"
    );
    assert!(!map.to_string().contains("Check wind"));
    denied(
        c,
        "query",
        json!({"op":"get_repo_map","workspace_scope_id":sc,
        "session_id":sid,"mentioned_paths":vec![SKILL;65]}),
    )?;

    for p in [
        ".hexagon/hooks.json",
        ".hexagon/v2",
        ".hexagon/skills/target",
        ".hexagon/skills/../escape",
        "~/.hexagon/skills/demo/SKILL.md",
        ".hexagon/skills/bad.name",
    ] {
        denied(c, "command", create(p, "file"))?;
        denied(c, "command", create(p, "directory"))?;
    }
    denied(c, "command", create(".hexagon/skills/empty", "file"))?;
    denied(c, "command", rename(".hexagon", "moved"))?;
    denied(c, "command", rename(SKILL, ".hexagon/hooks.json"))?;
    fs::create_dir(repo.join("unvetted"))?;
    fs::write(repo.join("unvetted/hooks.json"), "{}")?;
    denied(c, "command", rename("unvetted", ".hexagon/skills/other"))?;
    assert!(!repo.join(".hexagon/skills/other").exists());
    let external = home.join("outside");
    fs::create_dir(&external)?;
    fs::write(external.join("SKILL.md"), "excluded")?;
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: serde_json::from_value(sid.clone())?,
            scope_id: serde_json::from_value(sc.clone())?,
            target_rel_dir: DIR.into(),
            source_paths: vec![external.join("SKILL.md")],
        })?,
        Reply::Rejected
    ));
    fs::write(repo.join(".hexignore"), "skills/\n")?;
    denied(c, "command", create(".hexagon/skills/hidden", "directory"))?;
    denied(c, "query", read.clone())?;
    denied(c, "command", stage(json!([SKILL])))?;
    fs::remove_file(repo.join(".hexignore"))?;
    symlink(&external, repo.join(".hexagon/skills/escape"))?;
    denied(
        c,
        "command",
        create(".hexagon/skills/escape/SKILL.md", "file"),
    )?;
    fs::remove_file(repo.join(SKILL))?;
    symlink(external.join("SKILL.md"), repo.join(SKILL))?;
    denied(c, "query", inspect(SKILL))?;
    denied(c, "query", read)?;
    denied(c, "query", diff)?;
    denied(c, "command", stage(json!([SKILL])))?;
    denied(c, "command", rename(DIR, ".hexagon/skills/escaped"))?;
    assert_eq!(fs::read_to_string(external.join("SKILL.md"))?, "excluded");
    Ok(())
}

// Serve only one script-free document to the isolated dev browser.
fn navigate(c: &mut Client, sid: &Value) -> Test {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/", listener.local_addr()?);
    listener.set_nonblocking(true)?;
    let server = thread::spawn(move || -> std::io::Result<()> {
        let start = Instant::now();
        let mut stream = loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        && start.elapsed() < Duration::from_secs(12) =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) => return Err(e),
            }
        };
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut request = [0; 8192];
        let n = stream.read(&mut request)?;
        assert!(request[..n].starts_with(b"GET / "));
        let mut body = String::from(
            "<!doctype html><link rel=icon href=data:,><style>body{margin:0;display:flex}button{width:80px;height:80px;color:red}</style>",
        );
        for i in 0..8 {
            body.push_str(&format!(
                "<button id=card{i} style='color:red;'>Card {i}</button>"
            ));
        }
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: script-src 'none'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    });
    let result = rpc(
        c,
        "command",
        json!({"op":"navigate_browser","session_id":sid,
        "action":{"kind":"navigate","url":url}}),
    );
    let served = server.join().map_err(|_| "loopback server failed")?;
    assert_eq!(result?["outcome_unknown"], false);
    served?;
    Ok(())
}

fn capture(c: &mut Client, sid: &Value) -> Test<(Value, String)> {
    let frame = rpc(
        c,
        "command",
        json!({"op":"capture_browser_frame","session_id":sid}),
    )?["frame"]
        .take();
    let mut png = Vec::new();
    let len = frame["png_byte_len"].as_u64().ok_or("frame size")?;
    while (png.len() as u64) < len {
        let chunk = rpc(
            c,
            "query",
            json!({"op":"read_browser_frame_chunk","session_id":sid,
            "sequence":frame["frame_id"]["sequence"],"offset":png.len(),"max_bytes":4096}),
        )?;
        let mut decoder = Command::new("/usr/bin/base64")
            .arg("-d")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        decoder
            .stdin
            .take()
            .ok_or("decoder")?
            .write_all(chunk["data_base64"].as_str().ok_or("chunk")?.as_bytes())?;
        let output = decoder.wait_with_output()?;
        assert!(output.status.success() && !output.stdout.is_empty());
        png.extend(output.stdout);
    }
    assert_eq!(png.len() as u64, len);
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    Ok((frame["frame_id"].clone(), hex_core::sha256(&png).to_hex()))
}

#[test]
fn real_chrome_manual_brush_binds_latest_png_then_eight_picks_css_and_revert() -> Test {
    let tmp = tempfile::Builder::new().prefix("v").tempdir()?;
    let home = tmp.path().canonicalize()?;
    let mut d = daemon(&home)?;
    let c = &mut d.0;
    let (_, sid) = session(c, &home.join("web"))?;
    let (_, other) = session(c, &home.join("other"))?;
    let load = json!({"op":"load_session","session_id":sid});
    let before = rpc(c, "query", load.clone())?["snapshot"]["summary"]["last_seq"].take();
    assert!(before.is_number());
    let open = |id: &Value| json!({"op":"open_browser_session","session_id":id});
    let close = |id: &Value| json!({"op":"close_browser_session","session_id":id});
    rpc(c, "command", open(&other))?;
    let (_, blank) = capture(c, &other)?;
    assert_eq!(rpc(c, "command", close(&other))?["cleanup"], "confirmed");
    rpc(c, "command", open(&sid))?;
    navigate(c, &sid)?;
    let (id, digest) = capture(c, &sid)?;
    let epoch = &id["document_epoch"];
    assert_ne!(digest, blank);
    let mut submit = json!({"op":"submit_visual_annotation_bundle","session_id":sid,
        "human_confirmed":true,"bundle":{"document_epoch":epoch,"elements":[],
        "requires_human_confirmation":true,"brush":{"document_epoch":epoch,
        "requires_human_confirmation":true,"screenshot_ref":digest,"strokes":[
            {"kind":{"kind":"freehand"},"points":[{"x_permille":100,"y_permille":150},
            {"x_permille":200,"y_permille":300}],"anchored_element_indices":[]}]}}});
    for (pointer, bad) in [
        ("/session_id", other),
        ("/human_confirmed", json!(false)),
        ("/bundle/requires_human_confirmation", json!(false)),
        (
            "/bundle/document_epoch",
            json!(epoch.as_u64().ok_or("epoch")? + 1),
        ),
        (
            "/bundle/brush/document_epoch",
            json!(epoch.as_u64().ok_or("epoch")? + 1),
        ),
        ("/bundle/brush/requires_human_confirmation", json!(false)),
        ("/bundle/brush/screenshot_ref", json!(blank)),
        ("/bundle/brush/screenshot_ref", json!("a".repeat(64))),
        ("/bundle/brush/screenshot_ref", json!("xyz")),
        ("/bundle/brush/strokes", json!([])),
        ("/bundle/brush/strokes/0/points", json!([])),
        ("/bundle/brush/strokes/0/points/0/x_permille", json!(1001)),
        (
            "/bundle/brush/strokes/0/anchored_element_indices",
            json!([1]),
        ),
        ("/bundle/brush", Value::Null),
    ] {
        let mut invalid = submit.clone();
        *invalid.pointer_mut(pointer).ok_or("invalid fixture")? = bad;
        let expected = match pointer {
            "/session_id" => ErrorCode::BrowserUnavailable,
            p if p.starts_with("/bundle/brush/strokes/0/") => ErrorCode::ValidationFailed,
            _ => ErrorCode::Conflict,
        };
        reject_bundle(c, invalid, expected)?;
    }
    let mut css_only = submit.clone();
    css_only["bundle"]["brush"] = Value::Null;
    css_only["bundle"]["css_diffs"] = json!({"document_epoch":epoch,"entries":[
        {"ref_index":1,"selector":"#card0","property":"color","before":"red","after":"blue"}]});
    reject_bundle(c, css_only, ErrorCode::Conflict)?;
    let ack = rpc(c, "command", submit.clone())?;
    assert_eq!(ack["op"], "visual_annotation_bundle_accepted");
    assert_eq!(ack["element_count"], 0);
    assert_eq!(ack["document_epoch"], *epoch);

    let mut elements = vec![];
    for i in 0..8 {
        let pick = json!({"op":"pick_browser_element","session_id":sid,"frame_id":id,
            "point":{"x":40+i*80,"y":40,"width":800,"height":600}});
        let el = rpc(c, "command", pick.clone())?["element"].take();
        assert_eq!(el["css_selector"], format!("#card{i}"));
        if i == 0 {
            assert_eq!(rpc(c, "command", pick)?["element"], el);
        }
        elements.push(el);
    }
    let edits = json!({"op":"preview_browser_css_edits","session_id":sid,
    "expected_document_epoch":epoch,"edits":[
        {"ref_index":1,"selector":"#card0","property":"color","value":"blue"},
        {"ref_index":1,"selector":"#card0","property":"background-color","value":"white"}
    ]});
    let patch = rpc(c, "command", edits)?["patch"].take();
    // INV-V46-BR-02 orders the complete ledger by (ref_index, property).
    assert_eq!(patch["entries"].as_array().ok_or("entries")?.len(), 2);
    assert_eq!(patch["entries"][0]["property"], "background-color");
    assert_eq!(patch["entries"][0]["before"], "");
    assert_eq!(patch["entries"][0]["after"], "white");
    assert_eq!(patch["entries"][1]["property"], "color");
    assert_eq!(patch["entries"][1]["before"], "red");
    assert_eq!(patch["entries"][1]["after"], "blue");
    let (edited, changed) = capture(c, &sid)?;
    assert_eq!(edited["document_epoch"], *epoch);
    assert_ne!(changed, digest);
    submit["bundle"]["elements"] = json!(elements);
    submit["bundle"]["css_diffs"] = patch;
    submit["bundle"]["brush"]["strokes"][0]["anchored_element_indices"] = json!([1]);
    reject_bundle(c, submit.clone(), ErrorCode::Conflict)?;
    submit["bundle"]["brush"]["screenshot_ref"] = json!(changed);
    assert_eq!(rpc(c, "command", submit.clone())?["element_count"], 8);
    submit["bundle"]["brush"] = Value::Null;
    assert_eq!(rpc(c, "command", submit)?["element_count"], 8);
    rpc(
        c,
        "command",
        json!({"op":"revert_browser_css_edits","session_id":sid,
        "expected_document_epoch":epoch,"target":{"kind":"all"}}),
    )?;
    assert_eq!(capture(c, &sid)?.1, digest);
    let snapshot = rpc(c, "query", load)?["snapshot"].take();
    assert_eq!(snapshot["summary"]["last_seq"], before);
    assert_eq!(snapshot["summary"]["is_running"], false);
    assert_eq!(rpc(c, "command", close(&sid))?["cleanup"], "confirmed");
    for item in fs::read_dir(home.join("v2/run"))? {
        assert!(!item?.file_name().to_string_lossy().starts_with("hex-cdp-"));
    }
    Ok(())
}
