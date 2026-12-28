#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, Reply, Request, serve_live},
};
use hex_protocol::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    thread,
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [91; 32];
fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}
fn git(repo: &Path, args: &[&str]) -> Test<String> {
    let mut git = std::process::Command::new("/usr/bin/git");
    git.env_clear().env("GIT_CONFIG_GLOBAL", "/dev/null");
    git.env("GIT_CONFIG_NOSYSTEM", "1");
    let out = git.current_dir(repo).args(args).output()?;
    assert!(out.status.success(), "{:?}", out.stderr);
    Ok(String::from_utf8(out.stdout)?)
}
struct Fixture {
    home: tempfile::TempDir,
    client: Client,
    thread: Option<thread::JoinHandle<hex_daemon::Result<()>>>,
    scope: WorkspaceScope,
    bot: Bot,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.client.request(&Request::Shutdown);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}
fn rpc(c: &mut Client, frame: Value) -> Test<Value> {
    match c.ping(serde_json::from_value(frame)?)? {
        ServerFrame::CommandAck { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::QueryResult { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::Error { error, .. } => Err(format!("{error:?}").into()),
        _ => Err("unexpected frame".into()),
    }
}
macro_rules! cmd {
    ($c:expr,$body:tt)=>{rpc($c,json!({"type":"command","request_id":id(),"command":$body}))};
}
macro_rules! query {
    ($c:expr,$body:tt)=>{rpc($c,json!({"type":"query","request_id":id(),"query":$body}))};
}
fn http_request(listener: &TcpListener, limited: bool) -> Test<String> {
    listener.set_nonblocking(true)?;
    let start = Instant::now();
    let mut stream = loop {
        if let Ok((s, _)) = listener.accept() {
            break s;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(10));
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
    let mut head = vec![];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 16384 {
        let mut b = [0];
        stream.read_exact(&mut b)?;
        head.push(b[0]);
    }
    let headers = String::from_utf8(head)?.to_lowercase();
    let field = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "));
    let len: usize = field.ok_or("length")?.parse()?;
    assert!(len < 1024 * 1024);
    let mut data = vec![0; len];
    stream.read_exact(&mut data)?;
    if limited {
        assert!(headers.contains("authorization: bearer fixture-only-canary"));
        stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 16\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"error\":{\"code\":\"insufficient_quota\"}}")?;
        return Ok(String::from_utf8(data)?);
    }
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n")?;
    Ok(String::from_utf8(data)?)
}

impl Fixture {
    fn launch(listener: &TcpListener, alternate: &TcpListener) -> Test<Self> {
        let home = tempfile::tempdir_in("/private/tmp")?;
        let run = home.path().join(".hexagon/v2/run");
        let repo = home.path().join("repo");
        for p in [
            home.path(),
            &home.path().join(".hexagon"),
            &home.path().join(".hexagon/v2"),
            &run,
            &repo,
        ] {
            fs::create_dir_all(p)?;
            fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
        }
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["config", "user.name", "Fixture"])?;
        git(&repo, &["config", "user.email", "fixture@example.com"])?;
        fs::write(repo.join("source.rs"), "pub fn stable_symbol() {}\n")?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-qm", "init"])?;
        let path = run.join("daemon.sock");
        let backend = id();
        let backup = id();
        let cfg = serde_json::to_vec(&[
            json!({"id":backend,"model":"chat-test","api":"chat","address":listener.local_addr()?,"composer":true,"output_micro_usd_per_1m":1}),
            json!({"id":backup,"model":"chat-test","api":"chat","address":alternate.local_addr()?,"composer":false,"output_micro_usd_per_1m":1}),
        ])?;
        let thread = thread::spawn(move || serve_live(&run, KEY, Some(&cfg)));
        let start = Instant::now();
        let mut client = loop {
            match Client::connect(&path, &AppKey::new(KEY)) {
                Ok(c) => break c,
                Err(_) if start.elapsed() < Duration::from_secs(10) => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) => return Err(e.into()),
            }
        };
        let bot: Bot =
            serde_json::from_value(query!(&mut client,{"op":"list_bots"})?["bots"][0].take())?;
        cmd!(&mut client,{"op":"upsert_fallback_chain","chain_id":bot.fallback_chain_id,"name":"Fixture","shared":true,"slots":[{"backend_id":backend,"model_id":"chat-test","health":FallbackSlotHealth::Ready},{"backend_id":backup,"model_id":"chat-test","health":FallbackSlotHealth::Ready}]})?;
        let scope = serde_json::from_value(
            cmd!(&mut client,{"op":"bind_workspace_path","raw_path":repo})?["scope"].take(),
        )?;
        Ok(Self {
            home,
            client,
            thread: Some(thread),
            scope,
            bot,
        })
    }
    fn session(&mut self) -> Test<SessionId> {
        let row = cmd!(&mut self.client,{"op":"create_session","target":{"kind":"direct_bot","bot_id":self.bot.bot_id},"workspace":self.scope,"title":"Wire integration"})?;
        Ok(SessionId::new(
            row["session"]["session_id"].as_str().ok_or("session id")?,
        ))
    }
    fn db(&self) -> Test<Connection> {
        Ok(Connection::open(
            self.home.path().join(".hexagon/v2/db/main.sqlite"),
        )?)
    }
    fn send(&mut self, sid: &SessionId, listener: &TcpListener, limited: bool) -> Test<String> {
        cmd!(&mut self.client,{"op":"send_message","session_id":sid,"text":"Review source.rs","mentions":[],"attachments":[]})?;
        let body = http_request(listener, limited)?;
        let db = self.db()?;
        let t = Instant::now();
        while db.query_row("SELECT json_extract(body,'$.is_running') FROM wire_records WHERE kind='SessionSummary' AND id=?",[sid.as_str()],|r|r.get::<_,bool>(0))?{
            assert!(t.elapsed()<Duration::from_secs(15));thread::sleep(Duration::from_millis(10));
        }
        if limited {
            assert_eq!(
                listener.accept().err().map(|e| e.kind()),
                Some(std::io::ErrorKind::WouldBlock)
            );
        }
        Ok(body)
    }
}

#[test]
fn inv01_14_15_snapshot_and_zero_loss() -> Test {
    use hex_daemon::store::Store;
    let d = tempfile::tempdir()?;
    let root = d.path().join("store");
    fs::create_dir(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    drop(Store::open(&root)?);
    let path = root.join("main.sqlite");
    let db = Connection::open(&path)?;
    db.execute_batch("ALTER TABLE session_drafts DROP COLUMN revision; ALTER TABLE session_drafts DROP COLUMN writer_window_id; ALTER TABLE session_drafts DROP COLUMN queued_messages_json;
        INSERT INTO session_drafts VALUES('old','preserved','stashed','[]',7)")?;
    drop(db);
    drop(Store::open(&root)?);
    let state: Value = serde_json::from_slice(&fs::read(root.join("upgrade-state.json"))?)?;
    assert_eq!(state["phase"], "Committed");
    let count = fs::read_dir(root.join("snapshots"))?.count();
    assert!(count > 0);
    drop(Store::open(&root)?);
    assert_eq!(count, fs::read_dir(root.join("snapshots"))?.count());
    let db = Connection::open(path)?;
    let row:(String,String,i64,String)=db.query_row("SELECT text,stashed_text,revision,writer_window_id FROM session_drafts WHERE session_id='old'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    assert_eq!(
        row,
        ("preserved".into(), "stashed".into(), 1, String::new())
    );
    assert_eq!(
        db.query_row(
            "SELECT queued_messages_json FROM session_drafts WHERE session_id='old'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "[]"
    );
    assert_eq!(PROTOCOL_VERSION, 1);
    for table in [
        "lsp_symbol_cache",
        "shadow_compaction_drafts",
        "worktree_pool_slots",
        "workspace_sets",
        "account_profiles",
    ] {
        assert!(db.table_exists(None, table)?);
    }
    Ok(())
}

#[test]
fn v45_v44_snapshot_precedes_queue_migration() -> Test {
    use hex_daemon::store::Store;
    use rusqlite::OpenFlags;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("store");
    fs::create_dir(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    drop(Store::open(&root)?);
    let path = root.join("main.sqlite");
    let db = Connection::open(&path)?;
    db.execute("INSERT INTO session_drafts (session_id,text,stashed_text,updated_at_ms,revision,writer_window_id) VALUES('legacy','body','stash',7,19,'editor')",[])?;
    drop(db);
    let snapshots = || -> Test<_> {
        let dir = root.join("snapshots");
        let mut paths = std::collections::BTreeSet::new();
        if dir.try_exists()? {
            for entry in fs::read_dir(dir)? {
                paths.insert(entry?.path());
            }
        }
        Ok(paths)
    };
    let before = snapshots()?;
    drop(Store::open(&root)?);
    assert_eq!(snapshots()?, before);
    let db = Connection::open(&path)?;
    db.execute_batch("ALTER TABLE session_drafts DROP COLUMN queued_messages_json")?;
    drop(db);
    drop(Store::open(&root)?);
    let after = snapshots()?;
    assert_eq!(
        after.len(),
        before.len() + 1,
        "missing pre-migration snapshot"
    );
    let fresh = after.difference(&before).collect::<Vec<_>>();
    assert_eq!(fresh.len(), 1);
    let snapshot = fresh[0].join("main.sqlite");
    for (source, queue) in [(&snapshot, false), (&path, true)] {
        let db = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        assert!(db.query_row("SELECT text='body' AND stashed_text='stash' AND attachments_json='[]' AND updated_at_ms=7 AND revision=19 AND writer_window_id='editor' FROM session_drafts WHERE session_id='legacy'",[],|r|r.get::<_,bool>(0))?);
        assert_eq!(db.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_drafts') WHERE name='queued_messages_json')",[],|r|r.get::<_,bool>(0))?,queue);
        if queue {
            assert_eq!(
                db.query_row(
                    "SELECT queued_messages_json FROM session_drafts WHERE session_id='legacy'",
                    [],
                    |r| r.get::<_, String>(0)
                )?,
                "[]"
            );
        }
    }
    drop(Store::open(&root)?);
    assert_eq!(snapshots()?, after);
    Ok(())
}

fn draft(f: &mut Fixture, sid: &SessionId) -> Test {
    let c = &mut f.client;
    let saved = cmd!(c,{"op":"save_session_draft","session_id":sid,"text":"first","attachment_tokens":[],"retained_attachment_ids":[]})?;
    assert_eq!(saved["revision"], 1);
    let newer = cmd!(c,{"op":"save_session_draft","session_id":sid,"text":"latest","attachment_tokens":[],"retained_attachment_ids":[],"base_revision":1,"window_id":"writer"})?;
    assert_eq!(newer["revision"], 2);
    let conflict = cmd!(c,{"op":"save_session_draft","session_id":sid,"text":"lost","attachment_tokens":[],"retained_attachment_ids":[],"base_revision":1,"window_id":"old"})?;
    assert_eq!(conflict["op"], "session_draft_conflict");
    assert_eq!(conflict["conflict"]["server_text"], "latest");
    let d = query!(c,{"op":"get_session_draft","session_id":sid})?;
    assert_eq!(d["draft"]["revision"], 2);
    assert_eq!(d["draft"]["writer_window_id"], "writer");
    let n:i64=f.db()?.query_row("SELECT count(*) FROM wire_log WHERE body LIKE '%session_draft_updated%' AND instr(body,?)>0",[sid.as_str()],|r|r.get(0))?;
    assert_eq!(n, 2);
    Ok(())
}

fn workspace(f: &mut Fixture, sid: &SessionId) -> Test {
    let sc = f.scope.scope_id().ok_or("scope")?;
    let other = f.home.path().join("other");
    fs::create_dir(&other)?;
    let c = &mut f.client;
    let second =
        cmd!(c,{"op":"bind_workspace_path","raw_path":other})?["scope"]["scope_id"].clone();
    assert_ne!(second, sc.as_str());
    let set = cmd!(c,{"op":"upsert_workspace_set","display_name":"Pair","primary_scope_id":sc,"linked_roots":[{"alias":"lib","workspace_scope_id":second,"display_name":"Library","read_only":true}]})?;
    assert_eq!(set["set"]["linked_roots"][0]["read_only"], true);
    assert_eq!(
        query!(c,{"op":"list_workspace_sets"})?["sets"]
            .as_array()
            .ok_or("sets")?
            .len(),
        1
    );
    let rows = query!(c,{"op":"list_unified_threads","workspace_scope_id":sc,"limit":1})?;
    assert_eq!(rows["rows"][0]["session_id"], sid.as_str());
    assert!(!rows.to_string().contains("latest"));
    let report = query!(c,{"op":"run_doctor_checks"})?;
    assert_eq!(
        report["report"]["checks"].as_array().ok_or("checks")?.len(),
        6
    );
    assert!(report.to_string().contains("network_connectivity"));
    assert!(
        !["ENOENT", "EACCES", "-34018"]
            .iter()
            .any(|v| report.to_string().contains(v))
    );
    for url in ["file:///tmp/test", "ext::sh", "fd::3", "-x"] {
        assert!(cmd!(c,{"op":"clone_repository","clone_id":id(),"parent_workspace_scope_id":sc,"target_dir_name":"out","repository_url":url}).is_err());
    }
    let pool = cmd!(c,{"op":"warm_worktree_pool","workspace_scope_id":sc,"target_slots":2})?;
    assert_eq!(pool["slots"].as_array().ok_or("slots")?.len(), 2);
    let started = Instant::now();
    let wt =
        cmd!(c,{"op":"create_managed_worktree","workspace_scope_id":sc,"branch_name":"topic"})?;
    writeln!(
        std::io::stderr(),
        "CreateManagedWorktree over UDS {:?}",
        started.elapsed()
    )?;
    let wid = &wt["worktree"]["worktree_id"];
    let db = Connection::open(f.home.path().join(".hexagon/v2/db/main.sqlite"))?;
    let path: String = db.query_row(
        "SELECT worktree_path FROM worktree_pool_slots WHERE leased_worktree_id=?",
        [wid.as_str().ok_or("leased")?],
        |r| r.get(0),
    )?;
    fs::write(Path::new(&path).join("untracked"), "preserve")?;
    let release =
        cmd!(c,{"op":"release_worktree_pool_slot","workspace_scope_id":sc,"worktree_id":wid})?;
    assert_eq!(release["reused"], false);
    let status = query!(c,{"op":"get_worktree_pool_status","workspace_scope_id":sc})?;
    assert!(status.to_string().contains("quarantined"));
    Ok(())
}

fn accounts(f: &mut Fixture, sid: &SessionId) -> Test {
    let c = &mut f.client;
    for (index, account) in ["primary", "secondary"].iter().enumerate() {
        cmd!(c,{"op":"upsert_account_profile","profile":{"account_id":account,"display_label":account,"provider":"fixture","secret_ref":{"provider":"env_allowlist","uri":"env://OPENAI_API_KEY","redacted_label":"api"},"priority":index,"enabled":true}})?;
    }
    let bid = &f.bot.bot_id;
    let preview = query!(c,{"op":"preview_account_switch","session_id":sid,"bot_id":bid,"target_account_id":"secondary"})?;
    let preview: AccountSwitchPreview = serde_json::from_value(preview["preview"].clone())?;
    assert!(preview.requires_user_confirm);
    assert!(cmd!(c,{"op":"switch_session_account","session_id":sid,"bot_id":bid,"target_account_id":"secondary"}).is_err());
    let resource = hex_core::sha256(&serde_json::to_vec(&preview)?);
    let decision = hex_core::sha256(&serde_json::to_vec(&(
        "SwitchSessionAccount",
        &preview,
        false,
    ))?);
    let Reply::ApprovalAttested(receipt) = c.request(&Request::AttestHumanApproval {
        kind: "SwitchSessionAccount".into(),
        target_id: sid.to_string(),
        resource_digest: *resource.as_bytes(),
        expected_rev_or_pin: resource.to_hex(),
        decision_digest: *decision.as_bytes(),
    })?
    else {
        return Err("attestation".into());
    };
    let result = cmd!(c,{"op":"switch_session_account","session_id":sid,"bot_id":bid,"target_account_id":"secondary","host_approval_receipt_id":receipt.to_string()})?;
    assert_eq!(result["new_epoch_no"], 2);
    let status = query!(c,{"op":"get_secret_provider_status"})?;
    assert_eq!(status["providers"][2]["active_lease_count"], 1);
    let t = Instant::now();
    assert!(matches!(
        c.request(&Request::ZeroSecretLeases {
            reason: SecretLeaseZeroizeReason::ScreenLocked
        })?,
        Reply::Ok
    ));
    let elapsed = t.elapsed();
    assert!(elapsed < Duration::from_millis(100), "UDS {elapsed:?}");
    writeln!(
        std::io::stderr(),
        "Authenticated UDS lease invalidation {elapsed:?}"
    )?;
    let status = query!(c,{"op":"get_secret_provider_status"})?;
    assert_eq!(status["providers"][2]["active_lease_count"], 0);
    assert_eq!(status["providers"][2]["lease_epoch"], 1);
    assert!(
        !query!(c,{"op":"list_account_profiles"})?
            .to_string()
            .contains("wire-test-canary")
    );
    Ok(())
}

#[test]
fn inv02_to_14_authenticated_turns() -> Test {
    if std::env::var_os("HX_WIRE_CHILD").is_none() {
        let result = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "inv02_to_14_authenticated_turns", "--nocapture"])
            .env("HX_WIRE_CHILD", "1")
            .env("OPENAI_API_KEY", "wire-test-canary")
            .status()?;
        assert!(result.success());
        return Ok(());
    }
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let alternate = TcpListener::bind("127.0.0.1:0")?;
    alternate.set_nonblocking(true)?;
    let mut f = Fixture::launch(&listener, &alternate)?;
    let sid = f.session()?;
    let sc = f.scope.scope_id().ok_or("scope")?.clone();
    draft(&mut f, &sid)?;
    cmd!(&mut f.client,{"op":"set_session_permission_mode","session_id":sid,"mode":SessionPermissionMode::ControlledApproval})?;
    for generation in 1..=2 {
        cmd!(&mut f.client,{"op":"write_workspace_file","session_id":sid,"scope_id":sc,"rel_path":format!("note{generation}.txt"),"content_utf8":"test"})?;
        let start = Instant::now();
        loop {
            let pulse = query!(&mut f.client,{"op":"get_verify_pulse","session_id":sid})?;
            if pulse["envelope"]["workspace_edit_gen"] == generation {
                assert_eq!(pulse["envelope"]["trust"], "untrusted_web_content");
                assert!(
                    pulse["envelope"]["rendered_l3_bytes"]
                        .as_u64()
                        .is_some_and(|v| v <= 2048)
                );
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(8), "{pulse}");
            thread::sleep(Duration::from_millis(25));
        }
    }
    let first = query!(&mut f.client,{"op":"get_repo_map","workspace_scope_id":sc,"session_id":sid,"mentioned_paths":["source.rs"]})?;
    assert!(
        first["snapshot"]["static_segment"]["content"]
            .as_str()
            .is_some_and(|s| s.contains("stable_symbol"))
    );
    fs::write(
        f.home.path().join("repo/source.rs"),
        "pub fn live_symbol() {}\n",
    )?;
    let map = query!(&mut f.client,{"op":"get_repo_map","workspace_scope_id":sc,"session_id":sid,"mentioned_paths":["source.rs"]})?;
    assert_eq!(
        map["snapshot"]["static_segment"],
        first["snapshot"]["static_segment"]
    );
    assert!(
        map["snapshot"]["dynamic_segment"]["content"]
            .as_str()
            .is_some_and(|s| s.contains("live_symbol"))
    );
    assert_eq!(
        query!(&mut f.client,{"op":"get_lsp_host_status"})?["status"]["active_count"],
        0
    );
    let source = f.home.path().join("repo/source.rs");
    fs::remove_file(&source)?;
    let deleted = query!(&mut f.client,{"op":"get_repo_map","workspace_scope_id":sc,"session_id":sid,"mentioned_paths":[]})?;
    assert_eq!(
        deleted["snapshot"]["static_segment"],
        first["snapshot"]["static_segment"]
    );
    fs::write(source, "pub fn live_symbol() {}")?;
    let body = f.send(&sid, &listener, false)?;
    assert!(
        body.contains("stable_symbol")
            && body.contains("live_symbol")
            && body.contains("untrusted_context")
    );
    let frame = json!({"session_id":sid,"target_generation":1,"document_epoch":1,"sequence":1});
    assert!(cmd!(&mut f.client,{"op":"pick_browser_element","session_id":sid,"frame_id":frame,"point":{"x":0.0,"y":0.0,"width":10.0,"height":10.0}}).is_err());
    fs::write(
        f.home.path().join("repo/point.cpp"),
        "struct Point { int x; };\nPoint p;\n",
    )?;
    for op in ["lsp_hover", "lsp_goto_definition", "lsp_find_references"] {
        let mut request = json!({"op":op,"workspace_scope_id":sc,"rel_path":"point.cpp","position":{"line":1,"character":1}});
        if op == "lsp_find_references" {
            request["include_declaration"] = json!(true);
        }
        let resp = rpc(
            &mut f.client,
            json!({"type":"query","request_id":id(),"query":request}),
        )?;
        if op == "lsp_hover" {
            assert!(
                resp["result"]["contents_markdown"]
                    .as_str()
                    .is_some_and(|s| s.contains("Point")),
                "{resp}"
            );
        } else {
            assert_eq!(resp["locations"][0]["rel_path"], "point.cpp", "{resp}");
        }
    }
    assert_eq!(
        query!(&mut f.client,{"op":"get_lsp_host_status"})?["status"]["active_count"],
        1
    );
    workspace(&mut f, &sid)?;
    accounts(&mut f, &sid)?;
    f.send(&sid, &listener, true)?;
    let status = query!(&mut f.client,{"op":"list_account_profiles"})?;
    assert!(status["profiles"][1].to_string().contains("cooldown"));
    assert_eq!(
        f.db()?.query_row(
            "SELECT json_extract(body,'$') FROM wire_records WHERE kind='EpochAccount' AND id=?",
            [format!("{sid}/{}/2", f.bot.bot_id)],
            |r| r.get::<_, String>(0)
        )?,
        "secondary"
    );
    // Independent shadow turns start only after the server's cooldown has elapsed.
    let (updated, until): (i64, i64) = f.db()?.query_row(
        "SELECT updated_at_ms,cooldown_until_ms FROM account_profiles WHERE account_id='secondary'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(until - updated, 16_000);
    let remaining = std::time::UNIX_EPOCH + Duration::from_millis(until.try_into()?);
    if let Ok(wait) = remaining.duration_since(std::time::SystemTime::now()) {
        thread::sleep(wait);
    }
    assert_eq!(
        listener.accept().err().map(|e| e.kind()),
        Some(std::io::ErrorKind::WouldBlock)
    );
    assert_eq!(
        alternate.accept().err().map(|e| e.kind()),
        Some(std::io::ErrorKind::WouldBlock)
    );
    shadow(&mut f, &sid, &listener)?;
    threads(&mut f, &sid)?;
    Ok(())
}

fn shadow(f: &mut Fixture, sid: &SessionId, listener: &TcpListener) -> Test {
    use hex_daemon::p2::shadow_precompact::ShadowSession;
    let db = f.db()?;
    let ss = ShadowSession {
        session_id: sid.to_string(),
        bot_id: f.bot.bot_id.to_string(),
    };
    for (hot, drift, epoch) in [(true, false, 2), (false, true, 2), (false, false, 3)] {
        let anchor = ss.anchor(&db)?;
        let input = hex_core::PreCompactClockInput {
            profile: hex_core::ProviderCacheProfile::Anthropic5m,
            idle_ms: 270000,
            cached_prefix_tokens: 32000,
            used_pct: 20,
            session_archived: false,
            has_unfinished_plan: true,
            workspace_window_open: true,
            last_user_activity_age_ms: 0,
            is_turn_idle: true,
            has_unknown_side_effect: false,
            has_pending_approval: false,
            spend_guard_triggered: false,
            preempted: false,
            expected: anchor,
            current: anchor,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64;
        let job = ss
            .schedule(
                f.db()?,
                input,
                if hot { now } else { now - 30001 },
                hex_core::SecretRedactor::new(),
                |_| {
                    Ok(EpochCapsuleDigest {
                        goal: "continue wire fixture".into(),
                        ..Default::default()
                    })
                },
            )?
            .ok_or("shadow clock")?;
        assert!(job.worker.join().map_err(|_| "shadow worker")??);
        if drift {
            db.execute(
                "UPDATE shadow_compaction_drafts SET source_through_seq=source_through_seq+1",
                [],
            )?;
        }
        let state = query!(&mut f.client,{"op":"get_shadow_precompact_status","session_id":sid})?;
        assert_eq!(state["statuses"][0]["phase"], "ready");
        f.send(sid, listener, false)?;
        let after = query!(&mut f.client,{"op":"get_shadow_precompact_status","session_id":sid})?;
        assert_eq!(after["statuses"], json!([]));
        let current: i64 = db.query_row(
            "SELECT epoch_no FROM bot_context_epochs WHERE session_id=? AND status='active'",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        assert_eq!(current, epoch);
    }
    Ok(())
}

#[test]
fn inv12_slow_op_process_singleflight() -> Test {
    use hex_daemon::p2::secret_providers::{Provider, SecretProviderRegistry};
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };
    struct SlowOp(std::sync::Arc<AtomicUsize>);
    impl Provider for SlowOp {
        fn read(
            &self,
            r: hex_core::SecretRefUri<'_>,
        ) -> hex_daemon::Result<zeroize::Zeroizing<Vec<u8>>> {
            assert_eq!(r.scheme(), hex_core::SecretRefScheme::OnePassword);
            self.0.fetch_add(1, Ordering::SeqCst);
            let output = std::process::Command::new("/bin/sh")
                .env_clear()
                .args(["-c", "/bin/sleep 0.15 && printf op-test-marker"])
                .output()?;
            assert!(output.status.success());
            Ok(zeroize::Zeroizing::new(output.stdout))
        }
    }
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let (issuer, gate) =
        hex_core::SecretRefPair::bootstrap(&mut hex_core::SeededEntropy::from_seed(47));
    let registry = SecretProviderRegistry::new(gate, SlowOp(calls.clone()));
    let reference = hex_core::SecretRefUri::parse("op://fixture/entry/field")
        .ok_or("URI")?
        .mint(&issuer)?;
    let ready = Barrier::new(16);
    thread::scope(|s| -> Test {
        let jobs: Vec<_> = (0..16)
            .map(|_| {
                s.spawn(|| {
                    ready.wait();
                    registry.resolve(&reference, |b| b == b"op-test-marker")
                })
            })
            .collect();
        for job in jobs {
            assert!(job.join().map_err(|_| "resolver")??);
        }
        Ok(())
    })?;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(registry.lease_count()?, 1);
    assert!(
        registry
            .redactor()?
            .inspect_canaries("op-test-marker")
            .is_err()
    );
    Ok(())
}

#[test]
fn inv04_correlated_500_trips_only_across_rounds() -> Test {
    use hex_core::diag_budget::{
        PulseError, PulseLayer, VerifyPulseCircuitBreaker, VerifyPulseEnvelope,
    };
    let mut breaker = VerifyPulseCircuitBreaker::default();
    let turn = id().parse()?;
    for (generation, round, trip) in [(1, 1, false), (2, 1, false), (3, 2, true)] {
        let envelope = VerifyPulseEnvelope::new(
            generation,
            &[
                PulseError {
                    layer: PulseLayer::Server,
                    code_or_status: "500",
                    path: "/api/12",
                    message: "HTTP 500",
                    at_ms: 320,
                },
                PulseError {
                    layer: PulseLayer::Browser,
                    code_or_status: "500",
                    path: "https://localhost/api/99",
                    message: "HTTP error",
                    at_ms: 470,
                },
            ],
            &hex_core::SecretRedactor::new(),
        );
        assert_eq!(envelope.cards().len(), 1);
        assert_eq!(envelope.cards()[0].correlated_browser_symptom.len(), 1);
        assert_eq!(breaker.observe(turn, round, &envelope).is_some(), trip);
    }
    Ok(())
}

#[test]
fn inv06_07_visual_dispatch_cannot_evaluate_page_scripts() {
    for source in [
        include_str!("../src/transport/wire/browser.rs"),
        include_str!("../src/transport/wire/p2/visual_workspace.rs"),
    ] {
        for method in [
            "Runtime.evaluate",
            "Runtime.callFunctionOn",
            "Page.addScript",
            "Page.setBypassCSP",
        ] {
            assert!(!source.contains(method));
        }
    }
}

fn threads(f: &mut Fixture, sid: &SessionId) -> Test {
    let mut db = f.db()?;
    let backend: String = db.query_row(
        "SELECT json_extract(origin,'$.backend') FROM live_grants WHERE draft=0 LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    let filtered = query!(&mut f.client,{"op":"list_unified_threads","backend_id":backend})?;
    assert_eq!(filtered["rows"][0]["session_id"], sid.as_str());
    let tx = db.transaction()?;
    for _ in 1..1000 {
        tx.execute("INSERT INTO wire_records(kind,id,body) SELECT kind,?1,json_set(body,'$.session_id',?1,'$.title',?2) FROM wire_records WHERE kind='SessionSummary' AND id=?3",rusqlite::params![id(),"界".repeat(158),sid.as_str()])?;
    }
    tx.commit()?;
    let mut cursor = Value::Null;
    let mut seen = std::collections::HashSet::new();
    let mut bytes = 0;
    loop {
        let page = query!(&mut f.client,{"op":"list_unified_threads","cursor":cursor,"limit":100})?;
        let size = serde_json::to_vec(&page)?.len();
        assert!(size < 65536);
        bytes += size;
        let rows = page["rows"].as_array().ok_or("page")?;
        assert!(!rows.is_empty());
        for r in rows {
            assert!(seen.insert(r["session_id"].as_str().ok_or("session")?.to_owned()));
        }
        if page["has_more"] != true {
            break;
        }
        cursor = page["next_cursor"].clone();
    }
    assert_eq!(seen.len(), 1000);
    assert!(bytes < 3 * 1024 * 1024);
    writeln!(std::io::stderr(), "1000 thread projections {bytes} bytes")?;
    Ok(())
}
