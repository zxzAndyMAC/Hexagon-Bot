#![forbid(unsafe_code)]
//! Native foreground routes over real UDS, app-server, ADE and ACP boundaries.
use hex_daemon::{
    auth::AppKey,
    transport::{Client, Request},
};
use hex_protocol::{
    CommandRequest as C, CommandResponse as A, QueryRequest as Q, QueryResponse as R, *,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn command(c: &mut Client, command: C) -> Test<A> {
    match c.ping(ClientFrame::Command {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        command,
    })? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        f => Err(format!("{f:?}").into()),
    }
}
fn query(c: &mut Client, query: Q) -> Test<R> {
    match c.ping(ClientFrame::Query {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        query,
    })? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        f => Err(format!("{f:?}").into()),
    }
}
const DRIVER: &str = r#"import json,sys,subprocess,pathlib,os
home=pathlib.Path.home()
mode=(home/'mode').read_text()
def emit(**d): print(json.dumps(dict(jsonrpc='2.0',**d)))
def delta(text): emit(method='item/agentMessage/delta',params=dict(threadId='leader',turnId='active',delta=text))
def assign():
    with subprocess.Popen([ade],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as peer:
        for i,owner in enumerate((home/'owners').read_text().splitlines()):
            args=dict(title='Job '+str(i),instruction='Review step '+str(i),owner_bot_id=owner,done_means='Show evidence',delegate=True)
            print(json.dumps(dict(jsonrpc='2.0',id=i+1,method='tools/call',params=dict(name='group_create_task',arguments=args))),file=peer.stdin,flush=True)
            result=json.loads(peer.stdout.readline())
            assert 'task_id' in str(result),result
            with (home/'tasks').open('a') as f: print(i,file=f)
        peer.stdin.close()
for row in sys.stdin:
 v=json.loads(row)
 m=v.get('method')
 p=v.get('params',{})
 if not m or 'id' not in v: continue
 out={}
 if m=='initialize':
    out=dict(protocolVersion=1,agentCapabilities=dict(loadSession=True))
 if m in ('thread/start','thread/resume'):
    config=p['config']
    ade=config['mcp_servers']['ade']['command']
    assert config['mcp_servers']['ade']['enabled'] and p['approvalsReviewer']=='user'
    assert p['sandbox']=='workspace-write' and p['approvalPolicy']=='untrusted'
    assert config['sandbox_workspace_write']==dict(writable_roots=[str((home/'repo').resolve())],network_access=False,exclude_tmpdir_env_var=True,exclude_slash_tmp=True)
    policy=dict(type='workspaceWrite',networkAccess=False,writableRoots=[],excludeTmpdirEnvVar=True,excludeSlashTmp=True)
    if mode=='sandbox': policy['networkAccess']=True
    if mode=='open':
        emit(id=v['id'],error=dict(code=-32001,message='service unavailable'))
        continue
    emit(method='mcpServer/startupStatus/updated',params=dict(name='ade',status='ready'))
    out=dict(thread=dict(id='leader'),approvalsReviewer='user',approvalPolicy='untrusted',sandbox=policy)
 if m=='turn/start':
    assert p['sandboxPolicy']==dict(type='workspaceWrite',networkAccess=False,writableRoots=[],excludeTmpdirEnvVar=True,excludeSlashTmp=True)
    assert p['approvalsReviewer']=='user' and p['approvalPolicy']=='untrusted'
    emit(id=v['id'],result=dict(turn=dict(id='active')))
    status='failed'
    if mode=='dispatch':
        if not (home/'tasks').exists(): assign(); delta('delegated')
        else: delta('team joined')
        status='completed'
    if mode=='history':
        delta('earlier evidence')
        status='completed'
    if mode=='partial': delta('already visible')
    if mode=='unknown': sys.exit(6)
    if mode=='denied':
        emit(id=91,method='item/fileChange/requestApproval',params=dict(threadId='leader',turnId='active',itemId='unknown'))
        assert json.loads(next(sys.stdin))['result']['decision']=='decline'
    if mode=='overflow':
        emit(method='error',params=dict(threadId='leader',turnId='active',willRetry=False,error=dict(codexErrorInfo='contextWindowExceeded')))
        continue
    if mode.startswith('sequence'):
        for i,event in enumerate(mode[8:]):
            if event=='d': delta('visible')
            if event=='t': emit(method='item/started',params=dict(threadId='leader',turnId='active',item=dict(id=str(i),type='commandExecution')))
            if event=='r': emit(method='error',params=dict(threadId='leader',turnId='active',willRetry=True))
    if mode=='tool': emit(method='item/started',params=dict(threadId='leader',turnId='active',item=dict(id='cmd',type='commandExecution')))
    emit(method='turn/completed',params=dict(threadId='other' if mode=='stale' else 'leader',turn=dict(id='active',status=status)))
    continue
 if m in ('session/new','session/load'):
    out=dict(sessionId='backup',modes=dict(currentModeId='default',availableModes=[dict(id=s) for s in ['plan','default','accept-edits','auto']]))
 if m=='session/prompt':
    with (home/'prompts').open('a') as f: print(row,file=f)
    emit(method='session/update',params=dict(sessionId='backup',update=dict(sessionUpdate='agent_message_chunk',content=dict(type='text',text='specialist evidence'))))
    out=dict(stopReason='end_turn')
 emit(id=v['id'],result=out)
"#;

#[test]
fn v43_lead_joins_four_specialists_and_native_failures_preserve_identity() -> Test {
    let temp = tempfile::tempdir_in("/private/tmp")?;
    let home = &temp.path().join("home");
    fs::create_dir(home)?;
    fs::set_permissions(home, fs::Permissions::from_mode(0o700))?;
    for dir in [
        ".local",
        ".local/bin",
        ".hexagon",
        ".hexagon/v2",
        ".codex",
        "repo",
    ] {
        fs::create_dir(home.join(dir))?;
        fs::set_permissions(home.join(dir), fs::Permissions::from_mode(0o700))?;
    }
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#,
    )?;
    fs::write(home.join("mock.py"), DRIVER)?;
    for (name, version) in [("codex", "codex-cli 0.177.4"), ("agy", "1.0.0")] {
        let bin = home.join(".local/bin").join(name);
        fs::write(
            &bin,
            format!(
                r#"#!/bin/sh
case "$1" in
--version) echo "{version}"; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo "Logged in using ChatGPT"; exit 0;;
models) echo default; exit 0;;
esac
exec /usr/bin/python3 -IBu "$HOME/mock.py" 2>>"$HOME/fixture-error"
"#
            ),
        )?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
        assert!(
            std::process::Command::new(bin)
                .env_clear()
                .arg("--version")
                .output()?
                .status
                .success()
        );
    }
    let run = home.join(".hexagon/v2/run");
    fs::create_dir(&run)?;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    let dir = run.clone();
    let services = hex_daemon::transport::HostServices::default().with_home_dir(home.to_owned());
    let server = thread::spawn(move || hex_daemon::transport::serve_host(&dir, [43; 32], services));
    let start = Instant::now();
    let mut c = loop {
        if let Ok(c) = Client::connect(&run.join("daemon.sock"), &AppKey::new([43; 32])) {
            break c;
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        thread::sleep(Duration::from_millis(25));
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Test {
        let (first, next) = loop {
            let R::BackendList { backends } = query(&mut c, Q::ListBackends { kind_filter: None })?
            else {
                return Err("engines".into());
            };
            let slot = |name: &str, model: &str| {
                backends
                    .iter()
                    .find(|b| b.display_name == name && b.capabilities.streaming)
                    .map(|b| FallbackSlot {
                        backend_id: b.backend_id.clone(),
                        model_id: model.into(),
                        effort: None,
                        permission_profile: None,
                        health: FallbackSlotHealth::Ready,
                    })
            };
            if let (Some(a), Some(b)) = (slot("codex", "gpt-5.4"), slot("agy", "default")) {
                break (a, b);
            }
            assert!(start.elapsed() < Duration::from_secs(25), "{backends:?}");
            thread::sleep(Duration::from_millis(50));
        };
        let A::WorkspaceBound { scope } = command(
            &mut c,
            C::BindWorkspacePath {
                raw_path: home.join("repo").display().to_string(),
            },
        )?
        else {
            return Err("scope".into());
        };
        let mut bots = vec![];
        for name in ["Lead", "Design", "Build", "Review", "Test"] {
            let slots = if bots.is_empty() {
                vec![first.clone(), next.clone()]
            } else {
                vec![next.clone()]
            };
            let A::FallbackChainSaved { chain } = command(
                &mut c,
                C::UpsertFallbackChain {
                    chain_id: None,
                    name: name.into(),
                    shared: true,
                    slots,
                },
            )?
            else {
                return Err("chain".into());
            };
            let A::BotSaved { bot } = command(
                &mut c,
                C::UpsertBot {
                    bot_id: None,
                    display_name: name.into(),
                    color_token: "teal".into(),
                    soul_markdown: format!("Identity {name}"),
                    fallback_chain_id: chain.chain_id,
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
        let lead = bots[0].clone();
        fs::write(
            home.join("owners"),
            bots[1..]
                .iter()
                .map(BotId::as_str)
                .collect::<Vec<_>>()
                .join("\n"),
        )?;
        let A::GroupSaved { group } = command(
            &mut c,
            C::UpsertGroup {
                group_id: None,
                display_name: "Team".into(),
                color_token: "indigo".into(),
                member_bot_ids: bots,
                policy: GroupPolicy {
                    routing_mode: GroupRoutingMode::LeadBot {
                        lead_bot_id: lead.clone(),
                    },
                    max_bot_hops: 2,
                },
            },
        )?
        else {
            return Err("group".into());
        };
        let group = SessionTarget::GroupChat {
            group_id: group.group_id,
        };
        let direct = SessionTarget::DirectBot {
            bot_id: lead.clone(),
        };
        // Every generated trace contains output or a tool, even when retry notices interleave.
        let mut seed = 0x4304_u32;
        let traces = (0..6)
            .map(|_| {
                let mut trace = String::from("sequence");
                for _ in 0..5 {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    trace.push(['d', 't', 'r'][(seed >> 16) as usize % 3]);
                }
                if !trace[8..].contains(['d', 't']) {
                    trace.push('t');
                }
                trace
            })
            .collect::<Vec<_>>();
        for (mode, target) in [
            ("failed", &direct),
            ("failed", &group),
            ("open", &direct),
            ("overflow", &direct),
            ("denied", &direct),
            ("unknown", &direct),
            ("sandbox", &direct),
            ("stale", &direct),
            ("partial", &direct),
            ("tool", &direct),
            ("dispatch", &group),
        ]
        .into_iter()
        .chain(traces.iter().map(|s| (s.as_str(), &direct)))
        {
            let A::SessionCreated { session } = command(
                &mut c,
                C::CreateSession {
                    target: target.clone(),
                    workspace: scope.clone(),
                    title: None,
                    is_instant: false,
                },
            )?
            else {
                return Err("session".into());
            };
            let sid = session.session_id;
            for action in ["history", mode] {
                if action == "history" && !matches!(mode, "failed" | "open") {
                    continue;
                }
                fs::write(home.join("mode"), action)?;
                fs::write(home.join("prompts"), "")?;
                command(
                    &mut c,
                    C::SendMessage {
                        retire_queued_item_id: None,
                        session_id: sid.clone(),
                        text: format!("Complete the {action} objective"),
                        attachments: vec![],
                        mentions: vec![],
                        override_backend_id: None,
                        override_model_id: None,
                        reply_to: None,
                        attachment_tokens: vec![],
                        reply_target: None,
                        diff_annotations: vec![],
                    },
                )?;
                let start = Instant::now();
                let entries = loop {
                    let R::SessionLoaded { snapshot } = query(
                        &mut c,
                        Q::LoadSession {
                            session_id: sid.clone(),
                            limit: Some(50),
                            since_seq: None,
                        },
                    )?
                    else {
                        return Err("snapshot".into());
                    };
                    let joined=snapshot.entries.iter().any(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{text,..} if text=="team joined"));
                    if !snapshot.summary.is_running && (action != "dispatch" || joined) {
                        break snapshot.entries;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(25),
                        "{action} {:?} {:?}",
                        snapshot.entries,
                        fs::read_to_string(home.join("fixture-error"))
                    );
                    thread::sleep(Duration::from_millis(25));
                };
                let errors = fs::read_to_string(home.join("fixture-error"))?;
                assert!(errors.is_empty(), "{action} {errors}");
                let prompts = fs::read_to_string(home.join("prompts"))?;
                let replies = |s: &str| {
                    entries.iter().filter(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{text,..} if text==s)).count()
                };
                let trace = entries.iter().find_map(|e| match &e.kind {
                    TimelineEntryKind::SwitchoverNotice { trace } => Some(trace),
                    _ => None,
                });
                match action {
                    "history" => assert_eq!(
                        replies("earlier evidence"),
                        1,
                        "{entries:?} {:?}",
                        fs::read_to_string(home.join("fixture-error"))
                    ),
                    "dispatch" => {
                        assert_eq!(replies("specialist evidence"), 4);
                        assert_eq!(replies("team joined"), 1);
                    }
                    "failed" | "open" => {
                        let t = trace.ok_or_else(|| format!("missing notice {entries:?}"))?;
                        assert_eq!(
                            (
                                &t.bot_id,
                                t.from_attempt_epoch.get(),
                                t.to_attempt_epoch.get()
                            ),
                            (&lead, 0, 1)
                        );
                        assert_eq!(t.from_backend_id, first.backend_id);
                        assert_eq!(t.to_backend_id.as_ref(), Some(&next.backend_id));
                        assert!(
                            t.handoff_used && t.synced_through_seq.is_some_and(|seq| seq.get() > 0)
                        );
                        assert_eq!(replies("specialist evidence"), 1, "{entries:?}");
                        assert!(
                            prompts.contains("earlier evidence")
                                && prompts.contains("Identity Lead"),
                            "{prompts}"
                        );
                    }
                    _ => assert!(
                        prompts.is_empty() && trace.is_none(),
                        "{action} {entries:?}"
                    ),
                }
            }
        }
        Ok(())
    }));
    c.request(&Request::Shutdown)?;
    server.join().map_err(|_| "host")??;
    result.unwrap_or_else(|e| std::panic::resume_unwind(e))
}
