//! Real action admission, harmless in-memory effect and both inspection facades.
use hexagon_core::{
    api::{self, Workbench},
    db::Db,
    tools::{CallOutcome, RiskClass, Tool, ToolContext, ToolError},
    trace::{execution::evidence::EvidenceQuery, EventKind},
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

struct Counter(Arc<AtomicUsize>, &'static str, RiskClass);
impl Tool for Counter {
    fn name(&self) -> &str {
        self.1
    }
    fn description(&self) -> &str {
        "Increment the local test counter"
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object"})
    }
    fn risk(&self) -> RiskClass {
        self.2
    }
    fn builtin_deny(&self, input: &Value, _: &ToolContext) -> Option<String> {
        (input["deny"] == true).then(|| "fixture hard denial".into())
    }
    fn exec(&self, _: &Db, input: &Value, _: &ToolContext) -> Result<Value, ToolError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        if input["disconnect"] == true {
            return Err(ToolError::OutcomeUnknown("synthetic disconnect".into()));
        }
        Ok(json!({"observed":true}))
    }
}
pub fn fixture(path: &Path, wait: Duration) -> Value {
    let wb = Workbench::open_evaluation_host(path).unwrap();
    let db = &wb.db;
    db.conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('worker','p1','QA')",
            [],
        )
        .unwrap();
    let ctx = ToolContext::for_agent(db, path, "worker");
    let count = Arc::new(AtomicUsize::new(0));
    wb.registry
        .register(Counter(count.clone(), "counter_ask", RiskClass::External));
    wb.registry
        .register(Counter(count.clone(), "counter_read", RiskClass::Read));
    let event = |kind, p| {
        db.append_event("p1", kind, p, Some("worker"), None)
            .unwrap()
    };
    let root = event(
        EventKind::TurnStarted,
        json!({"subagent":false,"activation_root_turn_id":null}),
    );
    let req = event(
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":root}),
    );
    let invoke = |tool, call, input| {
        wb.registry
            .call_with_seq(db, &ctx, tool, input, Some(&json!([req, call]).to_string()))
            .unwrap()
    };
    let CallOutcome::Asked(q) = invoke("counter_ask", "one", json!({})) else {
        panic!("approval required")
    };
    assert_eq!(count.load(Ordering::SeqCst), 0);
    std::thread::sleep(wait);
    wb.answer_permission(&q, true, None, "project").unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(matches!(
        invoke("counter_ask", "one", json!({})),
        CallOutcome::Done(_)
    ));
    assert!(matches!(
        invoke("counter_read", "two", json!({})),
        CallOutcome::Done(_)
    ));
    assert!(matches!(
        invoke("counter_read", "three", json!({"deny":true})),
        CallOutcome::Denied(_)
    ));
    let CallOutcome::Asked(reject) = invoke("counter_ask", "four", json!({})) else {
        panic!()
    };
    wb.answer_permission(&reject, false, None, "project")
        .unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 2);
    // No provider sequence or turn for a direct call. It keeps its own action,
    // and cannot join this nearby activation just because the agent is the same.
    assert!(matches!(
        wb.registry
            .call(db, &ctx, "counter_read", json!({}))
            .unwrap(),
        CallOutcome::Done(_)
    ));
    assert_eq!(count.load(Ordering::SeqCst), 3);
    let direct = db
        .conn()
        .query_row(
            "SELECT max(id) FROM events WHERE kind='tool_called'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let direct = api::detached_action_timing(db, "p1", direct)
        .unwrap()
        .unwrap();
    assert_eq!(direct.state, "succeeded");
    assert!(direct.intervals.iter().any(|s| s.phase
        == hexagon_core::action_timing::ActionPhase::Execution
        && s.elapsed_ms.is_some()));
    event(
        EventKind::TurnFinished,
        json!({"turn_id":root,"outcome_code":"finished"}),
    );
    let overview =
        api::execution_list(db, "p1", path.to_str().unwrap(), 1, &Default::default()).unwrap();
    let graph = api::execution_graph(
        db,
        "p1",
        path,
        1,
        &EvidenceQuery {
            event: root,
            water: None,
            cursor: None,
            limit: Some(200),
        },
    )
    .unwrap();
    let calls: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.kind == "tool_called")
        .collect();
    assert_eq!(calls.len(), 4);
    let call = calls[0].id;
    let details = graph
        .nodes
        .iter()
        .map(|n| {
            (
                n.id.to_string(),
                json!(api::execution_node(db, "p1", path, root, n.id, graph.water).unwrap()),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    let rows = |i: usize| json!(&graph.action_timings[calls[i].action.as_ref().unwrap()]);
    let spans = rows(0);
    assert_eq!(
        spans
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["phase"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["approval", "queue", "execution", "settlement"]
    );
    assert!(spans[0]["elapsed_ms"].as_i64().unwrap() >= wait.as_millis() as i64);
    assert_eq!(details[&call.to_string()]["action_timings"], spans);
    assert_eq!(rows(1)[0]["phase"], "queue");
    assert_eq!(rows(1)[1]["phase"], "execution");
    assert_eq!(rows(2), json!([]));
    assert_eq!(rows(3).as_array().unwrap().len(), 1);
    assert_eq!(rows(3)[0]["phase"], "approval");
    json!({"overview":overview,"graph":graph,"details":details,"call":call,"spans":spans,"effects":count.load(Ordering::SeqCst)})
}

#[test]
fn permission_delay_and_tool_invocations_keep_separate_receipts() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path(), Duration::from_millis(60));
}

#[test]
fn overlapping_tools_keep_identity_and_freeze_execution_while_settling() {
    use hexagon_core::action_timing::ActionPhase;
    use std::sync::{mpsc, Mutex};
    struct Gate {
        name: &'static str,
        admitted: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl Tool for Gate {
        fn name(&self) -> &str {
            self.name
        }
        fn description(&self) -> &str {
            "Local timing gate"
        }
        fn input_schema(&self) -> Value {
            json!({"type":"object"})
        }
        fn risk(&self) -> RiskClass {
            RiskClass::Read
        }
        fn exec(&self, _: &Db, _: &Value, _: &ToolContext) -> Result<Value, ToolError> {
            self.admitted.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(15))
                .unwrap();
            Ok(json!({}))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let wb = Workbench::open_evaluation_host(dir.path()).unwrap();
    let db = &wb.db;
    db.conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('worker','p1','QA')",
            [],
        )
        .unwrap();
    let root = db
        .append_event(
            "p1",
            EventKind::TurnStarted,
            json!({}),
            Some("worker"),
            None,
        )
        .unwrap();
    let read = || {
        api::execution_graph(
            db,
            "p1",
            dir.path(),
            7,
            &EvidenceQuery {
                event: root,
                water: None,
                cursor: None,
                limit: Some(200),
            },
        )
        .unwrap()
    };
    let mut workers = vec![];
    for name in ["gate_one", "gate_two"] {
        let req = db
            .append_event(
                "p1",
                EventKind::System,
                json!({"kind":"request_envelope","turn_id":root}),
                Some("worker"),
                None,
            )
            .unwrap();
        let (admitted, entered) = mpsc::channel();
        let (release, held) = mpsc::channel();
        wb.registry.register(Gate {
            name,
            admitted,
            release: Mutex::new(held),
        });
        let registry = wb.registry.clone();
        let peer = db.open_control_peer().unwrap();
        let ctx = ToolContext::for_agent(db, dir.path(), "worker");
        let runner = std::thread::spawn(move || {
            registry
                .call_with_seq(
                    &peer,
                    &ctx,
                    name,
                    json!({}),
                    Some(&json!([req, "same-provider-id"]).to_string()),
                )
                .unwrap()
        });
        entered.recv_timeout(Duration::from_secs(15)).unwrap();
        workers.push((release, runner));
    }
    let page = read();
    assert_eq!(
        page.action_timings
            .values()
            .flatten()
            .filter(|s| s.phase == ActionPhase::Execution && s.live)
            .count(),
        2
    );
    // Hold the ordinary result writer after both actual functions have entered.
    let writer = db.open_control_peer().unwrap();
    writer.conn().execute_batch("BEGIN IMMEDIATE").unwrap();
    let (release, second) = workers.pop().unwrap();
    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let page = read();
        if page
            .action_timings
            .values()
            .flatten()
            .any(|s| s.phase == ActionPhase::Settlement && s.live)
        {
            assert_eq!(
                page.action_timings
                    .values()
                    .flatten()
                    .filter(|s| s.phase == ActionPhase::Execution && s.live)
                    .count(),
                1
            );
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "return did not freeze under writer contention"
        );
        std::thread::yield_now();
    }
    writer.conn().execute_batch("COMMIT").unwrap();
    assert!(matches!(second.join().unwrap(), CallOutcome::Done(_)));
    let (release, first) = workers.pop().unwrap();
    release.send(()).unwrap();
    assert!(matches!(first.join().unwrap(), CallOutcome::Done(_)));
    let page = read();
    let runs: Vec<_> = page
        .action_timings
        .values()
        .flatten()
        .filter(|s| s.phase == ActionPhase::Execution)
        .collect();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|s| !s.live && s.elapsed_ms.is_some()));
    assert!(
        runs[0].started_ms <= runs[1].ended_ms.unwrap()
            && runs[1].started_ms <= runs[0].ended_ms.unwrap()
    );
}

#[test]
fn reopening_after_effect_preserves_open_execution_and_new_attempt() {
    use hexagon_core::action_timing::ActionPhase;
    if let Some(path) = std::env::var_os(unknown_action_replay::EXIT_PATH) {
        unknown_action_replay::exit_after_effect(Path::new(&path));
    }
    let dir = unknown_action_replay::interrupted_project();
    let wb = Workbench::open_evaluation_host(dir.path()).unwrap();
    wb.registry
        .register(unknown_action_replay::Counter::default());
    let db = &wb.db;
    let root = db
        .conn()
        .query_row(
            "SELECT min(id) FROM events WHERE kind='turn_started'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let read = || {
        api::execution_graph(
            db,
            "p1",
            dir.path(),
            4,
            &EvidenceQuery {
                event: root,
                water: None,
                cursor: None,
                limit: None,
            },
        )
        .unwrap()
    };
    let before = read();
    let old = before
        .nodes
        .iter()
        .find(|n| n.kind == "tool_called")
        .unwrap()
        .action
        .as_ref()
        .unwrap();
    let interrupted = before.action_timings[old]
        .iter()
        .find(|s| s.phase == ActionPhase::Execution)
        .unwrap();
    assert!(
        !interrupted.live && interrupted.ended_ms.is_none() && interrupted.elapsed_ms.is_none()
    );
    assert!(before
        .nodes
        .iter()
        .any(|n| n.kind == "tool_result" && n.gap.as_deref() == Some("discovery")));
    let _ = wb.reconcile_tool_action(old);
    // I13 records the action key on each increment, so duplicates and wrong owners are visible.
    assert_eq!(unknown_action_replay::effects(dir.path()), [old.as_str()]);
    assert!(matches!(
        wb.retry_tool_action(old, "explicit synthetic new attempt", true)
            .unwrap(),
        CallOutcome::Done(_)
    ));
    let effects = unknown_action_replay::effects(dir.path());
    assert_eq!(effects.len(), 2);
    assert_eq!(&effects[0], old);
    assert_ne!(&effects[1], old);
    let after = read();
    assert_eq!(
        after.action_timings[old]
            .iter()
            .filter(|s| s.phase == ActionPhase::Execution && s.ended_ms.is_none())
            .count(),
        1
    );
    assert!(after.action_timings.iter().any(|(a, ss)| a != old
        && ss
            .iter()
            .any(|s| s.phase == ActionPhase::Execution && s.elapsed_ms.is_some())));
    assert!(!std::fs::read_dir(dir.path().join(".hexagon"))
        .unwrap()
        .any(|e| e.unwrap().path().extension().is_some_and(|s| s == "timing")));
}

#[test]
fn pending_approvals_across_openings_and_upgrades_have_only_event_time() {
    use hexagon_core::action_timing::ActionPhase;
    for legacy in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let effects = Arc::new(AtomicUsize::new(0));
        let q = {
            let wb = Workbench::open_evaluation_host(dir.path()).unwrap();
            let db = &wb.db;
            db.conn()
                .execute(
                    "INSERT INTO agents(id,project_id,role) VALUES('worker','p1','QA')",
                    [],
                )
                .unwrap();
            wb.registry
                .register(Counter(effects.clone(), "ask", RiskClass::External));
            let CallOutcome::Asked(q) = wb
                .registry
                .call(
                    db,
                    &ToolContext::for_agent(db, dir.path(), "worker"),
                    "ask",
                    json!({}),
                )
                .unwrap()
            else {
                panic!()
            };
            if legacy {
                // An old, valid permission card contains only the original permission events.
                db.conn()
                    .execute(
                        "DELETE FROM events WHERE json_extract(payload,'$.kind')='action_timing'",
                        [],
                    )
                    .unwrap();
                db.conn().execute("UPDATE events SET created_at='2020-01-01 00:00:00' WHERE kind='permission_asked'",[]).unwrap();
            }
            q
        };
        assert_eq!(effects.load(Ordering::SeqCst), 0);
        let wb = Workbench::open_evaluation_host(dir.path()).unwrap();
        wb.registry
            .register(Counter(effects.clone(), "ask", RiskClass::External));
        wb.answer_permission(&q, true, None, "project").unwrap();
        let db = &wb.db;
        let call = db
            .conn()
            .query_row("SELECT id FROM events WHERE kind='tool_called'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let d = api::detached_action_timing(db, "p1", call)
            .unwrap()
            .unwrap();
        let wait = d
            .intervals
            .iter()
            .find(|s| s.phase == ActionPhase::Approval)
            .unwrap();
        assert!(
            wait.ended_ms.is_some() && wait.elapsed_ms.is_none() && !wait.live,
            "legacy {legacy}: {wait:?}"
        );
        assert!(d
            .intervals
            .iter()
            .any(|s| s.phase == ActionPhase::Execution && s.elapsed_ms.is_some()));
        assert_eq!(effects.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn nested_sleeping_parent_has_no_execution_or_worker() {
    use hexagon_core::{action_timing::ActionPhase, provider::ScriptedProvider};
    let dir = tempfile::tempdir().unwrap();
    let wb = Workbench::open_evaluation_host(dir.path()).unwrap();
    let db = &wb.db;
    db.conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('worker','p1','QA')",
            [],
        )
        .unwrap();
    hexagon_core::orchestra::write_agent_status(db, "p1", "worker", true).unwrap();
    let provider = ScriptedProvider::new(vec![]);
    let CallOutcome::Done(result) = hexagon_core::subagent::call_nested(
        db,
        &provider,
        &wb.registry,
        &ToolContext::for_agent(db, dir.path(), "worker"),
        json!({"task":"Count synthetic tokens."}),
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(result["dispatched"], false);
    assert!(!wb.tasks.any_running_subagent());
    let call = db
        .conn()
        .query_row("SELECT id FROM events WHERE kind='tool_called'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let d = api::detached_action_timing(db, "p1", call)
        .unwrap()
        .unwrap();
    assert!(!d
        .intervals
        .iter()
        .any(|s| s.phase == ActionPhase::Execution));
}

#[test]
fn shared_mcp_connection_waits_before_send_and_matched_error_closes_execution() {
    use hexagon_core::{
        action_timing::ActionPhase,
        mcp::{McpHost, McpSpec},
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let wb = Workbench::open_evaluation_host(path).unwrap();
    let db = &wb.db;
    let script = path.join("counter.cjs");
    std::fs::write(&script,r#"
const fs = require('node:fs');
const lines = require('node:readline').createInterface({input: process.stdin});
lines.on('line', async line => {
  const r = JSON.parse(line);
  if (r.id === undefined) return;
  const reply = body => console.log(JSON.stringify({jsonrpc:'2.0',id:r.id,...body}));
  if (r.method === 'initialize') reply({result:{protocolVersion:'2024-11-05',capabilities:{tools:{}},serverInfo:{name:'counter',version:'1'}}});
  if (r.method === 'tools/list') reply({result:{tools:[{name:'count',inputSchema:{type:'object'}}]}});
  if (r.method === 'tools/call') {
    fs.appendFileSync('count.txt','x');
    if (r.params.arguments.hold) {
      while (!fs.existsSync('release')) await new Promise(resolve=>setTimeout(resolve,5));
      reply({result:{content:[{type:'text',text:'counted'}]}});
    } else reply({error:{code:-32001,message:'synthetic refusal'}});
  }
});
"#).unwrap();
    // e718 / R07 #2：外部集成测试走 rootful 接缝——与生产同一 fence
    // 解析路径；rootless start 已收进 #[cfg(test)] 只供 unit test。
    let _host = McpHost::start_with_root(
        vec![McpSpec {
            name: "counter".into(),
            command: "node".into(),
            args: vec![script.to_string_lossy().into()],
            cwd: Some(path.to_string_lossy().into()),
            ..Default::default()
        }],
        &wb.registry,
        path,
    );
    let run = |agent: &str, hold: bool| {
        db.conn()
            .execute(
                "INSERT INTO agents(id,project_id,role,status) VALUES(?1,'p1','QA','active')",
                [agent],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO grants(id,agent_id,kind,name) VALUES(?1,?1,'mcp','counter')",
                [agent],
            )
            .unwrap();
        let ctx = ToolContext::for_agent(db, path, agent);
        let CallOutcome::Asked(q) = wb
            .registry
            .call(db, &ctx, "mcp:counter:count", json!({"hold":hold}))
            .unwrap()
        else {
            panic!("permission required")
        };
        let event = db
            .conn()
            .query_row(
                "SELECT id FROM events WHERE kind='tool_called' AND agent_id=?1",
                [agent],
                |r| r.get(0),
            )
            .unwrap();
        let peer = db.open_control_peer().unwrap();
        let reg = wb.registry.clone();
        (
            event,
            std::thread::spawn(move || {
                reg.resolve(&peer, &ctx, &q, true, None, "activation", None, "owner")
            }),
        )
    };
    let (first, worker) = run("one", true);
    let until = std::time::Instant::now() + Duration::from_secs(12);
    while !path.join("count.txt").exists() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    let (second, waiting) = run("two", false);
    let detail = |event| {
        api::detached_action_timing(db, "p1", event)
            .unwrap()
            .unwrap()
    };
    loop {
        let second = detail(second);
        if second.state == "executing" {
            assert!(second
                .intervals
                .iter()
                .any(|s| s.phase == ActionPhase::Queue && s.live));
            assert!(!second
                .intervals
                .iter()
                .any(|s| s.phase == ActionPhase::Execution));
            break;
        }
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(detail(first)
        .intervals
        .iter()
        .any(|s| s.phase == ActionPhase::Execution && s.live));
    assert_eq!(std::fs::read(path.join("count.txt")).unwrap(), b"x");
    std::fs::write(path.join("release"), b"ready").unwrap();
    assert!(matches!(worker.join().unwrap(), Ok(CallOutcome::Done(_))));
    assert!(waiting.join().unwrap().is_err());
    let result = detail(second);
    assert_eq!(result.state, "unknown");
    assert!(result
        .intervals
        .iter()
        .any(|s| s.phase == ActionPhase::Execution && s.elapsed_ms.is_some()));
    assert_eq!(std::fs::read(path.join("count.txt")).unwrap(), b"xx");
}

#[cfg(test)]
#[path = "action_timing/unknown_action_replay.rs"]
mod unknown_action_replay;
