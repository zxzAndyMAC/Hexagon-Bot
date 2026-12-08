//! MR-02/MR-03 regressions through the real Workbench facade: role model
//! failures continue the failed call position; PM failures classify and
//! budget on the injectable clock (test3 tickets 05–07 and their review).
use super::*;
use crate::provider::{ChatRequest, ChatResponse, ModelProvider, ProviderError, StreamDelta};
use crate::turn::{text_response, tool_response};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

enum Step {
    Reply(ChatResponse),
    /// Stream this text, then fail: the unfinished-output case.
    Partial(&'static str, ProviderError),
    Fail(ProviderError),
}

/// Scripted provider that records every request it actually received and can
/// advance the workbench clock on each call (budget tests never sleep).
#[derive(Default)]
struct Faulty {
    steps: Mutex<VecDeque<Step>>,
    sent: Mutex<Vec<ChatRequest>>,
    decides: Mutex<u32>,
    decision_api: bool,
    clock: Option<(Arc<TestClock>, Duration)>,
}

impl Faulty {
    fn new(steps: Vec<Step>) -> Self {
        Self {
            steps: Mutex::new(steps.into()),
            ..Default::default()
        }
    }
    fn deciding(steps: Vec<Step>) -> Self {
        Self {
            decision_api: true,
            ..Self::new(steps)
        }
    }
    fn sent(&self) -> Vec<ChatRequest> {
        self.sent.lock().unwrap().clone()
    }
    fn decides(&self) -> u32 {
        *self.decides.lock().unwrap()
    }
    fn respond(
        &self,
        sink: &mut crate::provider::StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        match self.next() {
            Some(Step::Reply(response)) => Ok(response),
            Some(Step::Partial(text, error)) => {
                sink(&StreamDelta::Text(text.into()));
                Err(error)
            }
            Some(Step::Fail(error)) => Err(error),
            None => Err(ProviderError::ScriptExhausted),
        }
    }
    fn next(&self) -> Option<Step> {
        if let Some((clock, step)) = &self.clock {
            clock.advance(*step);
        }
        self.steps.lock().unwrap().pop_front()
    }
}

impl crate::provider::handoff::FixtureReceiver for Faulty {
    fn receive(
        &self,
        sink: &mut crate::provider::StreamSink<'_>,
        edge: &mut dyn crate::provider::handoff::Boundary,
    ) -> Result<ChatResponse, ProviderError> {
        let mut received = self.sent.lock().unwrap();
        received.reserve(1);
        edge.receive_local(Box::new(move |transfer| {
            Some(transfer.record_in(&mut received))
        }))?;
        self.respond(sink)
    }
}
fn witnessed(steps: Vec<Step>) -> Arc<Faulty> {
    let p = Arc::new(Faulty::new(steps));
    crate::provider::handoff::remember_fixture(p.clone());
    p
}

impl ModelProvider for Faulty {
    fn is_scripted(&self) -> bool {
        true
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        self.stream(req, &mut |_| true)
    }
    fn stream(
        &self,
        req: &ChatRequest,
        sink: &mut crate::provider::StreamSink<'_>,
    ) -> Result<ChatResponse, ProviderError> {
        self.sent.lock().unwrap().push(req.clone());
        self.respond(sink)
    }
    fn uses_decision_api(&self) -> bool {
        self.decision_api
    }
    fn decide(
        &self,
        _state: &str,
        _options: &[(&str, &str)],
    ) -> Result<ChatResponse, ProviderError> {
        *self.decides.lock().unwrap() += 1;
        match self.next() {
            Some(Step::Reply(response)) => Ok(response),
            Some(Step::Fail(error)) | Some(Step::Partial(_, error)) => Err(error),
            None => Err(ProviderError::ScriptExhausted),
        }
    }
}

struct TestClock(Mutex<Instant>);

impl TestClock {
    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

impl crate::stallwatch::StallClock for TestClock {
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }
}

fn http(status: u16) -> ProviderError {
    let cause = if status == 429 || status >= 500 {
        ProviderError::Transport(format!("HTTP {status}"))
    } else {
        ProviderError::Refused(format!("HTTP {status}"))
    };
    ProviderError::HttpStatus(Box::new(cause), status, None)
}

fn fast_policy(budget: Duration) -> crate::turn::WaitPolicy {
    crate::turn::WaitPolicy {
        probe_interval: Duration::from_millis(1),
        budget,
        tick: Duration::from_millis(1),
    }
}

fn worker_wb(dir: &Path) -> Workbench {
    let wb = Workbench::for_test(dir, &["worker"], None).unwrap();
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(dir);
    wb
}

fn turn_card(wb: &Workbench) -> crate::cards::QueuedCard {
    crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .into_iter()
        .find(|card| card.payload["sub"] == "model_request" && card.payload["purpose"] == "turn")
        .expect("role model-request item")
}

fn view(wb: &Workbench, qid: &str) -> ModelRequestRecovery {
    model_request_recovery(&wb.db, &wb.project_id, qid).unwrap()
}

fn request_text(req: &ChatRequest) -> String {
    serde_json::to_string(&req.messages).unwrap()
}

#[test]
fn first_token_auth_failure_is_immediate_and_retry_resends_the_exact_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let first = Arc::new(Faulty::new(vec![Step::Fail(http(401))]));
    wb.register_provider("default", first.clone());
    assert!(wb.run_instance("a0", "Summarize the plan.").is_err());
    assert_eq!(
        first.sent().len(),
        1,
        "authentication never waits for the network budget"
    );
    let card = turn_card(&wb);
    let failed = view(&wb, &card.id);
    assert_eq!(failed.history[0].code, "authentication");
    assert!(
        failed.history[0].request_id.is_some(),
        "each send keeps its ledger id"
    );
    assert!(!failed.unfinished, "no streamed text, nothing unfinished");

    let next = Arc::new(Faulty::new(vec![Step::Reply(text_response(
        "Plan summarized.",
    ))]));
    wb.register_provider("default", next.clone());
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(
        request_text(&next.sent()[0]),
        request_text(&first.sent()[0])
    );
    assert_eq!(view(&wb, &card.id).state, "recovered");
    assert!(crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .is_empty());
}

#[test]
fn mcp_saved_request_retry_keeps_the_original_service_generation() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join(".hexagon/mcp.json");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    let peer = dir.path().join("fixture.cjs");
    std::fs::write(&peer, crate::mcp::TEST_PEER).unwrap();
    let save = |version| {
        std::fs::write(
            &manifest,
            serde_json::json!([{
                "name":"A","command":"node","args":[peer],"env":{"V":version}
            }])
            .to_string(),
        )
        .unwrap()
    };
    save("first");
    let mut wb = worker_wb(dir.path());
    crate::roles::set_grants(&wb.db, "a0", "mcp", &["A".into()]).unwrap();
    let old = wb
        .registry
        .get("mcp:A:echo")
        .unwrap()
        .mcp_generation()
        .unwrap()
        .to_owned();
    wb.register_provider(
        "default",
        Arc::new(Faulty::new(vec![Step::Fail(http(401))])),
    );
    assert!(wb.run_instance("a0", "Invoke the local fixture.").is_err());
    let card = turn_card(&wb);
    save("second");
    let ctrl = wb.mcp_control().unwrap();
    assert_eq!(
        ctrl.apply("A", Some(&ctrl.configuration().saved[0].version)),
        crate::mcp::McpApplyOutcome::Applying
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while wb.registry.get("mcp:A:echo").is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let retry = Arc::new(Faulty::new(vec![
        Step::Reply(tool_response(vec![(
            "saved",
            "mcp:A:echo",
            serde_json::json!({}),
        )])),
        Step::Reply(text_response("Finished")),
    ]));
    wb.register_provider("default", retry.clone());
    wb.retry_model_request(&card.id).unwrap();
    assert!(request_text(&retry.sent()[1]).contains("configuration changed"));
    let ledger: (String, String, Option<String>) = wb
        .db
        .conn()
        .query_row(
            "SELECT mcp_generation,state,question_id FROM tool_actions WHERE tool='mcp:A:echo'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(ledger, (old, "failed".into(), None));
}

#[test]
fn planning_failure_resumes_the_saved_planning_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let first = Arc::new(Faulty::new(vec![Step::Fail(http(403))]));
    wb.register_provider("default", first.clone());
    assert!(wb.dispatch("worker", "Write the spec.", &[]).is_err());
    let card = turn_card(&wb);
    // I02: ordinary export must not become a recovery bundle.  Export the
    // synthetic failed checkpoint, then continue through the same Workbench
    // recovery façade; the original event remains available to recovery.
    let export_path = dir.path().join("ordinary-export.json");
    wb.db
        .export_events(
            &wb.project_id,
            &export_path,
            &crate::trace::ExportFilter::default(),
        )
        .unwrap();
    let exported = std::fs::read_to_string(&export_path).unwrap();
    let exported_json: Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(exported_json["format"], "hexagon-trace-export");
    assert!(exported_json["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["omitted"].to_string().contains("internal_request")));
    assert!(!exported_json["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["payload"].to_string().contains("Write the spec.")));
    let next = Arc::new(Faulty::new(vec![
        Step::Reply(text_response("Plan: outline then write.")),
        Step::Reply(text_response("Spec written.")),
    ]));
    wb.register_provider("default", next.clone());
    wb.retry_model_request(&card.id).unwrap();
    let sent = next.sent();
    assert!(
        sent[0].tools.is_empty(),
        "the planning call is resent, not the tool loop"
    );
    assert_eq!(request_text(&sent[0]), request_text(&first.sent()[0]));
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn partial_reply_is_unfinished_and_never_joins_the_new_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let cut = ProviderError::Refused("stream cut".into());
    wb.register_provider(
        "default",
        Arc::new(Faulty::new(vec![Step::Partial("half an answ", cut)])),
    );
    assert!(wb.run_instance("a0", "Explain the design.").is_err());
    let card = turn_card(&wb);
    let failed = view(&wb, &card.id);
    assert!(failed.unfinished);
    assert_eq!(failed.partial_text.as_deref(), Some("half an answ"));
    let leaked: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE body LIKE '%half an answ%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leaked, 0, "unfinished text is not a formal reply");

    let next = Arc::new(Faulty::new(vec![Step::Reply(text_response(
        "The complete answer.",
    ))]));
    wb.register_provider("default", next);
    wb.retry_model_request(&card.id).unwrap();
    let bodies: Vec<String> = {
        let mut stmt = wb.db.conn().prepare("SELECT body FROM messages").unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    assert!(bodies.iter().any(|b| b == "The complete answer."));
    assert!(
        bodies.iter().all(|b| !b.contains("half an answ")),
        "no stitching of old text"
    );
    let recovered = view(&wb, &card.id);
    assert_eq!(
        recovered.history.len(),
        1,
        "the failed attempt stays in history"
    );
}

#[test]
fn r04_private_native_checkpoint_resumes_without_public_replay_material() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let response = crate::provider::anthropic_shape::from_response(&json!({
        "stop_reason":"tool_use", "content":[
            {"type":"text","text":"A sourced answer.","citations":[{"type":"unknown_fixture","private":"checkpoint-fixture-secret"}]},
            {"type":"tool_use","name":"fs_read","id":"read1","input":{"path":"a.txt"}}
        ]
    })).unwrap();
    std::fs::write(dir.path().join("a.txt"), "fixture").unwrap();
    let first = Arc::new(Faulty::new(vec![
        Step::Reply(response),
        Step::Fail(http(401)),
    ]));
    wb.register_provider("default", first.clone());
    assert!(wb.run_instance("a0", "Read a.txt.").is_err());
    let card = turn_card(&wb);
    let public = wb.db.timeline("p1", None, 200, None).unwrap();
    assert!(!serde_json::to_string(&public)
        .unwrap()
        .contains("checkpoint-fixture-secret"));
    assert!(public
        .iter()
        .any(|item| item.event.payload["kind"] == "model_request_checkpoint"));
    let next = Arc::new(Faulty::new(vec![Step::Reply(text_response("done"))]));
    wb.register_provider("default", next.clone());
    wb.retry_model_request(&card.id).unwrap();
    let saved = request_text(&first.sent()[1]);
    assert!(saved.contains("checkpoint-fixture-secret"));
    assert_eq!(request_text(&next.sent()[0]), saved);
    assert!(!crate::provider::openai_shape::to_request(&next.sent()[0])
        .to_string()
        .contains("checkpoint-fixture-secret"));
}

#[test]
fn retry_of_retry_continues_from_the_newest_position_without_replaying_tools() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let write = |id: &str, path: &str| {
        Step::Reply(tool_response(vec![(
            id,
            "fs_write",
            json!({"path":path,"content":id}),
        )]))
    };
    wb.register_provider(
        "default",
        Arc::new(Faulty::new(vec![
            write("w1", "one.txt"),
            Step::Fail(http(401)),
        ])),
    );
    assert!(wb
        .run_instance("a0", "Write one.txt and two.txt, then report.")
        .is_err());
    let card = turn_card(&wb);
    wb.register_provider(
        "default",
        Arc::new(Faulty::new(vec![
            write("w2", "two.txt"),
            Step::Fail(http(401)),
        ])),
    );
    assert!(wb.retry_model_request(&card.id).is_err());
    assert_eq!(
        view(&wb, &card.id).history.len(),
        2,
        "same item, second attempt"
    );
    let last = Arc::new(Faulty::new(vec![Step::Reply(text_response(
        "Both written.",
    ))]));
    wb.register_provider("default", last.clone());
    wb.retry_model_request(&card.id).unwrap();
    let sent = request_text(&last.sent()[0]);
    assert!(
        sent.contains("w1") && sent.contains("w2"),
        "both confirmed results continue"
    );
    let writes: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM tool_actions WHERE tool='fs_write' AND state='succeeded'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(writes, 2, "each successful write happened exactly once");
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn exhausted_transient_role_failure_keeps_its_item_not_stage_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let pack: PackDef = serde_json::from_value(
        json!({"name":"t","version":1,"stages":[{"name":"build","roles":["worker"],"due":[]}]}),
    )
    .unwrap();
    let mut wb = Workbench::for_test(dir.path(), &["worker"], Some(pack)).unwrap();
    wb.open_stage(0).unwrap();
    wb.wait_policy = fast_policy(Duration::from_millis(20));
    let down = (0..64).map(|_| Step::Fail(ProviderError::Transport("unexpected EOF".into())));
    wb.register_provider("default", Arc::new(Faulty::new(down.collect())));
    assert!(wb.run_instance("a0", "Build it.").is_err());
    let card = turn_card(&wb);
    assert_eq!(view(&wb, &card.id).history[0].code, "transport");
    assert_eq!(view(&wb, &card.id).history[0].message, "unexpected EOF");
    assert!(wb.active_run().unwrap().is_some(), "run stays active");
    assert!(crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .iter()
        .all(|c| c.payload["reason"] != "network_timeout"));
}

fn failed_turn(wb: &mut Workbench) -> crate::cards::QueuedCard {
    wb.register_provider(
        "default",
        Arc::new(Faulty::new(vec![Step::Fail(http(401))])),
    );
    assert!(wb.run_instance("a0", "Do the task.").is_err());
    turn_card(wb)
}

fn refused(wb: &mut Workbench, qid: &str) -> (String, usize) {
    let probe = Arc::new(Faulty::new(vec![Step::Reply(text_response("done"))]));
    wb.register_provider("default", probe.clone());
    let error = wb.retry_model_request(qid).unwrap_err().to_string();
    (error, probe.sent().len())
}

#[test]
fn corrupt_or_missing_material_refuses_without_a_generic_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let card = failed_turn(&mut wb);
    let checkpoint = card.payload["checkpoint_event_id"].as_i64().unwrap();
    wb.db
        .conn()
        .execute(
            "UPDATE events SET payload='{\"kind\":\"model_request_checkpoint\"}' WHERE id=?1",
            [checkpoint],
        )
        .unwrap();
    let (error, sends) = refused(&mut wb, &card.id);
    assert!(error.contains("native_material_unavailable"), "{error}");
    assert_eq!(sends, 0);
    crate::cards::annotate(&wb.db, &card.id, &[("checkpoint_event_id", Value::Null)]).unwrap();
    let (error, sends) = refused(&mut wb, &card.id);
    assert!(error.contains("checkpoint_missing"), "{error}");
    assert_eq!(sends, 0);
    assert_eq!(turn_card(&wb).id, card.id, "the item stays for the owner");
}

#[test]
fn unknown_tool_outcome_blocks_model_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let card = failed_turn(&mut wb);
    crate::cards::enqueue(
        &wb.db,
        &wb.project_id,
        Some("a0"),
        crate::cards::CardKind::Recovery,
        json!({"sub":"tool_outcome_unknown","action_id":"x1"}),
        None,
    )
    .unwrap();
    let (error, sends) = refused(&mut wb, &card.id);
    assert!(error.contains("tool_outcome_unknown"), "{error}");
    assert_eq!(sends, 0);
}

#[test]
fn paused_project_and_concurrent_retry_never_send() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let card = failed_turn(&mut wb);
    let origin = card.payload["packet"]["origin_turn_id"].as_i64().unwrap();
    let held = wb
        .lock_request(&format!("turn-{origin}"), "a0", None)
        .unwrap();
    let (error, sends) = refused(&mut wb, &card.id);
    assert!(error.contains("already_running"), "{error}");
    assert_eq!(sends, 0);
    drop(held);
    orchestra::pause(&wb.db, &wb.project_id).unwrap();
    let (error, sends) = refused(&mut wb, &card.id);
    assert!(error.contains("paused"), "{error}");
    assert_eq!(sends, 0);
}

fn pm_wb(dir: &Path) -> Workbench {
    let pack: PackDef = serde_json::from_value(json!({"name":"t","version":1,
        "stages":[{"name":"spec","roles":["产品策划"],"due":["规格"],"stamp_point":true}]}))
    .unwrap();
    let wb = Workbench::for_test(dir, &["项目经理", "产品策划"], Some(pack)).unwrap();
    wb.open_stage(0).unwrap();
    wb
}

fn send(wb: &Workbench, body: &str) -> Result<UnnamedRoute, ApiError> {
    let (id, _) = crate::commands::send_via_control(&wb.db, &wb.project_id, body, &[]).unwrap();
    wb.route_queued_owner(id)
}

fn pm_card(wb: &Workbench) -> crate::cards::QueuedCard {
    crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .into_iter()
        .find(|card| card.payload["purpose"] == "pm_route")
        .expect("PM model-request item")
}

#[test]
fn pm_authentication_failure_points_to_settings_without_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = pm_wb(dir.path());
    wb.wait_policy = fast_policy(Duration::from_secs(300));
    let decision = Arc::new(Faulty::deciding(vec![Step::Fail(http(401))]));
    wb.register_provider("decision", decision.clone());
    wb.set_decision_slot("项目经理", Some("decision")).unwrap();
    assert!(send(&wb, "Start").is_err());
    assert_eq!(decision.decides(), 1);
    let item = view(&wb, &pm_card(&wb).id);
    assert_eq!(item.state, "failed");
    assert_eq!(item.history[0].code, "authentication");
}

#[test]
fn pm_server_error_is_provider_unavailable_and_retried_in_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = pm_wb(dir.path());
    wb.wait_policy = fast_policy(Duration::from_secs(300));
    let decision = Arc::new(Faulty::deciding(vec![
        Step::Fail(http(503)),
        Step::Reply(text_response("HOLD")),
    ]));
    wb.register_provider("decision", decision.clone());
    wb.set_decision_slot("项目经理", Some("decision")).unwrap();
    send(&wb, "Hold for now").unwrap();
    let qid = events_of(&wb, "model_request_failed")[0]["recovery_id"]
        .as_str()
        .unwrap()
        .to_string();
    let item = view(&wb, &qid);
    assert_eq!(item.history[0].code, "provider_unavailable");
    assert_eq!(item.state, "recovered");
}

fn events_of(wb: &Workbench, kind: &str) -> Vec<Value> {
    let mut stmt = wb
        .db
        .conn()
        .prepare("SELECT payload FROM events WHERE kind='system' AND json_extract(payload,'$.kind')=?1 ORDER BY id")
        .unwrap();
    stmt.query_map([kind], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|p| serde_json::from_str(&p.unwrap()).unwrap())
        .collect()
}

#[test]
fn pm_budget_runs_on_the_workbench_clock_and_manual_retry_gets_a_fresh_window() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = pm_wb(dir.path());
    wb.wait_policy = fast_policy(Duration::from_secs(300));
    let clock = Arc::new(TestClock(Mutex::new(Instant::now())));
    wb.stall_clock = clock.clone();
    let eof = || Step::Fail(ProviderError::Transport("unexpected EOF".into()));
    let decision = Arc::new(Faulty {
        clock: Some((clock.clone(), Duration::from_secs(40))),
        ..Faulty::deciding(vec![
            eof(),
            eof(),
            eof(),
            Step::Reply(text_response("HOLD")),
        ])
    });
    wb.register_provider("decision", decision.clone());
    wb.set_decision_slot("项目经理", Some("decision")).unwrap();
    // Owner window is 60 s: 40 s, then 80 s exhausts it — two sends, no third.
    assert!(send(&wb, "Hold for now").is_err());
    assert_eq!(decision.decides(), 2);
    let card = pm_card(&wb);
    assert_eq!(view(&wb, &card.id).state, "failed");
    assert!(
        events_of(&wb, "model_request_retrying")
            .iter()
            .all(|e| e["retry_deadline_ms"].as_i64().is_some()),
        "retrying shows its window"
    );
    // ui-redesign 16b: the window length rides beside the deadline so the
    // retrying item can draw elapsed progress (feedback#model-recovery ①).
    assert!(
        events_of(&wb, "model_request_retrying")
            .iter()
            .all(|e| e["retry_window_ms"].as_i64() == Some(60_000)),
        "retrying carries the 60 s window length"
    );
    // Manual retry gets a fresh 60 s window: a failure at 40 s may retry once
    // more, and that second send succeeds inside the new window.
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(decision.decides(), 4, "fresh window allowed two more sends");
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn stall_investigation_failure_keeps_the_stall_contract() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = pm_wb(dir.path());
    let decision = Arc::new(Faulty::deciding(vec![Step::Fail(http(503))]));
    wb.register_provider("decision", decision.clone());
    wb.set_decision_slot("项目经理", Some("decision")).unwrap();
    let roster = wb.roster().unwrap();
    let origin = model_recovery::ChoiceOrigin {
        stall_investigation: true,
        ..Default::default()
    };
    let result = wb.closed_choice(
        crate::stallwatch::INVESTIGATION_SPEAKER,
        "Nothing moved.",
        &[],
        &roster,
        None,
        origin,
    );
    assert!(result.is_err());
    assert_eq!(
        decision.decides(),
        1,
        "one bounded attempt, no five-minute loop"
    );
    assert!(crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .iter()
        .all(|card| card.payload["sub"] != "model_request"));
}

// ---- MR-04 (test3 08): reopen and supersession -------------------------

fn open_worker(dir: &Path) -> Workbench {
    let wb = Workbench::open(dir, "t", &[("a0".into(), "worker".into())], None).unwrap();
    orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb
}

#[test]
fn reopen_restores_the_role_item_and_sends_nothing_until_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = open_worker(dir.path());
    let qid = failed_turn(&mut wb).id;
    drop(wb);
    let mut reopened = open_worker(dir.path());
    let probe = Arc::new(Faulty::new(vec![Step::Reply(text_response("done"))]));
    reopened.register_provider("default", probe.clone());
    assert_eq!(probe.sent().len(), 0, "opening a project sends nothing");
    let item = view(&reopened, &qid);
    assert_eq!(item.state, "failed");
    assert_eq!(item.instruction.as_deref(), Some("Do the task."));
    reopened.retry_model_request(&qid).unwrap();
    assert_eq!(probe.sent().len(), 1);
    assert_eq!(view(&reopened, &qid).state, "recovered");
}

#[test]
fn an_attempt_in_flight_at_exit_reopens_as_unknown_and_retryable() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = open_worker(dir.path());
    let qid = failed_turn(&mut wb).id;
    // Process ended mid-retry: the durable state still says `retrying`.
    crate::cards::annotate(&wb.db, &qid, &[("state", json!("retrying"))]).unwrap();
    drop(wb);
    let reopened = open_worker(dir.path());
    let item = view(&reopened, &qid);
    assert_eq!(
        item.state, "unknown",
        "not retrying, not failed-before-send"
    );
    assert!(item.can_retry);
    assert_eq!(item.history.len(), 1, "no attempt is invented or erased");
}

fn owner_says(wb: &Workbench, body: &str) -> Result<UnnamedRoute, ApiError> {
    send(wb, body)
}

#[test]
fn a_new_owner_instruction_to_the_failed_role_waits_for_an_explicit_choice() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let qid = failed_turn(&mut wb).id;
    // Following the new instruction is a planned dispatch: plan, then reply.
    let probe = Arc::new(Faulty::new(vec![
        Step::Reply(text_response("plan")),
        Step::Reply(text_response("new work done")),
    ]));
    wb.register_provider("default", probe.clone());
    owner_says(&wb, "@worker write the changelog instead").unwrap();
    assert_eq!(probe.sent().len(), 0, "neither task runs before the choice");
    let item = view(&wb, &qid);
    assert_eq!(item.state, "needs_choice");
    assert_eq!(
        item.held_instruction.as_deref(),
        Some("@worker write the changelog instead")
    );
    assert!(!item.can_retry, "plain retry cannot pick for the owner");

    wb.resolve_model_request_choice(&qid, true).unwrap();
    let sent = request_text(&probe.sent()[0]);
    assert!(
        sent.contains("write the changelog instead"),
        "the new instruction runs"
    );
    let retired = view(&wb, &qid);
    assert_eq!(retired.state, "superseded");
    assert_eq!(
        retired.superseded_reason.as_deref(),
        Some("owner_chose_new")
    );
    assert!(crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .iter()
        .all(|c| c.id != qid));
    assert!(
        wb.retry_model_request(&qid).is_err(),
        "a retired entry never sends again"
    );
}

#[test]
fn choosing_the_original_continues_it_and_leaves_the_new_instruction_unexecuted() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let qid = failed_turn(&mut wb).id;
    let probe = Arc::new(Faulty::new(vec![Step::Reply(text_response(
        "original done",
    ))]));
    wb.register_provider("default", probe.clone());
    owner_says(&wb, "@worker also check the docs").unwrap();
    wb.resolve_model_request_choice(&qid, false).unwrap();
    assert_eq!(probe.sent().len(), 1);
    assert!(!request_text(&probe.sent()[0]).contains("also check the docs"));
    assert_eq!(view(&wb, &qid).state, "recovered");
}

fn two_stage_pm_wb(dir: &Path) -> Workbench {
    let pack: PackDef = serde_json::from_value(json!({"name":"t","version":1,"stages":[
        {"name":"spec","roles":["产品策划"],"due":[]},
        {"name":"build","roles":["产品策划"],"due":[]}]}))
    .unwrap();
    let wb = Workbench::for_test(dir, &["项目经理", "产品策划"], Some(pack)).unwrap();
    wb.open_stage(0).unwrap();
    let writer = wb.agent_by_role("产品策划").unwrap();
    orchestra::write_agent_status(&wb.db, "p1", &writer, false).unwrap();
    wb
}

fn failed_writer(wb: &mut Workbench) -> String {
    wb.register_provider(
        "default",
        Arc::new(Faulty::new(vec![Step::Fail(http(401))])),
    );
    let writer = wb.agent_by_role("产品策划").unwrap();
    assert!(wb.run_instance(&writer, "Draft the spec.").is_err());
    turn_card(wb).id
}

#[test]
fn an_ordinary_question_keeps_the_entry() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = two_stage_pm_wb(dir.path());
    let qid = failed_writer(&mut wb);
    let decision = Arc::new(Faulty::deciding(vec![Step::Reply(text_response("HOLD"))]));
    wb.register_provider("decision", decision);
    wb.set_decision_slot("项目经理", Some("decision")).unwrap();
    let probe = Arc::new(Faulty::new(vec![]));
    wb.register_provider("default", probe.clone());
    owner_says(&wb, "How is it going?").unwrap();
    assert_eq!(probe.sent().len(), 0);
    assert_eq!(
        view(&wb, &qid).state,
        "failed",
        "not cancelled by a question"
    );
}

#[test]
fn a_stage_change_retires_the_entry_with_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = two_stage_pm_wb(dir.path());
    let qid = failed_writer(&mut wb);
    wb.open_stage(1).unwrap();
    let (error, sends) = refused(&mut wb, &qid);
    assert!(error.contains("stage_changed"), "{error}");
    assert_eq!(sends, 0);
    let item = view(&wb, &qid);
    assert_eq!(item.state, "superseded");
    assert_eq!(item.superseded_reason.as_deref(), Some("stage_changed"));
}

#[test]
fn a_newer_task_for_the_role_supersedes_the_saved_position() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let qid = failed_turn(&mut wb).id;
    wb.register_provider(
        "default",
        Arc::new(Faulty::new(vec![
            Step::Reply(text_response("plan")),
            Step::Reply(text_response("other task done")),
        ])),
    );
    // A background dispatch (not an owner instruction) runs immediately.
    wb.dispatch("worker", "Run the nightly check.", &[])
        .unwrap();
    let (error, sends) = refused(&mut wb, &qid);
    assert!(error.contains("superseded_by_new_task"), "{error}");
    assert_eq!(sends, 0);
    assert_eq!(view(&wb, &qid).state, "superseded");
}

#[test]
fn a_transient_refusal_keeps_the_entry_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let qid = failed_turn(&mut wb).id;
    orchestra::pause(&wb.db, &wb.project_id).unwrap();
    let (error, _) = refused(&mut wb, &qid);
    assert!(error.contains("paused"));
    let item = view(&wb, &qid);
    assert_eq!(item.state, "failed");
    assert_eq!(item.last_refusal.as_deref(), Some("paused"));
    assert!(crate::cards::queued(&wb.db, &wb.project_id)
        .unwrap()
        .iter()
        .any(|c| c.id == qid));
}

// ---- MR-05 (test3 09): explicit one-off chat-model retry ----------------

fn decision_failed(wb: &mut Workbench) -> (Arc<Faulty>, String) {
    let decision = Arc::new(Faulty::deciding(vec![
        Step::Fail(http(401)),
        Step::Reply(text_response("HOLD")),
    ]));
    wb.register_provider("decision", decision.clone());
    wb.set_decision_slot("项目经理", Some("decision")).unwrap();
    assert!(send(wb, "Hold for now").is_err());
    (decision, pm_card(wb).id)
}

#[test]
fn chat_model_retry_completes_the_same_choice_once_and_changes_no_slot() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = pm_wb(dir.path());
    let (decision, qid) = decision_failed(&mut wb);
    assert_eq!(view(&wb, &qid).chat_model_slot.as_deref(), Some("default"));
    let chat = Arc::new(Faulty::new(vec![Step::Reply(text_response("HOLD"))]));
    wb.register_provider("default", chat.clone());
    assert!(matches!(
        wb.retry_model_request_with_chat_model(&qid).unwrap(),
        UnnamedRoute::Held { .. }
    ));
    assert_eq!(
        chat.sent().len(),
        1,
        "one chat send for the same closed choice"
    );
    assert_eq!(
        decision.decides(),
        1,
        "the decision model was not called again"
    );
    let item = view(&wb, &qid);
    assert_eq!(item.state, "recovered");
    assert_eq!(
        item.history[0].model_slot, "decision",
        "history keeps the failed attempt"
    );
    let slot: Option<String> = wb
        .db
        .conn()
        .query_row(
            "SELECT decision_slot FROM agents WHERE role='项目经理'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        slot.as_deref(),
        Some("decision"),
        "no slot configuration changed"
    );
    send(&wb, "Hold again").unwrap();
    assert_eq!(
        decision.decides(),
        2,
        "later tasks still use the decision model"
    );
    assert_eq!(chat.sent().len(), 1);
}

#[test]
fn chat_model_retry_refuses_a_decision_only_transport_and_keeps_the_item() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = pm_wb(dir.path());
    let (_, qid) = decision_failed(&mut wb);
    let not_chat = Arc::new(Faulty::deciding(vec![Step::Reply(text_response("HOLD"))]));
    wb.register_provider("default", not_chat.clone());
    let error = wb
        .retry_model_request_with_chat_model(&qid)
        .unwrap_err()
        .to_string();
    assert!(error.contains("chat_provider_unavailable"), "{error}");
    assert_eq!(not_chat.decides(), 0);
    let item = view(&wb, &qid);
    assert_eq!(item.state, "failed");
    assert_eq!(
        item.last_refusal.as_deref(),
        Some("chat_provider_unavailable")
    );
}

#[test]
fn chat_model_retry_does_not_apply_to_a_chat_slot_choice() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = pm_wb(dir.path());
    let chat = Arc::new(Faulty::new(vec![Step::Fail(http(401))]));
    wb.register_provider("default", chat.clone());
    assert!(send(&wb, "Hold for now").is_err());
    let qid = pm_card(&wb).id;
    assert_eq!(view(&wb, &qid).chat_model_slot, None);
    let error = wb
        .retry_model_request_with_chat_model(&qid)
        .unwrap_err()
        .to_string();
    assert!(error.contains("chat_fallback_not_applicable"), "{error}");
    assert_eq!(chat.sent().len(), 1);
}

#[test]
fn a_spilled_large_checkpoint_still_continues_exactly() {
    // test3 batch C regression: a checkpoint over the 64 KB event cap was
    // spilled to a file and lost its kind, so recovery reported
    // checkpoint_missing for any large request.
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let first = Arc::new(Faulty::new(vec![Step::Fail(http(401))]));
    wb.register_provider("default", first.clone());
    let huge = format!("Summarize this: {}", "x".repeat(80_000));
    assert!(wb.run_instance("a0", &huge).is_err());
    let card = turn_card(&wb);
    assert!(
        card.payload["checkpoint_event_id"].is_i64(),
        "checkpoint found despite spill"
    );
    let next = Arc::new(Faulty::new(vec![Step::Reply(text_response("done"))]));
    wb.register_provider("default", next.clone());
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(
        request_text(&next.sent()[0]),
        request_text(&first.sent()[0])
    );
}

/// Test3/18: under delegation a failed role request is retried by host rule
/// within the three-round business budget (each retry keeps the failed
/// position), then ends as incomplete — never a new request loop, never an
/// owner card, recorded under the grant actor.
#[test]
fn delegation_retries_a_failed_request_within_budget_then_ends_incomplete() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let card = failed_turn(&mut wb);
    let probe = Arc::new(Faulty::new(vec![
        Step::Fail(http(401)),
        Step::Fail(http(401)),
        Step::Fail(http(401)),
    ]));
    wb.register_provider("default", probe.clone());
    let status = crate::delegation::enable(&wb.db, crate::PROJECT_ID).unwrap();
    for round in 0..crate::delegation::MAX_ROUNDS {
        let done = wb.managed_tick().unwrap();
        assert_eq!(done[0].action, "retry", "round {round}: {done:?}");
        assert_eq!(done[0].via, "host");
    }
    assert_eq!(probe.sent().len(), 3, "one send per round, no extra loop");
    let last = wb.managed_tick().unwrap();
    assert_eq!(last[0].action, "end");
    assert_eq!(last[0].reason, "budget_exhausted");
    let ended = crate::cards::get(&wb.db, &card.id).unwrap();
    assert_eq!(ended.state, crate::cards::CardState::Answered);
    assert_eq!(ended.payload["state"], "superseded");
    assert_eq!(ended.payload["superseded_reason"], "managed_incomplete");
    let actor = format!(
        "managed:{}:{}",
        status.delegation_id.unwrap(),
        status.generation
    );
    assert_eq!(ended.answered_by.as_deref(), Some(actor.as_str()));
    assert!(wb.managed_tick().unwrap().is_empty());
    assert_eq!(probe.sent().len(), 3, "an ended item never sends again");
}

#[test]
fn r11_owner_retry_uses_the_original_closeout_envelope_and_keeps_partial_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let first = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Compare two paper labels"}),
        )])),
        Step::Reply(text_response("Provisional draft.")),
        Step::Partial("Partial comparison.", http(401)),
    ]);
    wb.register_provider("default", first.clone());
    assert!(wb.run_instance("a0", "Inspect the print sample.").is_err());
    assert_eq!(first.sent().len(), 3);
    let card = turn_card(&wb);
    assert!(view(&wb, &card.id).unfinished);
    let count = |kind: &str| {
        wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')=?1 AND json_extract(payload,'$.phase')='reserved'",[kind],|r|r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(count("task_closeout_check"), 1);
    let (_,envelope):(String,i64)=wb.db.conn().query_row("SELECT payload,id FROM events WHERE json_extract(payload,'$.task_closeout_check_id') IS NOT NULL",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    let next = witnessed(vec![Step::Reply(text_response(
        "Both samples still need comparison.",
    ))]);
    wb.register_provider("default", next.clone());
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(
        request_text(&first.sent()[2]),
        request_text(&next.sent()[0])
    );
    let attempts:Vec<i64>=wb.db.conn().prepare("SELECT json_extract(payload,'$.request_id') FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='dispatch' ORDER BY id").unwrap().query_map([],|r|r.get(0)).unwrap().collect::<Result<_,_>>().unwrap();
    assert_eq!(attempts, vec![envelope, envelope]);
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.task_closeout_check_id') IS NOT NULL",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn r11_damaged_closeout_checkpoint_cannot_be_reissued_as_an_ordinary_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let first = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Read the printed label"}),
        )])),
        Step::Reply(text_response("First paper response.")),
        Step::Partial("Reading the faded label.", http(401)),
    ]);
    wb.register_provider("default", first.clone());
    assert!(wb.run_instance("a0", "Read both printouts.").is_err());
    let card = turn_card(&wb);
    let checkpoint = card.payload["checkpoint_event_id"].as_i64().unwrap();
    let stored:String=wb.db.conn().query_row("SELECT coalesce((SELECT payload FROM native_search_replay WHERE event_id=e.id),e.payload)
        FROM events e WHERE e.id=?1",[checkpoint],|r|r.get(0)).unwrap();
    let mut material = wb
        .db
        .hydrate_payload("p1", serde_json::from_str(&stored).unwrap());
    let native = material["checkpoint"].as_object_mut().unwrap();
    assert!(native.remove("closeout_request_id").is_some());
    assert!(native.remove("closeout_draft").is_some());
    let damaged = serde_json::to_string(&material).unwrap();
    wb.db
        .conn()
        .execute(
            "UPDATE events SET payload=?1 WHERE id=?2",
            rusqlite::params![damaged, checkpoint],
        )
        .unwrap();
    wb.db
        .conn()
        .execute(
            "UPDATE native_search_replay SET payload=?1 WHERE event_id=?2",
            rusqlite::params![damaged, checkpoint],
        )
        .unwrap();
    let next = witnessed(vec![Step::Reply(text_response("Unexpected request."))]);
    wb.register_provider("default", next.clone());
    let before: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT max(id) FROM events WHERE json_extract(payload,'$.kind')='request_envelope'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(wb.retry_model_request(&card.id).is_err());
    assert!(next.sent().is_empty());
    assert_eq!(wb.db.conn().query_row("SELECT max(id) FROM events WHERE json_extract(payload,'$.kind')='request_envelope'",[],|r|r.get::<_,i64>(0)).unwrap(),before);
}

#[test]
fn r11_followup_after_a_tool_keeps_its_own_exact_envelope_on_explicit_retry() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let p = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Read a proof"}),
        )])),
        Step::Reply(text_response("A paper proof remains.")),
        Step::Reply(tool_response(vec![(
            "read-board",
            "tasks",
            json!({"action":"list"}),
        )])),
        Step::Partial("Partial follow-up.", http(401)),
    ]);
    wb.register_provider("default", p.clone());
    assert!(wb.run_instance("a0", "Inspect paper proofs.").is_err());
    let card = turn_card(&wb);
    let event:i64=wb.db.conn().query_row("SELECT id FROM events WHERE json_type(payload,'$.task_closeout_continuation_of')='integer'",[],|r|r.get(0)).unwrap();
    let next = witnessed(vec![Step::Reply(text_response("Awaiting the comparison."))]);
    wb.register_provider("default", next.clone());
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(request_text(&p.sent()[3]), request_text(&next.sent()[0]));
    let (attempts,envelopes):(i64,i64)=wb.db.conn().query_row(
        "SELECT count(*),count(DISTINCT origin_event_id) FROM usage WHERE origin_event_id=?1 AND record_kind='request'",[event],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
    assert_eq!((attempts, envelopes), (2, 1));
    assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='reserved'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn r11_held_explicit_retry_preserves_the_failed_item_and_does_not_publish_a_draft() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let p = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Read the label"}),
        )])),
        Step::Reply(text_response("Original unconfirmed comparison.")),
        Step::Partial("Partial reading.", http(401)),
    ]);
    wb.register_provider("default", p);
    assert!(wb.run_instance("a0", "Compare printouts.").is_err());
    let card = turn_card(&wb);
    let approval = crate::cards::enqueue(
        &wb.db,
        "p1",
        Some("a0"),
        crate::cards::CardKind::Permission,
        json!({"marker":"paper"}),
        None,
    )
    .unwrap();
    let next = witnessed(vec![Step::Reply(text_response(
        "Two sheets still need comparison.",
    ))]);
    wb.register_provider("default", next.clone());
    assert!(wb.retry_model_request(&card.id).is_err());
    assert!(next.sent().is_empty());
    assert_ne!(view(&wb, &card.id).state, "recovered");
    let formal:i64=wb.db.conn().query_row("SELECT count(*) FROM messages WHERE author='a0' AND body='Original unconfirmed comparison.'",[],|r|r.get(0)).unwrap();
    assert_eq!(formal, 0);
    crate::cards::answer(&wb.db, &approval, "owner").unwrap();
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(next.sent().len(), 1);
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn r11_owner_retry_after_a_recovered_list_can_resume_its_failed_followup() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let p = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "sheet",
            "tasks",
            json!({"action":"create","title":"Compare paper labels"}),
        )])),
        Step::Reply(text_response("Two labels remain.")),
        Step::Fail(http(401)),
        Step::Reply(tool_response(vec![(
            "sheet-list",
            "tasks",
            json!({"action":"list"}),
        )])),
        Step::Fail(http(401)),
        Step::Reply(text_response("The sample is still unverified.")),
    ]);
    wb.register_provider("default", p.clone());
    assert!(wb.run_instance("a0", "Compare the labels.").is_err());
    let card = turn_card(&wb);
    assert!(wb.retry_model_request(&card.id).is_err());
    assert_eq!(p.sent().len(), 5);
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(request_text(&p.sent()[4]), request_text(&p.sent()[5]));
    assert_eq!(view(&wb, &card.id).state, "recovered");
    assert_eq!(
        wb.db
            .conn()
            .query_row(
                "SELECT count(*) FROM tool_actions WHERE tool_call_id='sheet-list'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn r11_late_approval_on_explicit_retry_can_be_cleared_without_superseding_the_failed_envelope() {
    for spilled in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut wb = worker_wb(dir.path());
        let p = witnessed(vec![
            Step::Reply(tool_response(vec![(
                "sheet",
                "tasks",
                json!({"action":"create","title":"Read the printed date"}),
            )])),
            Step::Reply(text_response("The date still needs checking.")),
            Step::Fail(http(401)),
            Step::Reply(text_response("The printed date remains unverified.")),
        ]);
        wb.register_provider("default", p.clone());
        let instruction = if spilled {
            format!("Inspect the printed date. {}", "a".repeat(70_000))
        } else {
            "Inspect the printed date.".into()
        };
        assert!(wb.run_instance("a0", &instruction).is_err());
        let card = turn_card(&wb);
        let approval = crate::cards::queue_paper_approval_at_closeout(&wb.db, 1);
        assert!(wb.retry_model_request(&card.id).is_err());
        assert_eq!(p.sent().len(), 3);
        assert_eq!(
            events_of(&wb, "task_closeout")
                .iter()
                .filter(|f| f["retry_without_dispatch"].is_i64())
                .count(),
            1
        );
        let (pointer,bound):(bool,bool)=wb.db.conn().query_row("SELECT json_type(payload,'$.spilled') IS NOT NULL,json_type(execution_facts,'$.closeout_retry_of')='integer' FROM events WHERE kind='turn_started' ORDER BY id DESC LIMIT 1",[],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!(pointer, spilled);
        assert!(bound);
        crate::cards::answer(&wb.db, &approval, "owner").unwrap();
        wb.retry_model_request(&card.id).unwrap();
        assert_eq!(request_text(&p.sent()[2]), request_text(&p.sent()[3]));
        assert_eq!(view(&wb, &card.id).state, "recovered");
    }
}

#[test]
fn r11_late_approval_while_waiting_closes_the_wait_and_preserves_the_failed_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    wb.wait_policy = fast_policy(Duration::from_secs(20));
    let approval = crate::cards::queue_paper_approval_at_closeout(&wb.db, 4);
    let mut steps = vec![
        Step::Reply(tool_response(vec![(
            "sheet",
            "tasks",
            json!({"action":"create","title":"Read the printed date"}),
        )])),
        Step::Reply(text_response("The date still needs checking.")),
    ];
    steps.extend((0..4).map(|_| {
        Step::Partial(
            "Partial date.",
            ProviderError::Transport("synthetic printer offline".into()),
        )
    }));
    steps.push(Step::Reply(text_response("Still waiting on confirmation.")));
    let p = witnessed(steps);
    wb.register_provider("default", p.clone());
    assert!(wb.run_instance("a0", "Inspect the printed date.").is_err());
    assert_eq!(p.sent().len(), 6);
    let card = turn_card(&wb);
    assert_eq!(view(&wb, &card.id).state, "failed");
    assert!(view(&wb, &card.id).unfinished);
    assert_eq!(events_of(&wb, "net_wait_enter").len(), 1);
    assert_eq!(events_of(&wb, "net_wait_exit").len(), 1);
    assert!(events_of(&wb, "task_closeout").is_empty());
    crate::cards::answer(&wb.db, &approval, "owner").unwrap();
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(request_text(&p.sent()[5]), request_text(&p.sent()[6]));
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn r11_pause_after_explicit_retry_start_keeps_the_stopped_envelope_resumable() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(dir.path());
    let p = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Check the date"}),
        )])),
        Step::Reply(text_response("The date remains unchecked.")),
        Step::Fail(http(401)),
        Step::Reply(text_response("The paper still needs checking.")),
    ]);
    wb.register_provider("default", p.clone());
    assert!(wb.run_instance("a0", "Inspect the paper date.").is_err());
    let card = turn_card(&wb);
    wb.db.conn().execute_batch("CREATE TEMP TRIGGER pause_paper_retry AFTER INSERT ON usage
        WHEN NEW.record_kind='request' AND EXISTS(SELECT 1 FROM events e WHERE e.id=NEW.origin_event_id AND json_type(e.payload,'$.task_closeout_check_id')='integer')
        BEGIN INSERT INTO events(project_id,kind,payload) VALUES(NEW.project_id,'paused','{}'); END;").unwrap();
    assert!(wb.retry_model_request(&card.id).is_err());
    assert_eq!(p.sent().len(), 3);
    assert_eq!(view(&wb, &card.id).state, "stopped");
    assert!(wb.db.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE kind='turn_failed' AND json_extract(payload,'$.outcome_code')='stopped' AND json_type(payload,'$.retry_without_dispatch')='integer')",[],|r|r.get::<_,bool>(0)).unwrap());
    assert_eq!(
        wb.db
            .conn()
            .query_row(
                "SELECT count(*) FROM usage WHERE request_state='not_sent'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    wb.db
        .conn()
        .execute_batch("DROP TRIGGER pause_paper_retry")
        .unwrap();
    crate::orchestra::resume(&wb.db, "p1").unwrap();
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(request_text(&p.sent()[2]), request_text(&p.sent()[3]));
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn r11_revision_checkpoint_purpose_and_empty_view_wire_proof_cannot_be_rebound() {
    let tmp = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(tmp.path());
    let recv = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Read"}),
        )])),
        Step::Reply(text_response("Draft.")),
        Step::Partial("Old partial.", http(401)),
        Step::Reply(text_response("Recovered draft.")),
    ]);
    wb.register_provider("default", recv.clone());
    assert!(wb.run_instance("a0", "Read paper").is_err());
    let card = turn_card(&wb);
    let cp = card.payload["checkpoint_event_id"].as_i64().unwrap();
    let id: String = wb
        .db
        .conn()
        .query_row(
            "SELECT request_id FROM usage WHERE origin_ref IS NOT NULL ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let raw: String = wb
        .db
        .conn()
        .query_row(
            "SELECT origin_ref FROM usage WHERE request_id=?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    // R11 round-2 review: keep the same checkpoint's chronological order —
    // the dispatch event the original run materialized stays in place and is
    // validated in situ, never deleted and later re-created (which would let
    // an earlier condition substitute for purpose validation).
    let dispatch_count = || {
        wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase') IN ('dispatch','continuation_dispatch')",[],|r|r.get::<_,i64>(0)).unwrap()
    };
    let dispatch_before = dispatch_count();
    for value in ["", "not-a-digest", &"0".repeat(64)] {
        wb.db
            .conn()
            .execute(
                "UPDATE usage SET origin_ref=json_set(?2,'$.accepted',?3) WHERE request_id=?1",
                rusqlite::params![id, raw, value],
            )
            .unwrap();
        assert!(crate::hooks::activation::delivery::reconcile(&wb.db, &id).is_err());
        assert_eq!(dispatch_count(), dispatch_before);
    }
    wb.db
        .conn()
        .execute(
            "UPDATE usage SET origin_ref=?2 WHERE request_id=?1",
            rusqlite::params![id, raw],
        )
        .unwrap();
    crate::hooks::activation::delivery::reconcile(&wb.db, &id).unwrap();
    assert_eq!(dispatch_count(), dispatch_before);
    let stored:String=wb.db.conn().query_row("SELECT coalesce((SELECT payload FROM native_search_replay WHERE event_id=e.id),e.payload) FROM events e WHERE e.id=?1",[cp],|r|r.get(0)).unwrap();
    let mut material = wb
        .db
        .hydrate_payload(&wb.project_id, serde_json::from_str(&stored).unwrap());
    assert_eq!(material["checkpoint"]["purpose"], "turn");
    material["checkpoint"]["purpose"] = json!("planning");
    let damaged = material.to_string();
    assert_eq!(
        wb.db
            .conn()
            .execute(
                "UPDATE events SET payload=?2 WHERE id=?1",
                rusqlite::params![cp, damaged]
            )
            .unwrap(),
        1
    );
    wb.db
        .conn()
        .execute(
            "UPDATE native_search_replay SET payload=?2 WHERE event_id=?1",
            rusqlite::params![cp, damaged],
        )
        .unwrap();
    let n = || {
        wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE kind='turn_started' OR json_extract(payload,'$.kind')='request_envelope'",[],|r|r.get::<_,i64>(0)).unwrap()
    };
    let before = n();
    assert!(wb.retry_model_request(&card.id).is_err());
    assert_eq!(n(), before);
    assert_eq!(dispatch_count(), dispatch_before);
    assert_eq!(recv.sent().len(), 3);
    // Untampered, the same checkpoint in the same chronological order is
    // retryable: the original envelope is re-sent byte-identically and the
    // card recovers.
    wb.db
        .conn()
        .execute(
            "UPDATE events SET payload=?2 WHERE id=?1",
            rusqlite::params![cp, stored],
        )
        .unwrap();
    wb.db
        .conn()
        .execute(
            "UPDATE native_search_replay SET payload=?2 WHERE event_id=?1",
            rusqlite::params![cp, stored],
        )
        .unwrap();
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(recv.sent().len(), 4);
    assert_eq!(request_text(&recv.sent()[2]), request_text(&recv.sent()[3]));
    assert_eq!(view(&wb, &card.id).state, "recovered");
}

#[test]
fn r11_revision_public_dispatch_cannot_replace_a_damaged_local_witness() {
    // R11 round-2 review: an explicit retry without a Hook must re-verify the
    // local takeover witness (the bound origin_ref record), the original
    // attempt, and the complete input — even while a public dispatch event
    // for the same envelope exists. A damaged witness can never be
    // substituted by the public record alone.
    let tmp = tempfile::tempdir().unwrap();
    let mut wb = worker_wb(tmp.path());
    let recv = witnessed(vec![
        Step::Reply(tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Read"}),
        )])),
        Step::Reply(text_response("Draft.")),
        Step::Partial("Old partial.", http(401)),
        Step::Reply(text_response("Recovered draft.")),
    ]);
    wb.register_provider("default", recv.clone());
    assert!(wb.run_instance("a0", "Read paper").is_err());
    let card = turn_card(&wb);
    let (id, raw, state): (String, String, String) = wb
        .db
        .conn()
        .query_row(
            "SELECT request_id,origin_ref,request_state FROM usage WHERE origin_ref IS NOT NULL ORDER BY id DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(state, "failed");
    let dispatch_count = || {
        wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase') IN ('dispatch','continuation_dispatch')",[],|r|r.get::<_,i64>(0)).unwrap()
    };
    let dispatch_before = dispatch_count();
    assert!(dispatch_before > 0);
    let sends = || recv.sent().len();
    // The public dispatch stays untouched while the local witness is damaged.
    for broken in [
        serde_json::Value::Null,
        json!("not a record"),
        json!({"attempt":"forged","intent":null}),
    ] {
        wb.db
            .conn()
            .execute(
                "UPDATE usage SET origin_ref=?2 WHERE request_id=?1",
                rusqlite::params![id, broken.to_string()],
            )
            .unwrap();
        assert!(wb.retry_model_request(&card.id).is_err());
        assert_eq!(sends(), 3);
        assert_eq!(dispatch_count(), dispatch_before);
    }
    // The intact witness admits the retry on the same original envelope.
    wb.db
        .conn()
        .execute(
            "UPDATE usage SET origin_ref=?2 WHERE request_id=?1",
            rusqlite::params![id, raw],
        )
        .unwrap();
    wb.retry_model_request(&card.id).unwrap();
    assert_eq!(sends(), 4);
    assert_eq!(request_text(&recv.sent()[2]), request_text(&recv.sent()[3]));
    assert_eq!(view(&wb, &card.id).state, "recovered");
}
