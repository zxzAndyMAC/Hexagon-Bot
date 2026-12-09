use serde_json::Value;

use super::*;
use crate::provider::ScriptedProvider;
use crate::subagent::{activation_key, receipts, TaskBoard, Tasks};
use crate::tools::{CallOutcome, ToolContext, ToolError};
use crate::tools::{RiskClass, Tool};
use crate::turn::{text_response, tool_response};

/// A succeeded host invocation can return a failing synthetic check.
struct PrintCheck;
impl Tool for PrintCheck {
    fn name(&self) -> &str {
        "print_check"
    }
    fn description(&self) -> &str {
        "Inspect a synthetic print receipt"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object"})
    }
    fn risk(&self) -> RiskClass {
        RiskClass::Read
    }
    fn exec(&self, _: &Db, _: &Value, _: &ToolContext) -> Result<Value, ToolError> {
        Ok(json!({"exit_code":2,"body":"station cartridge unavailable; action9999"}))
    }
}

#[test]
fn r09_catalogue_projection_and_reopen_share_confirmed_facts() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open_scoped(
        dir.path(),
        "paper",
        &[("a0".into(), "printer".into())],
        None,
        false,
    )
    .unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(dir.path());
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.registry.register(PrintCheck);
    let ids: Vec<_> = (0..22).map(|i| format!("sheet-{i}")).collect();
    let runs = vec![
        tool_response(vec![(
            "item",
            "tasks",
            json!({"action":"create","title":"verify print"}),
        )]),
        tool_response(
            ids.iter()
                .map(|id| (id.as_str(), "print_check", json!({})))
                .collect(),
        ),
        tool_response(vec![(
            "catalogue",
            "tasks",
            json!({"action":"list","include_evidence":true}),
        )]),
        text_response("verification pending"),
        // R11 gives an open outcome one bounded review before the formal reply.
        text_response("Verification remains pending."),
    ];
    wb.register_provider("default", Arc::new(ScriptedProvider::new(runs)));
    wb.run_instance("a0", "Check the print station and preserve the result.")
        .unwrap();
    let db = &wb.db;
    let (root,request):(i64,i64)=db.conn().query_row("SELECT root_turn_id,id FROM events WHERE json_extract(payload,'$.kind')='request_envelope' ORDER BY id DESC LIMIT 1",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    let scope = receipts::Activation {
        project: "p1",
        agent: "a0",
        stage: None,
        root,
    };
    let mut ctx = wb.ctx_for("a0", None);
    ctx.activation_root_turn_id = Some(root);
    let call = |key: &str, args: Value| {
        let seq = json!([request, key]).to_string();
        wb.registry
            .call_with_seq(db, &ctx, "tasks", args, Some(&seq))
    };
    let output: String = db
        .conn()
        .query_row(
            "SELECT output_json FROM tool_actions WHERE tool_call_id='catalogue'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let receipt: Value = serde_json::from_str(&output).unwrap();
    let evidence = receipt["available_evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 20);
    let mut previous = i64::MAX;
    for e in evidence {
        let event = e["confirmed_event_id"].as_i64().unwrap();
        assert!(event < previous);
        previous = event;
        assert_eq!(e["tool"], "print_check");
        assert_eq!(e.as_object().unwrap().len(), 3);
    }
    assert!(!receipt.to_string().contains("station cartridge"));
    let id = evidence[0]["action_id"].clone();
    let read = |scope| receipts::snapshot(db, scope);
    let initial = read(scope).unwrap();
    assert_eq!(initial.entries[0]["title"], "verify print");
    for other in [
        receipts::Activation {
            agent: "a1",
            ..scope
        },
        receipts::Activation {
            project: "other",
            ..scope
        },
        receipts::Activation {
            stage: Some("other"),
            ..scope
        },
        receipts::Activation {
            root: root + 1,
            ..scope
        },
    ] {
        assert!(read(other).is_err());
        let mut foreign = ctx.clone();
        foreign.agent_id = other.agent.into();
        foreign.project_id = other.project.into();
        foreign.stage_run_id = other.stage.map(str::to_owned);
        foreign.activation_root_turn_id = Some(other.root);
        let view = Tasks
            .execute(
                db,
                &json!({"action":"list","include_evidence":true}),
                &foreign,
                |_| Ok(0),
            )
            .unwrap()
            .unwrap();
        assert_eq!(view["available_evidence"], json!([]));
    }
    let args = json!({"action":"update","task_id":"task-1","status":"blocked","note":"cartridge unavailable","evidence_action_ids":[id]});
    assert!(call("bad-link",json!({"action":"update","task_id":"task-1","title":"wrong","evidence_action_ids":["action9999"]})).is_err());
    assert_eq!(read(scope).unwrap().entries, initial.entries);
    // Discard the response immediately after durable commit.
    call("lost-response", args.clone()).unwrap();
    let stopped = read(scope).unwrap();
    assert!(stopped.confirmed_event_id > initial.confirmed_event_id);
    assert_eq!(stopped.entries[0]["evidence_action_ids"], json!([id]));
    assert!(stopped.entries[0].get("verified").is_none());
    call("idempotent", args).unwrap();
    let CallOutcome::Done(light) = call("light", json!({"action":"list"})).unwrap() else {
        panic!("list")
    };
    assert!(light.get("available_evidence").is_none());
    assert_eq!(
        read(scope).unwrap().confirmed_event_id,
        stopped.confirmed_event_id
    );
    let board = TaskBoard::default();
    let key = activation_key(&ctx);
    for snapshot in [&initial, &stopped, &stopped, &initial] {
        board.restore_snapshot(&key, snapshot).unwrap();
    }
    assert_eq!(board.list(&key), stopped.entries);
    assert!(board.any_unfinished());
    assert!(board.restore_snapshot("foreign", &stopped).is_err());
    call(
        "clear",
        json!({"action":"update","task_id":"task-1","evidence_action_ids":[]}),
    )
    .unwrap();
    drop(wb);
    let wb = Workbench::open_scoped(dir.path(), "paper", &[], None, false).unwrap();
    let recovered = receipts::snapshot(&wb.db, scope).unwrap();
    assert_eq!(recovered.entries[0]["status"], "blocked");
    assert_eq!(recovered.entries[0]["evidence_action_ids"], json!([]));
    assert!(TaskBoard::default()
        .project_unfinished(&wb.db, "p1")
        .unwrap());
    // Alter both copies to exercise version rejection beyond row/event equality.
    wb.db.conn().execute("UPDATE tool_actions SET output_json=json_set(output_json,'$.schema_version',9) WHERE tool_call_id='lost-response'",[]).unwrap();
    assert!(receipts::snapshot(&wb.db, scope).is_err());
    wb.db.conn().execute("UPDATE events SET payload=json_set(payload,'$.result.output.schema_version',9) WHERE kind='tool_result' AND action_id IN (SELECT id FROM tool_actions WHERE tool_call_id='lost-response')",[]).unwrap();
    assert!(receipts::snapshot(&wb.db, scope).is_err());
}

fn parent_scope(root: i64) -> receipts::Activation<'static> {
    receipts::Activation {
        project: "p1",
        agent: "a0",
        stage: None,
        root,
    }
}

fn start_print_job(wb: &mut Workbench) {
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![
            tool_response(vec![(
                "item",
                "tasks",
                json!({"action":"create","title":"Print shelf label"}),
            )]),
            text_response("The label still needs checking."),
            text_response("The label is still open after review."),
        ])),
    );
    wb.run_instance("a0", "Prepare a shelf label.").unwrap();
}

fn last_envelope(wb: &Workbench) -> (i64, i64) {
    wb.db.conn().query_row("SELECT root_turn_id,id FROM events WHERE json_extract(execution_facts,'$.envelope')=1 ORDER BY id DESC LIMIT 1",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap()
}

#[test]
fn r09_orphaned_last_receipt_keeps_session_and_rescue_outstanding() {
    for corruption in [
        "DELETE FROM tool_actions WHERE tool_call_id='item'",
        "UPDATE tool_actions SET request_id=NULL WHERE tool_call_id='item'",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut wb = Workbench::open_scoped(
            dir.path(),
            "paper",
            &[("a0".into(), "printer".into())],
            None,
            false,
        )
        .unwrap();
        wb.ctx_for("a0", None).skill_hooks.own_fixture(dir.path());
        start_print_job(&mut wb);
        let (root, _) = last_envelope(&wb);
        wb.db.conn().execute(corruption, []).unwrap();
        drop(wb);
        let wb = Workbench::open_scoped(dir.path(), "paper", &[], None, false).unwrap();
        assert!(receipts::snapshot(&wb.db, parent_scope(root)).is_err());
        assert!(!wb.session_chain_complete().unwrap());
        let outstanding = wb.tasks.project_unfinished(&wb.db, "p1").unwrap();
        assert!(!crate::stallwatch::supplemental_settled(
            true,
            true,
            true,
            outstanding
        ));
    }
}

struct AlternateTasks;
impl Tool for AlternateTasks {
    fn name(&self) -> &str {
        "tasks"
    }
    fn description(&self) -> &str {
        "Synthetic paper inventory"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object"})
    }
    fn risk(&self) -> RiskClass {
        RiskClass::Read
    }
    fn exec(&self, _: &Db, _: &Value, _: &ToolContext) -> Result<Value, ToolError> {
        Ok(json!({"task_id":"task-1"}))
    }
}

#[test]
fn r09_same_named_adapter_cannot_publish_a_native_task() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open_scoped(
        dir.path(),
        "paper",
        &[("a0".into(), "printer".into())],
        None,
        false,
    )
    .unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(dir.path());
    wb.registry.register(AlternateTasks);
    start_print_job(&mut wb);
    let (root, _) = last_envelope(&wb);
    assert!(wb.session_chain_complete().unwrap());
    drop(wb);
    let wb = Workbench::open_scoped(dir.path(), "paper", &[], None, false).unwrap();
    assert!(receipts::snapshot(&wb.db, parent_scope(root))
        .unwrap()
        .entries
        .is_empty());
    wb.db.conn().execute("UPDATE events SET payload=json_remove(payload,'$.task_board_source') WHERE kind='tool_result' AND json_extract(payload,'$.tool')='tasks'",[]).unwrap();
    assert!(receipts::snapshot(&wb.db, parent_scope(root)).is_err());
    assert!(!wb.session_chain_complete().unwrap());
}

#[test]
fn r09_owner_disposition_resumes_confirmed_board_without_replaying_unknown() {
    for (verb, retry) in [
        ("list", false),
        ("list", true),
        ("create", false),
        ("create", true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut wb = Workbench::open_scoped(
            dir.path(),
            "paper",
            &[("a0".into(), "printer".into())],
            None,
            false,
        )
        .unwrap();
        wb.ctx_for("a0", None).skill_hooks.own_fixture(dir.path());
        start_print_job(&mut wb);
        let (root, req) = last_envelope(&wb);
        let mut ctx = wb.ctx_for("a0", None);
        ctx.activation_root_turn_id = Some(root);
        let args = if verb == "list" {
            json!({"action":"list"})
        } else {
            json!({"action":"create","title":"second label"})
        };
        crate::actions::crash_at(crate::actions::CrashPoint::Intent);
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| wb
            .registry
            .call_with_seq(
                &wb.db,
                &ctx,
                "tasks",
                args,
                Some(&json!([req, "lost"]).to_string())
            )))
        .is_err());
        drop(wb);
        let wb = Workbench::open_scoped(dir.path(), "paper", &[], None, false).unwrap();
        let id: String = wb
            .db
            .conn()
            .query_row(
                "SELECT id FROM tool_actions WHERE tool_call_id='lost' AND state='unknown'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(receipts::for_resume(&wb.db, parent_scope(root), &wb.tasks).is_err());
        if retry {
            let CallOutcome::Done(value) = wb
                .retry_tool_action(&id, "Owner requested one new attempt", true)
                .unwrap()
            else {
                panic!("owner retry")
            };
            if verb == "list" {
                assert_eq!(value["tasks"][0]["title"], "Print shelf label");
            }
        } else {
            wb.abandon_tool_action(&id, "Owner withdrew uncertain operation")
                .unwrap();
        }
        let recovered = receipts::for_resume(&wb.db, parent_scope(root), &wb.tasks).unwrap();
        assert_eq!(
            recovered.entries.len(),
            if retry && verb == "create" { 2 } else { 1 }
        );
        assert_eq!(
            recovered.uncertain_action_ids.contains(&id),
            verb == "create"
        );
        assert_eq!(
            receipts::snapshot(&wb.db, parent_scope(root)).is_err(),
            verb == "create"
        );
        assert_eq!(
            crate::actions::get(&wb.db, "p1", &id).unwrap().state,
            "unknown"
        );
        assert_eq!(
            wb.db
                .conn()
                .query_row(
                    "SELECT count(*) FROM tool_actions WHERE tool='tasks'",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            2 + i64::from(retry)
        );
    }
}

#[test]
fn r09_live_worker_occupancy_survives_reading_and_resuming() {
    use crate::provider::{ChatRequest, ChatResponse, ModelProvider, ProviderError};
    struct HeldChild {
        parent: ScriptedProvider,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }
    impl ModelProvider for HeldChild {
        fn is_scripted(&self) -> bool {
            true
        }
        fn complete(&self, request: &ChatRequest) -> Result<ChatResponse, ProviderError> {
            if request.tools.iter().any(|t| t.name == "tasks") {
                self.parent.complete(request)
            } else {
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(20))
                    .unwrap();
                Ok(text_response("Observed the synthetic paper label"))
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbench::open_scoped(
        dir.path(),
        "paper",
        &[("a0".into(), "printer".into())],
        None,
        false,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let (release, wait) = std::sync::mpsc::channel();
    let parent = ScriptedProvider::new(vec![
        tool_response(vec![(
            "check",
            "subagent",
            json!({"task":"Observe the synthetic paper label"}),
        )]),
        text_response("Waiting for the reading."),
    ]);
    wb.register_provider(
        "default",
        Arc::new(HeldChild {
            parent,
            release: std::sync::Mutex::new(wait),
        }),
    );
    wb.run_instance("a0", "Check the paper label.").unwrap();
    let root:i64=wb.db.conn().query_row("SELECT id FROM events WHERE json_extract(execution_facts,'$.role')='root' ORDER BY id DESC LIMIT 1",[],|r|r.get(0)).unwrap();
    let scope = parent_scope(root);
    let stored = receipts::snapshot(&wb.db, scope).unwrap();
    assert_eq!(stored.entries[0]["status"], "running");
    assert!(stored.entries[0]["in_flight"].is_null());
    let active = receipts::for_resume(&wb.db, scope, &wb.tasks).unwrap();
    assert_eq!(active.entries[0]["status"], "running");
    assert_eq!(active.entries[0]["in_flight"], true);
    assert_eq!(active.confirmed_event_id, stored.confirmed_event_id);
    let cold = TaskBoard::default();
    let history = receipts::for_resume(&wb.db, scope, &cold).unwrap();
    assert_eq!(history.entries[0]["status"], "interrupted");
    assert!(history.entries[0]["in_flight"].is_null());
    cold.restore_snapshot(&json!(["p1", "a0", null, root]).to_string(), &history)
        .unwrap();
    assert!(receipts::for_resume(&wb.db, scope, &cold).unwrap().entries[0]["in_flight"].is_null());
    // The old thread is still physically held below. A cold acknowledgement
    // records the owner's disposition without turning unknown drain into false.
    let mut cold_ctx = wb.ctx_for("a0", None);
    cold_ctx.tasks = cold.clone();
    cold_ctx.activation_root_turn_id = Some(root);
    let req:i64=wb.db.conn().query_row("SELECT max(id) FROM events WHERE root_turn_id=?1 AND json_extract(execution_facts,'$.envelope')=1 AND coalesce(json_extract(payload,'$.subagent'),0)=0",[root],|r|r.get(0)).unwrap();
    let CallOutcome::Done(stop) = wb
        .registry
        .call_with_seq(
            &wb.db,
            &cold_ctx,
            "tasks",
            json!({"action":"stop","task_id":"task-1"}),
            Some(&json!([req, "cold-stop"]).to_string()),
        )
        .unwrap()
    else {
        panic!("cold stop")
    };
    assert_eq!(stop["acknowledged_unfinished"], true);
    assert!(stop.get("in_flight").unwrap().is_null());
    let acknowledged = receipts::snapshot(&wb.db, scope).unwrap();
    assert_eq!(acknowledged.entries[0]["status"], "stopped");
    assert!(acknowledged.entries[0]["in_flight"].is_null());
    assert!(cold.project_unfinished(&wb.db, "p1").unwrap());
    assert!(wb.tasks.any_running_subagent());
    release.send(()).unwrap();
    wb.tasks.join_pending();
    // The original worker now really returned. Its native list supplies the
    // drain fact; the owner's prior stopped disposition remains historical.
    let mut original_ctx = wb.ctx_for("a0", None);
    original_ctx.activation_root_turn_id = Some(root);
    let CallOutcome::Done(list) = wb
        .registry
        .call_with_seq(
            &wb.db,
            &original_ctx,
            "tasks",
            json!({"action":"list"}),
            Some(&json!([req, "observed-drain"]).to_string()),
        )
        .unwrap()
    else {
        panic!("original host list")
    };
    assert_eq!(list["tasks"][0]["status"], "done");
    assert_eq!(list["tasks"][0]["in_flight"], false);
    let drained = receipts::for_resume(&wb.db, scope, &cold).unwrap();
    assert_eq!(drained.entries[0]["status"], "stopped");
    assert_eq!(drained.entries[0]["in_flight"], false);
    assert!(drained.confirmed_event_id > acknowledged.confirmed_event_id);
    assert!(!cold.project_unfinished(&wb.db, "p1").unwrap());
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    #[test]
    fn r09_confirmed_evidence_is_local_to_a_real_root(
        other_agent in proptest::bool::ANY, version in 0u8..12
    ){
        let dir=tempfile::tempdir().unwrap();
        let mut wb=Workbench::for_test(dir.path(),&["printer","reader"],None).unwrap();
        wb.registry.register(PrintCheck);
        let second=if other_agent {"a1"}else{"a0"};
        for actor in ["a0",second] {
            crate::orchestra::write_agent_status(&wb.db,"p1",actor,false).unwrap();
            wb.register_provider("default",Arc::new(ScriptedProvider::new(vec![
                tool_response(vec![("observation","print_check",json!({"sheet":version}))]),
                tool_response(vec![("step","tasks",json!({"action":"create","title":"inspect print"}))]),
                text_response("Observed."),text_response("The print check remains open.")
            ])));
            wb.run_instance(actor,"Observe the paper.").unwrap();
        }
        let (root,request)=last_envelope(&wb);
        let ids=wb.db.conn().prepare("SELECT id FROM tool_actions WHERE tool='print_check' ORDER BY rowid").unwrap().query_map([],|r|r.get::<_,String>(0)).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
        let scope=receipts::Activation{agent:second,..parent_scope(root)};
        let mut ctx=wb.ctx_for(second,None);ctx.activation_root_turn_id=Some(root);
        let before=receipts::snapshot(&wb.db,scope).unwrap().entries;
        let key=before[0]["id"].clone();
        for (order,id) in ids.iter().enumerate() {
            let result=wb.registry.call_with_seq(&wb.db,&ctx,"tasks",json!({"action":"update","task_id":key,"evidence_action_ids":[id]}),Some(&json!([request,format!("bind-{order}")]).to_string()));
            proptest::prop_assert_eq!(result.is_ok(),order==1);
            let after=receipts::snapshot(&wb.db,scope).unwrap().entries;
            if order==0 {proptest::prop_assert_eq!(&after,&before);}else{proptest::prop_assert_eq!(&after[0]["evidence_action_ids"],&json!([id]));}
        }
    }
}

#[test]
fn r09_migrated_four_action_receipt_keeps_legacy_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old-print.db");
    let old = Db::create_migrated_until(&path, "0074_search_citations");
    old.execute(
        "INSERT INTO projects(id,dir,name,mode) VALUES('p1',?1,'paper','pack')",
        [dir.path().to_str().unwrap()],
    )
    .unwrap();
    old.execute(
        "INSERT INTO agents(id,project_id,role) VALUES('a0','p1','printer')",
        [],
    )
    .unwrap();
    let append = |kind: &str, body: Value| {
        old.execute(
            "INSERT INTO events(project_id,agent_id,kind,payload) VALUES('p1','a0',?1,?2)",
            [kind, &body.to_string()],
        )
        .unwrap();
        old.last_insert_rowid()
    };
    let root = append("turn_started", json!({"instruction":"Print labels."}));
    let req = append("system", json!({"kind":"request_envelope","turn_id":root}));
    let args = json!({"action":"create","title":" Old sheet "}).to_string();
    let output = json!({"task_id":"task-1"});
    old.execute("INSERT INTO tool_actions(id,identity,project_id,agent_id,request_id,tool_call_id,tool,input_json,input_digest,state,output_json)
        VALUES('old-action','old-seq','p1','a0',?1,'old-call','tasks',?2,?3,'succeeded',?4)",rusqlite::params![req,args,format!("{:016x}",crate::tools::fnv64(&args)),output.to_string()]).unwrap();
    append(
        "tool_result",
        json!({"tool":"tasks","action_id":"old-action","state":"succeeded","ok":true,"result":{"tool":"tasks","output":output}}),
    );
    drop(old);
    let db = Db::open(&path).unwrap();
    let snapshot = receipts::snapshot(&db, parent_scope(root)).unwrap();
    assert_eq!(snapshot.entries[0]["title"], " Old sheet ");
    assert!(snapshot.entries[0]["schema_version"].is_null());
    db.conn()
        .execute(
            "UPDATE tool_actions SET task_board_source=NULL WHERE id='old-action'",
            [],
        )
        .unwrap();
    assert!(receipts::snapshot(&db, parent_scope(root)).is_err());
}
