//! I10 acceptance through the normal project owner, registry, permissions and stdio.
use super::*;
use crate::mcp::{McpApplyOutcome as O, McpControl};
use crate::tools::{CallOutcome, ToolError};
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};

fn until(mut ready: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(12);
    while !ready() {
        assert!(Instant::now() < end, "synthetic service timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn apply(ctrl: &McpControl, name: &str) -> O {
    let facts = ctrl.configuration();
    let expected = facts
        .saved
        .iter()
        .find(|s| s.winner && s.name == name)
        .map(|s| s.version.as_str());
    ctrl.apply(name, expected)
}

#[test]
fn idle_apply_keeps_busy_a_preserves_b_and_fences_old_approval() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join(".hexagon")).unwrap();
    let script = root.join("service.cjs");
    fs::write(&script,r#"
const fs=require('node:fs');
const rl=require('node:readline').createInterface({input:process.stdin});
rl.on('line',async line=>{
  const q=JSON.parse(line); if(q.id===undefined)return;
  const reply=result=>console.log(JSON.stringify({jsonrpc:'2.0',id:q.id,result}));
  if(q.method==='initialize')reply({protocolVersion:process.env.V==='bad'?'invalid':'2024-11-05',capabilities:{tools:{}},serverInfo:{name:'peer',version:'1'}});
  if(q.method==='tools/list')reply({tools:[{name:'echo',inputSchema:{type:'object'}}]});
  if(q.method==='tools/call'){
    fs.appendFileSync('effects',process.env.V+'\n');
    if(q.params.arguments.hold)while(!fs.existsSync('release'))await new Promise(r=>setTimeout(r,5));
    reply({content:[{type:'text',text:process.env.V}]});
  }
});
"#).unwrap();
    let manifest = root.join(".hexagon/mcp.json");
    let save = |v: &str| {
        let spec = |name: &str, v: &str| json!({"name":name,"command":"node","cwd":root,"args":[script],"env":{"V":v}});
        fs::write(
            &manifest,
            json!([spec("A", v), spec("B", "b1")]).to_string(),
        )
        .unwrap();
    };
    save("a1");
    let wb = Workbench::open(
        root,
        "synthetic",
        &[("a0".into(), "qa".into()), ("a1".into(), "qa2".into())],
        None,
    )
    .unwrap();
    wb.ensure_mcp_for_turn();
    let ctrl = wb.mcp_control().unwrap();
    let reg = wb.registry.clone();
    for id in ["a0", "a1"] {
        crate::orchestra::write_agent_status(&wb.db, "p1", id, false).unwrap();
        crate::roles::set_grants(&wb.db, id, "mcp", &["A".into(), "B".into()]).unwrap();
    }
    let ask = |agent: &str, input| {
        let ctx = wb.ctx_for(agent, None);
        let CallOutcome::Asked(q) = reg.call(&wb.db, &ctx, "mcp:A:echo", input).unwrap() else {
            panic!("expected per-call approval");
        };
        (ctx, q)
    };
    let (late, old) = ask("a0", json!({}));
    let (busy, q) = ask("a1", json!({"hold":true}));
    let peer = wb.db.open_control_peer().unwrap();
    let other = reg.clone();
    let worker = std::thread::spawn(move || {
        other.resolve(&peer, &busy, &q, true, None, "activation", None, "owner")
    });
    until(|| root.join("effects").exists() || worker.is_finished());
    if worker.is_finished() {
        panic!("held call returned early: {:?}", worker.join().unwrap());
    }
    let a1 = reg.get("mcp:A:echo").unwrap();
    let b = reg.get("mcp:B:echo").unwrap();
    save("a2");
    assert_eq!(apply(&ctrl, "A"), O::Busy);
    assert!(Arc::ptr_eq(&a1, &reg.get("mcp:A:echo").unwrap()));
    fs::write(root.join("release"), "").unwrap();
    assert!(
        matches!(worker.join().unwrap(),Ok(CallOutcome::Done(v)) if v.to_string().contains("a1"))
    );
    assert_eq!(apply(&ctrl, "A"), O::Applying);
    until(|| {
        ctrl.configuration()
            .running
            .iter()
            .all(|s| s.status != "starting")
    });
    assert_eq!(apply(&ctrl, "A"), O::Unchanged);
    assert!(!Arc::ptr_eq(&a1, &reg.get("mcp:A:echo").unwrap()));
    assert!(Arc::ptr_eq(&b, &reg.get("mcp:B:echo").unwrap()));
    assert!(
        matches!(reg.resolve(&wb.db,&late,&old,true,None,"activation",None,"owner"),Err(ToolError::NotExecuted(s)) if s.contains("configuration changed"))
    );
    assert!(matches!(
        a1.exec(&wb.db, &json!({}), &late),
        Err(ToolError::NotExecuted(_))
    ));
    assert_eq!(fs::read_to_string(root.join("effects")).unwrap(), "a1\n");
    let (fresh, q) = ask("a0", json!({}));
    assert!(
        matches!(reg.resolve(&wb.db,&fresh,&q,true,None,"activation",None,"owner"),Ok(CallOutcome::Done(v)) if v.to_string().contains("a2"))
    );
    save("bad");
    assert_eq!(apply(&ctrl, "A"), O::Applying);
    until(|| {
        ctrl.configuration()
            .running
            .iter()
            .all(|s| s.status != "starting")
    });
    let facts = ctrl.configuration();
    let failed = facts.running.iter().find(|s| s.name == "A").unwrap();
    assert_eq!(
        (failed.status.as_str(), failed.reason.as_deref()),
        ("down", Some("protocol"))
    );
    assert!(reg.get("mcp:A:echo").is_none());
    assert!(Arc::ptr_eq(&b, &reg.get("mcp:B:echo").unwrap()));
    assert!(reg.get("fs_read").is_some());
    assert_eq!(
        fs::read_to_string(root.join("effects")).unwrap(),
        "a1\na2\n"
    );
    drop(wb);
    assert_eq!(apply(&ctrl, "A"), O::Closed);
    assert!(reg.get("mcp:B:echo").is_none());
}

fn synthetic_root() -> (tempfile::TempDir, std::path::PathBuf, serde_json::Value) {
    let temp = tempfile::tempdir().unwrap();
    fs::create_dir_all(temp.path().join(".hexagon")).unwrap();
    let peer = temp.path().join("peer.cjs");
    fs::write(&peer, crate::mcp::TEST_PEER).unwrap();
    let manifest = temp.path().join(".hexagon/mcp.json");
    let spec = json!({"name":"A","command":"node","args":[peer],"cwd":temp.path()});
    (temp, manifest, spec)
}

#[test]
fn ambiguous_manifest_refuses_all_generations_and_stalled_apply_does_not_hold_b() {
    let (temp, manifest, a) = synthetic_root();
    let mut b = a.clone();
    b["name"] = json!("B");
    let disabled = json!({"name":"A","disabled":true});
    fs::write(&manifest, json!([a, b, disabled]).to_string()).unwrap();
    let wb = Workbench::open(temp.path(), "fixture", &[("a0".into(), "qa".into())], None).unwrap();
    wb.ensure_mcp_for_turn();
    let ctrl = wb.mcp_control().unwrap();
    assert_eq!(apply(&ctrl, "A"), O::Conflict);
    assert!(wb.registry.get("mcp:A:echo").is_none());
    assert!(ctrl
        .configuration()
        .running
        .iter()
        .filter(|s| s.name == "A")
        .all(|s| s.status == "down" && s.reason.as_deref() == Some("duplicate")));
    let original_b = wb.registry.get("mcp:B:echo").unwrap();
    let stalled = json!({"name":"A","command":"sleep","args":["30"]});
    fs::write(&manifest, json!([stalled, b]).to_string()).unwrap();
    assert_eq!(apply(&ctrl, "A"), O::Applying);
    let start = Instant::now();
    assert_eq!(apply(&ctrl, "A"), O::Applying);
    wb.ensure_mcp_for_turn();
    assert!(Arc::ptr_eq(
        &original_b,
        &wb.registry.get("mcp:B:echo").unwrap()
    ));
    let ctx = wb.ctx_for("a0", None);
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    crate::roles::set_grants(&wb.db, "a0", "mcp", &["B".into()]).unwrap();
    let CallOutcome::Asked(q) = wb
        .registry
        .call(&wb.db, &ctx, "mcp:B:echo", json!({}))
        .unwrap()
    else {
        panic!()
    };
    assert!(matches!(
        wb.registry
            .resolve(&wb.db, &ctx, &q, true, None, "activation", None, "owner"),
        Ok(CallOutcome::Done(_))
    ));
    drop(wb);
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(apply(&ctrl, "A"), O::Closed);
}

#[test]
fn failed_unknown_stays_with_original_action_after_replace_disable_and_reopen() {
    let (temp, manifest, mut spec) = synthetic_root();
    let script = temp.path().join("drop-response.cjs");
    let peer = crate::mcp::TEST_PEER.replace(
        "send(r.id,{content:[{type:'text',text:JSON.stringify(r.params.arguments)}]});",
        "{require('fs').appendFileSync('effects','x');process.exit(7);}",
    );
    fs::write(&script, peer).unwrap();
    spec["args"] = json!([script]);
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    let wb = Workbench::open(temp.path(), "fixture", &[("a0".into(), "qa".into())], None).unwrap();
    wb.ensure_mcp_for_turn();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    crate::roles::set_grants(&wb.db, "a0", "mcp", &["A".into()]).unwrap();
    let ctx = wb.ctx_for("a0", None);
    let CallOutcome::Asked(q) = wb
        .registry
        .call_with_seq(&wb.db, &ctx, "mcp:A:echo", json!({}), Some("original"))
        .unwrap()
    else {
        panic!()
    };
    assert!(wb
        .registry
        .resolve(&wb.db, &ctx, &q, true, None, "activation", None, "owner")
        .is_err());
    let id: String = wb
        .db
        .conn()
        .query_row(
            "SELECT id FROM tool_actions WHERE state='unknown'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let control = wb.mcp_control().unwrap();
    spec["args"] = json!([temp.path().join("peer.cjs")]);
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    assert_eq!(apply(&control, "A"), O::Applying);
    until(|| control.configuration().running[0].status == "up");
    assert!(matches!(
        wb.registry.reconcile_action(&wb.db, &ctx, &id),
        Err(ToolError::OutcomeUnknown(_))
    ));
    spec["disabled"] = json!(true);
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    assert_eq!(apply(&control, "A"), O::Stopped);
    assert!(wb.registry.get("mcp:A:echo").is_none());
    assert!(matches!(
        wb.registry
            .call_with_seq(&wb.db, &ctx, "mcp:A:echo", json!({}), Some("original")),
        Err(ToolError::OutcomeUnknown(_))
    ));
    drop(wb);
    let reopened = Workbench::open(temp.path(), "fixture", &[], None).unwrap();
    assert_eq!(
        crate::actions::get(&reopened.db, "p1", &id).unwrap().state,
        "unknown"
    );
    assert!(reopened.reconcile_tool_action(&id).is_err());
    assert_eq!(fs::read(temp.path().join("effects")).unwrap(), b"x");
}

#[test]
fn legacy_and_reopened_approvals_never_inherit_current_registration() {
    let (temp, manifest, spec) = synthetic_root();
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    let wb = Workbench::open(
        temp.path(),
        "fixture",
        &[("a0".into(), "qa".into()), ("a1".into(), "qa1".into())],
        None,
    )
    .unwrap();
    wb.ensure_mcp_for_turn();
    let mut cards = vec![];
    for id in ["a0", "a1"] {
        crate::orchestra::write_agent_status(&wb.db, "p1", id, false).unwrap();
        crate::roles::set_grants(&wb.db, id, "mcp", &["A".into()]).unwrap();
        let ctx = wb.ctx_for(id, None);
        let CallOutcome::Asked(q) = wb
            .registry
            .call(&wb.db, &ctx, "mcp:A:echo", json!({}))
            .unwrap()
        else {
            panic!()
        };
        cards.push((id, q));
    }
    wb.db
        .conn()
        .execute(
            "UPDATE tool_actions SET mcp_generation=NULL WHERE agent_id='a1'",
            [],
        )
        .unwrap();
    drop(wb);
    let wb = Workbench::open(temp.path(), "fixture", &[], None).unwrap();
    wb.ensure_mcp_for_turn();
    for (id, q) in cards {
        let ctx = wb.ctx_for(id, None);
        assert!(matches!(
            wb.registry
                .resolve(&wb.db, &ctx, &q, true, None, "activation", None, "owner"),
            Err(ToolError::NotExecuted(_))
        ));
    }
    let failed:i64=wb.db.conn().query_row("SELECT count(*) FROM tool_actions WHERE state='failed' AND error LIKE '%configuration changed%'",[],|r|r.get(0)).unwrap();
    assert_eq!(failed, 2);
}

#[cfg(unix)]
#[test]
fn unreadable_manifest_preserves_instance_and_idle_exit_reaps_descendants() {
    let (temp, manifest, spec) = synthetic_root();
    let script = temp.path().join("peer.cjs");
    fs::write(&script,format!("{}\nconst fs=require('fs');const child=require('child_process').spawn('/bin/sleep',['40'],{{stdio:'ignore'}});fs.writeFileSync('child',String(child.pid));setInterval(()=>{{if(fs.existsSync('exit'))process.exit(0);}},10);",crate::mcp::TEST_PEER)).unwrap();
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    let wb = Workbench::open(temp.path(), "fixture", &[], None).unwrap();
    wb.ensure_mcp_for_turn();
    let ctrl = wb.mcp_control().unwrap();
    let original = wb.registry.get("mcp:A:echo").unwrap();
    fs::remove_file(&manifest).unwrap();
    let fifo = std::process::Command::new("mkfifo")
        .arg(&manifest)
        .status()
        .unwrap();
    assert!(fifo.success());
    let start = Instant::now();
    assert_eq!(ctrl.apply("A", None), O::Unreadable);
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(Arc::ptr_eq(
        &original,
        &wb.registry.get("mcp:A:echo").unwrap()
    ));
    fs::remove_file(&manifest).unwrap();
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    let pid: i32 = fs::read_to_string(temp.path().join("child"))
        .unwrap()
        .parse()
        .unwrap();
    fs::write(temp.path().join("exit"), "").unwrap();
    until(|| ctrl.configuration().running[0].status == "down");
    assert!(wb.registry.get("mcp:A:echo").is_none());
    // No turn or session beat: the generation owner reaps its process group.
    until(|| unsafe { libc::kill(pid, 0) } == -1);
    assert_eq!(
        ctrl.configuration().running[0].reason.as_deref(),
        Some("interrupted")
    );
}

#[test]
fn a_conflicting_registration_batch_cannot_steal_or_partially_publish_tools() {
    let (temp, manifest, spec) = synthetic_root();
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    let wb = Workbench::open(temp.path(), "fixture", &[], None).unwrap();
    wb.ensure_mcp_for_turn();
    let original = wb.registry.get("mcp:A:echo").unwrap();
    let script = temp.path().join("second.cjs");
    fs::write(
        &script,
        crate::mcp::TEST_PEER.replace(
            "tools:[{name:'echo'",
            "tools:[{name:'extra',inputSchema:{type:'object'}},{name:'echo'",
        ),
    )
    .unwrap();
    let second = crate::mcp::McpHost::start(
        vec![crate::mcp::McpSpec {
            name: "A".into(),
            command: "node".into(),
            args: vec![script.display().to_string()],
            ..Default::default()
        }],
        &wb.registry,
    );
    assert_eq!(
        second.status()[0].error.as_deref(),
        Some("mcp: registration conflict")
    );
    drop(second);
    assert!(wb.registry.get("mcp:A:extra").is_none());
    assert!(Arc::ptr_eq(
        &original,
        &wb.registry.get("mcp:A:echo").unwrap()
    ));
}

#[test]
fn a_model_reply_arriving_after_apply_uses_the_generation_from_its_request() {
    use crate::provider::{
        ChatRequest, ChatResponse, ContentBlock, ModelProvider, ProviderError, StopReason,
    };
    struct ApplyOnReply {
        control: McpControl,
        manifest: std::path::PathBuf,
        next: serde_json::Value,
        sent: std::sync::atomic::AtomicBool,
    }
    impl ModelProvider for ApplyOnReply {
        fn is_scripted(&self) -> bool {
            true
        }
        fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
            if self.sent.swap(true, std::sync::atomic::Ordering::SeqCst) {
                assert!(serde_json::to_string(&req.messages)
                    .unwrap()
                    .contains("configuration changed"));
                return Ok(crate::turn::text_response("Finished"));
            }
            assert!(req.tools.iter().any(|t| t.name == "mcp:A:echo"));
            fs::write(&self.manifest, json!([self.next]).to_string()).unwrap();
            assert_eq!(apply(&self.control, "A"), O::Applying);
            until(|| self.control.configuration().running[0].status == "up");
            Ok(ChatResponse {
                content: vec![ContentBlock::ToolUse {
                    id: "late".into(),
                    name: "mcp:A:echo".into(),
                    input: json!({}),
                }],
                stop: StopReason::ToolUse,
                usage: Default::default(),
            })
        }
    }
    let (temp, manifest, mut spec) = synthetic_root();
    fs::write(&manifest, json!([spec]).to_string()).unwrap();
    let wb = Workbench::for_test(temp.path(), &["QA"], None).unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    crate::roles::set_grants(&wb.db, "a0", "mcp", &["A".into()]).unwrap();
    let old = wb
        .registry
        .get("mcp:A:echo")
        .unwrap()
        .mcp_generation()
        .unwrap()
        .to_owned();
    spec["env"] = json!({"VERSION":"next"});
    let model = ApplyOnReply {
        control: wb.mcp_control().unwrap(),
        manifest,
        next: spec,
        sent: Default::default(),
    };
    let result = crate::turn::run_turn_streaming(
        &wb.db,
        &model,
        &wb.registry,
        &wb.ctx_for("a0", None),
        vec![],
        "fixture",
        &[],
        false,
        None,
    )
    .unwrap();
    assert!(matches!(result, crate::turn::TurnOutcome::Finished));
    let saved: (String, String, Option<String>) = wb
        .db
        .conn()
        .query_row(
            "SELECT mcp_generation,state,question_id FROM tool_actions WHERE tool='mcp:A:echo'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(saved, (old, "failed".into(), None));
}
