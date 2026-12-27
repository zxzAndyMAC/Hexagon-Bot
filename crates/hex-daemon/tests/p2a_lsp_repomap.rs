#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    p2::workspace_set::WorkspaceSet,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::ServerFrame;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::Path,
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Daemon(Client, Option<thread::JoinHandle<hex_daemon::Result<()>>>);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.request(&Request::Shutdown);
        if let Some(task) = self.1.take() {
            let _ = task.join();
        }
    }
}
fn daemon(home: &Path, controls: Vec<u16>) -> Test<Daemon> {
    let run = home.join("v2/run");
    for d in [home, &home.join("v2"), &run] {
        fs::create_dir_all(d)?;
        fs::set_permissions(d, fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let key = [49; 32];
    let task = thread::spawn(move || {
        serve_host(
            &run,
            key,
            HostServices::default().with_dev_browser_control_ports(controls),
        )
    });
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
fn rpc(c: &mut Client, kind: &str, body: Value) -> Test<Value> {
    let frame = json!({"type":kind,"request_id":uuid::Uuid::now_v7().to_string(),(kind):body});
    match c.ping(serde_json::from_value(frame)?)? {
        ServerFrame::CommandAck { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::QueryResult { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::Error { error, .. } => Err(format!("{error:?}").into()),
        _ => Err("wrong frame".into()),
    }
}
fn session(c: &mut Client, root: &Path) -> Test<(Value, Value)> {
    fs::create_dir_all(root)?;
    let scope = rpc(
        c,
        "command",
        json!({"op":"bind_workspace_path","raw_path":root}),
    )?["scope"]
        .take();
    let bot = rpc(c, "query", json!({"op":"list_bots"}))?["bots"][0]["bot_id"].take();
    let sid=rpc(c,"command",json!({"op":"create_session","target":{"kind":"direct_bot","bot_id":bot},"workspace":scope,"title":"Isolated"}))?["session"]["session_id"].take();
    Ok((scope["scope_id"].clone(), sid))
}
fn git(root: &Path, args: &[&str]) -> Test {
    assert!(
        std::process::Command::new("/usr/bin/git")
            .current_dir(root)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=/dev/null"
            ])
            .args(args)
            .status()?
            .success()
    );
    Ok(())
}
#[test]
fn wire_repo_fallback_and_scoped_roots() -> Test {
    let temp = tempfile::tempdir()?;
    let home = temp.path().canonicalize()?;
    let mut d = daemon(&home, vec![])?;
    let c = &mut d.0;
    let root = home.join("main");
    let (sc, sid) = session(c, &root)?;
    let get =
        json!({"op":"get_repo_map","workspace_scope_id":sc,"session_id":sid,"mentioned_paths":[]});
    fs::write(
        root.join("pond.mjs"),
        "// ignore\nfunction changeWater() {}\n'🐠'; changeWater(); // changeWater\n",
    )?;
    fs::write(root.join("call.cjs"), "changeWater(); 'changeWater';")?;
    for ext in ["js", "jsx", "tsx", "ts", "mts", "cts"] {
        fs::write(
            root.join(format!("local.{ext}")),
            format!("const value_{ext}=1;"),
        )?;
    }
    fs::create_dir(root.join("sub"))?;
    fs::write(root.join("sub/.ignore"), "hidden.js\n")?;
    fs::write(root.join(".gitignore"), "ignored.js\n")?;
    fs::write(root.join(".hexignore"), "locked.js\n")?;
    for p in ["sub/hidden.js", "ignored.js", "locked.js"] {
        fs::write(root.join(p), "class Hidden {} changeWater();")?;
    }
    symlink("pond.mjs", root.join("link.js"))?;
    for stage in 0..3 {
        if stage == 1 {
            git(&root, &["init", "-q", "-b", "main"])?;
        }
        if stage == 2 {
            git(&root, &["add", "-f", "."])?;
            git(&root, &["commit", "-qm", "seed"])?;
            fs::write(root.join("untracked.js"), "class Live {}")?;
        }
        let snapshot = rpc(c, "query", get.clone())?["snapshot"].take();
        let text = snapshot["static_segment"]["content"]
            .as_str()
            .ok_or("static")?;
        assert!(
            text.contains("pond.mjs:2: function changeWater()"),
            "{text}"
        );
        assert!(!text.contains("Hidden") && !text.contains("<<<") && !text.contains("link.js"));
        assert_eq!(text.lines().count(), 7);
        if stage == 2 {
            assert!(
                snapshot["dynamic_segment"]["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("untracked.js:1: class Live"))
            );
        } else {
            assert_eq!(snapshot["head_oid"], "");
        }
    }
    let q = |op: &str, rel: &str, line: u32, ch: u32| json!({"op":op,"workspace_scope_id":sc,"rel_path":rel,"position":{"line":line,"character":ch}});
    let go = q("lsp_goto_definition", "call.cjs", 0, 3);
    let def = rpc(c, "query", go.clone())?;
    assert_eq!(def["locations"][0]["rel_path"], "pond.mjs");
    assert_eq!(
        def["locations"][0]["range"]["start"],
        json!({"line":1,"character":9})
    );
    let hover = rpc(c, "query", q("lsp_hover", "pond.mjs", 2, 7))?;
    assert_eq!(
        hover["result"]["contents_markdown"],
        "function changeWater()"
    );
    let mut refs = q("lsp_find_references", "pond.mjs", 1, 9);
    for (include, count) in [(false, 2), (true, 3)] {
        refs["include_declaration"] = json!(include);
        let hits = rpc(c, "query", refs.clone())?["locations"].take();
        assert_eq!(hits.as_array().ok_or("locations")?.len(), count);
        assert!(hits.as_array().is_some_and(|a| {
            a.iter()
                .any(|v| v["range"]["start"] == json!({"line":2,"character":6}))
        }));
    }
    assert_eq!(
        rpc(c, "query", json!({"op":"get_lsp_host_status"}))?["status"]["active_count"],
        0
    );
    for rel in [
        "locked.js",
        "sub/hidden.js",
        "ignored.js",
        "link.js",
        "../pond.mjs",
    ] {
        assert!(rpc(c, "query", q("lsp_hover", rel, 0, 3)).is_err());
    }
    fs::write(root.join(".hexignore"), "locked.js\npond.mjs\n")?;
    assert_eq!(rpc(c, "query", go)?["locations"], json!([]));
    assert!(rpc(c, "query", refs).is_err());
    assert!(!rpc(c, "query", get)?.to_string().contains("changeWater"));

    let db = Connection::open(home.join("v2/db/main.sqlite"))?;
    let mut roots = vec![];
    let mut paths = vec![];
    for i in 0..9 {
        let path = home.join(format!("dir{i}"));
        fs::create_dir(&path)?;
        fs::write(path.join("ok"), "ok")?;
        let scope = rpc(
            c,
            "command",
            json!({"op":"bind_workspace_path","raw_path":path}),
        )?["scope"]["scope_id"]
            .take();
        roots.push(json!({"alias":format!("r{i}"),"workspace_scope_id":scope,"display_name":"Root","read_only":i%2==0}));
        paths.push(path);
    }
    let save = |id: &Value, rs: &[Value]| json!({"op":"upsert_workspace_set","set_id":id,"display_name":"Set","primary_scope_id":sc,"linked_roots":rs});
    let mut id = Value::Null;
    for n in [7, 8] {
        let set = rpc(c, "command", save(&id, &roots[..n]))?["set"].take();
        id = set["set_id"].clone();
        assert_eq!(
            rpc(c, "query", json!({"op":"list_workspace_sets"}))?["sets"][0],
            set
        );
        let loaded = WorkspaceSet::load(&db, id.as_str().ok_or("id")?)?;
        let expanded = loaded.native_roots(&db, false)?;
        assert_eq!(expanded.add_dir_args.len(), 2 * n);
        assert_eq!(expanded.read_only.len(), 4);
        assert_eq!(expanded.writable.len(), n - 4);
        assert_eq!(loaded.native_roots(&db, true)?.read_only, paths[..n]);
        for (i, p) in paths.iter().enumerate().take(n) {
            let uri = format!("r{i}://ok");
            assert_eq!(
                loaded.resolve(&db, &uri, hex_core::RootAccess::ReadFile)?,
                p.join("ok")
            );
            assert_eq!(
                loaded
                    .resolve(&db, &uri, hex_core::RootAccess::WriteFile)
                    .is_ok(),
                i % 2 == 1
            );
        }
    }
    assert!(rpc(c, "command", save(&id, &roots)).is_err());
    for (field, bad) in [
        ("alias", json!("r0")),
        ("alias", json!("../")),
        ("workspace_scope_id", sc.clone()),
        ("workspace_scope_id", json!("unknown")),
    ] {
        let mut invalid = roots[..8].to_vec();
        invalid[7][field] = bad;
        assert!(rpc(c, "command", save(&id, &invalid)).is_err());
    }
    let loaded = WorkspaceSet::load(&db, id.as_str().ok_or("id")?)?;
    assert_eq!(loaded.native_roots(&db, true)?.read_only, paths[..8]);
    for p in paths.iter().take(8) {
        fs::rename(p, home.join("held"))?;
        fs::create_dir(p)?;
        assert!(loaded.native_roots(&db, false).is_err());
        fs::remove_dir(p)?;
        fs::rename(home.join("held"), p)?;
    }
    Ok(())
}

// Stop at the actual native host registration boundary, before any CLI launch.
use hex_agent::{AgentError, Result as AgentResult, live::*};
struct Host(NativeBinding, hex_core::SecretRedactor);
impl NativeHost for Host {
    fn binding(&self) -> AgentResult<NativeBinding> {
        Ok(self.0.clone())
    }
    fn redactor(&self) -> &hex_core::SecretRedactor {
        &self.1
    }
    fn register(&self, b: &NativeBinding, _: &TurnCancel) -> AgentResult<()> {
        assert!(b == &self.0);
        Err(AgentError::Conflict)
    }
    fn launch(
        &self,
        _: &NativeBinding,
        _: std::process::Command,
    ) -> AgentResult<std::process::Child> {
        Err(AgentError::Unavailable)
    }
    fn resume(&self, _: &NativeBinding, _: &str) -> AgentResult<()> {
        Err(AgentError::Unavailable)
    }
    fn begin_turn(&self, _: &NativeBinding, _: u64, _: hex_core::ContentDigest) -> AgentResult<()> {
        Err(AgentError::Unavailable)
    }
    fn quiesce(&self, _: &NativeBinding, _: u64) -> AgentResult<()> {
        Err(AgentError::Unavailable)
    }
    fn classify(&self, _: &Value) -> AgentResult<(hex_core::ToolRiskClass, bool)> {
        Err(AgentError::Unavailable)
    }
    async fn review(&self, _: &NativeCall, _: &Value) -> AgentResult<Option<NativeReceipt>> {
        Err(AgentError::Unavailable)
    }
    fn consume(&self, _: NativeReceipt) -> AgentResult<()> {
        Err(AgentError::Unavailable)
    }
    fn finish(&self, _: &NativeBinding, _: Option<GroupExit>, _: bool) {}
}
#[test]
fn native_session_rechecks_every_link_before_registration() -> Test {
    use hex_core::SessionPermissionMode::ReadOnlyPlan;
    use std::task::{Context, Poll, Waker};
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let path = home.join(".local/bin/opencode");
    let private_home = home.join("private");
    let root = home.join("root");
    for d in [
        &home,
        &private_home,
        &root,
        &home.join(".local"),
        &home.join(".local/bin"),
    ] {
        fs::create_dir_all(d)?;
        fs::set_permissions(d, fs::Permissions::from_mode(0o700))?;
    }
    let body = b"#!/bin/sh\nexit 1\n";
    fs::write(&path, body)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    let binary = hex_core::sha256(body);
    let m = root.metadata()?;
    let mut ids = hex_core::DeterministicIdGen::new(1700000000000, 1);
    let mut host = Host(
        NativeBinding {
            linked_roots: vec![],
            account_home_override: None,
            session: hex_core::SessionId::generate(&mut ids),
            subject: hex_core::BotId::generate(&mut ids),
            root,
            identity: (m.dev(), m.ino()),
            generation: 1,
            protocol: NativeProtocol::OpenCodeAcp,
            private_home,
            binary,
            requested: ReadOnlyPlan,
            ancestor: ReadOnlyPlan,
            organization: ReadOnlyPlan,
            capability: ReadOnlyPlan,
            workspace_bound: true,
            ade: None,
            expires: Instant::now() + Duration::from_secs(20),
        },
        hex_core::SecretRedactor::new(),
    );
    let attempt = |host: &Host| -> Test<_> {
        let install = Installation::from_verified_path_with_home(
            "opencode",
            home.clone(),
            path.clone(),
            binary,
            None,
        )?;
        let (_tx, rx) = native_mailbox();
        let mut f = std::pin::pin!(install.serve(host, None, rx, TurnCancel::default()));
        Ok(f.as_mut().poll(&mut Context::from_waker(Waker::noop())))
    };
    for i in 0..9 {
        let root = home.join(format!("lib{i}"));
        fs::create_dir(&root)?;
        let m = root.metadata()?;
        host.0.linked_roots.push(LinkedNativeRoot {
            alias: format!("lib{i}"),
            root,
            identity: (m.dev(), m.ino()),
            read_only: i % 2 == 0,
        });
        if i == 6 || i == 7 {
            assert_eq!(attempt(&host)?, Poll::Ready(Err(AgentError::Conflict)));
            for j in 0..=i {
                host.0.linked_roots[j].identity.1 ^= 1;
                assert_eq!(attempt(&host)?, Poll::Ready(Err(AgentError::Stale)));
                host.0.linked_roots[j].identity.1 ^= 1;
            }
        }
    }
    assert_eq!(attempt(&host)?, Poll::Ready(Err(AgentError::Denied)));
    Ok(())
}

#[test]
fn controlled_stdio_language_ids_and_user_bin_trust() -> Test {
    const CHILD: &str = "HEX_TEST_LSP_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let private = tempfile::tempdir()?;
        let run = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "controlled_stdio_language_ids_and_user_bin_trust",
            ])
            .env("HOME", private.path())
            .env(CHILD, private.path())
            .status()?;
        assert!(run.success());
        return Ok(());
    }
    let home = std::env::home_dir().ok_or("private HOME")?.canonicalize()?;
    assert_eq!(std::env::var_os(CHILD).as_deref(), Some(home.as_os_str()));
    assert_eq!(
        home.parent(),
        Some(std::env::temp_dir().canonicalize()?.as_path())
    );
    let root = home.join("root");
    let local = root.join("node_modules/.bin");
    fs::create_dir_all(&local)?;
    let mut d = daemon(&home, vec![])?;
    let c = &mut d.0;
    let (scope, _) = session(c, &root)?;
    let query = |ext: &str| json!({"op":"lsp_hover","workspace_scope_id":scope,"rel_path":format!("source.{ext}"),"position":{"line":0,"character":6}});
    let script = r#"#!/usr/bin/python3
import sys,json
s=sys.stdin.buffer
while True:
    head=s.readline()
    if not head: break
    size=int(head.split(b':')[1])
    assert s.readline()==b'\r\n'
    m=json.loads(s.read(size))
    if m['method']=='textDocument/didOpen':
        lang=m['params']['textDocument']['languageId']
    if m['method']=='exit': break
    if 'id' not in m: continue
    reply={'capabilities':{}} if m['method']=='initialize' else {'contents':lang}
    raw=json.dumps({'id':m['id'],'jsonrpc':'2.0','result':reply}).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n'%len(raw)+raw)
    sys.stdout.flush()
"#;
    let name = "typescript-language-server";
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::write(root.join("source.js"), "const x=1;")?;
    fs::write(local.join(name), script)?;
    fs::set_permissions(local.join(name), fs::Permissions::from_mode(0o700))?;
    symlink(local.join(name), bin.join(name))?;
    assert_eq!(
        rpc(c, "query", query("js"))?["result"]["contents_markdown"],
        "const x"
    );
    fs::remove_file(bin.join(name))?;
    fs::write(bin.join(name), script)?;
    fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o777))?;
    assert_eq!(
        rpc(c, "query", query("js"))?["result"]["contents_markdown"],
        "const x"
    );
    fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o700))?;
    for (ext, id) in [
        ("js", "javascript"),
        ("mjs", "javascript"),
        ("cjs", "javascript"),
        ("jsx", "javascriptreact"),
        ("ts", "typescript"),
        ("mts", "typescript"),
        ("cts", "typescript"),
        ("tsx", "typescriptreact"),
    ] {
        fs::write(root.join(format!("source.{ext}")), "const x=1;")?;
        assert_eq!(
            rpc(c, "query", query(ext))?["result"]["contents_markdown"],
            id
        );
    }
    let status = rpc(c, "query", json!({"op":"get_lsp_host_status"}))?;
    assert_eq!(status["status"]["instances"][0]["state"], "warm");
    Ok(())
}
