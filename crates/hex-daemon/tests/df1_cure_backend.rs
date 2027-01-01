#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Reply, Request, serve_host, serve_live},
};
use hex_protocol::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::os::unix::fs::{PermissionsExt, symlink};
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
const SKILL: &str = ".hexagon/skills/demo/SKILL.md";
const HEAD: &str = "---\nname: demo\ndescription: Style\n";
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
impl Fixture {
    fn start(http: Option<&TcpListener>, batch: usize) -> Test<Self> {
        let home = tempfile::tempdir_in("/private/tmp")?;
        for dir in ". .hexagon .hexagon/v2 .hexagon/v2/run .local .local/bin .codex repo repo/.hexagon/skills/demo".split_whitespace() {
            let p = home.path().join(dir);
            fs::create_dir_all(&p)?;
            fs::set_permissions(p, fs::Permissions::from_mode(0o700))?;
        }
        let repo = home.path().join("repo");
        git(&repo, &["init", "-q", "-b", "main"])?;
        git(&repo, &["config", "user.name", "Test"])?;
        git(&repo, &["config", "user.email", "test@example.com"])?;
        fs::write(repo.join(SKILL), format!("{HEAD}---\nDF1-marker-a"))?;
        let run = home.path().join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let backend = id();
        let thread = if let Some(listener) = http {
            let route = json!({"id":backend,"model":"chat-test","api":"chat","address":listener.local_addr()?,"composer":true});
            let config = serde_json::to_vec(&[route])?;
            thread::spawn(move || serve_live(&run, KEY, Some(&config)))
        } else {
            install_codex(home.path(), batch)?;
            let services = HostServices::default().with_home_dir(home.path().to_owned());
            thread::spawn(move || serve_host(&run, KEY, services))
        };
        let start = Instant::now();
        let retry = Duration::from_millis(20);
        let mut c = loop {
            match Client::connect(&sock, &AppKey::new(KEY)) {
                Ok(c) => break c,
                Err(_) if start.elapsed() < Duration::from_secs(10) => thread::sleep(retry),
                Err(e) => return Err(e.into()),
            }
        };
        let bot: Bot =
            serde_json::from_value(query!(&mut c,{"op":"list_bots"})?["bots"][0].take())?;
        let mut backend_id = BackendId::new(backend);
        let mut model_id = "chat-test".to_string();
        if http.is_none() {
            loop {
                let reply = query!(&mut c,{"op":"list_backends"})?;
                let all: Vec<AgentBackendStatus> =
                    serde_json::from_value(reply["backends"].clone())?;
                if let Some(b) = all.iter().find(|b| {
                    b.display_name == "codex"
                        && b.orthogonal.auth == AuthState::Authenticated
                        && b.capabilities.streaming
                }) {
                    backend_id = b.backend_id.clone();
                    model_id = b.available_models.first().ok_or("model")?.clone();
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(15),
                    "fixture readiness {:?}",
                    all.iter()
                        .find(|b| b.display_name == "codex")
                        .map(|b| (&b.orthogonal, b.capabilities.streaming))
                );
                thread::sleep(Duration::from_millis(20));
            }
        }
        cmd!(&mut c,{"op":"upsert_fallback_chain","chain_id":bot.fallback_chain_id,"name":"Fixture","shared":true,
            "slots":[{"backend_id":backend_id,"model_id":model_id,"health":FallbackSlotHealth::Ready}]})?;
        let bound = cmd!(&mut c,{"op":"bind_workspace_path","raw_path":repo})?;
        let scope = serde_json::from_value(bound["scope"].clone())?;
        Ok(Self {
            home,
            client: c,
            thread: Some(thread),
            scope,
            bot,
        })
    }
    fn db(&self) -> Test<Connection> {
        let path = self.home.path().join(".hexagon/v2/db/main.sqlite");
        Ok(Connection::open(path)?)
    }
    fn session(&mut self, group: bool) -> Test<SessionId> {
        let c = &mut self.client;
        let target = if group {
            let b = cmd!(c,{"op":"upsert_bot","display_name":"Silent","color_token":"accent",
                "soul_markdown":"Review","fallback_chain_id":self.bot.fallback_chain_id,"tool_permissions":ToolPermissionProfile::ReadOnly})?;
            let g = cmd!(c,{"op":"upsert_group","display_name":"Group","color_token":"accent",
                "member_bot_ids":[b["bot"]["bot_id"],self.bot.bot_id],"policy":{"routing_mode":GroupRoutingMode::MentionOnly,"max_bot_hops":2}})?;
            json!({"kind":"group_chat","group_id":g["group"]["group_id"]})
        } else {
            json!({"kind":"direct_bot","bot_id":self.bot.bot_id})
        };
        let created = cmd!(c,{"op":"create_session","target":target,"workspace":self.scope,"title":"Weekly chart"})?;
        let sid = created["session"]["session_id"].as_str().ok_or("session")?;
        Ok(sid.into())
    }
    fn bind(&mut self) -> Test {
        let path = self.home.path().join("repo").join(SKILL);
        let digest = hex_core::sha256(&fs::read(path)?).to_hex();
        cmd!(&mut self.client,{"op":"bind_bot_skill","skill_name":"demo","bot_id":self.bot.bot_id,
            "workspace_scope_id":self.scope.scope_id(),"content_digest":digest})?;
        Ok(())
    }
    fn send(&mut self, sid: &SessionId, group: bool) -> Test {
        let target = group.then_some(&self.bot.bot_id);
        let mentions = target.as_slice();
        let ack = cmd!(&mut self.client,{"op":"send_message","session_id":sid,"text":"Build the weekly chart","mentions":mentions,"attachments":[]})?;
        let turns = ack["dispatched_turn_ids"].as_array().ok_or("turns")?;
        assert_eq!(turns.len(), 1);
        Ok(())
    }
    fn idle(&self, sid: &SessionId) -> Test {
        let db = self.db()?;
        let start = Instant::now();
        while db.query_row("SELECT json_extract(body,'$.is_running') FROM wire_records WHERE kind='SessionSummary' AND id=?",[sid.as_str()], |row| row.get::<_,bool>(0))?{
            assert!(start.elapsed()<Duration::from_secs(15));
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }
}
fn install_codex(home: &Path, batch: usize) -> Test {
    let models = home.join(".codex/models_cache.json");
    fs::write(models, r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#)?;
    let paths:Vec<_>=(0..batch).map(|i|serde_json::json!({"path":format!("public/file{i}.js"),"kind":{"type":"add"},"diff":"ok"})).collect();
    let exe = home.join(".local/bin/codex");
    let script=r#"#!/bin/bash
case "$1" in
--version) echo 0.177.4; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo 'Logged in using ChatGPT'; exit 0;;
esac
emit() { printf '%s\n' "$1"; }
while IFS= read -r line; do
emit "$line" >> '@CAPTURE@'
case "$line" in
*'"method":"initialize"'*) emit '{"id":1,"result":{"userAgent":"df1-codex"}}';;
*'"method":"thread/'*)
  sb='{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}'
  echo '{"method":"mcpServer/startupStatus/updated","params":{"name":"ade","status":"ready"}}'
  emit '{"id":2,"result":{"approvalsReviewer":"user","approvalPolicy":"untrusted","sandbox":'"$sb"',"thread":{"id":"bound1"}}}';;
*'"method":"turn/start"'*)
 req=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
 emit '{"id":'"$req"',"result":{"turn":{"id":"t1"}}}'
 if [ '@PATHS@' != '[]' ]; then
 emit '{"method":"item/started","params":{"threadId":"bound1","turnId":"t1","item":{"id":"fc1","type":"fileChange","changes":@PATHS@}}}'
 emit '{"method":"item/fileChange/requestApproval","id":"r1","params":{"threadId":"bound1","turnId":"t1","itemId":"fc1"}}'
 IFS= read -r answer || exit 1
 case "$answer" in
   *'"decision":"accept"'*)
     /usr/bin/python3 -IBc '
import pathlib
for change in @PATHS@:
    path=pathlib.Path(change["path"])
    path.parent.mkdir(exist_ok=True)
    with path.open("x") as f: f.write(change["diff"])' || exit 92
     status=completed;;
   *'"decision":"decline"'*) status=declined;;
   *) exit 91;;
 esac
 emit '{"method":"item/completed","params":{"threadId":"bound1","turnId":"t1","item":{"id":"fc1","type":"fileChange","status":"'"$status"'"}}}'
 IFS= read -t 3 -r followup || :
 fi
 emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t1","delta":"Chart completed"}}'
 emit '{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t1","status":"completed"}}}';;
esac
done
"#.replace("@CAPTURE@",home.join("capture").to_str().ok_or("path")?).replace("@PATHS@",&serde_json::to_string(&paths)?);
    fs::write(&exe, script)?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    // Finish macOS first-launch validation before timing daemon discovery of an installed CLI.
    let start = Instant::now();
    let check = std::process::Command::new(&exe)
        .env_clear()
        .env("HOME", home)
        .current_dir(home)
        .arg("--version")
        .output()?;
    assert!(check.status.success());
    assert_eq!(check.stdout, b"0.177.4\n");
    writeln!(
        std::io::stderr(),
        "DF1 fixture first launch {:?}",
        start.elapsed()
    )?;
    Ok(())
}
fn http_request(listener: &TcpListener) -> Test<String> {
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
    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OK\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":5}}\n\ndata: [DONE]\n\n")?;
    Ok(String::from_utf8(data)?)
}
#[test]
fn inv_df1_01_bound_skill_injected_direct_and_native_group() -> Test {
    for http in [Some(TcpListener::bind("127.0.0.1:0")?), None] {
        let mut f = Fixture::start(http.as_ref(), 0)?;
        f.bind()?;
        for group in [false, true] {
            let sid = f.session(group)?;
            let capture = f.home.path().join("capture");
            fs::write(&capture, "")?;
            f.send(&sid, group)?;
            let body = http.as_ref().map(http_request).transpose()?;
            f.idle(&sid)?;
            let raw = body.unwrap_or(fs::read_to_string(capture)?);
            assert!(raw.contains("## Active Skills") && raw.contains("DF1-marker-a"));
        }
    }
    Ok(())
}
#[test]
fn inv_df1_02_skill_read_allowlist_and_sensitive_fail_closed() -> Test {
    let mut f = Fixture::start(None, 0)?;
    let sid = f.session(false)?;
    let sc = f.scope.scope_id();
    let mut read = |p: &str| query!(&mut f.client,{"op":"read_workspace_file","session_id":sid,"scope_id":sc,"rel_path":p});
    let repo = f.home.path().join("repo");
    read(SKILL)?;
    for path in ".env .git/config .hexagon/hooks.json .hexagon/v2/main.sqlite ~/.hexagon/skills/demo/SKILL.md".split_whitespace() {
        assert!(read(path).is_err());
    }
    fs::write(repo.join(".hexignore"), "skills/")?;
    assert!(read(SKILL).is_err());
    fs::remove_file(repo.join(".hexignore"))?;
    fs::remove_file(repo.join(SKILL))?;
    symlink(repo.join(".git/config"), repo.join(SKILL))?;
    assert!(read(SKILL).is_err());
    Ok(())
}
#[test]
fn inv_df1_03_skill_hot_reload_and_hook_escalation_fail_closed() -> Test {
    let mut f = Fixture::start(None, 0)?;
    let sid = f.session(false)?;
    let file = f.home.path().join("repo").join(SKILL);
    let list = |f: &mut Fixture| query!(&mut f.client,{"op":"list_skills","workspace_scope_id":f.scope.scope_id(),"bot_id":f.bot.bot_id});
    f.bind()?;
    let mut scopes = vec![];
    for version in ["a", "a", "b"] {
        let text = format!("{HEAD}---\nDF1-marker-{version}");
        fs::write(&file, &text)?;
        let entry = &list(&mut f)?["bindings"][0];
        assert_eq!(entry["enabled"], true);
        let hash = hex_core::sha256(text.as_bytes()).to_hex();
        assert_eq!(entry["content_digest"], hash);
        f.send(&sid, false)?;
        f.idle(&sid)?;
        let capture = fs::read_to_string(f.home.path().join("capture"))?;
        assert!(capture.contains(&format!("DF1-marker-{version}")));
        let sql = "SELECT scope FROM native_turns WHERE session=?";
        scopes.push(
            f.db()?
                .query_row(sql, [sid.as_str()], |r| r.get::<_, String>(0))?,
        );
    }
    assert_eq!(scopes[0], scopes[1]);
    assert_ne!(scopes[1], scopes[2]);
    for hook in ["PreTool", "PostTool"] {
        fs::write(&file, format!("{HEAD}hook: {hook}\n---\nchanged"))?;
        assert_eq!(list(&mut f)?["bindings"][0]["enabled"], false);
        f.bind()?;
    }
    Ok(())
}
#[test]
fn inv_df1_05_unborn_repo_skill_commit_and_source_control() -> Test {
    let mut f = Fixture::start(None, 0)?;
    let sc = f.scope.scope_id();
    let repo = f.home.path().join("repo");
    fs::write(repo.join("README"), "sample")?;
    let c = &mut f.client;
    cmd!(c,{"op":"stage_git_paths","workspace_scope_id":sc,"rel_paths":[SKILL,"README"]})?;
    let r = query!(c,{"op":"get_git_working_status","workspace_scope_id":sc})?;
    let status = &r["status"];
    assert_eq!(status["branch"], "main");
    assert!(status["head_oid"].is_null());
    let entries = status["entries"].as_array().ok_or("entries")?;
    assert!(entries.iter().any(|e| e["rel_path"] == SKILL));
    let staged = git(&repo, &["diff", "--cached", "--name-only"])?;
    assert_eq!(entries.len(), staged.lines().count());
    query!(c,{"op":"get_git_working_diff","workspace_scope_id":sc,"rel_path":SKILL,"staged":true})?;
    let mut commit = || cmd!(c,{"op":"create_git_commit","workspace_scope_id":sc,"message":"initial","amend":false,"skip_hooks":false});
    commit()?;
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"])?.trim(), "1");
    fs::write(repo.join(".env"), "private")?;
    git(&repo, &["add", ".env"])?;
    let error = commit().err().ok_or("secret committed")?.to_string();
    assert!(error.contains("SecretRedactionBlocked"));
    assert!(error.contains("Unstage") && !error.contains("private"));
    Ok(())
}
fn pending(f: &mut Fixture, sid: &SessionId) -> Test<Value> {
    cmd!(&mut f.client,{"op":"update_app_settings","patch":{"default_autonomy_tier":AutonomyTier::L1}})?;
    cmd!(&mut f.client,{"op":"set_session_permission_mode","session_id":sid,"mode":SessionPermissionMode::ControlledApproval})?;
    f.send(sid, false)?;
    let start = Instant::now();
    loop {
        let r = query!(&mut f.client,{"op":"list_needs_you","include_resolved":false})?;
        for entry in r["entries"].as_array().ok_or("entries")? {
            let d = &entry["detail"];
            if d["tool_name"] == "native_write" {
                return Ok(d.clone());
            }
        }
        assert!(start.elapsed() < Duration::from_secs(12));
        thread::sleep(Duration::from_millis(20));
    }
}
#[test]
fn inv_df1_06_turn_phase_busy_policy_and_trash_conflict_error() -> Test {
    let mut f = Fixture::start(None, 2)?;
    let sid = f.session(false)?;
    let ticket = pending(&mut f, &sid)?;
    let sc = f.scope.scope_id().ok_or("scope")?;
    let c = &mut f.client;
    cmd!(c,{"op":"create_workspace_entry","session_id":sid,"scope_id":sc,"rel_path":"tmp","kind":"file"})?;
    cmd!(c,{"op":"rename_workspace_entry","session_id":sid,"scope_id":sc,"from_rel_path":"tmp","to_rel_path":"done"})?;
    for op in ["stage_git_paths", "unstage_git_paths"] {
        cmd!(c,{"op":op,"workspace_scope_id":sc,"rel_paths":["done"]})?;
    }
    let trash = Request::PrepareWorkspaceTrash {
        session_id: sid.clone(),
        scope_id: sc.clone(),
        rel_path: "done".into(),
    };
    let reply = c.request(&trash)?;
    assert!(matches!(reply, Reply::WorkspaceTrashPrepared(_)));
    let error = cmd!(c,{"op":"discard_git_working_paths","workspace_scope_id":sc,"rel_paths":["done"],"include_untracked":true});
    let err = error.err().ok_or("discard")?.to_string();
    assert!(err.contains("Conflict"));
    cmd!(c,{"op":"resolve_tool_approval","session_id":sid,"approval_id":ticket["approval_id"],"resolution":ToolApprovalResolution::Rejected})?;
    assert!(matches!(f.client.request(&trash)?,Reply::Conflict(msg) if msg.contains("pause")));
    Ok(())
}
#[test]
fn inv_df1_07_batch_write_approval_paths() -> Test {
    for count in [2, 8, 12] {
        let mut f = Fixture::start(None, count)?;
        let sid = f.session(false)?;
        let ticket = pending(&mut f, &sid)?;
        let target = ticket["target"].as_str().ok_or("target")?;
        let files = (0..count.min(8)).map(|i| format!("public/file{i}.js"));
        let mut expected = files.collect::<Vec<_>>().join(", ");
        if count > 8 {
            expected.push_str(" (+4 more)");
        }
        assert_eq!(target.split(" [").next(), Some(expected.as_str()));
    }
    Ok(())
}
#[test]
fn inv_df1_08_whole_room_epoch3_capsule_goal_non_placeholder() -> Test {
    let mut f = Fixture::start(None, 0)?;
    let sid = f.session(true)?;
    let rotate = |c: &mut Client| {
        cmd!(c,{"op":"rotate_context_epoch","command_id":id(),"session_id":sid,
        "scope":EpochRotationScope::WholeRoom,"inherit_mode":EpochInheritMode::HandoffCapsule})
    };
    rotate(&mut f.client)?;
    f.send(&sid, true)?;
    f.idle(&sid)?;
    rotate(&mut f.client)?;
    let count:i64=f.db()?.query_row("SELECT count(*) FROM epoch_capsules c JOIN bot_context_epochs e USING(context_epoch_id) WHERE e.session_id=? AND e.epoch_no=3 AND json_extract(c.digest_json,'$.goal')='Build the weekly chart'",[sid.as_str()],|r|r.get(0))?;
    assert_eq!(count, 2);
    Ok(())
}
#[test]
fn inv_df1_11_patrol_enable_from_default() -> Test {
    let mut f = Fixture::start(None, 0)?;
    let mut config = f.bot.look_around.clone();
    config.enabled = true;
    config.max_suggestions_per_run = 0;
    let ack = cmd!(&mut f.client,{"op":"update_look_around_config","bot_id":f.bot.bot_id,"config":config})?;
    assert_eq!(ack["config"]["max_suggestions_per_run"], 3);
    Ok(())
}

#[test]
fn inv_v415_sec7_01_to_07_numeric_skills_and_unborn_guards() -> Test {
    let mut f = Fixture::start(None, 0)?;
    let repo = f.home.path().join("repo");
    let sid = f.session(false)?;
    let sc = f.scope.scope_id();
    let worktrees = query!(&mut f.client,{"op":"list_worktrees","workspace_scope_id":sc})?;
    let wt = &worktrees["worktrees"][0]["worktree_id"];
    for err in [
        cmd!(&mut f.client,{"op":"create_git_branch","session_id":sid,"workspace_scope_id":sc,"branch_name":"other","checkout":false}),
        cmd!(&mut f.client,{"op":"switch_worktree_branch","worktree_id":wt,"branch_name":"other"}),
    ] {
        let message = err.err().ok_or("unborn operation succeeded")?.to_string();
        assert!(message.contains("ValidationFailed"), "{message}");
    }
    for key in ["user.name", "user.email"] {
        git(&repo, &["config", "--unset", key])?;
    }
    git(&repo, &["config", "core.hooksPath", "/dev/null"])?;
    let hook = repo.join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 1\n")?;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))?;
    for name in ["ray415", "sun415"] {
        let dir = repo.join(".hexagon/skills").join(name);
        fs::create_dir(&dir)?;
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Style\n---\ntext\n"),
        )?;
    }
    fs::write(repo.join("光谱.py"), "print(1)\n")?;
    git(&repo, &["add", ".hexagon/skills", "光谱.py"])?;
    let c = &mut f.client;
    let mut commit = |amend: bool| cmd!(c,{"op":"create_git_commit","workspace_scope_id":sc,"message":"初始化光谱练习415","amend":amend,"skip_hooks":false});
    assert!(
        commit(true)
            .err()
            .ok_or("amended")?
            .to_string()
            .contains("ValidationFailed")
    );
    commit(false)?;
    for line in [
        "++ b/.hexagon/skills/ray415/SKILL.md",
        "diff --git a/demo b/demo\nsk-live-abcdefghijklmnopqrstuvwxyz123456",
        "-----BEGIN PRIVATE KEY-----\nabcdef\n-----END PRIVATE KEY-----",
    ] {
        fs::write(repo.join("source"), line)?;
        git(&repo, &["add", "source"])?;
        assert!(
            commit(false)
                .err()
                .ok_or("sensitive commit")?
                .to_string()
                .contains("SecretRedactionBlocked")
        );
    }
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"])?.trim(), "1");
    Ok(())
}
