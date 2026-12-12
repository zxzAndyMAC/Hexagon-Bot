use super::*;
use crate::provider::{
    handoff::{Adapter, Boundary, FixtureReceiver},
    ChatRequest, ModelProvider, ProviderError, StreamDelta, StreamSink,
};
use std::sync::atomic::{AtomicUsize, Ordering};

enum Fault {
    PartialOnFirst,
    PartialOnThird,
    EchoOnThird,
    NoReceipt,
    MissingCredential,
    EchoFragment,
    Withdraw(SkillHooks),
    Pause(std::path::PathBuf),
    RevokeScreen(std::path::PathBuf),
}

struct Receiver {
    responder: Arc<ScriptedProvider>,
    fault: Fault,
    entered: AtomicUsize,
}

impl ModelProvider for Receiver {
    fn is_scripted(&self) -> bool {
        true
    }
    fn complete(&self, req: &ChatRequest) -> Result<ChatResponse, ProviderError> {
        self.responder.complete(req)
    }
}

impl FixtureReceiver for Receiver {
    fn receive(
        &self,
        sink: &mut StreamSink<'_>,
        edge: &mut dyn Boundary,
    ) -> Result<ChatResponse, ProviderError> {
        let call = self.entered.fetch_add(1, Ordering::SeqCst) + 1;
        match &self.fault {
            Fault::MissingCredential => {
                return Err(ProviderError::MissingCredential("fixture".into()))
            }
            Fault::EchoFragment => {
                // A fragment cut mid-line with public context on both sides
                // evades line containment but still carries protected body.
                let _ = sink(&StreamDelta::Text(
                    "public context nstruction H02-A. trailing".into(),
                ));
                return Err(ProviderError::Refused(
                    "fixture fragment before handoff".into(),
                ));
            }
            Fault::Withdraw(hooks) => hooks.replace(vec![]),
            Fault::RevokeScreen(path) => {
                let db = crate::db::Db::open_current(path).unwrap();
                screen_consent(&db, false);
            }
            Fault::Pause(path) => {
                crate::orchestra::pause(
                    &crate::db::Db::open_current(path).unwrap(),
                    crate::PROJECT_ID,
                )
                .unwrap();
            }
            Fault::NoReceipt => {
                // The receiver saw the request, then lost the reply before peer acknowledgement.
                struct Lose<'a>(&'a mut dyn Boundary);
                impl Boundary for Lose<'_> {
                    fn receive_local(
                        &mut self,
                        take: Box<
                            dyn FnOnce(
                                    crate::turn::outbound::LocalTransfer,
                                )
                                    -> Option<crate::turn::outbound::LocalReceipt>
                                + '_,
                        >,
                    ) -> Result<(), ProviderError> {
                        self.0.receive_local(Box::new(|transfer| {
                            take(transfer);
                            None
                        }))
                    }
                }
                let ambiguous =
                    Adapter::Script(self.responder.clone()).stream(sink, &mut Lose(edge));
                // A malformed/unconfirmed responder can emit text even after losing its receipt.
                // Neither this frame nor an eventual answer may become a visible response.
                assert!(!sink(&StreamDelta::Text(
                    "unconfirmed synthetic frame".into()
                )));
                assert!(ambiguous.is_err());
                return Ok(text("unconfirmed synthetic answer"));
            }
            Fault::PartialOnFirst | Fault::PartialOnThird | Fault::EchoOnThird => {}
        }
        let result = Adapter::Script(self.responder.clone()).stream(sink, edge);
        if ((matches!(self.fault, Fault::PartialOnFirst) && call == 1)
            || (matches!(self.fault, Fault::PartialOnThird | Fault::EchoOnThird) && call == 3))
            && matches!(result, Err(ProviderError::ScriptExhausted))
        {
            if matches!(self.fault, Fault::EchoOnThird) {
                sink(&StreamDelta::Text("public filler ".repeat(7000)));
                sink(&StreamDelta::Text("Synthetic instruction ".into()));
                sink(&StreamDelta::Text("H02-A.".into()));
            } else {
                sink(&StreamDelta::Text("Partial comparison.".into()));
            }
            return Err(ProviderError::Refused(
                if matches!(self.fault, Fault::EchoOnThird) {
                    "Synthetic instruction H02-A.".into()
                } else {
                    "fixture response ended early".into()
                },
            ));
        }
        result
    }
}

fn register(
    wb: &mut crate::api::Workbench,
    responder: Arc<ScriptedProvider>,
    fault: Fault,
) -> Arc<Receiver> {
    let receiver = Arc::new(Receiver {
        responder,
        fault,
        entered: AtomicUsize::new(0),
    });
    crate::provider::handoff::remember_fixture(receiver.clone());
    wb.register_provider("default", receiver.clone());
    receiver
}

#[test]
fn closeout_skill_retry_preserves_bytes_partial_tool_receipt_and_attempts() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, success, pin) = file_fixture_with_pin(tmp.path());
    let responder = Arc::new(ScriptedProvider::new(vec![
        crate::turn::tool_response(vec![(
            "paper",
            "tasks",
            serde_json::json!({"action":"create","title":"Compare paper labels"}),
        )]),
        text("Provisional draft."),
    ]));
    register(&mut wb, responder.clone(), Fault::PartialOnThird);
    assert!(wb.run_instance("a0", "Inspect the print sample.").is_err());
    assert_eq!(responder.recorded().len(), 3);
    let card = recovery_card(&wb);
    let facts = |sql: &str| {
        wb.db
            .conn()
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    // revision15: R11 round-2 (turn.rs:398-417) withholds raw partial text from
    // the public payload on protected attempts; the preserved material lives in
    // the private replay object's checkpoint. Assert the withhold itself (public
    // NULL) plus the preserved copy — strictly stronger than the old location.
    assert_eq!(facts("SELECT COUNT(*) FROM events e JOIN native_search_replay r ON r.event_id=e.id WHERE json_extract(e.payload,'$.kind')='model_request_checkpoint' AND json_extract(r.payload,'$.checkpoint.partial_text')='Partial comparison.' AND json_extract(e.payload,'$.partial_text') IS NULL"),1);
    let original = serde_json::to_vec(&responder.recorded()[2]).unwrap();
    let tool_receipts = facts("SELECT COUNT(*) FROM events WHERE kind='tool_result'");
    assert!(tool_receipts > 0);
    let prior = crate::cards::get(&wb.db, &card).unwrap().payload;
    let once = facts(
        "SELECT COUNT(*) FROM hook_skill_receipts WHERE json_extract(snapshot,'$.mode')='suggest'",
    );
    assert_eq!(once, 1);
    drop(wb);
    let mut wb = crate::api::Workbench::open_evaluation_host(tmp.path()).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let entered = register(&mut wb, responder.clone(), Fault::MissingCredential);
    assert!(wb.retry_model_request(&card).is_err());
    assert_eq!(entered.entered.load(Ordering::SeqCst), 1);
    assert_eq!(responder.recorded().len(), 3);
    let held = crate::cards::get(&wb.db, &card).unwrap().payload;
    for field in ["history", "checkpoint_event_id", "packet"] {
        assert_eq!(prior[field], held[field], "{field}");
    }
    assert_eq!(held["packet"]["partial_text"], "Partial comparison.");
    wb.register_provider("default", success.clone());
    wb.retry_model_request(&card).unwrap();
    assert_eq!(success.recorded().len(), 1);
    assert_eq!(
        original,
        serde_json::to_vec(&success.recorded()[0]).unwrap()
    );
    let facts = |sql: &str| {
        wb.db
            .conn()
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(
        facts("SELECT COUNT(*) FROM events WHERE kind='tool_result'"),
        tool_receipts
    );
    assert_eq!(count(&wb, "skill_activated"), 1);
    assert_eq!(facts("SELECT COUNT(*) FROM hook_skill_receipts WHERE json_extract(snapshot,'$.mode')='suggest'"),once);
    assert_eq!(facts("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='reserved'"),1);
    let sql="SELECT u.request_id,a.envelope_id,a.witness_sha256 FROM hook_skill_delivery_attempts a JOIN usage u ON u.id=a.usage_row_id JOIN events e ON e.id=a.envelope_id WHERE json_type(e.payload,'$.task_closeout_check_id')='integer' AND u.origin_event_id=e.id AND u.origin_root=e.root_turn_id AND EXISTS(SELECT 1 FROM hook_skill_receipts r WHERE r.execution_key=a.execution_key AND json_extract(r.snapshot,'$.mode')='activate') ORDER BY u.id";
    let rows: Vec<(String, i64, String)> = wb
        .db
        .conn()
        .prepare(sql)
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(facts("SELECT COUNT(*) FROM hook_skill_delivery_attempts a JOIN events e ON e.id=a.envelope_id WHERE json_type(e.payload,'$.task_closeout_check_id')='integer'"),4);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, rows[1].1);
    assert_ne!(rows[0].0, rows[1].0);
    assert_ne!(rows[0].2, rows[1].2);
    assert_eq!(facts("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='dispatch'"),2);
    assert_eq!(
        facts("SELECT COUNT(*) FROM events WHERE payload LIKE '%Synthetic instruction H02-A.%'"),
        0
    );
    assert_eq!(facts("SELECT COUNT(*) FROM native_search_replay WHERE payload LIKE '%Synthetic instruction H02-A.%'"),0);
    // Original receipt can repair its relation without transmitting. A conflicting
    // witness for this exact primary key aborts the entire settlement.
    let n = count(&wb, "skill_activated");
    let id = &rows[1].0;
    activation::delivery::reconcile(&wb.db, id).unwrap();
    wb.db.conn().execute("DELETE FROM hook_skill_delivery_attempts WHERE usage_row_id=(SELECT id FROM usage WHERE request_id=?1)",[id]).unwrap();
    activation::delivery::reconcile(&wb.db, id).unwrap();
    // Simulate a crash after acceptance was durable but before settlement committed.
    wb.db
        .conn()
        .execute(
            "UPDATE usage SET request_state='pending' WHERE request_id=?1",
            [id],
        )
        .unwrap();
    wb.db.conn().execute("DELETE FROM hook_skill_delivery_attempts WHERE usage_row_id=(SELECT id FROM usage WHERE request_id=?1)",[id]).unwrap();
    crate::usage::recover_requests(&wb.db, tmp.path(), crate::PROJECT_ID).unwrap();
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM hook_skill_delivery_attempts a JOIN usage u ON u.id=a.usage_row_id WHERE u.request_id=?1 AND u.request_state='outcome_unknown' AND u.cost_known=0",[id],|r|r.get::<_,i64>(0)).unwrap(),2);
    // A conflict after one sibling was missing must roll back the other sibling's insert.
    let original = wb
        .db
        .conn()
        .query_row(
            "SELECT origin_ref FROM usage WHERE request_id=?1",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    let proof: serde_json::Value = serde_json::from_str(&original).unwrap();
    let executions: Vec<_> = proof["intent"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["reference"]["execution"].as_str().unwrap())
        .collect();
    assert_eq!(executions.len(), 2);
    wb.db.conn().execute("DELETE FROM hook_skill_delivery_attempts WHERE execution_key=?1 AND usage_row_id=(SELECT id FROM usage WHERE request_id=?2)",rusqlite::params![executions[0],id]).unwrap();
    wb.db.conn().execute("UPDATE hook_skill_delivery_attempts SET witness_sha256=?1 WHERE usage_row_id=(SELECT id FROM usage WHERE request_id=?2)",rusqlite::params!["0".repeat(64),id]).unwrap();
    let before = facts("SELECT COUNT(*) FROM events");
    assert!(activation::delivery::reconcile(&wb.db, id).is_err());
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM hook_skill_delivery_attempts WHERE usage_row_id=(SELECT id FROM usage WHERE request_id=?1)",[id],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(facts("SELECT COUNT(*) FROM events"), before);
    assert_eq!(count(&wb, "skill_activated"), n);
    assert_eq!(success.recorded().len(), 1);
}

#[test]
fn unknown_handoff_keeps_exposure_and_does_not_repeat_the_request() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let public = Arc::new(std::sync::Mutex::new(String::new()));
    let capture = public.clone();
    wb.set_turn_delta_hook(Some(Box::new(move |delta| {
        capture.lock().unwrap().push_str(&delta.text)
    })));
    let receiver = register(&mut wb, responder.clone(), Fault::NoReceipt);
    assert!(wb.run_instance("a0", "Check paper labels").is_err());
    assert_eq!(receiver.entered.load(Ordering::SeqCst), 1);
    let state: (String, bool) = wb
        .db
        .conn()
        .query_row(
            "SELECT request_state,cost_known FROM usage WHERE record_kind='request'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, ("outcome_unknown".into(), false));
    assert!(!public.lock().unwrap().contains("unconfirmed synthetic"));
    assert_eq!(
        wb.db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE payload LIKE '%unconfirmed synthetic frame%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    crate::usage::recover_requests(&wb.db, tmp.path(), crate::PROJECT_ID).unwrap();
    assert_eq!(responder.recorded().len(), 1);
    assert_eq!(count(&wb, "skill_activated"), 0);
    assert_eq!(count(&wb, "model_request_checkpoint"), 0);
}

#[test]
fn late_withdrawal_and_missing_credential_leave_no_delivery() {
    for missing in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut wb, responder, pin) = setup(tmp.path());
        wb.set_skill_hook_reviews(vec![pin]);
        let fault = if missing {
            Fault::MissingCredential
        } else {
            Fault::Withdraw(wb.ctx_for("a0", None).skill_hooks.clone())
        };
        let receiver = register(&mut wb, responder.clone(), fault);
        assert!(wb.run_instance("a0", "Inspect paper").is_err());
        assert_eq!(receiver.entered.load(Ordering::SeqCst), 1);
        assert!(responder.recorded().is_empty());
        let state:(String,i64,bool,String)=wb.db.conn().query_row("SELECT request_state,reserved_mc,cost_known,error_code FROM usage WHERE record_kind='request'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        assert_eq!(
            state,
            (
                "not_sent".into(),
                0,
                true,
                if missing {
                    "missing_credential"
                } else {
                    "hook_skill_not_sent"
                }
                .into()
            )
        );
        assert_eq!(count(&wb, "skill_activated"), 0);
        assert_eq!(count(&wb, "model_request_checkpoint"), 0);
    }
}

#[test]
fn late_stop_after_the_adapter_queue_books_not_sent() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder) = file_fixture(tmp.path());
    let path = wb.db.path().unwrap();
    register(&mut wb, responder.clone(), Fault::Pause(path));
    let _ = wb.run_instance("a0", "Inspect paper");
    assert!(responder.recorded().is_empty());
    assert_eq!(count(&wb, "skill_activated"), 0);
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM usage WHERE request_state='not_sent' AND reserved_mc=0 AND cost_known=1",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn witness_rejects_missing_and_divergent_usage_origin_or_receipt() {
    for mutation in [
        "UPDATE usage SET origin_event_id=NULL",
        "UPDATE usage SET origin_kind='project'",
        "UPDATE usage SET record_kind='legacy'",
        "UPDATE usage SET request_state='not_sent'",
        "UPDATE usage SET origin_root=origin_root+1",
        "UPDATE usage SET agent_id=NULL",
        "UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.project','another')",
        "UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.turn',-10)",
        "UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.stage','another')",
        "UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.request_sha256','another')",
        "UPDATE usage SET origin_ref=json_set(origin_ref,'$.intent.views[0].snapshot','another')",
        "UPDATE usage SET origin_ref=json_set(origin_ref,'$.attempt','another')",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (wb, receiver, pin) = setup(tmp.path());
        wb.set_skill_hook_reviews(vec![pin]);
        wb.run_turn("sample-role", "fixture").unwrap();
        let id: String = wb
            .db
            .conn()
            .query_row(
                "SELECT request_id FROM usage WHERE record_kind='request'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(activation::delivery::reconcile(&wb.db, "absent").is_err());
        wb.db.conn().execute(mutation, []).unwrap();
        let count_before = count(&wb, "skill_activated");
        assert!(
            activation::delivery::reconcile(&wb.db, &id).is_err(),
            "{mutation}"
        );
        assert_eq!(count(&wb, "skill_activated"), count_before);
        assert_eq!(receiver.recorded().len(), 1);
    }
}

#[test]
fn unknown_handoff_on_explicit_retry_blocks_further_transport() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, receiver, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let failed = Arc::new(ScriptedProvider::new(vec![]));
    wb.register_provider("default", failed.clone());
    assert!(wb.run_turn("sample-role", "sample").is_err());
    let card = recovery_card(&wb);
    let unproven = register(&mut wb, receiver.clone(), Fault::NoReceipt);
    assert!(wb.retry_model_request(&card).is_err());
    assert_eq!(unproven.entered.load(Ordering::SeqCst), 1);
    crate::usage::recover_requests(&wb.db, tmp.path(), crate::PROJECT_ID).unwrap();
    assert!(wb.retry_model_request(&card).is_err());
    assert_eq!(unproven.entered.load(Ordering::SeqCst), 1);
    assert_eq!(receiver.recorded().len(), 1);
    assert_eq!(failed.recorded().len(), 1);
    assert_eq!(
        wb.db
            .conn()
            .query_row(
                "SELECT COUNT(DISTINCT usage_row_id) FROM hook_skill_delivery_attempts",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}

#[test]
fn witness_rejects_damaged_checkpoint_identity_or_order_before_retry() {
    for edit in [
        "json_remove(payload,'$.checkpoint.hook_view','$.checkpoint.hook_original','$.checkpoint.hook_request_sha256')",
        "json_set(payload,'$.checkpoint.call',42)",
        "json_set(payload,'$.checkpoint.round',42)",
        "json_set(payload,'$.checkpoint.request.model_slot','other')",
        "json_set(payload,'$.checkpoint.hook_view[0]',json_extract(payload,'$.checkpoint.hook_view[1]'))",
        "json_set(payload,'$.checkpoint.hook_original.attempt','other')",
    ] {
        let tmp=tempfile::tempdir().unwrap();
        let (mut wb, receiver, pin)=setup(tmp.path());
        wb.set_skill_hook_reviews(vec![pin]);
        wb.register_provider("default",Arc::new(ScriptedProvider::new(vec![])));
        assert!(wb.run_turn("sample-role","fixture").is_err());
        let card=recovery_card(&wb);
        let sql=format!("UPDATE native_search_replay SET payload={edit} WHERE json_extract(payload,'$.kind')='model_request_checkpoint'");
        assert_eq!(wb.db.conn().execute(&sql,[]).unwrap(),1);
        wb.register_provider("default",receiver.clone());
        assert!(wb.retry_model_request(&card).is_err(),"{edit}");
        assert!(receiver.recorded().is_empty(),"{edit}");
        assert_eq!(count(&wb,"skill_activated"),1);
    }
}

fn file_fixture(root: &Path) -> (crate::api::Workbench, Arc<ScriptedProvider>) {
    let (wb, responder, _) = file_fixture_with_pin(root);
    (wb, responder)
}
fn file_fixture_with_pin(
    root: &Path,
) -> (
    crate::api::Workbench,
    Arc<ScriptedProvider>,
    ReviewedSkillHook,
) {
    let (sample, responder, mut pin) = setup(root);
    drop(sample);
    let wb = crate::api::Workbench::open_evaluation_host(root).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(root);
    wb.db
        .conn()
        .execute(
            "INSERT INTO agents(id,project_id,role) VALUES('a0',?1,'sample-role')",
            [&wb.project_id],
        )
        .unwrap();
    crate::orchestra::write_agent_status(&wb.db, &wb.project_id, "a0", false).unwrap();
    pin.session_id = wb.ensure_session().unwrap().session_id;
    pin.project_id = wb.project_id.clone();
    wb.set_skill_hook_reviews(vec![pin.clone()]);
    (wb, responder, pin)
}

fn screen_consent(db: &crate::db::Db, enabled: bool) {
    db.append_event(
        crate::PROJECT_ID,
        crate::trace::EventKind::System,
        serde_json::json!({
       "kind":"computer_control","action":if enabled {"enable"}else{"disable"},"actor":"owner",
       "enabled":enabled,"screen_to_selected_model":enabled}),
        None,
        None,
    )
    .unwrap();
}

#[test]
fn late_desktop_consent_after_receiver_queue_preserves_zero_attempt() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder) = file_fixture(tmp.path());
    let path = wb.db.path().unwrap();
    let recv = register(&mut wb, responder.clone(), Fault::RevokeScreen(path));
    screen_consent(&wb.db, true);
    let (ctx, req, _) = screen_request(&wb);
    assert!(crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).is_err());
    assert_eq!(recv.entered.load(Ordering::SeqCst), 1);
    assert!(responder.recorded().is_empty());
    assert_eq!(count(&wb, "skill_activated"), 0);
    assert_eq!(count(&wb, "model_request_checkpoint"), 0);
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM usage WHERE request_state='not_sent' AND reserved_mc=0 AND error_code='desktop_screenshot_consent_revoked'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn witness_scripted_receipt_covers_live_pixels_without_persisting_them() {
    let make = |data: &str, generation| ChatRequest {
        model_slot: "default".into(),
        tools: vec![],
        search_route: None,
        messages: vec![crate::provider::Message {
            role: crate::provider::Role::User,
            content: vec![ContentBlock::ComputerImage {
                media_type: "image/png".into(),
                data: data.into(),
                generation,
            }],
        }],
    };
    let original = make("synthetic-A", 1);
    let changed = make("synthetic-B", 1);
    let cleared = make("synthetic-A", 2);
    assert_eq!(
        serde_json::to_vec(&original).unwrap(),
        serde_json::to_vec(&changed).unwrap()
    );
    let hash = crate::provider::handoff::scripted_receipt;
    assert_ne!(hash(&original).unwrap(), hash(&changed).unwrap());
    assert_ne!(hash(&original).unwrap(), hash(&cleared).unwrap());
}

#[test]
fn revision_failure_echo_is_absent_from_spill_events_and_recovery_view() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, _, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let responder = Arc::new(ScriptedProvider::new(vec![
        crate::turn::tool_response(vec![(
            "paper",
            "tasks",
            serde_json::json!({"action":"create","title":"Check"}),
        )]),
        text("Draft."),
    ]));
    let public = Arc::new(std::sync::Mutex::new(String::new()));
    let capture = public.clone();
    wb.set_turn_delta_hook(Some(Box::new(move |delta| {
        let mut data = capture.lock().unwrap();
        data.push_str(&delta.text);
        data.push_str(&delta.thinking);
    })));
    register(&mut wb, responder.clone(), Fault::EchoOnThird);
    assert!(wb.run_instance("a0", "Check the paper").is_err());
    assert_eq!(responder.recorded().len(), 3);
    let card = crate::cards::get(&wb.db, &recovery_card(&wb)).unwrap();
    assert!(!card.payload.to_string().contains("Synthetic instruction"));
    assert!(!public.lock().unwrap().contains("Synthetic instruction"));
    let mut older = card.payload["packet"].clone();
    older["partial_text"] = serde_json::json!("Legacy partial: Synthetic instruction H02-A.");
    crate::cards::annotate(&wb.db, &card.id, &[("packet", older)]).unwrap();
    let view = wb.model_request_recovery_for_test(&card.id).unwrap();
    assert!(view.partial_text.is_none());
    assert!(!view.unfinished);
    crate::cards::annotate(
        &wb.db,
        &card.id,
        &[("packet", card.payload["packet"].clone())],
    )
    .unwrap();
    for table in ["events", "native_search_replay"] {
        let sql = format!(
            "SELECT count(*) FROM {table} WHERE payload LIKE '%Synthetic instruction H02-A.%'"
        );
        assert_eq!(
            wb.db
                .conn()
                .query_row(&sql, [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    if let Ok(files) = std::fs::read_dir(tmp.path().join(".hexagon/spill")) {
        for file in files.flatten().filter(|f| f.path().is_file()) {
            assert!(!std::fs::read_to_string(file.path())
                .unwrap()
                .contains("Synthetic instruction H02-A."));
        }
    }
}

#[test]
fn revision_mute_file_absence_invalid_json_or_nonfile_at_handoff() {
    for change in [
        "absent",
        "not a json document",
        "invalid boolean",
        "directory",
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (wb, recv, pin) = setup(tmp.path());
        wb.set_skill_hook_reviews(vec![pin]);
        let path = tmp.path().join(".hexagon/local/skill-mutes.json");
        crate::turn::outbound::set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
            if point == crate::turn::outbound::FixturePoint::Prepared {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                match change {
                    "absent" => (),
                    "directory" => std::fs::create_dir(&path).unwrap(),
                    "invalid boolean" => {
                        std::fs::write(&path, r#"{"sessions":{"a0":{"sample-guide":"on"}}}"#)
                            .unwrap()
                    }
                    _ => std::fs::write(&path, change).unwrap(),
                }
            }
        })));
        let result = wb.run_turn("sample-role", "sample");
        crate::turn::outbound::set_fixture_checkpoint(None);
        assert_eq!(result.is_ok(), change == "absent", "{change}");
        assert_eq!(recv.recorded().len(), usize::from(change == "absent"));
        assert_eq!(count(&wb, "skill_activated"), i64::from(change == "absent"));
    }
}

#[test]
fn revision_receiver_orders_pin_with_prepared_and_received_barriers() {
    use crate::turn::outbound::{set_fixture_checkpoint, FixturePoint};
    use std::sync::mpsc;
    use std::time::Duration;

    for before in [true, false] {
        let expected = if before {
            FixturePoint::Prepared
        } else {
            FixturePoint::Received
        };
        let tmp = tempfile::tempdir().unwrap();
        let (wb, recv, pin) = setup(tmp.path());
        wb.set_skill_hook_reviews(vec![pin]);
        let hooks = wb.ctx_for("a0", None).skill_hooks;
        let entered = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let entered_in_turn = entered.clone();
        let (point_tx, point_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        struct CheckpointGuard {
            release: mpsc::Sender<()>,
        }
        impl Drop for CheckpointGuard {
            fn drop(&mut self) {
                set_fixture_checkpoint(None);
                let _ = self.release.send(());
            }
        }
        let release_cleanup = release_tx.clone();
        let (wb, result) = std::thread::scope(|scope| {
            let turn = scope.spawn(move || {
                let _guard = CheckpointGuard {
                    release: release_cleanup,
                };
                set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
                    if point == expected {
                        let count = entered_in_turn.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                        let _ = point_tx.send(point);
                        if release_rx.recv_timeout(Duration::from_secs(10)).is_err() {
                            panic!(
                                "checkpoint release missing: expected={expected:?} observed={point:?} receiver_entered={count}"
                            );
                        }
                    }
                })));
                let result = wb.run_turn("sample-role", "Paper");
                (wb, result)
            });
            let observed = point_rx.recv_timeout(Duration::from_secs(10)).unwrap_or_else(|e| {
                panic!(
                    "checkpoint rendezvous missing: expected={expected:?} observed=none entered={} error={e}",
                    entered.load(std::sync::atomic::Ordering::SeqCst)
                )
            });
            assert_eq!(observed, expected);
            hooks.replace(vec![]);
            release_tx.send(()).unwrap();
            // The harness itself is bounded independently of each rendezvous wait.
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while !turn.is_finished() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "checkpoint harness expired: expected={expected:?} observed={observed:?} entered={}",
                    entered.load(std::sync::atomic::Ordering::SeqCst)
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            turn.join().unwrap()
        });
        assert!(
            point_rx.try_recv().is_err(),
            "unexpected extra checkpoint rendezvous after {expected:?}"
        );
        assert_eq!(entered.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(result.is_ok(), !before);
        let copies = recv.recorded();
        assert_eq!(copies.len(), usize::from(!before));
        assert_eq!(count(&wb, "skill_activated"), i64::from(!before));
        if before {
            assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM usage WHERE request_state='not_sent' AND reserved_mc=0 AND cost_known=1",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        } else {
            let (attempt,hash,wire):(String,String,String)=wb.db.conn().query_row(
            "SELECT u.request_id,json_extract(e.payload,'$.outbound_request_sha256'),json_extract(u.origin_ref,'$.accepted') FROM usage u JOIN events e ON e.id=u.origin_event_id WHERE u.id IN (SELECT usage_row_id FROM hook_skill_delivery_attempts)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
            assert!(!attempt.is_empty());
            assert_eq!(hash, crate::provider::handoff::sha256(&copies[0]).unwrap());
            assert_eq!(
                wire,
                crate::provider::handoff::scripted_receipt(&copies[0]).unwrap()
            );
        }
    }
}

#[test]
fn revision_preparation_and_committed_intent_recover_without_sending() {
    use crate::turn::outbound::{set_fixture_checkpoint, FixturePoint};
    for bound in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (wb, recv) = file_fixture(tmp.path());
        let path = wb.db.path().unwrap().to_path_buf();
        let cut = tmp.path().join("recovery-cut.db");
        let destination = cut.clone();
        set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
            if point
                == if bound {
                    FixturePoint::Bound
                } else {
                    FixturePoint::Prepared
                }
            {
                let db = crate::db::Db::open_current(&path).unwrap();
                db.conn()
                    .execute("VACUUM INTO ?1", [destination.to_str().unwrap()])
                    .unwrap();
            }
        })));
        let mut wb = wb;
        wb.register_provider("default", recv.clone());
        wb.run_instance("a0", "Read").unwrap();
        set_fixture_checkpoint(None);
        let project = wb.project_id.clone();
        drop(wb);
        let damaged = tmp.path().join("damaged-cut.db");
        std::fs::copy(&cut, &damaged).unwrap();
        let db = crate::db::Db::open_current(&cut).unwrap();
        let (id, raw): (String, String) = db
            .conn()
            .query_row(
                "SELECT request_id,origin_ref FROM usage WHERE request_state='pending'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["attempt"], id);
        assert!(v["accepted"].is_null());
        if bound {
            assert!(v["intent"].is_object())
        } else {
            assert_eq!(v["version"], "outbound-preparation/v1");
            assert!(v["intent"].is_null());
        }
        for _ in 0..2 {
            crate::usage::recover_requests(&db, tmp.path(), &project).unwrap();
        }
        let state: (String, bool) = db
            .conn()
            .query_row(
                "SELECT request_state,cost_known FROM usage WHERE request_id=?1",
                [&id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            state,
            if bound {
                ("outcome_unknown".into(), false)
            } else {
                ("not_sent".into(), true)
            }
        );
        assert_eq!(
            db.conn()
                .query_row(
                    "SELECT COUNT(*) FROM hook_skill_delivery_attempts",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind') IN ('skill_activated','skill_suggested')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
        if !bound {
            let db = crate::db::Db::open_current(&damaged).unwrap();
            db.conn().execute("UPDATE usage SET origin_ref=json_set(origin_ref,'$.scope_sha256','damaged') WHERE request_id=?1",[&id]).unwrap();
            crate::usage::recover_requests(&db, tmp.path(), &project).unwrap();
            assert_eq!(db.conn().query_row("SELECT count(*) FROM usage WHERE request_state='outcome_unknown' AND cost_known=0",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        }
        assert_eq!(recv.recorded().len(), 1);
    }
}

#[test]
fn revision_budget_last_request_passes_real_control_and_next_is_refused() {
    for (limit, allowance) in [(1, 6000), (2, 2000)] {
        let authority = tempfile::tempdir().unwrap();
        let work = authority.path().join(".hexagon/evaluation-runs");
        std::fs::create_dir_all(&work).unwrap();
        let tmp = tempfile::tempdir_in(work).unwrap();
        let (mut wb, _) = file_fixture(tmp.path());
        // Nested host/worker fixtures explicitly select the common container
        // before the evaluation host is created; no ambient parent is inferred.
        wb.ctx_for("a0", None)
            .skill_hooks
            .own_fixture(authority.path());
        // Evaluations deliberately deny reading project-private Skill files.
        // Use a real reserved R11 request with no Hook instead.
        std::fs::remove_file(tmp.path().join(".hexagon/hooks.json")).unwrap();
        let first = Arc::new(ScriptedProvider::new(vec![
            crate::turn::tool_response(vec![(
                "paper",
                "tasks",
                serde_json::json!({"action":"create","title":"Read"}),
            )]),
            text("Draft"),
        ]));
        wb.register_provider("default", first.clone());
        assert!(wb.run_instance("a0", "Read the label").is_err());
        assert_eq!(first.recorded().len(), 3);
        let card = recovery_card(&wb);
        let host = crate::api::Workbench::open_evaluation_host(authority.path()).unwrap();
        let limits = crate::evaluation::config::EvaluationLimits {
            total_mc: 20000000,
            pilot_mc: 2000000,
            run_mc: allowance,
            requests: limit,
            active_ms: 120000,
        };
        let price = crate::evaluation::DebugPrice {
            prompt_per_1k_mc: 1000,
            completion_per_1k_mc: 1000,
            prompt_bound: 1000,
            output_bound: 1000,
        };
        std::fs::write(tmp.path().join(".hexagon/evaluation-worker"), "fixture").unwrap();
        crate::evaluation::budget::bind_debug_activity(
            &host.db,
            authority.path(),
            tmp.path(),
            "paper",
            &limits,
            &price,
        )
        .unwrap();
        host.db
            .conn()
            .execute(
                "UPDATE evaluation_budget_runs SET request_limit=?1",
                [limit],
            )
            .unwrap();
        let run = crate::evaluation::EvaluationResult {
            version: 1,
            id: "paper".into(),
            task_id: "paper".into(),
            task_fingerprint: "sample".into(),
            workspace: tmp
                .path()
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            evidence_kind: "synthetic".into(),
            state: "started".into(),
            flow_completed: false,
            independent_passed: false,
            owner_exception: false,
            acceptance: None,
            git_baseline: None,
            elapsed_ms: 0,
            error: None,
        };
        host.db
            .conn()
            .execute(
                "INSERT INTO evaluation_runs(id,task_json,result_json) VALUES('paper','{}',?1)",
                [serde_json::to_string(&run).unwrap()],
            )
            .unwrap();
        crate::evaluation::control::install(&host.db, authority.path(), &run, 120000).unwrap();
        let mut done = text("Done");
        done.usage = crate::provider::Usage {
            prompt_tokens: 1000,
            completion_tokens: 1000,
            prompt_reported: true,
            completion_reported: true,
            ..Default::default()
        };
        let recv = Arc::new(ScriptedProvider::new(vec![done]));
        let missing = register(&mut wb, recv.clone(), Fault::MissingCredential);
        assert!(wb.retry_model_request(&card).is_err());
        assert_eq!(missing.entered.load(Ordering::SeqCst), 1);
        assert!(recv.recorded().is_empty());
        let held: String = host
            .db
            .conn()
            .query_row(
                "SELECT local_request_id FROM evaluation_budget_requests WHERE state='not_sent'
            AND held_mc=0 AND known_mc=0 AND dispatch_started=0",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM usage WHERE request_id=?1 AND request_state='not_sent' AND cost_known=1 AND reserved_mc=0",[&held],|r|r.get::<_,i64>(0)).unwrap(),1);
        assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.attempt_id')=?1",[&held],|r|r.get::<_,i64>(0)).unwrap(),0);
        wb.register_provider("default", recv.clone());
        let result = wb.retry_model_request(&card);
        assert_eq!(recv.recorded().len(), 1, "{result:?}");
        assert_eq!(
            crate::provider::handoff::sha256(&recv.recorded()[0]).unwrap(),
            crate::provider::handoff::sha256(&first.recorded()[2]).unwrap()
        );
        assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='dispatch'",[],|r|r.get::<_,i64>(0)).unwrap(),2);
        assert_eq!(host.db.conn().query_row("SELECT COUNT(*) FROM evaluation_budget_requests WHERE state='known' AND known_mc=2000 AND dispatch_started=1",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        assert!(crate::evaluation::control::checkpoint(tmp.path()).is_err());
        assert!(crate::evaluation::budget::admit(
            &wb.ctx_for("a0", None),
            recv.as_ref(),
            "request-extra",
            "turn",
            None
        )
        .is_err());
        assert_eq!(recv.recorded().len(), 1);
    }
}

fn protected_sample(
    wb: &crate::api::Workbench,
    tool_count: usize,
) -> (crate::tools::ToolContext, ChatRequest, i64) {
    fixture_request(
        wb,
        tool_count,
        ContentBlock::Text {
            text: "Compare the labels.".into(),
            citations: None,
        },
    )
}
fn screen_request(wb: &crate::api::Workbench) -> (crate::tools::ToolContext, ChatRequest, i64) {
    fixture_request(
        wb,
        0,
        ContentBlock::ComputerImage {
            media_type: "image/png".into(),
            data: "synthetic-pixels".into(),
            generation: crate::desktop::actions::capture_generation(),
        },
    )
}
fn fixture_request(
    wb: &crate::api::Workbench,
    tool_count: usize,
    input: ContentBlock,
) -> (crate::tools::ToolContext, ChatRequest, i64) {
    let session = wb.ensure_session().unwrap();
    let mut ctx = wb.ctx_for("a0", None);
    let root = wb
        .db
        .append_event(
            &wb.project_id,
            crate::trace::EventKind::TurnStarted,
            serde_json::json!({"subagent":false}),
            Some("a0"),
            None,
        )
        .unwrap();
    ctx.trigger_turn_id = Some(root);
    ctx.activation_root_turn_id = Some(root);
    ctx.hook_session = Some(session.session_id);
    let hooks = activation::lifecycle(&wb.db, &ctx, Instance::SessionStart {}).unwrap();
    let mut req = ChatRequest {
        model_slot: "default".into(),
        tools: vec![],
        search_route: None,
        messages: vec![crate::provider::Message {
            role: crate::provider::Role::User,
            content: vec![input],
        }],
    };
    let tools: Vec<_> = (0..tool_count)
        .map(|i| crate::provider::ToolDef {
            name: format!("fixture_{i:05}"),
            description: "Local format".into(),
            input_schema: serde_json::json!({"type":"object"}),
        })
        .collect();
    req.tools = tools;
    ctx.hook_view = activation::inject(&wb.db, &ctx, &hooks, &mut req.messages, |_| true).unwrap();
    assert!(!ctx.hook_view.is_empty());
    // rev6: verify_envelope_span rejects witness-only projections (outbound_*
    // fields without the six body keys). The fixture must write the same
    // complete inline envelope the production path emits, then layer the
    // fixture-only fields on top.
    let mut payload = crate::turn::request_envelope(0, &req, &req.messages, &[]);
    payload["turn_id"] = serde_json::json!(root);
    payload["activation_root_turn_id"] = serde_json::json!(root);
    payload["tool_names"] =
        serde_json::json!(req.tools.iter().map(|t| &t.name).collect::<Vec<_>>());
    activation::delivery::envelope_fields(&mut payload, 0, &req, &ctx.hook_view).unwrap();
    let env = wb
        .db
        .append_event(
            &wb.project_id,
            crate::trace::EventKind::System,
            payload,
            Some("a0"),
            None,
        )
        .unwrap();
    ctx.request_origin = Some(crate::usage::RequestOrigin::Envelope(env));
    (ctx, req, env)
}

#[test]
fn revision_large_envelope_verified_on_send_and_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, recv) = file_fixture(tmp.path());
    wb.register_provider("default", recv.clone());
    let (ctx, req, env) = protected_sample(&wb, 6000);
    let pointer: String = wb
        .db
        .conn()
        .query_row("SELECT payload FROM events WHERE id=?1", [env], |r| {
            r.get(0)
        })
        .unwrap();
    let value: serde_json::Value = serde_json::from_str(&pointer).unwrap();
    let path = Path::new(value["spilled"].as_str().unwrap());
    let original = std::fs::read(path).unwrap();
    assert!(original.len() > 65536);
    crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
    assert_eq!(recv.recorded().len(), 1);
    let id: String = wb
        .db
        .conn()
        .query_row(
            "SELECT request_id FROM usage WHERE origin_event_id=?1",
            [env],
            |r| r.get(0),
        )
        .unwrap();
    let mut corrupt = original.clone();
    let n = corrupt.len();
    corrupt[n / 2] ^= 1;
    for bytes in [None, Some(corrupt)] {
        if let Some(bytes) = bytes {
            std::fs::write(path, bytes).unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
        assert!(activation::delivery::reconcile(&wb.db, &id).is_err());
        assert!(crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).is_err());
        assert_eq!(recv.recorded().len(), 1);
    }
    std::fs::write(path, &original).unwrap();
    activation::delivery::reconcile(&wb.db, &id).unwrap();
    let changed = path.to_owned();
    crate::turn::outbound::set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
        if point == crate::turn::outbound::FixturePoint::Bound {
            std::fs::write(&changed, b"replacement").unwrap();
        }
    })));
    let denied = crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req);
    crate::turn::outbound::set_fixture_checkpoint(None);
    assert!(denied.is_err());
    assert_eq!(recv.recorded().len(), 1);
}

#[test]
fn revision_old_0077_two_attempts_then_only_new_receipt_is_linked() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, _) = file_fixture(tmp.path());
    let recv = Arc::new(ScriptedProvider::new(vec![
        text("First"),
        text("Second"),
        text("Third"),
    ]));
    wb.register_provider("default", recv.clone());
    let (ctx, req, env) = protected_sample(&wb, 0);
    for _ in 0..2 {
        crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
    }
    assert_eq!(recv.recorded().len(), 2);
    let file = wb.db.path().unwrap().to_owned();
    // Construct the state a 0077 host could actually have persisted. Keep the real
    // parent, independently frozen snapshots, request envelopes and usage scope.
    // A faithful 0077 downgrade must strip every post-0077 artifact, not just the
    // migration row: rev15-a20 went red here (log sha256 1c8cafeb1468ed0e8fcc2727ea4055cac08a97d2487875bf8c03b248a1e4dba6)
    // because the row-only strip left '0079_hook_skill_freeze_state' in
    // schema_migrations and its freeze_state column in hook_skill_receipts —
    // open_current probes MIGRATIONS.last() (0079 since rev15) and read the
    // leftover row as current. create_migrated_until was evaluated and rejected:
    // it builds an empty schema-only db, while this test needs the rows real
    // turns just persisted (envelopes, deliveries, usage scope).
    // Strip every post-0077 artifact by diffing against a scratch 0077 schema,
    // not by hard-coding: 2026-12-12 the R2 kernel migrations (0090-0097) broke
    // this test deterministically in two full legs because the hard-coded strip
    // predated them — open_current probes MIGRATIONS.last() (0097 since R2-P5c),
    // whose row survived untouched, so the downgrade stopped erroring and the
    // failure masqueraded as a flake. A future post-0077 migration must make
    // this strip fail loudly at diff time, never silently pass.
    {
        let scratch_dir = tempfile::tempdir().unwrap();
        let scratch = crate::db::Db::create_migrated_until(
            &scratch_dir.path().join("s0077.db"),
            "0077_hook_skill_receipts",
        );
        let inventory = |conn: &rusqlite::Connection| -> (
            std::collections::BTreeMap<String, Vec<String>>,
            Vec<String>,
        ) {
            let mut st = conn
                .prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                )
                .unwrap();
            let tables: Vec<String> = st
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            let mut cols = std::collections::BTreeMap::new();
            for t in &tables {
                let mut cst = conn
                    .prepare(&format!("PRAGMA table_info(\"{t}\")"))
                    .unwrap();
                let names: Vec<String> = cst
                    .query_map([], |r| r.get(1))
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                cols.insert(t.clone(), names);
            }
            let versions: Vec<String> = conn
                .prepare("SELECT version FROM schema_migrations")
                .unwrap()
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            (cols, versions)
        };
        let (scratch_cols, scratch_versions) = inventory(&scratch);
        let (fixture_cols, _) = inventory(wb.db.conn());
        let mut strip = String::from("PRAGMA foreign_keys=OFF;\n");
        for (table, cols) in &fixture_cols {
            // id_counters is runtime-lazily created (next_id), not migration-owned:
            // a real 0077 host has it with live counter state — dropping it reset
            // request ids and collided usage.request_id on the post-downgrade turn.
            if table == "id_counters" {
                continue;
            }
            match scratch_cols.get(table) {
                None => strip.push_str(&format!("DROP TABLE \"{table}\";\n")),
                Some(want) => {
                    for c in cols.iter().filter(|c| !want.contains(c)) {
                        strip.push_str(&format!("ALTER TABLE \"{table}\" DROP COLUMN \"{c}\";\n"));
                    }
                }
            }
        }
        let keep = scratch_versions
            .iter()
            .map(|v| format!("'{v}'"))
            .collect::<Vec<_>>()
            .join(",");
        strip.push_str(&format!(
            "DELETE FROM schema_migrations WHERE version NOT IN ({keep});\n"
        ));
        strip.push_str("UPDATE usage SET origin_ref=NULL WHERE record_kind='request';\n");
        strip.push_str("PRAGMA foreign_keys=ON;");
        wb.db.conn().execute_batch(&strip).unwrap();
    }
    let parents: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM hook_skill_deliveries WHERE request_id=?1",
            [env],
            |r| r.get(0),
        )
        .unwrap();
    let last: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT MAX(id) FROM usage WHERE origin_event_id=?1",
            [env],
            |r| r.get(0),
        )
        .unwrap();
    drop(wb);
    assert!(crate::db::Db::open_current(&file).is_err());
    let db = crate::db::Db::open(&file).unwrap();
    assert_eq!(
        db.conn()
            .query_row(
                "SELECT COUNT(*) FROM hook_skill_delivery_attempts",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    crate::turn::stream_request_for_test(&db, &ctx, recv.as_ref(), &req).unwrap();
    assert_eq!(recv.recorded().len(), 3);
    let (all,fresh,verified):(i64,i64,i64)=db.conn().query_row("SELECT COUNT(*),SUM(a.usage_row_id>?1),SUM(length(a.witness_sha256)=64 AND a.envelope_id=?2 AND u.origin_event_id=a.envelope_id) FROM hook_skill_delivery_attempts a JOIN usage u ON u.id=a.usage_row_id",rusqlite::params![last,env],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!((all, fresh, verified), (parents, parents, parents));
    assert!(parents > 0);
    assert_eq!(db.conn().query_row("SELECT COUNT(*) FROM usage WHERE record_kind='request' AND origin_event_id=?1 AND id<=?2 AND origin_ref IS NULL",rusqlite::params![env,last],|r|r.get::<_,i64>(0)).unwrap(),2);
    assert_eq!(db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='skill_activated'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}

#[test]
fn revision_joint_http_refuses_both_protocols_before_credentials_or_transport() {
    use crate::credentials::{CredError, CredentialStore};
    struct Unused;
    impl CredentialStore for Unused {
        fn get(&self, _: &str) -> Result<Option<String>, CredError> {
            panic!("protected HTTP attempted credential acquisition")
        }
        fn set(&self, _: &str, _: &str) -> Result<(), CredError> {
            unreachable!()
        }
        fn delete(&self, _: &str) -> Result<(), CredError> {
            unreachable!()
        }
    }
    for protocol in [
        crate::provider::ProviderKind::OpenAi,
        crate::provider::ProviderKind::Anthropic,
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut wb, recv) = file_fixture(tmp.path());
        let (ctx, req, env) = protected_sample(&wb, 0);
        let http = Arc::new(crate::provider::HttpProvider::new(
            protocol,
            "http://127.0.0.1:1".into(),
            "fixture".into(),
            "never-read".into(),
            Arc::new(Unused),
            Default::default(),
        ));
        wb.register_provider("default", http.clone());
        assert!(crate::turn::stream_request_for_test(&wb.db, &ctx, http.as_ref(), &req).is_err());
        assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM usage WHERE origin_event_id=?1 AND request_state='not_sent' AND reserved_mc=0 AND cost_known=1 AND error_code='outbound_unverified_adapter'",[env],|r|r.get::<_,i64>(0)).unwrap(),1);
        assert_eq!(count(&wb, "skill_activated"), 0);
        wb.register_provider("default", recv.clone());
        crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
        assert_eq!(recv.recorded().len(), 1);
    }
}

#[test]
fn revision_pin_revoked_while_closeout_waits_for_task_board() {
    use crate::turn::outbound::{set_fixture_checkpoint, FixturePoint};
    use std::sync::{mpsc, Barrier};
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, _, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let ctx = wb.ctx_for("a0", None);
    let board = ctx.tasks;
    let pins = ctx.skill_hooks;
    let recv = Arc::new(ScriptedProvider::new(vec![
        crate::turn::tool_response(vec![(
            "paper",
            "tasks",
            serde_json::json!({"action":"create","title":"Compare"}),
        )]),
        text("Draft"),
        text("Should not arrive"),
    ]));
    wb.register_provider("default", recv.clone());
    let ready = Arc::new(Barrier::new(2));
    let acquired = ready.clone();
    let (start, begin) = mpsc::channel();
    let (blocked, wait) = mpsc::channel();
    let writer = std::thread::spawn(move || {
        begin
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        board.hold_for_fixture(|| {
            acquired.wait();
            wait.recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            pins.replace(vec![]);
        });
    });
    let queued = std::cell::Cell::new(false);
    set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
        if point == FixturePoint::BeforeReview && !queued.replace(true) {
            start.send(()).unwrap();
            ready.wait();
        }
        if point == FixturePoint::BoardQueued {
            blocked.send(()).unwrap();
        }
    })));
    let outcome = wb.run_instance("a0", "Read paper");
    set_fixture_checkpoint(None);
    writer.join().unwrap();
    assert!(outcome.is_err());
    assert_eq!(recv.recorded().len(), 2);
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM usage u JOIN events e ON e.id=u.origin_event_id WHERE json_type(e.payload,'$.task_closeout_check_id')='integer' AND u.request_state='not_sent' AND u.cost_known=1 AND u.reserved_mc=0",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM events WHERE json_extract(payload,'$.kind')='task_closeout_check' AND json_extract(payload,'$.phase')='dispatch'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}

#[test]
fn revision_unenrolled_script_refuses_protected_and_preserves_ordinary_send() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, recv, pin) = file_fixture_with_pin(tmp.path());
    drop(first);
    let mut wb = crate::api::Workbench::open_evaluation_host(tmp.path()).unwrap();
    wb.set_skill_hook_reviews(vec![pin]);
    wb.register_provider("default", recv.clone());
    let (ctx, req, env) = protected_sample(&wb, 0);
    assert!(crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).is_err());
    assert!(recv.recorded().is_empty());
    assert_eq!(count(&wb, "skill_activated"), 0);
    assert_eq!(wb.db.conn().query_row("SELECT COUNT(*) FROM usage WHERE origin_event_id=?1 AND request_state='not_sent' AND error_code='outbound_unverified_adapter'",[env],|r|r.get::<_,i64>(0)).unwrap(),1);
    let ordinary = ChatRequest {
        model_slot: "default".into(),
        tools: vec![],
        search_route: None,
        messages: vec![crate::provider::Message {
            role: crate::provider::Role::User,
            content: vec![ContentBlock::Text {
                text: "Ordinary label".into(),
                citations: None,
            }],
        }],
    };
    crate::turn::stream_request_for_test(&wb.db, &wb.ctx_for("a0", None), recv.as_ref(), &ordinary)
        .unwrap();
    assert_eq!(recv.recorded().len(), 1);
    assert_eq!(
        crate::provider::handoff::sha256(&recv.recorded()[0]).unwrap(),
        crate::provider::handoff::sha256(&ordinary).unwrap()
    );
}

#[test]
fn revision_clear_generation_ordered_before_or_after_real_local_receipt() {
    use crate::turn::outbound::{set_fixture_checkpoint, FixturePoint};
    for before in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let (mut wb, recv) = file_fixture(tmp.path());
        let project = tmp.path().to_owned();
        let path = wb.db.path().unwrap().to_owned();
        wb.register_provider("default", recv.clone());
        screen_consent(&wb.db, true);
        let (ctx, req, env) = screen_request(&wb);

        let initial = crate::desktop::actions::capture_generation();
        set_fixture_checkpoint(Some(Box::new(move |p, _db, _ctx| {
            if p == if before {
                FixturePoint::Prepared
            } else {
                FixturePoint::Received
            } {
                let conn = crate::db::Db::open_current(&path).unwrap();
                crate::desktop::actions::control(
                    &conn,
                    &project,
                    crate::desktop::actions::DesktopControl::ClearScreenshots,
                )
                .unwrap();
            }
        })));
        let outcome = crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req);
        set_fixture_checkpoint(None);
        assert!(crate::desktop::actions::capture_generation() > initial);
        assert_eq!(outcome.is_ok(), !before);
        assert_eq!(recv.recorded().len(), usize::from(!before));
        assert_eq!(count(&wb, "skill_activated"), i64::from(!before));
        if before {
            assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM usage WHERE origin_event_id=?1 AND request_state='not_sent' AND error_code='desktop_screenshot_consent_revoked'",[env],|r|r.get::<_,i64>(0)).unwrap(),1);
        } else {
            let receipt:String=wb.db.conn().query_row("SELECT json_extract(origin_ref,'$.accepted') FROM usage WHERE origin_event_id=?1",[env],|r|r.get(0)).unwrap();
            assert_eq!(
                receipt,
                crate::provider::handoff::scripted_receipt(&recv.recorded()[0]).unwrap()
            );
        }
    }
}

#[test]
fn revision_skill_only_credential_refusal_keeps_witness_and_old_partial() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, success, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let first = Arc::new(ScriptedProvider::new(vec![]));
    register(&mut wb, first.clone(), Fault::PartialOnFirst);
    assert!(wb.run_turn("sample-role", "Check paper").is_err());
    let card = recovery_card(&wb);
    let old = crate::cards::get(&wb.db, &card).unwrap().payload;
    assert_eq!(old["packet"]["partial_text"], "Partial comparison.");
    register(&mut wb, first.clone(), Fault::MissingCredential);
    assert!(wb.retry_model_request(&card).is_err());
    assert_eq!(first.recorded().len(), 1);
    let held = crate::cards::get(&wb.db, &card).unwrap().payload;
    for field in ["packet", "checkpoint_event_id", "history"] {
        assert_eq!(held[field], old[field]);
    }
    wb.register_provider("default", success.clone());
    wb.retry_model_request(&card).unwrap();
    assert_eq!(success.recorded().len(), 1);
    assert_eq!(
        crate::provider::handoff::sha256(&success.recorded()[0]).unwrap(),
        crate::provider::handoff::sha256(&first.recorded()[0]).unwrap()
    );
}

#[test]
fn revision_write_sides_order_before_or_after_the_receiver_handoff() {
    // R11 round-2 review: each applicable write side mutates either before
    // the receiver's authority lease (must refuse, zero attempts) or after
    // the receipt (the handed-off attempt fact stands). Skill saves and mute
    // writes take the fixture lease; session writes are ordered by SQLite.
    use crate::turn::outbound::{set_fixture_checkpoint, FixturePoint};
    for before in [true, false] {
        for side in [
            "source",
            "mute",
            "project_pause",
            "session_host_pause",
            "deny",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let (wb, recv, pin) = setup(tmp.path());
            let root = tmp.path().to_path_buf();
            wb.set_skill_hook_reviews(vec![pin]);
            set_fixture_checkpoint(Some(Box::new(move |point, db, ctx| {
                let db = db.unwrap();
                if point
                    == if before {
                        FixturePoint::Prepared
                    } else {
                        FixturePoint::Received
                    }
                {
                    match side {
                        "source" => crate::skills::save_skill_at(
                            &root.join(".hexagon/skills"),
                            "sample-guide",
                            "fixture",
                            "REPLACED INSTRUCTIONS",
                        )
                        .unwrap(),
                        // rev8 root-cause: protected_muted consults
                        // stage_run_id-or-agent_id ∪ "*", never the hook
                        // session_id — a mute keyed by pin.session_id is
                        // legitimately out of scope. Key the write under the
                        // scope the send path actually consults (the live
                        // skill-mutes.json bytes are re-read each recheck).
                        "mute" => crate::skills::SkillMutes::load(&root)
                            .set(
                                ctx.unwrap()
                                    .stage_run_id
                                    .as_deref()
                                    .unwrap_or(ctx.unwrap().agent_id.as_str()),
                                "sample-guide",
                                false,
                            )
                            .unwrap(),
                        "deny" => {
                            db.conn()
                                .execute(
                                    "INSERT INTO permission_rules(id,project_id,tool,shape,effect,scope) VALUES('r11-deny',?1,'load_skill','*','deny','project')",
                                    [crate::PROJECT_ID],
                                )
                                .unwrap();
                        }
                        // rev14 (PM 裁决 C + refinement): project_pause and
                        // session_host_pause are distinct write sides on
                        // distinct gates. project_pause lands on halted()'s
                        // first disjunct — is_paused (turn.rs:241 →
                        // orchestra.rs:367, events kind='paused' project 'p1')
                        // inside authorize (outbound.rs:79) — classified
                        // Ok(TurnOutcome::Interrupted) (turn.rs:2276, 票 04).
                        // session_host_pause uses the production primitive
                        // session_host::transition(Running→Pause→Paused,
                        // "owner_paused"; session_host.rs:758): the recheck gate
                        // reads session_host::current (activation.rs:606) — the
                        // is_current=1 row — and refuses hook_session_changed →
                        // real Err. Its System-kind emit (session_host.rs:892)
                        // never touches the paused/resumed journal. Both writes
                        // commit on the send's own &Connection at Prepared —
                        // _db_scope's BEGIN IMMEDIATE (:192) only succeeds in
                        // autocommit.
                        "project_pause" => crate::orchestra::pause(db, crate::PROJECT_ID).unwrap(),
                        "session_host_pause" => {
                            let sid = crate::session_host::current(db, crate::PROJECT_ID)
                                .unwrap()
                                .unwrap()
                                .session_id;
                            crate::session_host::transition(
                                db,
                                &sid,
                                crate::session_host::Transition::Pause,
                                0,
                            )
                            .unwrap();
                        }
                        other => unreachable!("unmapped writers side {other}"),
                    }
                }
            })));
            let result = wb.run_turn("sample-role", "Paper");
            set_fixture_checkpoint(None);
            // Capture the zero-send evidence BEFORE the classification assert
            // so a panic can never swallow it; every message carries the full
            // outcome + counts (PM 裁决 C #1).
            let recorded = recv.recorded().len();
            let activated = count(&wb, "skill_activated");
            if before {
                // The invariant is "no bytes sent": refusal-class gates
                // surface Err; the project_pause arm's owner-stop is classified
                // Ok(Interrupted) (票 04) — an uncaught Finished is neither,
                // so it stays red on this assert AND on recorded.
                let stopped = if side == "project_pause" {
                    matches!(&result, Err(_) | Ok(crate::turn::TurnOutcome::Interrupted))
                } else {
                    result.is_err()
                };
                assert!(
                    stopped,
                    "{side} before: outcome={result:?} recorded={recorded} activated={activated}"
                );
                assert_eq!(recorded, 0, "{side} before: outcome={result:?}");
                assert_eq!(
                    activated, 0,
                    "{side} before: outcome={result:?} recorded={recorded}"
                );
            } else {
                // The write landed after the receipt: one attempt fact stands.
                assert_eq!(recorded, 1, "{side} after: outcome={result:?}");
                if matches!(side, "source" | "mute") {
                    assert!(result.is_ok(), "{side} after: outcome={result:?}");
                    assert_eq!(activated, 1, "{side} after: outcome={result:?}");
                }
            }
        }
    }
}

#[test]
fn revision_fragmented_partial_and_observation_stay_protected() {
    // A failed protected attempt's partial can hold a mid-line fragment of the
    // Skill body with public context. It must never reach public events,
    // ordinary spill, the recovery view, or public output — and reopening the
    // workbench must not change that.
    let tmp = tempfile::tempdir().unwrap();
    // File-backed fixture: the reopen leg below re-reads .hexagon/state.db,
    // which setup()'s in-memory Db never writes (Stage A1 red: NotFound q1).
    let (mut wb, responder, _pin) = file_fixture_with_pin(tmp.path());
    let public = Arc::new(std::sync::Mutex::new(String::new()));
    let capture = public.clone();
    wb.set_turn_delta_hook(Some(Box::new(move |delta| {
        let mut data = capture.lock().unwrap();
        data.push_str(&delta.text);
        data.push_str(&delta.thinking);
    })));
    let _recv = register(&mut wb, responder.clone(), Fault::EchoFragment);
    assert!(wb.run_turn("sample-role", "Check paper").is_err());
    assert!(responder.recorded().is_empty());
    assert!(!public.lock().unwrap().contains("H02-A"));
    let clean = |wb: &crate::api::Workbench| {
        wb.db
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM events WHERE payload LIKE '%H02-A%' OR payload LIKE '%nstruction H02%'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
    };
    assert_eq!(clean(&wb), 0);
    // No checkpoint survives a pre-handoff refusal; the fragment exists
    // nowhere outside the protected boundary.
    let card = recovery_card(&wb);
    let held = crate::cards::get(&wb.db, &card).unwrap();
    assert!(held.payload["packet"]["partial_text"].is_null());
    let view = wb.model_request_recovery_for_test(&card).unwrap();
    assert!(view.partial_text.is_none());
    if let Ok(files) = std::fs::read_dir(tmp.path().join(".hexagon/spill")) {
        for file in files.flatten().filter(|f| f.path().is_file()) {
            assert!(!std::fs::read_to_string(file.path())
                .unwrap()
                .contains("H02-A"));
        }
    }
    drop(wb);
    let wb = crate::api::Workbench::open_evaluation_host(tmp.path()).unwrap();
    assert_eq!(clean(&wb), 0);
    let view = wb.model_request_recovery_for_test(&card).unwrap();
    assert!(view.partial_text.is_none());
}

#[test]
fn revision_success_observation_withholds_protected_body() {
    // A successful protected attempt's observation event keeps only a
    // verifiably-safe public summary; the raw reply stays inside the
    // protected boundary.
    let tmp = tempfile::tempdir().unwrap();
    let (wb, _, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    assert_eq!(
        wb.run_turn("sample-role", "Paper").unwrap(),
        crate::turn::TurnOutcome::Finished
    );
    let rows: Vec<String> = {
        let mut stmt = wb
            .db
            .conn()
            .prepare(
                "SELECT payload FROM events WHERE json_extract(payload,'$.kind')='activation_observation'",
            )
            .unwrap();
        stmt.query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert!(!rows.is_empty());
    let mut withheld = 0;
    for payload in rows {
        assert!(!payload.contains("Synthetic instruction"));
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        for block in payload["content"].as_array().unwrap() {
            if let Some(text) = block["text"].as_str() {
                assert_eq!(text, "[protected skill response withheld]");
                withheld += 1;
            }
        }
    }
    assert!(withheld > 0, "no withheld observation row");
}

#[test]
fn revision_load_skill_rules_apply_only_to_provable_shapes() {
    // R11 round-3 review: load_skill joins the shape grammar on `name`. A deny
    // rule whose shape provably covers the Skill refuses before the handoff
    // (zero recorded sends); rules whose tool, shape, scope or agent cannot
    // cover this call enlarge nothing — the ordinary gates decide alone.
    for (rule, refuse) in [
        ("('r1','p1','load_skill','*','deny','project')", true),
        ("('r1','p1','load_skill','sample-*','deny','project')", true),
        (
            "('r1','p1','load_skill','exact:sample-guide','deny','project')",
            true,
        ),
        // Pre-existing fs_read grammar stays: a matching deny still refuses.
        // Control shape must be '**', not '*' — glob_match's single '*' stops
        // at '/', and the evaluated path is the absolute canonical_source, so
        // a bare '*' can never hit it and the deny would silently not fire.
        ("('r1','p1','fs_read','**','deny','project')", true),
        ("('r1','p1','load_skill','other-*','deny','project')", false),
        (
            "('r1','p1','load_skill','exact:other-guide','deny','project')",
            false,
        ),
        ("('r1','p1','bash','*','deny','project')", false),
        ("('r1','p1','load_skill','*','allow','project')", false),
        ("('r1','p1','fs_read','/nowhere/*','deny','project')", false),
        ("('r1','p1','load_skill','*','deny','project','a9')", false),
        (
            "('r1','p1','load_skill','*','deny','activation','a0','stage-x')",
            false,
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let (wb, recv, pin) = setup(tmp.path());
        wb.set_skill_hook_reviews(vec![pin]);
        wb.db
            .conn()
            .execute(
                "INSERT INTO agents(id,project_id,role) VALUES('a9','p1','other')",
                [],
            )
            .unwrap();
        let columns = match rule.matches(',').count() {
            5 => "(id,project_id,tool,shape,effect,scope)",
            6 => "(id,project_id,tool,shape,effect,scope,agent_id)",
            _ => "(id,project_id,tool,shape,effect,scope,agent_id,stage_run_id)",
        };
        wb.db
            .conn()
            .execute(
                &format!("INSERT INTO permission_rules{columns} VALUES{rule}"),
                [],
            )
            .unwrap();
        let result = wb.run_turn("sample-role", "Paper");
        assert_eq!(result.is_err(), refuse, "{rule}: {result:?}");
        assert_eq!(recv.recorded().len(), usize::from(!refuse), "{rule}");
    }
}

fn freeze_state(db: &crate::db::Db, execution_key: &str) -> String {
    db.conn()
        .query_row(
            "SELECT freeze_state FROM hook_skill_receipts WHERE execution_key=?1",
            [execution_key],
            |r| r.get(0),
        )
        .unwrap()
}

fn pin_key(ctx: &crate::tools::ToolContext) -> String {
    ctx.hook_view
        .iter()
        .find(|s| s.carries_instructions())
        .unwrap()
        .key
        .clone()
}

#[test]
fn revision17_rollback_before_first_attestation_leaves_no_freeze_mark() {
    // revision17 contract item 1 (msg_a28e6be3121e): a rollback before the
    // first attestation leaves no freeze mark. Arm A replays the lease's
    // internal draft at SQL level — an Immediate transaction's UPDATE is
    // invisible to a peer connection and vanishes on rollback. Arm B refuses
    // the send before any attestation: the pin stays 'materializing' and no
    // delivery rows exist.
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder, _pin) = file_fixture_with_pin(tmp.path());
    let recv = register(&mut wb, responder.clone(), Fault::EchoOnThird);
    let path = wb.db.path().unwrap().to_path_buf();
    let (ctx, req, _env) = protected_sample(&wb, 0);
    let key = pin_key(&ctx);
    let peer = crate::db::Db::open_current(&path).unwrap();
    {
        let tx = rusqlite::Transaction::new_unchecked(
            wb.db.conn(),
            rusqlite::TransactionBehavior::Immediate,
        )
        .unwrap();
        tx.execute(
            "UPDATE hook_skill_receipts SET freeze_state='frozen' WHERE execution_key=?1",
            [&key],
        )
        .unwrap();
        assert_eq!(freeze_state(&peer, &key), "materializing");
        tx.rollback().unwrap();
    }
    assert_eq!(freeze_state(&peer, &key), "materializing");
    let skills = tmp.path().join(".hexagon/skills");
    crate::turn::outbound::set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
        if point == crate::turn::outbound::FixturePoint::Prepared {
            crate::skills::save_skill_at(
                &skills,
                "sample-guide",
                "fixture",
                "REPLACED INSTRUCTIONS",
            )
            .unwrap();
        }
    })));
    assert!(crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).is_err());
    crate::turn::outbound::set_fixture_checkpoint(None);
    assert!(responder.recorded().is_empty());
    assert_eq!(freeze_state(&peer, &key), "materializing");
    assert_eq!(
        peer.conn()
            .query_row(
                "SELECT COUNT(*) FROM hook_skill_delivery_attempts",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn revision17_committed_attestation_survives_reopen() {
    // revision17 contract item 2: a committed wire attestation is a durable
    // crash boundary — reopening the store keeps the frozen mark, the
    // delivery and attempt rows, and recovery cannot unsettle them.
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder, _pin) = file_fixture_with_pin(tmp.path());
    let recv = register(&mut wb, responder.clone(), Fault::EchoOnThird);
    let path = wb.db.path().unwrap().to_path_buf();
    let (ctx, req, _env) = protected_sample(&wb, 0);
    let key = pin_key(&ctx);
    crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
    let project = wb.project_id.clone();
    drop(wb);
    let peer = crate::db::Db::open_current(&path).unwrap();
    assert_eq!(freeze_state(&peer, &key), "frozen");
    // revision19 (rev18-c6 red, gate log sha256
    // 8c9b210c6d739de1f91c93a1ae00c97fcbd72ca162e49578765098906e9836a2):
    // table-wide COUNT(*) was over-broad — reconcile (delivery.rs:468-489)
    // writes one deliveries+attempts row per pinned view and this fixture
    // matches two SessionStart bindings (suggest+activate), so the table
    // legitimately holds two rows = one attestation per view. The contract
    // intent (crash-survival of THIS pin's attestation) is pinned by
    // execution_key; the =1 strength is unchanged. The two-row total is a
    // fixture property, deliberately not asserted — binding-count changes
    // must not burn a gate.
    assert_eq!(
        peer.conn()
            .query_row(
                "SELECT COUNT(*) FROM hook_skill_delivery_attempts WHERE execution_key=?1",
                [&key],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    assert_eq!(
        peer.conn()
            .query_row(
                "SELECT COUNT(*) FROM hook_skill_deliveries WHERE execution_key=?1",
                [&key],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    crate::usage::recover_requests(&peer, tmp.path(), &project).unwrap();
    assert_eq!(freeze_state(&peer, &key), "frozen");
}

#[test]
fn revision17_lease_internal_marks_are_invisible_until_attestation_commit() {
    // revision17 contract item 3: whatever the receiver lease's Immediate
    // transaction touches rolls back with it. At FixturePoint::Received —
    // the lease already dropped, the attestation not yet committed — a peer
    // connection must still observe 'materializing'; only reconcile's commit
    // makes 'frozen' durable.
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder, _pin) = file_fixture_with_pin(tmp.path());
    let recv = register(&mut wb, responder.clone(), Fault::EchoOnThird);
    let path = wb.db.path().unwrap().to_path_buf();
    let (ctx, req, _env) = protected_sample(&wb, 0);
    let key = pin_key(&ctx);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let capture = seen.clone();
    let probe = path.clone();
    let probe_key = key.clone();
    crate::turn::outbound::set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
        if point == crate::turn::outbound::FixturePoint::Received {
            let peer = crate::db::Db::open_current(&probe).unwrap();
            *capture.lock().unwrap() = freeze_state(&peer, &probe_key);
        }
    })));
    crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
    crate::turn::outbound::set_fixture_checkpoint(None);
    assert_eq!(*seen.lock().unwrap(), "materializing");
    let peer = crate::db::Db::open_current(&path).unwrap();
    assert_eq!(freeze_state(&peer, &key), "frozen");
}

#[test]
fn revision17_source_mutation_gated_only_before_attestation() {
    // revision17 contract item 4: a 'materializing' pin refuses the handoff
    // on source mutation (live-check fail closed); after the committed
    // attestation the frozen receipt replays its stored bytes and the same
    // mutation is inert.
    use crate::turn::outbound::{set_fixture_checkpoint, FixturePoint};
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder, _pin) = file_fixture_with_pin(tmp.path());
    let recv = register(&mut wb, responder.clone(), Fault::EchoOnThird);
    let (ctx, req, _env) = protected_sample(&wb, 0);
    let key = pin_key(&ctx);
    let skills = tmp.path().join(".hexagon/skills");
    set_fixture_checkpoint(Some(Box::new(move |point, _db, _ctx| {
        if point == FixturePoint::Prepared {
            crate::skills::save_skill_at(
                &skills,
                "sample-guide",
                "fixture",
                "REPLACED INSTRUCTIONS",
            )
            .unwrap();
        }
    })));
    assert!(crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).is_err());
    set_fixture_checkpoint(None);
    assert!(responder.recorded().is_empty());
    assert_eq!(freeze_state(&wb.db, &key), "materializing");

    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, _, _pin) = file_fixture_with_pin(tmp.path());
    let responder = Arc::new(ScriptedProvider::new(vec![text("First"), text("Second")]));
    let recv = register(&mut wb, responder.clone(), Fault::EchoOnThird);
    let (ctx, req, _env) = protected_sample(&wb, 0);
    let key = pin_key(&ctx);
    crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
    crate::skills::save_skill_at(
        &tmp.path().join(".hexagon/skills"),
        "sample-guide",
        "fixture",
        "REPLACED INSTRUCTIONS",
    )
    .unwrap();
    crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
    let copies = responder.recorded();
    assert_eq!(copies.len(), 2);
    for copy in &copies {
        assert!(serde_json::to_string(&copy.messages)
            .unwrap()
            .contains("Synthetic instruction H02-A."));
    }
    assert_eq!(freeze_state(&wb.db, &key), "frozen");
}

#[test]
fn revision17_commitment_observable_before_first_externalization() {
    // revision17 contract item 5: the persistent commitment is observable on
    // an independent connection before any externalization — the pin's bound
    // bytes/digest from pin-commit onward, and for a settled candidate the
    // 'frozen' mark from the admission-entry settle onward.
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, responder, pin) = file_fixture_with_pin(tmp.path());
    let recv = register(&mut wb, responder.clone(), Fault::EchoOnThird);
    let path = wb.db.path().unwrap().to_path_buf();
    let (ctx, req, _env) = protected_sample(&wb, 0);
    let key = pin_key(&ctx);
    let peer = crate::db::Db::open_current(&path).unwrap();
    let (state, digest): (String, String) = peer
        .conn()
        .query_row(
            "SELECT freeze_state,json_extract(snapshot,'$.digest') FROM hook_skill_receipts WHERE execution_key=?1",
            [&key],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state, "materializing");
    assert_eq!(digest, pin.source_digest);
    let session = wb.ensure_session().unwrap();
    activation::start_turn(&wb.db, &ctx, &session).unwrap();
    assert_eq!(freeze_state(&peer, &key), "frozen");
    crate::skills::save_skill_at(
        &tmp.path().join(".hexagon/skills"),
        "sample-guide",
        "fixture",
        "REPLACED INSTRUCTIONS",
    )
    .unwrap();
    crate::turn::stream_request_for_test(&wb.db, &ctx, recv.as_ref(), &req).unwrap();
    assert!(serde_json::to_string(&responder.recorded()[0].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));
}

#[test]
fn revision17_subagentstart_persisted_pin_replays_unsettled_live_checks() {
    // revision17 contract item 6 (two-type matrix from adjudication item 4,
    // msg_a28e6be3121e). subagent.rs:1397-1412 runs
    // activation::lifecycle→load_once, committing the full snapshot
    // (bytes/digest/trust) on the parent's connection before the worker
    // spawns — a persisted pinned receipt.
    //
    // Type A (pinned): the child's start_turn settle commits 'frozen' before
    // the child's first take — a legit frozen input, replayed even when the
    // live source mutates after the commitment.
    use crate::turn::outbound::{set_fixture_checkpoint, FixturePoint};
    let tmp = tempfile::tempdir().unwrap();
    let (mut wb, _, mut pin) = setup(tmp.path());
    let start = skill_hook("child-start", "SubagentStart", "activate", "subagent");
    bind(&mut pin, &start);
    std::fs::write(
        tmp.path().join(".hexagon/hooks.json"),
        fixture_config(vec![start]),
    )
    .unwrap();
    wb.set_skill_hook_reviews(vec![pin]);
    let provider = Arc::new(ScriptedProvider::new(vec![
        ChatResponse {
            content: vec![ContentBlock::ToolUse {
                id: "dispatch".into(),
                name: "subagent".into(),
                input: serde_json::json!({"task":"Return a synthetic greeting."}),
            }],
            stop: StopReason::ToolUse,
            usage: Default::default(),
        },
        text("Child fixture answer"),
        text("Parent fixture answer"),
    ]));
    wb.register_provider("default", provider.clone());
    let mutated = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = mutated.clone();
    let skills = tmp.path().join(".hexagon/skills");
    set_fixture_checkpoint(Some(Box::new(move |point, db, ctx| {
        if point == FixturePoint::Prepared && ctx.is_some_and(|c| c.child_origin.is_some()) {
            let state: String = db
                .unwrap()
                .conn()
                .query_row(
                    "SELECT r.freeze_state FROM hook_skill_receipts r JOIN hook_skill_events e ON e.event_key=r.event_key WHERE json_extract(e.envelope,'$.instance.event')='SubagentStart'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(state, "frozen");
            flag.store(true, Ordering::SeqCst);
            crate::skills::save_skill_at(
                &skills,
                "sample-guide",
                "fixture",
                "REPLACED INSTRUCTIONS",
            )
            .unwrap();
        }
    })));
    assert_eq!(
        wb.run_turn("sample-role", "fixture").unwrap(),
        crate::turn::TurnOutcome::Finished
    );
    set_fixture_checkpoint(None);
    assert!(mutated.load(Ordering::SeqCst));
    assert_eq!(event_count(&wb, "SubagentStart"), 1);
    let requests = provider.recorded();
    assert_eq!(requests.len(), 3);
    assert!(serde_json::to_string(&requests[1].messages)
        .unwrap()
        .contains("Synthetic instruction H02-A."));

    // Type B (unsettled candidate): a 'materializing' receipt in child scope
    // not covered by a persistent commitment reaching its first handoff is a
    // new live-source activation — the live-check fires; only an in-scope
    // settle converts the pinned candidate into a frozen input.
    let tmp = tempfile::tempdir().unwrap();
    let (wb, _provider, pin) = setup(tmp.path());
    wb.set_skill_hook_reviews(vec![pin]);
    let session = wb.ensure_session().unwrap();
    let mut ctx = wb.ctx_for("a0", None);
    let root = wb
        .db
        .append_event(
            &wb.project_id,
            crate::trace::EventKind::TurnStarted,
            serde_json::json!({"subagent":true}),
            Some("a0"),
            None,
        )
        .unwrap();
    ctx.trigger_turn_id = Some(root);
    ctx.activation_root_turn_id = Some(root);
    ctx.hook_session = Some(session.session_id.clone());
    let mut env = activation::envelope(
        &ctx,
        &session.session_id,
        "sample-role",
        crate::hooks::Instance::SessionStart {},
    )
    .unwrap();
    env.host.child_dispatch_id = Some(9);
    let selected = activation::event(&wb.db, &ctx, env).unwrap();
    let s = selected
        .iter()
        .find(|s| s.carries_instructions())
        .unwrap()
        .clone();
    // A foreign-lineage candidate is outside the admission-entry settle's
    // scope conjuncts: a parent-scoped start_turn leaves it 'materializing'.
    activation::start_turn(&wb.db, &ctx, &session).unwrap();
    assert_eq!(freeze_state(&wb.db, &s.key), "materializing");
    crate::skills::save_skill_at(
        &tmp.path().join(".hexagon/skills"),
        "sample-guide",
        "fixture",
        "REPLACED INSTRUCTIONS",
    )
    .unwrap();
    // revision18 respin (rev17-c6 compile red, gate log sha256
    // 46b902135f542edddcc4419970b1230e945054224ee2261ae5933af589b6fe62,
    // task_41946a194fb3/ctx_b4d5c7c235c8): Selection::recheck
    // (activation.rs:605) and reason_code (:240) are private to
    // hooks::activation and unreachable from this sibling test module;
    // widening visibility was rejected — it would touch production bytes and
    // break the single-path delta hard gate. The live gate is driven through
    // inject (activation.rs:895), the real pub(crate) admission entry: it
    // runs item.recheck internally, persists the refusal via
    // rejected→reason_code, and for this binding's Blocking FailureMode
    // returns the TurnError — a truer path-level assertion than calling the
    // gate directly.
    let mut messages = vec![crate::provider::Message {
        role: crate::provider::Role::User,
        content: Vec::new(),
    }];
    let outcome = activation::inject(
        &wb.db,
        &ctx,
        std::slice::from_ref(&s),
        &mut messages,
        |_| true,
    );
    match outcome.unwrap_err() {
        crate::turn::TurnError::Tool(crate::tools::ToolError::NotExecuted(code)) => {
            assert_eq!(code, "hook_skill_source_changed")
        }
        other => panic!("expected NotExecuted(hook_skill_source_changed), got {other:?}"),
    }
    let recorded: String = wb
        .db
        .conn()
        .query_row(
            "SELECT json_extract(payload,'$.reason') FROM events WHERE kind='system' AND json_extract(payload,'$.kind')='hook_skill_rejected'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(recorded, "hook_skill_source_changed");
    // The in-scope settle — the same UPDATE prior_view runs with
    // child_dispatch_id = 9 — is what legitimately freezes the pinned input.
    wb.db
        .conn()
        .execute(
            "UPDATE hook_skill_receipts SET freeze_state='frozen' WHERE freeze_state='materializing' AND event_key IN (SELECT e.event_key FROM hook_skill_events e WHERE json_extract(e.envelope,'$.host.child_dispatch_id') IS 9)",
            [],
        )
        .unwrap();
    // 'frozen' replays stored bytes unconditionally (activation.rs:637-651):
    // the same source mutation is inert and the pinned block reaches the
    // request — the in-scope settle converted the candidate into a frozen
    // input.
    let mut messages = vec![crate::provider::Message {
        role: crate::provider::Role::User,
        content: Vec::new(),
    }];
    let delivered = activation::inject(
        &wb.db,
        &ctx,
        std::slice::from_ref(&s),
        &mut messages,
        |_| true,
    )
    .unwrap();
    assert_eq!(delivered.len(), 1);
    let injected = serde_json::to_string(&messages[0].content).unwrap();
    assert!(injected.contains("Synthetic instruction H02-A."));
    assert!(!injected.contains("REPLACED INSTRUCTIONS"));
}
