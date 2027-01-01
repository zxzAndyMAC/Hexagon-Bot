#![forbid(unsafe_code)]
//! Native foreground routes over real UDS, app-server, ADE and ACP boundaries.
use hex_daemon::{
    auth::AppKey,
    transport::{Client, Reply, Request},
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

fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}
fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}
const DRIVER: &str = r#"import json,sys,subprocess,pathlib,os,time,select
home=pathlib.Path.home()
mode=(home/'mode').read_text()
def emit(**d): print(json.dumps(dict(jsonrpc='2.0',**d)))
def permit(name,args,kind='other',want='yes',key=None):
 key=key or name
 meta=dict(antigravity=dict(autoReview=dict(mode='auto',decision='allow',trigger=dict(type='edit',detail='file'))))
 tc=dict(toolCallId=key,kind=kind,sessionUpdate='tool_call',name=name,args=args,rawInput=args,_meta=meta)
 opts=[dict(kind=k+'_once',optionId=i) for k,i in [('allow','yes'),('reject','no')]]
 emit(id=key,method='session/request_permission',params=dict(sessionId='agy',toolCall=tc,options=opts,_meta=meta))
 assert json.loads(next(sys.stdin))['result']['outcome']['optionId']==want
serial=100
def native(name,args,ok=True):
 global serial
 serial+=1
 key=str(serial)
 item=dict(id=key)
 files=args.get('files',[args])
 if name=='run_shell':
    item.update(type='commandExecution',command=args['command'],cwd=os.getcwd())
 else:
    item.update(type='fileChange',changes=[dict(path=f['rel_path'],kind=dict(type='add' if f['op']=='create' else 'update'),diff=f.get('content','after')) for f in files])
 emit(method='item/started',params=dict(ctx,item=item))
 emit(id=serial,method='item/'+item['type']+'/requestApproval',params=dict(ctx,itemId=key))
 reply=json.loads(next(sys.stdin))
 assert reply['id']==serial and reply['result']==dict(decision='accept' if ok else 'decline'),(args,reply)
 if ok:
    if name=='run_shell':
        assert args['command'] in ['printf hello > approved','printf reused > approved2']
        item['exitCode']=subprocess.run(['/bin/sh','-c',args['command']],check=True).returncode
    else:
        for f in files:
            path=pathlib.Path(f['rel_path'])
            path.parent.mkdir(parents=True,exist_ok=True)
            if f['op']=='modify':assert path.read_text()=='before\n'
            path.write_text(f.get('content','after\n'))
 item['status']='completed' if ok else 'declined'
 emit(method='item/completed',params=dict(ctx,item=item))
def call(name,args,ok=True):
 if acp and name.startswith('group_'): permit('mcp__ade__'+name,args)
 def line(**d):return json.dumps(dict(jsonrpc='2.0',**d))+'\n'
 data=line(method='notifications/initialized')+line(id=12,method='tools/call',params=dict(name=name,arguments=args))
 r=json.loads(subprocess.check_output([ade],input=data,text=True,timeout=10))
 assert r['id']==12 and ('error' not in r)==ok,(name,r)
 if ok:return r['result']['content'][0]['text']
for row in sys.stdin:
 v=json.loads(row); m=v.get('method'); p=v.get('params',{}); out={}
 if 'id' not in v:continue
 if m=='initialize':out=dict(protocolVersion=1,agentCapabilities=dict(loadSession=True))
 if m in ('session/new','session/load'):
    if mode=='hot-read':assert m=='session/new' and '--sandbox' in sys.argv
    acp=True; ade=p['mcpServers'][0]['command']
    out=dict(sessionId='agy',modes=dict(currentModeId='default'))
 if m in ('thread/start','thread/resume'):
    if mode=='pre-switch':
        acp=False
        assert m=='thread/start' and p['sandbox']=='read-only' and p['approvalPolicy']=='on-request'
        emit(id=v['id'],result=dict(thread=dict(id='lead'),approvalPolicy=p['approvalPolicy'],approvalsReviewer='user',sandbox=dict(type='readOnly',networkAccess=False)))
        emit(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='lead',status='ready'))
        continue
    acp=False; server=p['config']['mcp_servers']['ade']; ade=server['command']
    assert server['default_tools_approval_mode']=='approve' and server['enabled'] and p['approvalsReviewer']=='user'
    assert p['sandbox']=='workspace-write' and p['approvalPolicy']=='untrusted'
    assert p['config']['sandbox_workspace_write']==dict(writable_roots=[os.getcwd()],network_access=False,exclude_tmpdir_env_var=True,exclude_slash_tmp=True)
    assert server['tool_timeout_sec']==1800
    if mode=='team-long' and not (home/mode).exists():assert m=='thread/start'
    if m=='thread/start':assert 'linked_roots' in p['developerInstructions']
    else:assert 'developerInstructions' not in p
    out=dict(thread=dict(id='lead'),approvalPolicy='untrusted',approvalsReviewer='auto_review' if mode=='reviewer' else 'user',sandbox=dict(type='workspaceWrite',networkAccess=False,writableRoots=[],excludeTmpdirEnvVar=True,excludeSlashTmp=True))
    emit(id=v['id'],result=out)
    if mode!='timeout':emit(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='lead',status='ready'))
    continue
 if m in ('turn/start','session/prompt'):
    text='done'
    if not acp:
        expected=dict(type='readOnly',networkAccess=False) if mode=='pre-switch' else dict(type='workspaceWrite',networkAccess=False,writableRoots=[],excludeTmpdirEnvVar=True,excludeSlashTmp=True)
        assert p['approvalsReviewer']=='user' and p['sandboxPolicy']==expected
        assert p['approvalPolicy']==('on-request' if mode=='pre-switch' else 'untrusted')
        if mode=='ade-race':
            emit(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='lead',status='failed',error='private-marker'))
        emit(id=v['id'],result=dict(turn=dict(id='active')))
        ctx=dict(threadId='lead',turnId='active')
        if mode in ('reviewer','timeout'): (home/'unexpected').touch()
        if mode in ('ade-failed','ade-status','other-server'):
            server='other' if mode=='other-server' else 'ade'
            if mode=='ade-failed': pathlib.Path('before-failure').write_text('committed')
            if mode!='ade-status':
                item=dict(id='rpc',type='mcpToolCall',server=server,tool='group_create_task',status='failed',error=dict(message='private-marker'))
                emit(method='item/completed',params=dict(ctx,item=item))
            if mode!='ade-failed':
                emit(method='mcpServer/startupStatus/updated',params=dict(name=server,threadId='lead',status='failed',error='private-marker'))
            emit(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='stale',status='failed'))
            emit(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='lead',status='ready'))
            emit(method='item/completed',params=dict(ctx,turnId='old',item=dict(id='old',type='mcpToolCall',server='ade',status='failed')))
        if mode=='progress':
            for i in range(4):
                emit(method='error',params=dict(ctx,willRetry=True,error=dict(codexErrorInfo=None)))
                emit(method='item/agentMessage/delta',params=dict(ctx,delta='progress '))
            time.sleep(15.2)
            emit(method='error',params=dict(ctx,willRetry=False,error=dict(codexErrorInfo=None)))
        if mode=='quota':
            emit(method='error',params=dict(ctx,willRetry=True,error=dict(codexErrorInfo='rateLimitExceeded')))
            continue
        if mode=='retry':
            for t in ['hookPrompt','contextCompaction','enteredReviewMode','exitedReviewMode']:emit(method='item/started',params=dict(ctx,item=dict(type=t)))
            for i in range(4):emit(method='error',params=dict(threadId='lead',turnId=None,willRetry=True))
            continue
        if mode=='crash':
            pathlib.Path('changed.txt').write_text('proof')
            emit(method='item/agentMessage/delta',params=dict(ctx,delta='partial evidence'))
            emit(method='error',params=dict(ctx,willRetry=False))
            continue
        if mode=='patch':
            req=json.dumps(dict(jsonrpc='2.0',method='tools/list',id=4))+chr(10)
            tools=json.loads(subprocess.check_output([ade],input=req,text=True))['result']['tools']
            for tool in tools:
                assert len(tool['annotations'])==4
                if tool['name']=='ask_question':
                    assert tool['annotations']==dict(readOnlyHint=True,idempotentHint=False,destructiveHint=False,openWorldHint=False)
                if tool['name'] in ('apply_patch','run_shell'):
                    assert not tool['annotations']['readOnlyHint']
            names={t['name'] for t in tools}
            assert not {'apply_patch','run_shell','hex_proc_start','mcp_invoke','tool_search'} & names
            emit(method='mcpServer/elicitation/request',id=70,params=dict(ctx,serverName='other',mode='form',message='Continue?',environmentId='local',_meta=dict(codex_approval_kind='mcp_tool_call',tool_name='apply_patch'),requestedSchema=dict(type='object',properties={},required=[],**{'$schema':'https://json-schema.org/draft/2020-12/schema'})))
            assert 'error' in json.loads(next(sys.stdin))
            for n,a in [('apply_patch',dict(op='create',rel_path=x,content='x')) for x in ['.env','.hexagon/hooks.json','link','broken','alias/file','../escape']]+[('run_shell',dict(command='cat .env'))]:
                native(n,a,False)
            batch=[dict(op='create',rel_path='batch'+str(i),content='data') for i in range(9)]
            native('apply_patch',dict(files=batch),False)
            assert all(not pathlib.Path(f['rel_path']).exists() for f in batch)
            for x in ['denied','once','grant','reuse']:
                files=[dict(op='create',rel_path=x,content='data')]
                if x=='once':files+=[dict(op='modify',rel_path='old',hunks=[dict(old_lines=['before'],new_lines=['after'])])]
                native('apply_patch',dict(files=files),x!='denied')
            skill='.hexagon/skills/v45/SKILL.md'
            native('apply_patch',dict(files=[dict(op='create',rel_path=skill,content='ok'),dict(op='create',rel_path='.git/config',content='bad')]),False)
            assert not pathlib.Path(skill).exists()
            native('apply_patch',dict(op='create',rel_path=skill,content='ok'),False)
            assert not pathlib.Path(skill).exists()
            native('apply_patch',dict(op='create',rel_path=skill,content='ok'))
            assert pathlib.Path(skill).read_text()=='ok'
            native('apply_patch',dict(files=batch[:8]+[dict(op='create',rel_path='.hexagon/private',content='bad')]),False)
            assert all(not pathlib.Path(f['rel_path']).exists() for f in batch)
            native('apply_patch',dict(files=[dict(op='create',rel_path='reuse-batch'+str(i),content='data') for i in range(9)]))
            native('run_shell',dict(command='echo hello > shell'),False)
            native('run_shell',dict(command='printf hello > approved'))
            native('run_shell',dict(command='printf reused > approved2'))
            native('run_shell',dict(command='rm -r approved'),False)
            for path in ['.env','link','broken','alias/file','.hexagon/config']:
                native('run_shell',dict(command='echo nope > '+path),False)
            native('apply_patch',dict(rel_path='.env',op='create',content='bad'),False)
    if acp and mode=='hot-read':
        permit('mcp__ade__ask_question',dict(questions=[dict(question_id='q',header='test',prompt='test',options=[dict(option_id='a',label='A'),dict(option_id='b',label='B')])]),key='ask:1')
        permit('write_to_file',dict(targetFile='unauthorized',codeContent='bad'),'edit','no','edit:blocked')
    if acp and mode in ('auto','controlled'):
        permit('write_to_file',dict(targetFile=mode,codeContent='data',TargetLintErrorIds=[],Classification='code',Importance=1),'edit')
        pathlib.Path(mode).write_text('data')
        assert '--sandbox' not in sys.argv
        emit(method='session/update',params=dict(sessionId='agy',update=dict(sessionUpdate='tool_call_update',toolCallId='write_to_file',status='completed')))
        if mode=='auto':
            permit('run_command',dict(CommandLine="python3 -c 'print(1)'"),'execute','no','policy')
            permit('run_command',dict(unexpected=True),'execute','no','schema')
            for idx,x in enumerate(['.git/config','.env','.hexagon/hooks.json']):
                permit('write_to_file',dict(targetFile=x,codeContent='bad'),'edit','no','deny'+str(idx))
            for idx,prefix in enumerate(['./','']):
                name='.hexagon/skills/山泉便签/SKILL.md'
                permit('write_to_file',dict(targetFile=prefix+name,codeContent='safe'),'edit','yes','cn'+str(idx))
                pathlib.Path(name).parent.mkdir(parents=True,exist_ok=True)
                pathlib.Path(name).write_text('safe')
                emit(method='session/update',params=dict(sessionId='agy',update=dict(sessionUpdate='tool_call_update',toolCallId='cn'+str(idx),status='completed')))
            skill='.hexagon/skills/auto/SKILL.md'
            permit('write_to_file',dict(targetFile=skill,codeContent='safe'),'edit','yes','skill')
            pathlib.Path(skill).parent.mkdir(parents=True,exist_ok=True)
            pathlib.Path(skill).write_text('safe')
            emit(method='session/update',params=dict(sessionId='agy',update=dict(sessionUpdate='tool_call_update',toolCallId='skill',status='completed')))
        if mode=='controlled':
            permit('run_command',dict(CommandLine="sed -i '' '/白石/s/白石/红石/' 路书.txt"),'execute',key='sed')
            emit(method='session/update',params=dict(sessionId='agy',update=dict(sessionUpdate='tool_call_update',toolCallId='sed',status='completed')))
            permit('run_command',dict(CommandLine='echo test > checked',Cwd=None,WaitMsBeforeAsync=None),'execute')
            emit(method='session/update',params=dict(sessionId='agy',update=dict(sessionUpdate='tool_call_update',toolCallId='run_command',status='completed',rawOutput=dict(exit_code=1,output='ghp_1234567890abcdefghijklmnop\nno permission'))))
    if mode.startswith('team') and not (home/mode).exists():
        assert acp==(mode=='team-agy')
        (home/mode).touch()
        if acp:
            permit('mcp__other__group_list_tasks',{},want='no')
            permit('mcp__ade__group_update_task',{},want='no')
        else:
            schema={'$schema':'https://json-schema.org/draft/2020-12/schema','type':'object','properties':{},'required':None}
            meta=dict(codex_approval_kind='mcp_tool_call',tool_name='group_create_task',tool_description='Create task',tool_params=dict(title='Review',delegate=False))
            form=dict(ctx,serverName='ade',environmentId='local',mode='form',message='Continue?'+'x'*600,requestedSchema=schema,_meta=meta)
            for i,override in enumerate([{},dict(serverName='other'),dict(mode='url'),dict(requestedSchema=dict(schema,properties=dict(x={}))),dict(_meta=dict(meta,tool_params=['ghp_1234567890abcdefghijklmnop'])),dict(threadId='wrong'),dict(message='x'*4097),dict(turnId='old'),dict(_meta=dict(meta,tool_name='bad name')),dict(_meta=dict(meta,tool_description='x'*65536))]):
                emit(method='mcpServer/elicitation/request',id=71+i,params=dict(form,**override))
                r=json.loads(next(sys.stdin))
                if i==1:assert r['error']['code']==-32601
                elif i:assert r['result']['action']=='decline'
                else:assert r['result']==dict(action='accept',content={})
        owner=(home/'owners').read_text().splitlines()[0]
        if mode=='team-long':
            # INV-D57-01/04. A single native bridge must span both idle periods.
            assert pathlib.Path(ade).name=='session-mcp'
            assert pathlib.Path(ade).read_text().endswith(' --ade-mcp-stdio\n')
            with subprocess.Popen([ade],stdin=subprocess.PIPE,stdout=subprocess.PIPE,text=True) as bridge:
                def rpc(i,name=None,**args):
                    req=dict(jsonrpc='2.0',id=i,method='tools/list' if not name else 'tools/call')
                    if name:req['params']=dict(name=name,arguments=args)
                    print(json.dumps(req),file=bridge.stdin,flush=True)
                    assert select.select([bridge.stdout],[],[],3)[0]
                    reply=json.loads(bridge.stdout.readline())
                    assert reply['id']==i and 'error' not in reply
                    result=reply['result']
                    if not name:return {t['name'] for t in result['tools']}
                    assert not result['isError']
                    return json.loads(result['content'][0]['text'])
                assert {'group_list_members','group_create_task','group_list_tasks'} <= rpc(1)
                time.sleep(6)
                assert len(rpc(2,'group_list_members'))==5
                task=rpc(3,'group_create_task',title='Review',delegate=True,owner_bot_id=owner,instruction='Review')
                assert task['delegated']
                (home/'wave').write_text(task['task_id'])
                (home/'wave').rename(home/'delegated')
                time.sleep(6)
                assert any(t['task_id']==task['task_id'] and t['owner_bot_id']==owner for t in rpc(4,'group_list_tasks'))
                files=[dict(op='create',rel_path='qa45/'+s+'游便签.md',content=s) for s in '春秋']
                native('apply_patch',dict(files=files))
                bridge.stdin.close()
                assert bridge.wait(timeout=2)==0
            (home/'listed').touch()
        else:
            task=json.loads(call('group_create_task',dict(title='Review',delegate=False)))
            call('group_delegate_bot',dict(task_id=task['task_id'],target_bot_id=owner,instruction='Review'))
    if acp:
        with (home/'prompts').open('a') as f:print(mode,file=f)
        emit(method='session/update',params=dict(sessionId='agy',update=dict(sessionUpdate='agent_message_chunk',content=dict(type='text',text='backup'))))
        out=dict(stopReason='end_turn')
    else:
        emit(method='item/agentMessage/delta',params=dict(ctx,delta=text))
        emit(method='turn/completed',params=dict(threadId='lead',turn=dict(id='active',status='completed')))
        continue
 emit(id=v['id'],result=out)
"#;
#[test]
fn inv_d57_bridge_fails_on_missing_reply() -> Test {
    use nix::poll::{PollFd, PollFlags, poll};
    use std::io::{BufRead, BufReader, Write};
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixListener;
    use std::process::{Command, Stdio};

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("socket");
    let listener = UnixListener::bind(&path)?;
    let mut bridge = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg("--ade-mcp-stdio")
        .env_clear()
        .env("HEX_ADE_MCP_SOCKET", &path)
        .env("HEX_ADE_MCP_TOKEN", "fixture")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let request = serde_json::json!({
        "jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"group_create_task"}
    });
    writeln!(bridge.stdin.take().ok_or("stdin")?, "{request}")?;
    let mut fds = [PollFd::new(listener.as_fd(), PollFlags::POLLIN)];
    if poll(&mut fds, 2000_u16)? == 0 {
        let _ = bridge.kill();
        bridge.wait()?;
        return Err("bridge did not connect".into());
    }
    let (stream, _) = listener.accept()?;
    drop(listener);
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut frame = String::new();
    BufReader::new(stream).read_line(&mut frame)?;
    assert_eq!(serde_json::from_str::<serde_json::Value>(&frame)?["id"], 1);
    let output = bridge.wait_with_output()?;
    assert!(!output.status.success() && output.stdout.is_empty());
    Ok(())
}

#[test]
fn v44_real_ade_approvals_shadow_failover_and_five_member_teams() -> Test {
    let temp = tempfile::tempdir_in("/private/tmp")?;
    use std::os::unix::fs::DirBuilderExt;
    let home = temp.path();
    fs::set_permissions(home, fs::Permissions::from_mode(0o700))?;
    for dir in [".local/bin", ".hexagon/v2/run", ".codex", "repo"] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(home.join(dir))?;
    }
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#,
    )?;
    fs::write(home.join("mock.py"), DRIVER)?;
    for (name, version) in [("codex", "codex-cli 0.180.0"), ("agy", "1.6.4")] {
        let bin = home.join(".local/bin").join(name);
        let stub = format!(
            r#"#!/bin/sh
case "$1" in
--version) echo "{version}"; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo "Logged in using ChatGPT"; exit 0;;
models) echo default; exit 0;;
esac
exec /usr/bin/python3 -IBu "$HOME/mock.py" "$@" 2>>"$HOME/fixture-error"
"#
        );
        fs::write(&bin, stub)?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
        let mut probe = std::process::Command::new(bin);
        let out = probe.env_clear().arg("--version").output()?;
        assert!(out.status.success());
    }
    let run = home.join(".hexagon/v2/run");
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
        macro_rules! call {
            ($op:ident $args:tt) => {{
                match c.ping(ClientFrame::Command{request_id:id().into(),command:C::$op $args})? {
                    ServerFrame::CommandAck {result,..}=>result,
                    frame=>return Err(format!("{frame:?}").into())
                }
            }};
            ($op:ident $args:tt => $reply:ident.$field:ident) => {{
                let A::$reply{$field,..}=call!($op $args) else{return Err(stringify!($op).into())};
                $field
            }};
        }
        macro_rules! get {
            ($query:expr => $reply:ident.$field:ident) => {{
                match c.ping(ClientFrame::Query {
                    request_id: id().into(),
                    query: $query,
                })? {
                    ServerFrame::QueryResult {
                        result: R::$reply { $field, .. },
                        ..
                    } => $field,
                    frame => return Err(format!("{frame:?}").into()),
                }
            }};
        }
        macro_rules! attest {
            ($kind:expr,$target:expr,$rev:expr,$resource:expr,$decision:expr) => {{
                let Reply::ApprovalAttested(grant) = c.request(&Request::AttestHumanApproval {
                    kind: $kind.into(),
                    target_id: $target.into(),
                    expected_rev_or_pin: $rev,
                    resource_digest: $resource,
                    decision_digest: digest(&$decision)?,
                })?
                else {
                    return Err("attestation denied".into());
                };
                ApprovalReceiptId::new(grant.to_string())
            }};
        }
        let (first, next) = loop {
            let backends = get!(Q::ListBackends{kind_filter:None} => BackendList.backends);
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
        let scope = call!(BindWorkspacePath {raw_path:home.join("repo").display().to_string()} => WorkspaceBound.scope);
        let mut bots = vec![];
        for name in ["Lead", "Design", "Build", "Review", "Test"] {
            let mut slots = vec![next.clone()];
            if bots.is_empty() {
                slots.insert(0, first.clone());
            }
            let chain = call!(UpsertFallbackChain {chain_id:None,name:name.into(),shared:true,slots} => FallbackChainSaved.chain);
            let bot = call!(UpsertBot {
                bot_id:None,display_name:name.into(),color_token:"teal".into(),
                soul_markdown:format!("Identity {name}"),fallback_chain_id:chain.chain_id,
                tool_permissions:ToolPermissionProfile::StandardWorkspace,
                default_workspace_id:None,capability_overrides:None,look_around:None
            } => BotSaved.bot);
            bots.push(bot.bot_id);
        }
        let lead = bots[0].clone();
        fs::write(home.join("owners"), bots[1].as_str())?;
        let group = call!(UpsertGroup {
            group_id:None,display_name:"Team".into(),color_token:"indigo".into(),member_bot_ids:bots,
            policy:GroupPolicy {routing_mode:GroupRoutingMode::LeadBot{lead_bot_id:lead.clone()},max_bot_hops:2}
        } => GroupSaved.group);
        let group = SessionTarget::GroupChat {
            group_id: group.group_id,
        };
        let direct = SessionTarget::DirectBot {
            bot_id: lead.clone(),
        };
        let repo = home.join("repo");
        fs::write(repo.join("old"), "before\n")?;
        fs::write(repo.join(".env"), "blocked")?;
        fs::create_dir(repo.join("real"))?;
        for (src, dst) in [("old", "link"), ("absent", "broken"), ("real", "alias")] {
            std::os::unix::fs::symlink(src, repo.join(dst))?;
        }
        let cases = "patch crash retry reviewer timeout quota progress ade-failed ade-status ade-race other-server team-codex team-long team-agy controlled auto";
        for mode in cases.split_whitespace() {
            let acp = matches!(mode, "controlled" | "auto" | "team-agy");
            let target = if mode.starts_with("team") {
                group.clone()
            } else {
                direct.clone()
            };
            let session = call!(CreateSession {target,workspace:scope.clone(),title:None,is_instant:false} => SessionCreated.session);
            let sid = session.session_id.clone();
            let (permission, grant) = if mode == "auto" {
                let settings = get!(Q::GetAppSettings => AppSettings.settings);
                let patch = AppSettingsPatch {
                    default_autonomy_tier: Some(AutonomyTier::L2),
                    ..Default::default()
                };
                let k = "UpdateAppSettings";
                let d = digest(&settings)?;
                let pin = hex_core::ContentDigest::from_bytes(d).to_hex();
                let grant = attest!(k, "global_app_settings", pin, d, (k, &patch));
                let _ = call! {UpdateAppSettings {patch,host_approval_receipt_id:Some(grant)}};
                let k = "SetSessionPermissionMode";
                let m = SessionPermissionMode::WorkspaceAuto;
                let rev = session.updated_at_ms.get().to_string();
                let hash = digest(&(
                    &sid,
                    &session.target,
                    &session.workspace,
                    session.permission_mode,
                ))?;
                let grant = attest!(k, sid.as_str(), rev, hash, (k, &sid, m));
                (m, Some(grant))
            } else {
                (SessionPermissionMode::ControlledApproval, None)
            };
            if mode == "team-long" {
                fs::create_dir(repo.join("qa45"))?;
                let _ = call! {SetSessionPermissionMode {session_id:sid.clone(),mode:SessionPermissionMode::ReadOnlyPlan,host_approval_receipt_id:None}};
                fs::write(home.join("mode"), "pre-switch")?;
                let _ = call! {SendMessage {retire_queued_item_id:None,session_id:sid.clone(),text:"pre-switch".into(),
                attachments:vec![],mentions:vec![],override_backend_id:None,override_model_id:None,
                reply_to:None,attachment_tokens:vec![],reply_target:None,diff_annotations:vec![]}};
                let before = Instant::now();
                loop {
                    let snap = get!(Q::LoadSession{session_id:sid.clone(),since_seq:None,limit:None} => SessionLoaded.snapshot);
                    if !snap.summary.is_running {
                        assert!(serde_json::to_string(&snap.entries)?.contains("\"done\""));
                        break;
                    }
                    assert!(before.elapsed() < Duration::from_secs(20));
                    thread::sleep(Duration::from_millis(25));
                }
            }
            let _ = call! {SetSessionPermissionMode {session_id:sid.clone(),mode:permission,host_approval_receipt_id:grant}};
            fs::write(home.join("mode"), mode)?;
            fs::write(home.join("prompts"), "")?;
            let dispatched_turn_ids = call!(SendMessage {
                retire_queued_item_id:None,
                session_id:sid.clone(),text:mode.into(),attachments:vec![],mentions:vec![],
                override_backend_id:acp.then(||next.backend_id.clone()),override_model_id:acp.then(||"default".into()),
                reply_to:None,attachment_tokens:vec![],reply_target:None,diff_annotations:vec![]
            } => MessageAccepted.dispatched_turn_ids);
            let turn = dispatched_turn_ids.first().ok_or("turn")?;
            use ToolApprovalResolution::*;
            let mut approvals = match mode {
                "patch" => vec![
                    ("(+1 more)", Rejected),
                    ("denied", Rejected),
                    ("once, old", ApprovedOnce),
                    ("grant", ApprovedSession),
                    (".hexagon/skills/v45/SKILL.md", Rejected),
                    (".hexagon/skills/v45/SKILL.md", ApprovedOnce),
                    ("echo hello", Rejected),
                    ("printf hello", ApprovedSession),
                    ("rm -r approved", Rejected),
                ],
                "team-long" => vec![("qa45/春游便签.md", ApprovedOnce)],
                "controlled" => vec![
                    ("controlled", ApprovedOnce),
                    ("白石", ApprovedOnce),
                    ("echo test", ApprovedOnce),
                ],
                "auto" => vec![
                    (".hexagon/skills/山泉便签/SKILL.md", ApprovedSession),
                    (".hexagon/skills/山泉便签/SKILL.md", ApprovedOnce),
                    (".hexagon/skills/auto/SKILL.md", ApprovedOnce),
                ],
                _ => vec![],
            }
            .into_iter();
            let start = Instant::now();
            let mut wave_seen = false;
            let entries = loop {
                let errors = fs::read_to_string(home.join("fixture-error")).unwrap_or_default();
                assert!(errors.is_empty(), "{mode} {errors}");
                if mode == "team-long"
                    && !wave_seen
                    && let Ok(task) = fs::read_to_string(home.join("delegated"))
                    && !task.is_empty()
                {
                    let db = rusqlite::Connection::open_with_flags(
                        home.join(".hexagon/v2/db/main.sqlite"),
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )?;
                    let body: String = db.query_row(
                        "SELECT body FROM wire_records WHERE kind='CoordinatorWaveState' AND id=?",
                        [sid.as_str()],
                        |r| r.get(0),
                    )?;
                    let wave: serde_json::Value = serde_json::from_str(&body)?;
                    assert_eq!(wave["lead_turn"], turn.as_str());
                    assert_eq!(wave["batch"][0]["task"], task);
                    assert_eq!(
                        wave["batch"][0]["bot"],
                        fs::read_to_string(home.join("owners"))?
                    );
                    wave_seen = true;
                }
                let snapshot = get!(Q::LoadSession{session_id:sid.clone(),since_seq:None,limit:None} => SessionLoaded.snapshot);
                // A delegation can briefly leave no active turn before the specialist or join starts.
                let joined = !mode.starts_with("team")
                    || snapshot
                        .entries
                        .iter()
                        .filter(|e| matches!(e.kind, TimelineEntryKind::AssistantMessage { .. }))
                        .count()
                        >= if mode == "team-long" { 4 } else { 3 };
                if !snapshot.summary.is_running && joined {
                    break snapshot.entries;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(20),
                    "{mode} {:?}",
                    snapshot.entries
                );
                let pending = get!(Q::ListNeedsYou{workspace_scope_id:None,include_resolved:false} => NeedsYouList.entries);
                for e in pending {
                    let NeedsYouDetail::ToolApproval {
                        session_id,
                        approval_id,
                        target,
                        ..
                    } = &e.detail
                    else {
                        continue;
                    };
                    if session_id != &sid {
                        continue;
                    }
                    let (want, res) = approvals.next().ok_or("unexpected approval")?;
                    assert!(
                        e.requires_host_approval_receipt && target.contains(want),
                        "{target}"
                    );
                    let skill = want.starts_with(".hexagon/skills/");
                    let invalid = |receipt| ClientFrame::Command {
                        request_id: id().into(),
                        command: C::ResolveToolApproval {
                            session_id: sid.clone(),
                            approval_id: approval_id.clone(),
                            resolution: ApprovedOnce,
                            note: None,
                            host_approval_receipt_id: receipt,
                        },
                    };
                    if skill {
                        assert_eq!(e.severity, NeedsYouSeverity::High);
                        let runs = get!(Q::ListActiveRuns => ActiveRunList.runs);
                        assert!(
                            runs.iter().any(|r| r.turn_id == *turn
                                && r.phase == ActiveRunPhase::WaitingApproval)
                        );
                        assert!(matches!(c.ping(invalid(None))?, ServerFrame::Error { .. }));
                        if want == ".hexagon/skills/山泉便签/SKILL.md" && res == ApprovedOnce {
                            assert_eq!(fs::read_to_string(repo.join(want))?, "safe");
                        } else {
                            assert!(!repo.join(want).exists());
                        }
                    }
                    let kind = "ResolveToolApproval";
                    let rev = e.rev.get().to_string();
                    let choice = (kind, &sid, approval_id, res, None::<&String>);
                    let receipt = if res == Rejected {
                        None
                    } else {
                        Some(attest! {kind,approval_id.as_str(),rev,digest(&e)?,choice})
                    };
                    let _ = call! {ResolveToolApproval {session_id:sid.clone(),approval_id:approval_id.clone(),resolution:res,note:None,host_approval_receipt_id:receipt.clone()}};
                    if skill && receipt.is_some() {
                        assert!(matches!(
                            c.ping(invalid(receipt))?,
                            ServerFrame::Error { .. }
                        ));
                    }
                }
                thread::sleep(Duration::from_millis(25));
            };
            assert_eq!(approvals.len(), 0, "{mode} {entries:?}");
            let log = serde_json::to_string(&entries)?;
            if mode == "auto" {
                assert!(
                    log.contains("ProtectedPathDenied")
                        && log.contains("CommandPolicyDenied")
                        && log.contains("SchemaRejected")
                        && !log.contains("Review workspace metadata")
                        && !log.contains("Requested action was rejected."),
                    "{log}"
                );
                assert_eq!(
                    fs::read_to_string(repo.join(".hexagon/skills/auto/SKILL.md"))?,
                    "safe"
                );
            }
            if mode == "controlled" {
                let db = rusqlite::Connection::open_with_flags(
                    home.join(".hexagon/v2/db/main.sqlite"),
                    rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                )?;
                let history = || {
                    db.query_row(
                        "SELECT count(*), count(native_id) FROM native_turns WHERE session=?",
                        [sid.as_str()],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
                    )
                };
                assert_eq!(history()?, (1, 1));
                let _ = call! {SetSessionPermissionMode{session_id:sid.clone(),mode:SessionPermissionMode::ReadOnlyPlan,host_approval_receipt_id:None}};
                assert_eq!(history()?, (1, 0));
                fs::write(home.join("mode"), "hot-read")?;
                let _ = call! {SendMessage{retire_queued_item_id:None,session_id:sid.clone(),text:"hot-read".into(),attachments:vec![],mentions:vec![],override_backend_id:Some(next.backend_id.clone()),override_model_id:Some("default".into()),reply_to:None,attachment_tokens:vec![],reply_target:None,diff_annotations:vec![]}};
                let started = Instant::now();
                loop {
                    let snapshot = get!(Q::LoadSession{session_id:sid.clone(),since_seq:None,limit:None} => SessionLoaded.snapshot);
                    if !snapshot.summary.is_running {
                        assert!(
                            serde_json::to_string(&snapshot.entries)?
                                .contains("ReadOnlyPlanDenied")
                        );
                        break;
                    }
                    assert!(started.elapsed() < Duration::from_secs(20));
                    thread::sleep(Duration::from_millis(25));
                }
                assert_eq!(history()?, (1, 1));
                assert!(!repo.join("unauthorized").exists());
                assert!(fs::read_to_string(home.join("prompts"))?.contains("hot-read"));

                assert!(!log.contains("ghp_") && entries.iter().any(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{tool_receipts,..} if tool_receipts.iter().any(|r|r.tool_name=="native_command" && r.status==ToolExecutionStatus::Failed && r.summary.contains("exit_code=1") && r.summary.contains("no permission")))),"{log}");
            }
            let prompts = fs::read_to_string(home.join("prompts"))?;
            if !acp && !matches!(mode, "retry" | "timeout") && !mode.starts_with("team") {
                assert!(prompts.is_empty(), "{mode} {log}");
            }
            match mode{
                "progress"=>assert!(log.contains("progress") && log.contains("done") && !log.contains("backend_unavailable"),"{log}"),
                "ade-failed"|"ade-status"|"ade-race"|"other-server"=>{
                    let db = rusqlite::Connection::open_with_flags(
                        home.join(".hexagon/v2/db/main.sqlite"),
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
                    )?;
                    let count: i64 = db.query_row(
                        "SELECT count(*) FROM app_audit_events WHERE session_id=? AND title='Workspace bridge unavailable' AND detail='Startup failed'",
                        [sid.as_str()], |r| r.get(0),
                    )?;
                    assert_eq!(count, i64::from(mode != "other-server"));
                    assert!(log.contains("\"done\"") && !log.contains("private-marker"), "{log}");
                    if mode=="ade-failed" {
                        assert_eq!(fs::read_to_string(repo.join("before-failure"))?, "committed");
                    }
                }
                "patch"=>{
                    for i in 0..9 {
                        assert!(!repo.join(format!("batch{i}")).exists());
                        assert_eq!(fs::read_to_string(repo.join(format!("reuse-batch{i}")))?, "data");
                    }
                    assert!(!repo.join("batch0").exists()&&!repo.join("denied").exists()&&!repo.join("shell").exists()&&!repo.join("real/file").exists()&&!repo.join("absent").exists());
                    for name in ["once","grant","reuse"]{assert_eq!(fs::read_to_string(repo.join(name))?,"data");}
                    assert_eq!(fs::read_to_string(repo.join("approved"))?,"hello");
                    assert_eq!(fs::read_to_string(repo.join("approved2"))?,"reused");
                    assert_eq!(fs::read_to_string(repo.join(".env"))?,"blocked");
                    assert_eq!(fs::read_to_string(repo.join("old"))?,"after\n");
                    let diff=get!(Q::GetTurnDiff{session_id:sid.clone(),turn_id:Some(turn.clone())} => TurnDiff.diff);
                    assert!(!log.contains(".env")&&!log.contains(".hexagon/private"));
                    let sha=diff.files.into_iter().find(|f|f.relative_path=="old").and_then(|f|f.current_sha256).ok_or("hunk")?;
                    let _=call!{RevertTurnHunk {session_id:sid,turn_id:turn.clone(),rel_path:"old".into(),hunk_index:0,expected_sha256:sha}};
                    assert_eq!(fs::read_to_string(repo.join("old"))?,"before\n");
                    let _=call!{RotateContextEpoch {command_id:id().into(),session_id:session.session_id.clone(),scope:EpochRotationScope::SingleBot{bot_id:lead.clone()},inherit_mode:EpochInheritMode::MemoryOnly,focus_hint:None,trigger_source:EpochTriggerSource::ManualUi,carry_over_prompt:None}};
                    let epochs=get!(Q::ListContextEpochs{session_id:session.session_id,include_archived:true} => ContextEpochList.epochs);
                    assert!(epochs.iter().any(|e|e.epoch_no==1 && e.created_at_ms==session.created_at_ms));
                }
                "crash"=>assert!(log.contains("Turn failed after modifying workspace files (1): changed.txt")&&entries.iter().any(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{text,tool_receipts,..} if text.contains("partial evidence")&&tool_receipts.iter().any(|r|r.tool_name=="native_write"&&r.status==ToolExecutionStatus::Committed))),"{log}"),
                "retry"=>assert!(log.contains("backup")&&log.contains("switchover")&&start.elapsed()<Duration::from_secs(15),"{log}"),
                "timeout"|"reviewer"|"quota"=>assert!(!home.join("unexpected").exists()&&!log.contains("\"done\"")),
                "auto"|"controlled"=>assert_eq!(fs::read_to_string(repo.join(mode))?,"data"),
                _=>{
                    let tasks=get!(Q::ListGroupTasks{session_id:Some(sid),group_id:None,include_closed:true,limit:None,offset:None} => GroupTaskList.tasks);
                    assert!(!tasks.is_empty()&&prompts.contains(mode),"{log}");
                    if mode=="team-long" {
                        for season in ["春","秋"] {
                            assert_eq!(fs::read_to_string(repo.join(format!("qa45/{season}游便签.md")))?, season);
                        }
                        assert!(wave_seen && home.join("listed").exists());
                        let task = fs::read_to_string(home.join("delegated"))?;
                        assert!(tasks.iter().any(|t| t.task_id.as_str() == task && t.linked_turn_id.is_some()));
                    }
                }
            }
        }
        Ok(())
    }));
    c.request(&Request::Shutdown)?;
    server.join().map_err(|_| "host")??;
    result.unwrap_or_else(|e| std::panic::resume_unwind(e))
}

#[test]
fn inv_v412_sec1_08_five_bot_mock_codex_readonly_for_loop_and_group_create_task() -> Test {
    five_codex(false)
}

#[test]
fn inv_v414_sec2_codex_four_writers_unborn() -> Test {
    five_codex(true)
}

fn five_codex(wave: bool) -> Test {
    use std::os::unix::fs::DirBuilderExt;
    const SEC1_08_DRIVER: &str = r#"import json,sys,subprocess,pathlib,os
home=pathlib.Path.home()
def emit(**d): print(json.dumps(dict(jsonrpc='2.0',**d)), flush=True)
ade=None
for row in sys.stdin:
    v=json.loads(row); m=v.get('method'); p=v.get('params',{}); out={}
    if 'id' not in v: continue
    if m=='initialize': out=dict(protocolVersion=1,agentCapabilities=dict(loadSession=True))
    elif m in ('thread/start','thread/resume'):
        assert 'WorkspaceAuto' in p['developerInstructions'] and 'apply_patch' in p['developerInstructions']
        sys_prompt=p['developerInstructions']
        links=json.loads(sys_prompt.split('linked_roots=')[-1])
        assert len(links)==1 and links[0]['read_only'] and links[0]['alias']=='atlas'
        atlas=pathlib.Path(links[0]['root'])
        ade=p['config']['mcp_servers']['ade']['command']
        out=dict(thread=dict(id='lead'),approvalPolicy='untrusted',approvalsReviewer='user',sandbox=dict(type='workspaceWrite',networkAccess=False,writableRoots=[],excludeTmpdirEnvVar=True,excludeSlashTmp=True))
        emit(id=v['id'],result=out)
        emit(method='mcpServer/startupStatus/updated',params=dict(name='ade',threadId='lead',status='ready'))
        continue
    elif m=='turn/start':
        emit(id=v['id'],result=dict(turn=dict(id='active')))
        ctx=dict(threadId='lead',turnId='active')
        for index,(mode,extra,accept) in enumerate([
            ('form',{},True),('openai/form',{},True),('openaiForm',{},True),
            ('url',{},False),('form',dict(threadId='stale'),False),
            ('form',dict(turnId='other'),False),('form',dict(serverName='other'),False),
            ('form',dict(requestedSchema=dict(type='object',properties=dict(answer={}))),False),
            ('form',dict(_meta=dict(codex_approval_kind='mcp_tool_call',tool_name='ask_question',data='sk-test-marker')),False)]):
            params=dict(threadId='lead',turnId=None,mode=mode,serverName='ade',message='Continue?',requestedSchema=dict(type='object',properties={}))
            params.update(extra)
            emit(id=400+index,method='mcpServer/elicitation/request',params=params)
            reply=json.loads(next(sys.stdin))
            assert reply['id']==400+index and (reply.get('result',{}).get('action')=='accept')==accept,reply
        wave=(home/'wave').exists()
        def group(name,args):
            req=dict(jsonrpc='2.0',id=1,method='tools/call',params=dict(name=name,arguments=args))
            reply=json.loads(subprocess.check_output([ade],input=json.dumps(req)+'\n',text=True,timeout=10))
            return json.loads(reply['result']['content'][0]['text'])
        if wave and (home/'lead_done').exists():
            tasks=group('group_list_tasks',{})
            assert len(tasks)==4,tasks
            prompt=sys_prompt+' '+str(p)
            if 'Assigned Group Task' in prompt:
                import fcntl
                exclusive=(home/'writer-lock').open('a')
                fcntl.flock(exclusive,fcntl.LOCK_EX|fcntl.LOCK_NB)
                [task]=[t for t in tasks if 'specialist '+t['owner_bot_id'] in prompt and t['owner_bot_id'] in prompt.split('Assigned Group Task')[-1].split('Active members')[0]]
                assert (atlas/'atlas.md').read_text()=='Atlas body'
                group('group_update_task',dict(task_id=task['task_id'],rev=task['rev'],comment='Checked atlas'))
            else:
                for task in tasks:
                    assert task['comment_count']==2 and task['latest_comment']=='Explored workspace and created group task.',tasks
                    assert group('group_update_task',dict(task_id=task['task_id'],rev=task['rev'],status='done'))['status']=='done'
                (home/'joined').touch()
        elif not (home/'lead_done').exists():
            (home/'lead_done').touch()
            # 1. Execute static read-only for/printf/cat/sed exploration via Codex commandExecution approval
            cmd='for f in 需求.md spec.md; do printf "=== %s ===\\n" "$f"; cat "$f" 2>/dev/null; sed -n "1,5p" "$f"; done'
            cmd2='find . '+str(atlas)+' -name .git -prune -o -print 2>/dev/null; cat '+str(atlas/'atlas.md')+' 2>&1'
            item=dict(id='ro-explore-1',type='commandExecution',command=cmd,cwd=os.getcwd(),commandActions=[dict(type='unknown',command=cmd)])
            emit(method='item/started',params=dict(ctx,item=item))
            emit(id=201,method='item/commandExecution/requestApproval',params=dict(ctx,itemId='ro-explore-1',command=cmd,cwd=os.getcwd(),commandActions=[dict(type='unknown',command=cmd)]))
            reply=json.loads(next(sys.stdin))
            assert reply['id']==201 and reply['result']==dict(decision='accept'), reply
            out_text=subprocess.check_output(['/bin/sh','-c',cmd],text=True)
            assert '光学需求' in out_text and 'Spec Body' in out_text , out_text
            item['status']='completed'; item['exitCode']=0
            emit(method='item/completed',params=dict(ctx,item=item))
            item=dict(id='ro-explore-2',type='commandExecution',command=cmd2,cwd=os.getcwd(),commandActions=[dict(type='unknown',command=cmd2)])
            emit(method='item/started',params=dict(ctx,item=item))
            emit(id=202,method='item/commandExecution/requestApproval',params=dict(ctx,itemId=item['id'],command=cmd2,cwd=os.getcwd(),commandActions=item['commandActions']))
            reply=json.loads(next(sys.stdin))
            assert reply['id']==202 and reply['result']==dict(decision='accept'), reply
            assert 'Atlas body' in subprocess.check_output(['/bin/sh','-c',cmd2],text=True)
            item['status']='completed'; item['exitCode']=0
            emit(method='item/completed',params=dict(ctx,item=item))
            # 2. Invoke group_create_task via ADE MCP stdio bridge so GroupTasks board grows (>0)
            owner=(home/'owner_bot').read_text().strip()
            def line(**d): return json.dumps(dict(jsonrpc='2.0',**d))+'\n'
            args=dict(title='Implement Optics Module',delegate=wave,owner_bot_id=owner,instruction='Follow 需求.md and spec.md')
            if wave: args.update(instruction='specialist '+owner,linked_rel_paths=None,done_means=None)
            if wave:
                for i,bot in enumerate((home/'wave').read_text().splitlines()):
                    assert group('group_create_task',dict(args,title='Review '+str(i),owner_bot_id=bot,instruction='specialist '+bot))['delegated']
            payload=line(method='notifications/initialized')+line(id=301,method='tools/call',params=dict(name='group_create_task',arguments=args))
            raw=subprocess.check_output([ade],input=payload,text=True,timeout=10)
            resp=json.loads(raw)
            assert resp['id']==301 and 'error' not in resp and not resp['result'].get('isError'), resp
            created=json.loads(resp['result']['content'][0]['text'])
            assert created.get('task_id'), created
            (home/'created_task_id').write_text(created['task_id'])
        emit(method='item/agentMessage/delta',params=dict(ctx,delta='Explored workspace and created group task.'))
        emit(method='turn/completed',params=dict(threadId='lead',turn=dict(id='active',status='completed')))
        continue
    emit(id=v['id'],result=out)
"#;
    let temp = tempfile::tempdir_in("/private/tmp")?;
    let home = temp.path().canonicalize()?;
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
    for dir in [".local/bin", ".hexagon/v2/run", ".codex", "repo"] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(home.join(dir))?;
    }
    let repo = home.join("repo");
    if wave {
        assert!(
            std::process::Command::new("/usr/bin/git")
                .args(["init", "-q"])
                .current_dir(&repo)
                .status()?
                .success()
        );
    }
    fs::write(repo.join("需求.md"), "# 光学需求\n第一行\n")?;
    fs::write(repo.join("spec.md"), "# Spec Body\nSecond line\n")?;
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","priority":1}]}"#,
    )?;
    fs::write(home.join("mock_sec1_08.py"), SEC1_08_DRIVER)?;
    let bin = home.join(".local/bin/codex");
    fs::write(
        &bin,
        r#"#!/bin/sh
case "$1" in
--version) echo "codex-cli 0.180.0"; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo "Logged in using ChatGPT"; exit 0;;
esac
exec /usr/bin/python3 -IBu "$HOME/mock_sec1_08.py" "$@" 2>>"$HOME/fixture-error"
"#,
    )?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;

    let run = home.join(".hexagon/v2/run");
    let dir = run.clone();
    let services = hex_daemon::transport::HostServices::default().with_home_dir(home.clone());
    let server = thread::spawn(move || hex_daemon::transport::serve_host(&dir, [47; 32], services));
    let start = Instant::now();
    let mut c = loop {
        if let Ok(c) = Client::connect(&run.join("daemon.sock"), &AppKey::new([47; 32])) {
            break c;
        }
        assert!(start.elapsed() < Duration::from_secs(15));
        thread::sleep(Duration::from_millis(25));
    };
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Test {
        macro_rules! call {
            ($op:ident $args:tt => $reply:ident.$field:ident) => {{
                match c.ping(ClientFrame::Command {
                    request_id: id().into(),
                    command: C::$op $args,
                })? {
                    ServerFrame::CommandAck {
                        result: A::$reply { $field, .. },
                        ..
                    } => $field,
                    frame => return Err(format!("{frame:?}").into()),
                }
            }};
        }
        macro_rules! get {
            ($query:expr => $reply:ident.$field:ident) => {{
                match c.ping(ClientFrame::Query {
                    request_id: id().into(),
                    query: $query,
                })? {
                    ServerFrame::QueryResult {
                        result: R::$reply { $field, .. },
                        ..
                    } => $field,
                    frame => return Err(format!("{frame:?}").into()),
                }
            }};
        }
        let codex_slot = loop {
            let backends = call!(ProbeAllBackends { include_login_shell_path: false } => BackendsProbed.backends);
            if let Some(b) = backends
                .iter()
                .find(|b| b.display_name == "codex" && b.capabilities.streaming)
            {
                break FallbackSlot {
                    backend_id: b.backend_id.clone(),
                    model_id: "gpt-5.4".into(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                };
            }
            assert!(start.elapsed() < Duration::from_secs(25), "{backends:?}");
            thread::sleep(Duration::from_millis(50));
        };
        let scope = call!(BindWorkspacePath { raw_path: repo.display().to_string() } => WorkspaceBound.scope);
        let atlas = home.join("atlas");
        fs::create_dir(&atlas)?;
        fs::write(atlas.join("atlas.md"), "Atlas body")?;
        fs::set_permissions(atlas.join("atlas.md"), fs::Permissions::from_mode(0o444))?;
        fs::set_permissions(&atlas, fs::Permissions::from_mode(0o555))?;
        let linked =
            call!(BindWorkspacePath{raw_path:atlas.display().to_string()}=>WorkspaceBound.scope);
        let _ = call!(UpsertWorkspaceSet{set_id:None,display_name:"Team".into(),primary_scope_id:scope.scope_id().ok_or("scope")?.clone(),linked_roots:vec![LinkedWorkspaceRoot{alias:"atlas".into(),display_name:"Atlas".into(),read_only:true,workspace_scope_id:linked.scope_id().ok_or("linked")?.clone()}]}=>WorkspaceSetSaved.set);
        let mut bots = Vec::new();
        for name in ["Lead", "Architect", "Engineer", "QA", "Docs"] {
            let chain = call!(UpsertFallbackChain {
                chain_id: None,
                name: name.into(),
                shared: true,
                slots: vec![codex_slot.clone()],
            } => FallbackChainSaved.chain);
            let bot = call!(UpsertBot {
                bot_id: None,
                display_name: name.into(),
                color_token: "indigo".into(),
                soul_markdown: format!("Role {name}"),
                fallback_chain_id: chain.chain_id,
                tool_permissions: ToolPermissionProfile::StandardWorkspace,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            } => BotSaved.bot);
            bots.push(bot.bot_id);
        }
        assert_eq!(bots.len(), 5);
        let lead = bots[0].clone();
        fs::write(home.join("owner_bot"), bots[1].as_str())?;
        if wave {
            fs::write(
                home.join("wave"),
                bots[2..]
                    .iter()
                    .map(|b| b.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )?;
        }
        let group = call!(UpsertGroup {
            group_id: None,
            display_name: "FiveBotCodex".into(),
            color_token: "indigo".into(),
            member_bot_ids: bots,
            policy: GroupPolicy {
                routing_mode: GroupRoutingMode::LeadBot {
                    lead_bot_id: lead,
                },
                max_bot_hops: if wave {3} else {2},
            },
        } => GroupSaved.group);
        let session = call!(CreateSession {
            target: SessionTarget::GroupChat {
                group_id: group.group_id.clone(),
            },
            workspace: scope,
            title: Some("Sec1-08 Group".into()),
            is_instant: false,
        } => SessionCreated.session);
        let sid = session.session_id;
        let _ = call!(SetSessionPermissionMode {
            session_id: sid.clone(),
            mode: SessionPermissionMode::ControlledApproval,
            host_approval_receipt_id: None,
        } => SessionPermissionModeUpdated.mode);
        macro_rules! attest {
            ($kind:expr,$target:expr,$rev:expr,$resource:expr,$decision:expr) => {{
                let Reply::ApprovalAttested(grant) = c.request(&Request::AttestHumanApproval {
                    kind: $kind.into(),
                    target_id: $target.into(),
                    expected_rev_or_pin: $rev,
                    resource_digest: $resource,
                    decision_digest: digest(&$decision)?,
                })?
                else {
                    return Err("attestation denied".into());
                };
                ApprovalReceiptId::new(grant.to_string())
            }};
        }
        let session=get!(Q::LoadSession{session_id:sid.clone(),since_seq:None,limit:None} => SessionLoaded.snapshot).summary;
        let settings = get!(Q::GetAppSettings => AppSettings.settings);
        let patch = AppSettingsPatch {
            default_autonomy_tier: Some(AutonomyTier::L2),
            ..Default::default()
        };
        let k = "UpdateAppSettings";
        let d = digest(&settings)?;
        let pin = hex_core::ContentDigest::from_bytes(d).to_hex();
        let grant = attest!(k, "global_app_settings", pin, d, (k, &patch));
        let _ = call!(UpdateAppSettings {patch,host_approval_receipt_id:Some(grant)} => AppSettingsUpdated.settings);
        let k = "SetSessionPermissionMode";
        let m = SessionPermissionMode::WorkspaceAuto;
        let rev = session.updated_at_ms.get().to_string();
        let hash = digest(&(
            &sid,
            &session.target,
            &session.workspace,
            session.permission_mode,
        ))?;
        let grant = attest!(k, sid.as_str(), rev, hash, (k, &sid, m));
        let _ = call!(SetSessionPermissionMode{session_id:sid.clone(),mode:m,host_approval_receipt_id:Some(grant)}=>SessionPermissionModeUpdated.mode);
        let before_tasks = get!(Q::ListGroupTasks {
            session_id: Some(sid.clone()),
            group_id: None,
            include_closed: true,
            limit: None,
            offset: None,
        } => GroupTaskList.tasks);
        assert_eq!(before_tasks.len(), 0);

        let _ = call!(SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
            text: "Read 需求.md and spec.md then create a task".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        } => MessageAccepted.dispatched_turn_ids);

        let wait_start = Instant::now();
        loop {
            let pending = get!(Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: false,
            } => NeedsYouList.entries);
            assert!(
                pending.is_empty(),
                "static read-only for/printf/cat/sed exploration must not raise NeedsYou: {pending:?}"
            );
            let snapshot = get!(Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            } => SessionLoaded.snapshot);
            if !snapshot.summary.is_running
                && (!wave || home.join("joined").exists())
                && snapshot
                    .entries
                    .iter()
                    .any(|e| matches!(e.kind, TimelineEntryKind::AssistantMessage { .. }))
            {
                break;
            }
            assert!(
                wait_start.elapsed() < Duration::from_secs(20),
                "timed out waiting for 5-bot mock Codex turn: {:?} {:?}",
                snapshot.entries,
                fs::read_to_string(home.join("fixture-error"))
            );
            thread::sleep(Duration::from_millis(25));
        }

        let after_tasks = get!(Q::ListGroupTasks {
            session_id: Some(sid),
            group_id: None,
            include_closed: true,
            limit: None,
            offset: None,
        } => GroupTaskList.tasks);
        assert!(
            !after_tasks.is_empty(),
            "GroupTasks board must grow (>0) after static read-only exploration + group_create_task"
        );
        assert_eq!(fs::read_to_string(atlas.join("atlas.md"))?, "Atlas body");
        assert_eq!(fs::read_dir(&atlas)?.count(), 1);
        fs::set_permissions(&atlas, fs::Permissions::from_mode(0o700))?;
        if wave {
            assert_eq!(after_tasks.len(), 4);
            assert!(
                after_tasks
                    .iter()
                    .all(|t| t.status == GroupTaskStatus::Done && t.comment_count >= 2)
            );
        }
        let created_id = fs::read_to_string(home.join("created_task_id"))?;
        assert!(
            after_tasks
                .iter()
                .any(|t| t.task_id.as_str() == created_id.trim()
                    && t.title == "Implement Optics Module"),
            "expected created task {created_id} in {after_tasks:?}"
        );
        Ok(())
    }));
    let _ = c.request(&Request::Shutdown);
    server.join().map_err(|_| "host")??;
    res.unwrap_or_else(|e| std::panic::resume_unwind(e))
}
