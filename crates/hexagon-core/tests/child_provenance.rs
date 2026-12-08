//! I06/I12 offline fixture. Hold two independent real workers on the same
//! agent, finish the second, then stop the first through the host task board.
use hexagon_core::{
    api::{self, Workbench},
    provider::{ChatRequest, ChatResponse, ModelProvider, ProviderError},
    trace::execution::evidence::EvidenceQuery,
    turn::{text_response, tool_response},
};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
struct Workers {
    dispatched: AtomicUsize,
    // Two gates permit deterministic overlap and reversed completion.
    gates: Mutex<[(bool, bool); 2]>,
    changed: Condvar,
}
impl ModelProvider for Workers {
    fn is_scripted(&self) -> bool {
        true
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        if req.tools.iter().any(|t| t.name == "subagent") {
            return Ok(match self.dispatched.fetch_add(1, Ordering::Relaxed) {
                0 => tool_response(vec![(
                    "one",
                    "subagent",
                    json!({"title":"Count","task":"Count synthetic blue tokens."}),
                )]),
                1 => {
                    // Launch the second worker only once the first has passed
                    // admission. Both remain live until the test opens their gates.
                    let (_gate, wait) = self
                        .changed
                        .wait_timeout_while(
                            self.gates.lock().unwrap(),
                            Duration::from_secs(30),
                            |s| !s[0].0,
                        )
                        .unwrap();
                    assert!(!wait.timed_out(), "first worker never entered");
                    tool_response(vec![(
                        "two",
                        "subagent",
                        json!({"title":"Count","task":"Count synthetic red tokens."}),
                    )])
                }
                _ => text_response("Two tasks assigned."),
            });
        }
        let messages = serde_json::to_string(&req.messages).unwrap();
        let i = usize::from(messages.contains("Count synthetic red tokens."));
        assert!(i == 1 || messages.contains("Count synthetic blue tokens."));
        let mut state = self.gates.lock().unwrap();
        state[i].0 = true;
        self.changed.notify_all();
        let (_gate, wait) = self
            .changed
            .wait_timeout_while(state, Duration::from_secs(30), |s| !s[i].1)
            .unwrap();
        assert!(!wait.timed_out(), "worker fixture release timed out");
        Ok(text_response("Two synthetic tokens."))
    }
}
impl Workers {
    fn release(&self, i: usize) {
        self.gates.lock().unwrap()[i].1 = true;
        self.changed.notify_all();
    }
}
pub fn fixture(path: &Path) -> Value {
    let mut wb = Workbench::open_evaluation_host(path).unwrap();
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0','p1','QA')",
            [],
        )
        .unwrap();
    hexagon_core::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    let workers = Arc::new(Workers::default());
    wb.register_provider("default", workers.clone());
    wb.run_instance("a0", "Dispatch the synthetic counts.")
        .unwrap();
    let (guard, wait) = workers
        .changed
        .wait_timeout_while(
            workers.gates.lock().unwrap(),
            Duration::from_secs(30),
            |s| !s.iter().all(|w| w.0),
        )
        .unwrap();
    drop(guard);
    assert!(!wait.timed_out(), "both child turns must overlap");
    let overview =
        api::execution_list(&wb.db, "p1", path.to_str().unwrap(), 1, &Default::default()).unwrap();
    let root = overview.rows[0].root_turn_id;
    // I08: simultaneous children share an actor and root but own distinct
    // logical requests, dispatches and independently sampled monotonic clocks.
    use hexagon_core::trace::execution::attempts::{AttemptQuery, AttemptScope};
    let live_children = || {
        api::request_attempts(
            &wb.db,
            "p1",
            path.to_str().unwrap(),
            1,
            &AttemptQuery {
                scope: AttemptScope::Activation {
                    root,
                    water: overview.latest_event,
                },
                cursor: None,
                limit: None,
            },
        )
        .unwrap()
        .attempts
        .into_iter()
        .filter(|a| a.live_elapsed_ms.is_some())
        .collect::<Vec<_>>()
    };
    let live = live_children();
    assert_eq!(live.len(), 2);
    assert!(live
        .iter()
        .all(|a| a.root_turn_id == Some(root) && a.turn_id.is_some() && a.origin_event.is_some()));
    assert_ne!(live[0].turn_id, live[1].turn_id);
    assert_ne!(live[0].request, live[1].request);
    assert_ne!(live[0].origin_event, live[1].origin_event);
    let stage: Option<String> = wb
        .db
        .conn()
        .query_row("SELECT stage_run_id FROM events WHERE id=?1", [root], |r| {
            r.get(0)
        })
        .unwrap();
    let key = json!(["p1", "a0", stage, root]).to_string();
    workers.release(1);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if wb
            .tasks
            .list(&key)
            .iter()
            .any(|r| r["id"] == "task-2" && r["status"] == "done")
        {
            break;
        }
        assert!(Instant::now() < deadline, "second task did not return");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(live_children().len(), 1);
    assert!(wb.tasks.stop(&key, "task-1"));
    workers.release(0);
    while wb.tasks.any_running_subagent() {
        assert!(Instant::now() < deadline, "workers did not drain");
        std::thread::sleep(Duration::from_millis(5));
    }
    // An old root-only child has the same actor and task text as the second
    // worker. It remains in its own turn group without any spawn edge.
    let legacy=wb.db.append_event("p1",hexagon_core::trace::EventKind::TurnStarted,
        json!({"subagent":true,"activation_root_turn_id":root,"instruction":"Count synthetic red tokens."}),Some("a0"),stage.as_deref()).unwrap();
    wb.db
        .append_event(
            "p1",
            hexagon_core::trace::EventKind::TurnFinished,
            json!({"subagent":true,"turn_id":legacy,"outcome_code":"finished"}),
            Some("a0"),
            stage.as_deref(),
        )
        .unwrap();
    let graph = api::execution_graph(
        &wb.db,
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
    let calls = graph
        .nodes
        .iter()
        .filter(|n| n.tool.as_deref() == Some("subagent") && n.kind == "tool_called")
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    // I09: each admitted asynchronous dispatch measures the host handoff only.
    for n in &calls {
        let spans = &graph.action_timings[n.action.as_ref().unwrap()];
        assert_eq!(
            spans
                .iter()
                .filter(
                    |s| s.phase == hexagon_core::action_timing::ActionPhase::Execution
                        && s.elapsed_ms.is_some()
                )
                .count(),
            1
        );
    }

    let mut details = serde_json::Map::new();
    for n in &graph.nodes {
        let detail = api::execution_node(&wb.db, "p1", path, root, n.id, graph.water).unwrap();
        details.insert(n.id.to_string(), json!(detail));
    }
    let mut outcomes = vec![];
    for (i, call) in calls.iter().enumerate() {
        let task = format!("task-{}", i + 1);
        let facts = details[&call.id.to_string()]["child_dispatch"]
            .as_array()
            .unwrap();
        assert_eq!(facts.len(), 3, "dispatch evidence for {task}: {facts:?}");
        assert!(facts.iter().all(|r| r["task"] == task));
        let child = facts[1]["event"].as_i64().unwrap();
        let end = facts[2]["event"].as_i64().unwrap();
        assert_eq!(
            facts[2]["state"],
            if i == 0 { "interrupted" } else { "returned" }
        );
        let proof = graph
            .edges
            .iter()
            .find(|e| e.from == call.id && e.to == child && e.relation == "spawn")
            .unwrap();
        assert!(
            proof.source.contains(call.action.as_ref().unwrap()) && proof.source.contains(&task)
        );
        assert!(graph
            .edges
            .iter()
            .any(|e| e.from == child && e.to == end && e.relation == "dispatch_receipt"));
        assert!(details[&child.to_string()]["related_events"]
            .as_array()
            .unwrap()
            .contains(&json!(call.id)));
        outcomes.push(end);
    }
    assert!(outcomes[1] < outcomes[0]);
    assert_eq!(details[&legacy.to_string()]["gap"], "missing_dispatch");
    assert!(graph.edges.iter().all(|edge| edge.to != legacy));
    let overview =
        api::execution_list(&wb.db, "p1", path.to_str().unwrap(), 1, &Default::default()).unwrap();
    json!({"overview":overview,"graph":graph,"details":details,"legacy":legacy,"calls":[calls[0].id,calls[1].id]})
}
#[test]
fn overlapping_dispatches_return_to_their_own_call() {
    let dir = tempfile::tempdir().unwrap();
    fixture(dir.path());
}

#[test]
fn panicked_worker_keeps_its_failed_receipt_and_drains() {
    struct Panics(AtomicBool);
    impl ModelProvider for Panics {
        fn is_scripted(&self) -> bool {
            true
        }
        fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
            assert!(
                req.tools.iter().any(|t| t.name == "subagent"),
                "synthetic child panic"
            );
            Ok(if self.0.swap(true, Ordering::Relaxed) {
                text_response("Assigned.")
            } else {
                tool_response(vec![(
                    "panic",
                    "subagent",
                    json!({"task":"Count synthetic tokens."}),
                )])
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut wb = Workbench::open_evaluation_host(path).unwrap();
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0','p1','QA')",
            [],
        )
        .unwrap();
    hexagon_core::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.register_provider("default", Arc::new(Panics(AtomicBool::new(false))));
    wb.run_instance("a0", "Dispatch the synthetic count.")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while wb.tasks.any_running_subagent() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let list =
        api::execution_list(&wb.db, "p1", path.to_str().unwrap(), 1, &Default::default()).unwrap();
    let root = list.rows[0].root_turn_id;
    let graph = api::execution_graph(
        &wb.db,
        "p1",
        path,
        1,
        &EvidenceQuery {
            event: root,
            water: None,
            cursor: None,
            limit: None,
        },
    )
    .unwrap();
    let call = graph
        .nodes
        .iter()
        .find(|n| n.tool.as_deref() == Some("subagent") && n.kind == "tool_called")
        .unwrap();
    let d = api::execution_node(&wb.db, "p1", path, root, call.id, graph.water).unwrap();
    assert_eq!(
        d.child_dispatch
            .iter()
            .map(|f| f.state.as_str())
            .collect::<Vec<_>>(),
        ["reserved", "started", "failed"]
    );
}
