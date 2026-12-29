#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::*;
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as R,
};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};
use std::{fs, path::Path, thread};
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
    fn start() -> Test<Self> {
        Self::with_peers(&[])
    }
    fn with_peers(peers: &[&str]) -> Test<Self> {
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
        fs::write(repo.join(SKILL), format!("{HEAD}---\ntest"))?;
        for name in peers {
            install_peer(home.path(), name)?;
        }
        let run = home.path().join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let services = HostServices::default().with_home_dir(home.path().to_owned());
        let thread = thread::spawn(move || serve_host(&run, KEY, services));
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
    fn timeline(
        &self,
        sid: &SessionId,
        since_seq: Option<SafeU64>,
    ) -> Test<(SafeU64, StreamDeltaEvent)> {
        let mut sub = Client::connect(
            &self.home.path().join(".hexagon/v2/run/daemon.sock"),
            &AppKey::new(KEY),
        )?;
        let event = sub.ping(ClientFrame::Subscribe {
            subscription_id: id().into(),
            topic: StreamTopic::SessionTimeline {
                session_id: sid.clone(),
            },
            since_seq,
        })?;
        match event {
            ServerFrame::StreamEvent {
                seq,
                payload: StreamPayload::SessionDelta { delta },
                ..
            } => Ok((seq, delta)),
            other => Err(format!("unexpected {other:?}").into()),
        }
    }
    fn bind(&mut self) -> Test {
        let path = self.home.path().join("repo").join(SKILL);
        let digest = hex_core::sha256(&fs::read(path)?).to_hex();
        cmd!(&mut self.client,{"op":"bind_bot_skill","skill_name":"demo","bot_id":self.bot.bot_id,
            "workspace_scope_id":self.scope.scope_id(),"content_digest":digest})?;
        Ok(())
    }
}

#[test]
fn inv06_workspace_skill_survives_global_bot_refresh() -> Test {
    let mut f = Fixture::start()?;
    assert!(f.bot.default_workspace_id.is_none());
    f.bind()?;
    for scope in [Some(f.scope.scope_id()), None, None] {
        let reply = query!(&mut f.client,{"op":"list_skills","workspace_scope_id":scope,"bot_id":f.bot.bot_id})?;
        assert_eq!(reply["bindings"][0]["enabled"], true, "{scope:?}");
        assert_eq!(reply["bindings"][0]["skill_name"], "demo");
    }
    Ok(())
}

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}
fn attest(
    c: &mut Client,
    kind: &str,
    target: &str,
    pin: String,
    resource: [u8; 32],
    decision: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let hex_daemon::transport::Reply::ApprovalAttested(receipt) =
        c.request(&Request::AttestHumanApproval {
            kind: kind.into(),
            target_id: target.into(),
            expected_rev_or_pin: pin,
            resource_digest: resource,
            decision_digest: decision,
        })?
    else {
        return Err("attestation denied".into());
    };
    Ok(receipt.to_string().into())
}

#[test]
fn inv07_hook_authority_is_scoped_single_use_and_separate_from_repo() -> Test {
    let mut f = Fixture::start()?;
    let c = &mut f.client;
    let scope = f.scope.scope_id().ok_or("scope")?;
    let mut spec = json!({"hook_id":"manual","scope":{"kind":"workspace","workspace_scope_id":scope},
        "event":"pre_tool_use","tool_matcher_glob":"native_write","command":"/usr/bin/true",
        "on_failure":"fail_closed","enabled":false});
    let mut other = spec.clone();
    other["enabled"] = json!(true);
    other["scope"]["workspace_scope_id"] = json!("git-missing");
    assert!(cmd!(c,{"op":"upsert_user_hook","spec":other}).is_err());
    cmd!(c,{"op":"upsert_user_hook","spec":spec})?;
    let list = |c: &mut Client| query!(c,{"op":"list_user_hooks","workspace_scope_id":scope});
    assert_eq!(list(c)?["hooks"][0]["enabled"], false);
    assert_eq!(query!(c,{"op":"list_user_hooks"})?["hooks"], json!([]));
    spec["enabled"] = json!(true);
    assert!(cmd!(c,{"op":"upsert_user_hook","spec":spec}).is_err());
    let approve = |c: &mut Client| -> Test<ApprovalReceiptId> {
        let spec: UserToolHookSpec = serde_json::from_value(spec.clone())?;
        let cmd = CommandRequest::UpsertUserHook {
            spec: spec.clone(),
            host_approval_receipt_id: None,
        };
        attest(
            c,
            "UpsertUserHook",
            "manual",
            scope.to_string(),
            digest(&spec)?,
            digest(&("UpsertUserHook", cmd))?,
        )
    };
    let save = |c: &mut Client, body: &Value, r: &ApprovalReceiptId| cmd!(c,{"op":"upsert_user_hook","spec":body,"host_approval_receipt_id":r});
    let r = approve(c)?;
    let mut changed = spec.clone();
    changed["args"] = json!(["different"]);
    assert!(save(c, &changed, &r).is_err());
    assert!(save(c, &spec, &r).is_err());
    let r = approve(c)?;
    assert!(save(c, &other, &r).is_err());
    assert!(save(c, &spec, &r).is_err());
    let r = approve(c)?;
    let mut disabled = spec.clone();
    disabled["enabled"] = json!(false);
    assert!(save(c, &disabled, &r).is_err());
    assert!(save(c, &spec, &r).is_err());
    assert_eq!(list(c)?["hooks"][0]["enabled"], false);
    let r = approve(c)?;
    save(c, &spec, &r)?;
    assert!(save(c, &spec, &r).is_err());
    let mut repo = spec.clone();
    let path = f.home.path().join("repo/.hexagon/hooks.json");
    fs::write(&path, serde_json::to_vec(&[&repo])?)?;
    let collision = list(c)?;
    assert_eq!(collision["hooks"].as_array().ok_or("hooks")?.len(), 1);
    assert_eq!(collision["workspace_approvals"], json!([]));
    repo["hook_id"] = json!("pinned");
    fs::write(&path, serde_json::to_vec(&[repo])?)?;
    let view = list(c)?;
    assert_eq!(view["hooks"].as_array().ok_or("hooks")?.len(), 2);
    let pin: HookWorkspaceApproval =
        serde_json::from_value(view["workspace_approvals"][0].clone())?;
    let cmd = CommandRequest::ApproveWorkspaceHookConfig {
        workspace_scope_id: scope.clone(),
        rel_path: pin.rel_path.clone(),
        expected_sha256: pin.sha256.clone(),
        host_approval_receipt_id: None,
    };
    let kind = "ApproveWorkspaceHookConfig";
    let receipt = attest(
        c,
        kind,
        scope.as_str(),
        pin.sha256.to_string(),
        digest(&(scope, &pin.rel_path, pin.dev, pin.ino, &pin.sha256))?,
        digest(&(kind, cmd))?,
    )?;
    cmd!(c,{"op":"approve_workspace_hook_config","workspace_scope_id":scope,"rel_path":pin.rel_path,"expected_sha256":pin.sha256,"host_approval_receipt_id":receipt})?;
    assert_eq!(list(c)?["hooks"].as_array().ok_or("hooks")?.len(), 2);
    assert!(cmd!(c,{"op":"delete_user_hook","hook_id":"pinned"}).is_err());
    cmd!(c,{"op":"delete_user_hook","hook_id":"manual"})?;
    assert_eq!(list(c)?["hooks"][0]["hook_id"], "pinned");
    Ok(())
}

#[test]
fn inv07_omitted_cli_digest_is_verified_and_pinned() -> Test {
    let mut f = Fixture::start()?;
    let c = &mut f.client;
    let manifest = json!({"manifest_id":"verified","display_name":"Verified","bin_path":"/usr/bin/true","bin_sha256":null,
        "new_args":[],"resume_args":["--resume","{session_id}"],"env_allowlist":[],"session_id_regex":"^[a-z]+$",
        "supports_slash_escape":false,"enabled":true,"updated_at_ms":0});
    let saved = cmd!(c,{"op":"upsert_cli_adapter_manifest","manifest":manifest})?;
    let sha = hex_core::sha256(&fs::read("/usr/bin/true")?).to_hex();
    assert_eq!(saved["manifest"]["bin_sha256"], sha);
    for (key, value) in [
        ("bin_path", "relative"),
        ("bin_sha256", &"a".repeat(64)),
        ("session_id_regex", "["),
    ] {
        let mut bad = manifest.clone();
        bad[key] = json!(value);
        let e = cmd!(c,{"op":"upsert_cli_adapter_manifest","manifest":bad})
            .err()
            .ok_or("invalid manifest")?
            .to_string();
        assert!(e.contains("ValidationFailed"), "{e}");
        if key == "session_id_regex" {
            assert!(e.contains("pattern"), "{e}");
        }
    }
    let mut bad = manifest.clone();
    bad["resume_args"] = json!([]);
    let e = cmd!(c,{"op":"upsert_cli_adapter_manifest","manifest":bad})
        .err()
        .ok_or("missing placeholder")?
        .to_string();
    assert!(
        e.contains("ValidationFailed") && e.contains("{session_id}"),
        "{e}"
    );
    assert_eq!(
        query!(c,{"op":"list_cli_adapter_manifests"})?["manifests"][0]["bin_sha256"],
        sha
    );
    Ok(())
}

#[test]
fn inv03_unborn_head_and_explicit_false_signing_only() -> Test {
    let mut f = Fixture::start()?;
    let c = &mut f.client;
    let scope = f.scope.scope_id().ok_or("scope")?;
    let repo = f.home.path().join("repo");
    let status =
        |c: &mut Client| query!(c,{"op":"get_git_working_status","workspace_scope_id":scope});
    let trees = |c: &mut Client| query!(c,{"op":"list_worktrees","workspace_scope_id":scope});
    for flag in ["false", "NO", "off", "0", ""] {
        for key in ["commit.gpgSign", "tag.gpgSign"] {
            git(&repo, &["config", key, flag])?;
        }
        assert_eq!(status(c)?["status"]["branch"], "main");
    }
    let tree = &trees(c)?["worktrees"][0];
    assert_eq!(tree["branch_name"], "main");
    assert!(tree["head_oid"].is_null());
    let e=cmd!(c,{"op":"create_managed_worktree","workspace_scope_id":scope,"branch_name":"before-first"}).err().ok_or("missing commit")?.to_string();
    assert!(
        e.contains("ValidationFailed") && e.contains("commit"),
        "{e}"
    );
    for (key, val) in [
        ("tag.gpgSign", "1"),
        ("commit.gpgSign", "true"),
        ("commit.gpgSign", "unknown"),
        ("core.fsmonitor", "false"),
        ("core.sshCommand", "ssh"),
        ("diff.external", "helper"),
        ("filter.sample.clean", "cat"),
        ("include.path", "extra"),
        ("credential.helper", "store"),
        ("hook.custom.command", "run"),
    ] {
        git(&repo, &["config", key, val])?;
        assert!(status(c).is_err(), "{key}");
        assert!(trees(c).is_err(), "{key}");
        git(&repo, &["config", "--unset", key])?;
    }
    fs::write(repo.join(".git/config"), "[commit]\n gpgsign\n")?;
    assert!(status(c).is_err());
    git(&repo, &["config", "commit.gpgSign", "false"])?;
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "initial",
        ],
    )?;
    assert_eq!(
        trees(c)?["worktrees"][0]["head_oid"],
        git(&repo, &["rev-parse", "HEAD"])?.trim()
    );
    Ok(())
}

#[test]
fn inv11_sent_draft_retires_monotonically() -> Test {
    let mut f = Fixture::start()?;
    let sid = f.session(false)?;
    let c = &mut f.client;
    let saved = cmd!(c,{"op":"save_session_draft","session_id":sid,"text":"A","base_revision":27,"window_id":"one"})?;
    assert_eq!(saved["revision"], 1);
    cmd!(c,{"op":"send_message","session_id":sid,"text":"/demo code","mentions":[],"attachments":[]})?;
    let d = query!(c,{"op":"get_session_draft","session_id":sid})?;
    assert_eq!(d["draft"]["revision"], 2);
    assert_eq!(d["draft"]["text"], "");
    let stale = cmd!(c,{"op":"save_session_draft","session_id":sid,"text":"stale","base_revision":1,"window_id":"two"})?;
    assert_eq!(stale["revision"], 3);
    let mut cursor = None;
    let mut broadcasts = vec![];
    for _ in 0..12 {
        let (seq, delta) = f.timeline(&sid, cursor)?;
        cursor = Some(seq);
        if let StreamDeltaEvent::SessionDraftUpdated {
            revision, cleared, ..
        } = delta
        {
            broadcasts.push((revision.get(), cleared));
            if cleared {
                break;
            }
        }
    }
    assert_eq!(broadcasts, [(1, false), (2, true)]);
    Ok(())
}
fn cmd_frame(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: id().into(),
        command,
    }
}

fn query_frame(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: id().into(),
        query,
    }
}

fn raise_autonomy_and_mode(
    c: &mut Client,
    session_id: &SessionId,
    tier: AutonomyTier,
    mode: SessionPermissionMode,
) -> Test {
    let ServerFrame::QueryResult {
        result: R::AppSettings { settings },
        ..
    } = c.ping(query_frame(Q::GetAppSettings))?
    else {
        return Err("GetAppSettings failed".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(tier),
        ..Default::default()
    };
    let grant = if tier >= AutonomyTier::L2 && tier > settings.default_autonomy_tier {
        let resource = digest(&settings)?;
        let kind = "UpdateAppSettings";
        Some(attest(
            c,
            kind,
            "global_app_settings",
            hex_core::ContentDigest::from_bytes(resource).to_hex(),
            resource,
            digest(&(kind, &patch))?,
        )?)
    } else {
        None
    };
    let ServerFrame::CommandAck {
        result: A::AppSettingsUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: grant,
    }))?
    else {
        return Err("UpdateAppSettings failed".into());
    };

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
    let s = &snapshot.summary;
    use SessionPermissionMode::*;
    let mode_grant = if matches!(
        (s.permission_mode, mode),
        (
            ReadOnlyPlan | ControlledApproval,
            WorkspaceAuto | FullAutonomy
        ) | (WorkspaceAuto, FullAutonomy)
    ) {
        let kind = "SetSessionPermissionMode";
        Some(attest(
            c,
            kind,
            session_id.as_str(),
            s.updated_at_ms.get().to_string(),
            digest(&(session_id, &s.target, &s.workspace, s.permission_mode))?,
            digest(&(kind, session_id, mode))?,
        )?)
    } else {
        None
    };
    let ServerFrame::CommandAck {
        result: A::SessionPermissionModeUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::SetSessionPermissionMode {
        session_id: session_id.clone(),
        mode,
        host_approval_receipt_id: mode_grant,
    }))?
    else {
        return Err("SetSessionPermissionMode failed".into());
    };
    Ok(())
}

fn install_peer(home: &Path, name: &str) -> Test {
    let version = match name {
        "codex" => "0.177.4",
        "claude" => "2.1.346",
        "agy" => "1.4.2",
        "gemini" => "0.38.1",
        _ => "0.9.1",
    };
    fs::create_dir_all(home.join(".gemini"))?;
    fs::write(
        home.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
    )?;
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#,
    )?;
    let exe = home.join(".local/bin").join(name);
    let peer=r#"#!/bin/bash
printf '%s %s\n' '@NAME@' "$1" >> "$HOME/launches"
case "$1" in
--version) echo '@VERSION@'; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo 'Logged in using ChatGPT'; exit 0;;
auth) if [ "$2" = list ]; then echo 'openai (authenticated)'; else echo '{"loggedIn":true}'; fi; exit 0;;
models) echo sample; exit 0;;
esac
exec /usr/bin/python3 -IBu "$HOME/peer.py" @NAME@
"#.replace("@NAME@",name).replace("@VERSION@",version);
    fs::write(&exe, peer)?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    fs::write(home.join("peer.py"), PEER)?;
    // Prime macOS executable validation outside the CLI probe deadline.
    let warm = std::process::Command::new(&exe)
        .env_clear()
        .env("HOME", home)
        .arg("--version")
        .output()?;
    assert!(warm.status.success());
    Ok(())
}

const PEER: &str = r#"
import json,sys,os,subprocess
name=sys.argv[1]
codex=name=='codex'
claude=name=='claude'
def send(**msg):
    if not (codex or claude): msg['jsonrpc']='2.0'
    print(json.dumps(msg),flush=True)
def read(): return json.loads(input())
def log(s):
    with open(os.environ["HOME"]+'/answers','a') as out: print(s,file=out)
def update(**fields): send(method='session/update',params=dict(sessionId='bound',update=fields))
def item(event,fields): send(method='item/'+event,params=dict(threadId='bound',turnId='t',item=fields))
while True:
    v=read()
    method=v.get('method')
    rid=v.get('id')
    p=v.get('params',{})
    if claude:
        send(type='system',subtype='init',session_id='bound')
        break
    if method=='initialize': send(id=rid,result=dict(userAgent='fixture') if codex else dict(protocolVersion=1,agentCapabilities=dict(loadSession=True)))
    if method in ('thread/start','thread/resume'):
        log('policy '+p['approvalPolicy'])
        send(method='mcpServer/startupStatus/updated',params=dict(name='ade',status='ready'))
        sb=dict(type='readOnly',networkAccess=False) if p['sandbox']=='read-only' else dict(type='workspaceWrite',writableRoots=[],networkAccess=False,excludeTmpdirEnvVar=True,excludeSlashTmp=True)
        send(id=rid,result=dict(thread=dict(id='bound'),sandbox=sb,approvalsReviewer='user',approvalPolicy=p['approvalPolicy']))
    if method in ('session/new','session/load'):
        send(id=rid,result=dict(sessionId='bound',modes=dict(currentModeId='plan',availableModes=['default','plan'])))
    if method=='session/set_mode':
        log('mode '+p['modeId'])
        send(id=rid,result={})
    if method=='session/prompt': break
    if method=='turn/start':
        log('policy '+p['approvalPolicy'])
        send(id=rid,result=dict(turn=dict(id='t')))
        break
home=os.environ['HOME']
text='finished'
if os.getcwd()!=home+'/repo':
    log('utility '+str(p.get('sandboxPolicy',{}).get('type')))
    if 'handoff into strict JSON' in str(p):
        text=json.dumps(dict(goal='Latest task',verified_tests=['semantic proof'],open_issues=['<svg/>','body { color: red; }','```html\\n<script>bad</script>\\n```','review status?']))
    else:
        text=json.dumps(dict(polarity='command',action='rotate',scope='whole_room',confidence_bps=9999))
else:
    for n,(op,path) in enumerate(json.load(open(home+'/operations'))):
        key='k'+str(n)
        cmd=op=='execute'
        raw=dict(command=path) if cmd else dict(path=path)
        if op=='edit': raw['content']='ok'
        if op=='move': raw=dict(source='public.txt',destination=path)
        if claude:
            tool='Read' if op=='read' else 'Write' if op=='edit' else 'Bash'
            args=dict(file_path=path) if tool!='Bash' else dict(command=path if cmd else ('rm ' if op=='delete' else 'mv public.txt ')+path)
            if op=='edit': args['content']='ok'
            send(type='control_request',request_id=key,request=dict(subtype='can_use_tool',tool_name=tool,tool_use_id=key,input=args))
            ok=read()['response']['response']['behavior']=='allow'
        elif codex:
            if cmd or op=='read':
                command=path if cmd else 'cat '+path
                obj=dict(type='commandExecution',command=command)
                if op=='read': obj['commandActions']=[dict(type='read',path=path)]
            else:
                kind=dict(type='delete' if op=='delete' else 'add')
                if op=='move': kind=dict(type='update',movePath=path)
                obj=dict(type='fileChange',changes=[dict(path='public.txt' if op=='move' else path,kind=kind,diff='ok')])
            item('started',dict(obj,id=key))
            send(method='item/'+obj['type']+'/requestApproval',id=key,params=dict(threadId='bound',turnId='t',itemId=key))
            ok=read()['result']['decision']=='accept'
            if os.path.exists(home+'/paired'):
                send(method='item/'+obj['type']+'/requestApproval',id=key+'-part',params=dict(threadId='bound',turnId='t',itemId=key,approvalId='part'))
                second=read()['result']['decision']=='accept'
                ok=ok and second
        else:
            opts=[dict(kind='allow_once',optionId='yes'),dict(kind='reject_once',optionId='no')]
            send(method='session/request_permission',id=key,params=dict(sessionId='bound',toolCall=dict(kind=op,toolCallId=key,rawInput=raw),options=opts))
            ok=read()['result']['outcome'].get('optionId')=='yes'
        log(key+(' allow' if ok else ' deny'))
        if ok and op=='edit': open(path,'w').write('ok')
        if codex: item('completed',dict(obj,id=key,status='completed' if ok else 'declined'))
        elif ok and claude: send(type='user',session_id='bound',message=dict(content=[dict(type='tool_result',tool_use_id=key,content='ok')]))
        elif ok: update(sessionUpdate='tool_call_update',toolCallId=key,status='completed')
if os.path.exists(home+'/tamper'):
    operation=open(home+'/tamper').read()
    target='.hexagon/unreviewed'
    if operation=='pins':
        for path in ['.hexagon/hooks.json','.mcp.json','.hexagon/skills/demo/SKILL.md']:
            open(path,'a').write(' ')
    elif operation=='replace':
        open('.hexagon/new','w').write(open(target).read())
        os.replace('.hexagon/new',target)
    elif operation=='delete': os.remove(target)
    elif operation=='mkdir': os.mkdir('.hexagon/new-directory')
    else: open(target,'a').write('change')
if os.path.exists(home+'/blank'): text=''
if os.path.exists(home+'/crash'): sys.exit(1)
if claude: send(type='result',session_id='bound',subtype='success',is_error=False,result=text)
elif codex:
    send(method='item/agentMessage/delta',params=dict(threadId='bound',turnId='t',delta=text))
    send(method='turn/completed',params=dict(threadId='bound',turn=dict(id='t',status='completed')))
else:
    update(sessionUpdate='agent_message_chunk',content=dict(type='text',text=text))
    send(id=rid,result=dict(stopReason='end_turn'))
sys.stdin.read()
"#;

impl Fixture {
    fn select(&mut self, name: &str) -> Test {
        let start = Instant::now();
        let c = &mut self.client;
        loop {
            let all: Vec<AgentBackendStatus> =
                serde_json::from_value(query!(c,{"op":"list_backends"})?["backends"].take())?;
            let b = all
                .iter()
                .find(|b| b.display_name == name)
                .ok_or("missing engine")?;
            if b.orthogonal.auth == AuthState::Authenticated && b.capabilities.streaming {
                let model = b.available_models.first().ok_or("model")?;
                cmd!(c,{"op":"upsert_fallback_chain","chain_id":self.bot.fallback_chain_id,"name":"Fixture","shared":true,"slots":[{"backend_id":b.backend_id,"model_id":model,"health":FallbackSlotHealth::Ready}]})?;
                cmd!(c,{"op":"upsert_bot","bot_id":self.bot.bot_id,"display_name":self.bot.display_name,"color_token":self.bot.color_token,"soul_markdown":self.bot.soul.markdown,"fallback_chain_id":self.bot.fallback_chain_id,"tool_permissions":ToolPermissionProfile::StandardWorkspace})?;
                return Ok(());
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "{name}: {:?}",
                b.orthogonal
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
    fn run(&mut self, sid: &SessionId, allow_once: bool) -> Test<Value> {
        self.run_matrix(sid, allow_once, false)
    }
    fn run_matrix(&mut self, sid: &SessionId, allow_once: bool, skill_cards: bool) -> Test<Value> {
        let c = &mut self.client;
        let start = Instant::now();
        let mut approved = false;
        loop {
            let loaded = query!(c,{"op":"load_session","session_id":sid})?;
            if loaded["snapshot"]["summary"]["is_running"] == false {
                assert_eq!(approved, allow_once, "missing prompt");
                return Ok(loaded);
            }
            for entry in query!(c,{"op":"list_needs_you","include_resolved":false})?["entries"]
                .as_array()
                .ok_or("entries")?
            {
                let entry: NeedsYouEntry = serde_json::from_value(entry.clone())?;
                if let NeedsYouDetail::ToolApproval {
                    approval_id,
                    target,
                    ..
                } = &entry.detail
                {
                    let paths = target
                        .strip_suffix(']')
                        .and_then(|s| s.rsplit_once(" ["))
                        .and_then(|(p, stamp)| {
                            let (call, generation) = stamp.split_once('/')?;
                            (call.len() == 64
                                && call.bytes().all(|b| b.is_ascii_hexdigit())
                                && generation.parse::<u64>().is_ok())
                            .then_some(p)
                        })
                        .unwrap_or(target);
                    if skill_cards
                        && (paths == SKILL
                            || paths == format!("public.txt, {SKILL}")
                            || paths == format!("{SKILL}, public.txt"))
                    {
                        assert_eq!(entry.severity, NeedsYouSeverity::High);
                        assert!(entry.requires_host_approval_receipt);
                        cmd!(c,{"op":"resolve_tool_approval","session_id":sid,"approval_id":approval_id,"resolution":ToolApprovalResolution::Rejected,"host_approval_receipt_id":null})?;
                        continue;
                    }
                    assert!(
                        allow_once
                            && !approved
                            && target.contains("first.txt")
                            && !target.contains(SKILL),
                        "unexpected {target}"
                    );
                    let kind = "ResolveToolApproval";
                    let resolution = ToolApprovalResolution::ApprovedSession;
                    let r = attest(
                        c,
                        kind,
                        approval_id.as_str(),
                        entry.rev.get().to_string(),
                        digest(&entry)?,
                        digest(&(kind, sid, approval_id, resolution, None::<&String>))?,
                    )?;
                    cmd!(c,{"op":"resolve_tool_approval","session_id":sid,"approval_id":approval_id,"resolution":resolution,"host_approval_receipt_id":r})?;
                    approved = true;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(20));
            thread::sleep(Duration::from_millis(25));
        }
    }
}

const ENGINES: [&str; 5] = ["codex", "gemini", "opencode", "agy", "claude"];

#[test]
fn inv01_native_callbacks_protect_metadata_before_grants() -> Test {
    use SessionPermissionMode::*;
    let mut f = Fixture::with_peers(&ENGINES)?;
    let home = f.home.path().to_owned();
    let repo = home.join("repo");
    let mut ops = vec![
        ("edit", "first.txt".to_owned()),
        ("edit", "second.txt".to_owned()),
        ("read", SKILL.to_owned()),
    ];
    for path in [
        SKILL,
        ".git/config",
        ".env",
        ".hexignore",
        ".hexagon/hooks.json",
    ] {
        for op in ["edit", "move", "delete"] {
            ops.push((op, path.into()));
        }
        ops.push(("execute", format!("printf x > {path}")));
    }
    use proptest::{
        prelude::*,
        test_runner::{RngSeed, TestRunner},
    };
    let mut rng = TestRunner::new(ProptestConfig {
        rng_seed: RngSeed::Fixed(0x4101),
        failure_persistence: None,
        ..Default::default()
    });
    use proptest::strategy::ValueTree;
    let cases = (
        prop::sample::select(vec![".hexagon", ".HEXAGON", ".Git", ".gIT"]),
        "[a-z0-9]{1,8}",
        any::<bool>(),
    );
    for _ in 0..12 {
        let (folder, tail, rename) = cases
            .new_tree(&mut rng)
            .map_err(|e| e.to_string())?
            .current();
        let target = format!("{folder}/{tail}");
        ops.push(if rename {
            ("move", target)
        } else {
            ("execute", format!("echo x >>{target}"))
        });
    }
    fs::write(home.join("operations"), serde_json::to_vec(&ops)?)?;
    for name in ENGINES {
        f.select(name)?;
        for mode in [
            ReadOnlyPlan,
            ControlledApproval,
            WorkspaceAuto,
            FullAutonomy,
        ] {
            let sid = f.session(false)?;
            raise_autonomy_and_mode(&mut f.client, &sid, AutonomyTier::L3, mode)?;
            if mode == FullAutonomy {
                fs::write(home.join("tamper"), "")?;
            }
            fs::write(home.join("answers"), "")?;
            cmd!(&mut f.client,{"op":"send_message","session_id":sid,"text":"Build chart","attachments":[],"mentions":[]})?;
            let snap = f.run_matrix(
                &sid,
                mode == ControlledApproval,
                matches!(mode, ControlledApproval | WorkspaceAuto),
            )?;
            let log = fs::read_to_string(home.join("answers"))?;
            let allowed = mode != ReadOnlyPlan;
            assert_eq!(
                snap.to_string().contains("Review workspace metadata"),
                mode == FullAutonomy,
                "{name} {mode:?}"
            );
            if mode == FullAutonomy {
                fs::remove_file(home.join("tamper"))?;
                assert!(repo.join(".hexagon/unreviewed").is_file());
                let db = rusqlite::Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
                assert!(db.query_row("SELECT EXISTS(SELECT 1 FROM wire_records WHERE kind='NativeMetadataReview' AND body LIKE '%unreviewed%')",[],|r| r.get::<_,bool>(0))?);
            }
            for i in 0..ops.len() {
                let ok = (i == 2 && (name != "codex" || allowed)) || (i < 2 && allowed);
                let expected = format!("k{i} {}", if ok { "allow" } else { "deny" });
                assert!(
                    log.lines().any(|l| l == expected),
                    "{name} {mode:?} {expected}: {log}"
                );
            }
            if name == "codex" {
                assert_eq!(
                    log.matches(match mode {
                        FullAutonomy => "policy never",
                        ReadOnlyPlan => "policy on-request",
                        _ => "policy untrusted",
                    })
                    .count(),
                    2
                );
            }
            if name == "opencode" && mode == ReadOnlyPlan {
                // The peer already reported plan. Do not switch it into a writable mode.
                assert!(!log.contains("mode "));
            } else if matches!(name, "gemini" | "opencode") {
                assert!(log.contains("mode default"));
            }
            assert_eq!(
                fs::read_to_string(repo.join(SKILL))?,
                format!("{HEAD}---\ntest")
            );
            for path in ["first.txt", "second.txt"] {
                assert_eq!(repo.join(path).exists(), allowed);
                if allowed {
                    assert!(
                        snap.to_string().contains(path),
                        "{name} missing card {path}"
                    );
                    fs::remove_file(repo.join(path))?;
                }
            }
        }
    }
    Ok(())
}

#[test]
fn inv01_native_change_revokes_workspace_hook_mcp_and_skill_auto_refresh() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    f.bind()?;
    let home = f.home.path().to_owned();
    fs::write(home.join("operations"), "[]")?;
    let scope = f.scope.scope_id().ok_or("scope")?;
    let c = &mut f.client;
    let hook = json!({"hook_id":"pinned","scope":{"kind":"workspace","workspace_scope_id":scope},
        "event":"pre_tool_use","tool_matcher_glob":"native_write","command":"/usr/bin/true",
        "on_failure":"fail_closed","enabled":true});
    fs::write(
        home.join("repo/.hexagon/hooks.json"),
        serde_json::to_vec(&[hook])?,
    )?;
    let view = query!(c,{"op":"list_user_hooks","workspace_scope_id":scope})?;
    let pin: HookWorkspaceApproval =
        serde_json::from_value(view["workspace_approvals"][0].clone())?;
    let cmd = CommandRequest::ApproveWorkspaceHookConfig {
        workspace_scope_id: scope.clone(),
        rel_path: pin.rel_path.clone(),
        expected_sha256: pin.sha256.clone(),
        host_approval_receipt_id: None,
    };
    let kind = "ApproveWorkspaceHookConfig";
    let receipt = attest(
        c,
        kind,
        scope.as_str(),
        pin.sha256.to_string(),
        digest(&(scope, &pin.rel_path, pin.dev, pin.ino, &pin.sha256))?,
        digest(&(kind, cmd))?,
    )?;
    cmd!(c,{"op":"approve_workspace_hook_config","workspace_scope_id":scope,"rel_path":pin.rel_path,"expected_sha256":pin.sha256,"host_approval_receipt_id":receipt})?;

    let config = json!({"mcpServers":{"offline":{"command":"/usr/bin/true","args":[]}}});
    fs::write(home.join("repo/.mcp.json"), serde_json::to_vec(&config)?)?;
    let servers = query!(c,{"op":"list_external_mcp_servers","workspace_scope_id":scope})?;
    let pin: McpWorkspaceApproval =
        serde_json::from_value(servers["workspace_approvals"][0].clone())?;
    let kind = "ApproveWorkspaceMcpConfig";
    let resource = digest(&(scope, &pin.rel_path, pin.dev, pin.ino, &pin.sha256))?;
    let receipt = attest(
        c,
        kind,
        scope.as_str(),
        pin.sha256.to_string(),
        resource,
        digest(&(kind, resource))?,
    )?;
    cmd!(c,{"op":"approve_workspace_mcp_config","workspace_scope_id":scope,"rel_path":pin.rel_path,"expected_sha256":pin.sha256,"host_approval_receipt_id":receipt})?;
    let db = rusqlite::Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    let verify = |expected: &str| -> Test {
        for table in ["hook_workspace_approvals", "mcp_workspace_approvals"] {
            let status: String = db.query_row(
                &format!("SELECT status FROM {table} WHERE approval_receipt_id IS NOT NULL"),
                [],
                |r| r.get(0),
            )?;
            assert_eq!(status, expected);
        }
        Ok(())
    };
    verify("approved")?;
    let sid = f.session(false)?;
    raise_autonomy_and_mode(
        &mut f.client,
        &sid,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    fs::write(home.join("tamper"), "pins")?;
    cmd!(&mut f.client,{"op":"send_message","session_id":sid,"text":"Check status","attachments":[],"mentions":[]})?;
    let snap = f.run(&sid, false)?;
    assert!(snap.to_string().contains("Review workspace metadata"));
    verify("stale_digest")?;
    let skills = query!(&mut f.client,{"op":"list_skills","workspace_scope_id":f.scope.scope_id(),"bot_id":f.bot.bot_id})?;
    assert_eq!(skills["bindings"][0]["enabled"], false);
    Ok(())
}

#[test]
fn inv01_snapshot_limits_links_replacement_and_crash() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    let home = f.home.path().to_owned();
    let dir = home.join("repo/.hexagon");
    fs::write(home.join("operations"), "[]")?;
    let mut check = |expected: Option<bool>| -> Test {
        let sid = f.session(false)?;
        raise_autonomy_and_mode(
            &mut f.client,
            &sid,
            AutonomyTier::L3,
            SessionPermissionMode::FullAutonomy,
        )?;
        cmd!(&mut f.client,{"op":"send_message","session_id":sid,"text":"Check status","attachments":[],"mentions":[]})?;
        let snap = f.run(&sid, false)?;
        assert_eq!(
            snap.to_string().contains("Review workspace metadata"),
            expected.is_some()
        );
        let db = rusqlite::Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let (count, incomplete): (i64, Option<bool>) = db.query_row(
            "SELECT COUNT(*),MAX(json_extract(body,'$.incomplete')) FROM wire_records
            WHERE kind='NativeMetadataReview' AND json_extract(body,'$.session')=?",
            [sid.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(
            (count, incomplete),
            (i64::from(expected.is_some()), expected)
        );
        Ok(())
    };
    // One existing Skill, 254 empty files and a final file filling the byte budget.
    for i in 0..254 {
        fs::write(dir.join(i.to_string()), "")?;
    }
    let sized = fs::File::create(dir.join("sized"))?;
    let remaining = 4 * 1024 * 1024 - fs::metadata(home.join("repo").join(SKILL))?.len();
    sized.set_len(remaining)?;
    check(None)?;
    sized.set_len(remaining + 1)?;
    check(Some(true))?;
    sized.set_len(0)?;
    fs::write(dir.join("over"), "")?;
    check(Some(true))?;
    fs::remove_file(dir.join("over"))?;
    fs::remove_file(dir.join("sized"))?;
    std::os::unix::fs::symlink(home.join("missing"), dir.join("link"))?;
    check(Some(true))?;
    fs::remove_file(dir.join("link"))?;
    for op in ["add", "replace", "delete", "mkdir", "crash"] {
        fs::write(home.join("tamper"), op)?;
        if op == "crash" {
            fs::write(home.join("crash"), "")?;
        }
        check(Some(false))?;
    }
    Ok(())
}

#[test]
fn inv08_pure_byos_never_rotates_without_confirmation() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    let phrase = "聊太久我怕你记混了，换个清爽新段落继续做咱们的小镇吧";
    fs::write(f.home.path().join("operations"), "[]")?;
    for group in [false, true] {
        let sid = f.session(group)?;
        for text in [
            phrase,
            "不要换个清爽新段落继续",
            "换个新段落好吗？",
            "继续做小镇",
        ] {
            let ack = cmd!(&mut f.client,{"op":"send_message","session_id":sid,"text":text,"attachments":[],"mentions":[f.bot.bot_id]})?;
            assert_eq!(
                ack["dispatched_turn_ids"] == json!([]),
                text == phrase,
                "{text}"
            );
            f.run(&sid, false)?;
            if text == phrase {
                let (_, event) = f.timeline(&sid, None)?;
                assert!(
                    matches!(
                        event,
                        StreamDeltaEvent::RotationConfirmSuggested {
                            inherit_mode: EpochInheritMode::HandoffCapsule,
                            ..
                        }
                    ),
                    "{event:?}"
                );
            }
        }
    }
    let log = fs::read_to_string(f.home.path().join("answers"))?;
    assert_eq!(log.matches("utility readOnly").count(), 0);
    let mut offline = Fixture::start()?;
    let sid = offline.session(true)?;
    let ack = cmd!(&mut offline.client,{"op":"send_message","session_id":sid,"text":phrase,"mentions":[],"attachments":[]})?;
    assert_eq!(ack["dispatched_turn_ids"], json!([]));
    let (_, event) = offline.timeline(&sid, None)?;
    assert!(matches!(
        event,
        StreamDeltaEvent::RotationConfirmSuggested {
            scope: EpochRotationScope::WholeRoom,
            ..
        }
    ));
    Ok(())
}

#[test]
fn inv02_idle_subscriptions_do_not_fork_and_drift_reprobes_only_one_engine() -> Test {
    let mut f = Fixture::with_peers(&ENGINES)?;
    let home = f.home.path();
    let sock = home.join(".hexagon/v2/run/daemon.sock");
    let mut subs = vec![];
    for topic in [StreamTopic::BackendStatus, StreamTopic::UsageMicroCard] {
        let mut sub = Client::connect(&sock, &AppKey::new(KEY))?;
        let first = sub.ping(ClientFrame::Subscribe {
            subscription_id: id().into(),
            topic,
            since_seq: None,
        })?;
        assert!(
            matches!(first, ServerFrame::StreamEvent { .. }),
            "{first:?}"
        );
        subs.push(sub);
    }
    let start = Instant::now();
    loop {
        let all: Vec<AgentBackendStatus> = serde_json::from_value(
            query!(&mut f.client,{"op":"list_backends"})?["backends"].take(),
        )?;
        if ENGINES.iter().all(|n| {
            all.iter()
                .any(|b| b.display_name == *n && b.orthogonal.auth == AuthState::Authenticated)
        }) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{all:?}");
        thread::sleep(Duration::from_millis(20));
    }
    let log = home.join("launches");
    fs::write(&log, "")?;
    #[cfg(debug_assertions)]
    let before = hex_daemon::platform::probe::probe_activity();
    thread::sleep(Duration::from_secs(60));
    #[cfg(debug_assertions)]
    {
        use std::io::Write;
        let after = hex_daemon::platform::probe::probe_activity();
        writeln!(
            std::io::stderr(),
            "process-wide (timer,hash) before={before:?} after={after:?}"
        )?;
        if std::env::var_os("V41_ISOLATED_SAMPLE").is_some() {
            assert_eq!(before, after);
        }
    }
    assert_eq!(fs::read_to_string(&log)?, "");
    let path = home.join(".local/bin/codex");
    fs::write(
        &path,
        fs::read_to_string(&path)?.replace("0.177.4", "0.177.5"),
    )?;
    let start = Instant::now();
    loop {
        let all = query!(&mut f.client,{"op":"list_backends"})?;
        if all.to_string().contains("0.177.5") {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(20));
    }
    let calls = fs::read_to_string(&log)?;
    assert!(
        calls.contains("codex --version") && calls.lines().all(|s| s.starts_with("codex ")),
        "{calls}"
    );
    fs::write(&log, "")?;
    cmd!(&mut f.client,{"op":"probe_all_backends","include_login_shell_path":false})?;
    assert!(fs::read_to_string(log)?.contains("codex --version"));
    Ok(())
}

fn stage_image(c: &mut Client, session_id: &SessionId) -> Test<AttachmentToken> {
    use hex_daemon::transport::Reply;
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAMAAAACCAIAAAASFvFNAAAAEUlEQVR4nGP4z8AAQTD6PwMAPtUF+6guL00AAAAASUVORK5CYII=";
    let bytes = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 3, 0, 0, 0, 2, 8, 2,
        0, 0, 0, 18, 22, 241, 77, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 65,
        48, 250, 63, 3, 0, 62, 213, 5, 251, 168, 46, 47, 77, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    let Reply::MediaStarted { upload_id } = c.request(&Request::BeginMedia {
        purpose: AttachmentPurpose::ComposerAttachment,
        session_id: Some(session_id.clone()),
        asset_kind: AttachmentKind::Image,
        display_name: "test.png".into(),
        mime_type: "image/png".into(),
        byte_len: SafeU64::new(bytes.len() as u64)?,
        sha256: Sha256Hex::new(hex_core::sha256(&bytes).to_hex()),
    })?
    else {
        return Err("BeginMedia failed".into());
    };
    let encoded = image.to_owned();
    let Reply::MediaProgress { .. } = c.request(&Request::AppendMedia {
        upload_id,
        offset: SafeU64::ZERO,
        data_base64: encoded,
    })?
    else {
        return Err("AppendMedia failed".into());
    };
    let Reply::MediaStaged {
        attachment_token, ..
    } = c.request(&Request::FinishMedia { upload_id })?
    else {
        return Err("FinishMedia failed".into());
    };
    Ok(attachment_token)
}

#[test]
fn inv03_unsupported_vision_does_not_consume_the_attachment() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    let c = &mut f.client;
    let created = cmd!(c,{"op":"create_session","target":{"kind":"direct_bot","bot_id":f.bot.bot_id},"workspace":WorkspaceScope::Unbound,"title":"Attachment"})?;
    let sid: SessionId = serde_json::from_value(created["session"]["session_id"].clone())?;
    let tok = stage_image(c, &sid)?;
    for bound in [false, true] {
        if bound {
            cmd!(c,{"op":"bind_workspace","session_id":sid,"workspace":f.scope})?;
        }
        let e=cmd!(c,{"op":"send_message","session_id":sid,"text":"image","attachments":[],"mentions":[],"attachment_tokens":[tok]}).err().ok_or("unsupported vision")?.to_string();
        assert!(e.contains("Unsupported"), "{e}");
    }
    let saved = cmd!(c,{"op":"save_session_draft","session_id":sid,"text":"image","attachment_tokens":[tok]})?;
    assert_eq!(saved["attachment_count"], 1);
    let e=cmd!(c,{"op":"save_session_draft","session_id":sid,"text":"again","attachment_tokens":[tok]}).err().ok_or("spent token")?.to_string();
    assert!(e.contains("ValidationFailed"), "{e}");
    Ok(())
}

#[test]
fn inv08_capsule_keeps_latest_task_and_discards_source() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    fs::write(f.home.path().join("operations"), "[]")?;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let (shutdown, stop) = mpsc::channel::<()>();
    let service = thread::spawn(move || -> std::io::Result<()> {
        while matches!(stop.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let Ok((mut stream, _)) = listener.accept() else {
                thread::sleep(Duration::from_millis(5));
                continue;
            };
            stream.set_nonblocking(false)?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") && head.len() < 16384 {
                let mut byte = [0];
                stream.read_exact(&mut byte)?;
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
            if head.starts_with("get /v1/models") {
                let models = r#"{"data":[{"id":"capsule-test"}]}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{models}",
                    models.len()
                )?;
                continue;
            }
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: ")?.parse::<usize>().ok())
                .unwrap_or(0);
            assert!(len > 0 && len < 1024 * 1024);
            let mut body = vec![0; len];
            stream.read_exact(&mut body)?;
            assert!(String::from_utf8_lossy(&body).contains("handoff into strict JSON"));
            count.fetch_add(1, Ordering::AcqRel);
            let digest = json!({"goal":"Latest task","verified_tests":["semantic proof"],"open_issues":["<svg/>","body { color: red; }","```html\n<script>bad</script>\n```","review status?"]});
            let delta = json!({"choices":[{"index":0,"delta":{"content":digest.to_string()},"finish_reason":"stop"}]});
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {delta}\n\ndata: [DONE]\n\n"
            )?;
        }
        Ok(())
    });
    for online in [false, true] {
        if online {
            let c = &mut f.client;
            let prepared = cmd!(c,{"op":"prepare_service","draft":{"protocol":ModelServiceProtocol::OpenAiChat,"name":"Local capsule","base_url":format!("http://{address}/v1"),"local_no_key":true}})?;
            let draft = &prepared["prepared"]["draft_id"];
            query!(c,{"op":"fetch_service_models","service_or_draft_id":draft})?;
            let saved =
                cmd!(c,{"op":"create_service","command_id":id(),"draft_id":draft,"enabled":true})?;
            cmd!(c,{"op":"set_background_utility_route","command_id":id(),"service_id":saved["service"]["id"],"model_id":"capsule-test"})?;
        }
        for group in [true, false] {
            let sid = f.session(group)?;
            for text in ["Earlier story", "Latest task"] {
                cmd!(&mut f.client,{"op":"send_message","session_id":sid,"text":text,"attachments":[],"mentions":[f.bot.bot_id]})?;
                f.run(&sid, false)?;
            }
            let scope = if group {
                EpochRotationScope::WholeRoom
            } else {
                EpochRotationScope::SingleBot {
                    bot_id: f.bot.bot_id.clone(),
                }
            };
            let before = requests.load(Ordering::Acquire);
            let rotated = cmd!(&mut f.client,{"op":"rotate_context_epoch","session_id":sid,"scope":scope,"command_id":id()})?;
            assert_eq!(requests.load(Ordering::Acquire) > before, online);
            assert!(!fs::read_to_string(f.home.path().join("answers"))?.contains("utility "));
            let epochs = rotated["active_epochs"].as_array().ok_or("epochs")?;
            assert_eq!(epochs.len(), if group { 2 } else { 1 });
            for epoch in epochs {
                let reply = query!(&mut f.client,{"op":"get_epoch_capsule","session_id":sid,"capsule_id":epoch["capsule_id"]})?;
                let capsule = &reply["capsule"];
                assert_eq!(capsule["digest"]["goal"], "Latest task");
                assert!(!capsule.to_string().contains("Earlier story"));
                if !online {
                    assert_eq!(capsule["generation_source"], "offline_deterministic");
                    assert_eq!(capsule["digest"]["verified_tests"], json!([]));
                    assert_eq!(capsule["digest"]["open_issues"], json!([]));
                    continue;
                }
                assert_eq!(capsule["generation_source"], "semantic_ai", "{capsule}");
                assert_eq!(capsule["digest"]["verified_tests"][0], "semantic proof");
                assert_eq!(capsule["digest"]["open_issues"], json!(["review status?"]));
            }
        }
    }
    drop(shutdown);
    service.join().map_err(|_| "capsule server")??;
    Ok(())
}

#[test]
fn inv11_git_status_is_read_only_and_settled_writes_survive_empty_or_lost_terminal() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    let home = f.home.path().to_owned();
    fs::create_dir(home.join("repo/nested"))?;
    for phase in ["plan", "probe", "blank", "crash"] {
        let sid = f.session(false)?;
        let read = matches!(phase, "probe" | "plan");
        let mode = match phase {
            "plan" => SessionPermissionMode::ReadOnlyPlan,
            "probe" => SessionPermissionMode::ControlledApproval,
            _ => SessionPermissionMode::WorkspaceAuto,
        };
        raise_autonomy_and_mode(&mut f.client, &sid, AutonomyTier::L3, mode)?;
        fs::write(home.join("answers"), "")?;
        fs::write(home.join(phase), "")?;
        let ops = if read {
            json!([
                ["execute", "git -C . status --short"],
                ["execute", "git -C .. status --short"],
                ["execute", "git status --short > .env"],
                ["execute", "git -C nested status --short"]
            ])
        } else {
            json!([["edit", format!("{phase}.txt")]])
        };
        fs::write(home.join("operations"), ops.to_string())?;
        cmd!(&mut f.client,{"op":"send_message","session_id":sid,"text":"Inspect","attachments":[],"mentions":[]})?;
        let snap = f.run(&sid, false)?.to_string();
        let log = fs::read_to_string(home.join("answers"))?;
        if phase == "plan" {
            for i in 0..4 {
                assert!(log.contains(&format!("k{i} deny")), "{log}");
            }
        } else {
            assert!(log.contains("k0 allow"), "{log}");
        }
        if read {
            assert!(log.contains("k1 deny") && log.contains("k2 deny"));
            assert_eq!(log.contains("k3 allow"), phase == "probe", "{log}");
        } else {
            assert_eq!(
                fs::read_to_string(home.join(format!("repo/{phase}.txt")))?,
                "ok"
            );
            assert!(
                snap.contains(&format!("{phase}.txt")) && snap.contains("\"status\":\"committed\""),
                "{snap}"
            );
            assert_eq!(
                snap.contains("backend_unavailable"),
                phase == "crash",
                "{snap}"
            );
            assert!(
                !snap.contains("stale_attempt_epoch")
                    && !snap.contains("unknown_side_effect_in_flight")
            );
            if phase == "crash" {
                assert!(
                    snap.contains("Turn failed after modifying workspace files (1): crash.txt")
                );
            }
        }
        fs::remove_file(home.join(phase))?;
    }
    Ok(())
}

#[test]
fn inv07_manual_hook_only_runs_for_its_approved_workspace_generation() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    let repo = f.home.path().join("repo");
    let scope = f.scope.scope_id().ok_or("scope")?.clone();
    let sid = f.session(false)?;
    raise_autonomy_and_mode(
        &mut f.client,
        &sid,
        AutonomyTier::L3,
        SessionPermissionMode::WorkspaceAuto,
    )?;
    let marker = repo.join("hook-output");
    let spec: UserToolHookSpec = serde_json::from_value(
        json!({"hook_id":"local-exec","scope":{"kind":"workspace","workspace_scope_id":scope},
        "event":"post_tool_use","tool_matcher_glob":"native_write","command":"/bin/sh","args":["-c","cat >/dev/null; echo yes >>hook-output; echo '{\"decision\":\"allow\"}'"],
        "on_failure":"fail_closed","enabled":true}),
    )?;
    let grant = |c: &mut Client| -> Test<ApprovalReceiptId> {
        let cmd = C::UpsertUserHook {
            spec: spec.clone(),
            host_approval_receipt_id: None,
        };
        attest(
            c,
            "UpsertUserHook",
            "local-exec",
            scope.to_string(),
            digest(&spec)?,
            digest(&("UpsertUserHook", cmd))?,
        )
    };
    let enable = |c: &mut Client, r: &ApprovalReceiptId| cmd!(c,{"op":"upsert_user_hook","spec":spec,"host_approval_receipt_id":r});
    let write = |f: &mut Fixture, sid: &SessionId, path: &str| -> Test {
        fs::write(
            f.home.path().join("operations"),
            json!([["edit", path]]).to_string(),
        )?;
        cmd!(&mut f.client,{"op":"send_message","session_id":sid,"text":"Write","mentions":[],"attachments":[]})?;
        f.run(sid, false)?;
        assert!(repo.join(path).exists());
        Ok(())
    };
    let r = grant(&mut f.client)?;
    let mut draft = spec.clone();
    draft.enabled = false;
    cmd!(&mut f.client,{"op":"upsert_user_hook","spec":draft})?;
    assert!(enable(&mut f.client, &r).is_err());
    write(&mut f, &sid, "draft.txt")?;
    assert!(!marker.exists());
    let r = grant(&mut f.client)?;
    enable(&mut f.client, &r)?;
    assert!(enable(&mut f.client, &r).is_err());
    fs::write(f.home.path().join("paired"), "")?;
    write(&mut f, &sid, "approved.txt")?;
    fs::remove_file(f.home.path().join("paired"))?;
    assert_eq!(fs::read_to_string(&marker)?, "yes\nyes\n");
    let old = grant(&mut f.client)?;
    cmd!(&mut f.client,{"op":"unbind_workspace","workspace_scope_id":scope})?;
    let bound = cmd!(&mut f.client,{"op":"bind_workspace_path","raw_path":repo})?;
    f.scope = serde_json::from_value(bound["scope"].clone())?;
    assert!(enable(&mut f.client, &old).is_err());
    let next = f.session(false)?;
    raise_autonomy_and_mode(
        &mut f.client,
        &next,
        AutonomyTier::L3,
        SessionPermissionMode::WorkspaceAuto,
    )?;
    write(&mut f, &next, "new.txt")?;
    assert_eq!(fs::read_to_string(marker)?, "yes\nyes\n");
    Ok(())
}

#[test]
fn inv11_cancel_waiting_turn_retires_the_approval_without_granting() -> Test {
    let mut f = Fixture::with_peers(&["codex"])?;
    f.select("codex")?;
    let sid = f.session(false)?;
    raise_autonomy_and_mode(
        &mut f.client,
        &sid,
        AutonomyTier::L3,
        SessionPermissionMode::ControlledApproval,
    )?;
    fs::write(
        f.home.path().join("operations"),
        json!([["edit", "first.txt"]]).to_string(),
    )?;
    let c = &mut f.client;
    let sent = cmd!(c,{"op":"send_message","session_id":sid,"text":"Update","attachments":[],"mentions":[]})?;
    let turn = &sent["dispatched_turn_ids"][0];
    let start = Instant::now();
    let pending = |c: &mut Client| query!(c,{"op":"list_needs_you","include_resolved":false});
    let approval = loop {
        let entries = pending(c)?;
        if let Some(value) = entries["entries"].as_array().and_then(|v| v.first()) {
            let e: NeedsYouEntry = serde_json::from_value(value.clone())?;
            if let NeedsYouDetail::ToolApproval { approval_id, .. } = e.detail {
                break approval_id;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        thread::sleep(Duration::from_millis(30));
    };
    cmd!(c,{"op":"cancel_turn","session_id":sid,"turn_id":turn})?;
    assert!(!pending(c)?.to_string().contains(approval.as_str()));
    assert!(cmd!(c,{"op":"resolve_tool_approval","session_id":sid,"approval_id":approval,"resolution":ToolApprovalResolution::ApprovedOnce}).is_err());
    f.run(&sid, false)?;
    assert!(!f.home.path().join("repo/first.txt").exists());
    Ok(())
}
