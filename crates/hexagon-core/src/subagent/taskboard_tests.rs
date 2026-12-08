use super::*;
use proptest::prelude::*;
proptest! {
    #![proptest_config(ProptestConfig{cases:48,failure_persistence:Some(Box::new(proptest::test_runner::FileFailurePersistence::Direct("proptest-regressions/taskboard.txt"))),..Default::default()})]
    #[test]
    fn r09_projection_obeys_conflict_and_preserves_atomicity(
        changes in prop::collection::vec((0usize..3,0usize..6),1..32)
    ){
        let dir=tempfile::tempdir().unwrap();
        let wb=crate::api::Workbench::for_test(dir.path(),&["printer"],None).unwrap();
        let mut ctx=wb.ctx_for("a0",None);
        ctx.activation_root_turn_id=Some(75);
        let key=activation_key(&ctx);
        let mut ops=vec![];
        let mut event=60_i64;
        let mut inputs:Vec<Value>=(0..3).map(|i|json!({"action":"create","title":format!("sheet {i}")})).collect();
        inputs.extend(changes.into_iter().map(|(id,op)|{
            let id=format!("task-{}",id+1);
            match op{
                0=>json!({"action":"update","task_id":id,"status":"in_progress","note":"resumed"}),
                1=>json!({"action":"update","task_id":id,"status":"blocked","note":"paper missing"}),
                2=>json!({"action":"update","task_id":id,"status":"open","note":"paper available"}),
                3=>json!({"action":"close","task_id":id}),
                4=>json!({"action":"stop","task_id":id,"note":"cancelled"}),
                _=>json!({"action":"update","task_id":id,"title":"renamed"})
            }
        }));
        for mut input in inputs{
            event+=1;
            let before=ctx.tasks.list(&key);
            match Tasks.execute(&wb.db,&input,&ctx,|_|Ok(event)).unwrap() {
                Ok(receipt)=>{input["confirmed_event_id"]=json!(event);ops.push((input,receipt));}
                Err(_)=>prop_assert_eq!(&ctx.tasks.list(&key),&before),
            }
            let restored=TaskBoard::default();
            restored.restore_operations(&key,&ops).unwrap();
            let live=ctx.tasks.list(&key);
            prop_assert_eq!(&restored.list(&key),&live);
            prop_assert!(live.iter().filter(|item|item["status"]=="in_progress").count()<=1);
            prop_assert!(restored.list("other").is_empty());
        }
    }
}

#[test]
fn r09_unicode_limits_and_confirmation_failure_leave_board_intact() {
    let dir = tempfile::tempdir().unwrap();
    let wb = crate::api::Workbench::for_test(dir.path(), &["printer"], None).unwrap();
    let ctx = wb.ctx_for("a0", None);
    let key = activation_key(&ctx);
    let call = |input: Value| wb.registry.call(&wb.db, &ctx, "tasks", input);
    for title in [json!("   "), json!("紙".repeat(241)), Value::Null] {
        assert!(call(json!({"action":"create","title":title})).is_err());
    }
    call(json!({"action":"create","title":format!(" {} ","紙".repeat(240))})).unwrap();
    call(json!({"action":"update","task_id":"task-1","note":"墨".repeat(1000)})).unwrap();
    let before = ctx.tasks.list(&key);
    for patch in [
        json!({}),
        json!({"title":null}),
        json!({"note":null}),
        json!({"note":"墨".repeat(1001)}),
        json!({"evidence_action_ids":null}),
        json!({"evidence_action_ids":vec!["a";9]}),
        json!({"status":"done"}),
        json!({"status":"blocked","note":" "}),
    ] {
        let mut input = json!({"action":"update","task_id":"task-1"});
        input
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(call(input).is_err());
        assert_eq!(ctx.tasks.list(&key), before);
    }
    let child = ctx.tasks.dispatch(&key, "paper comparison").unwrap();
    assert!(call(json!({"action":"update","task_id":child.id,"status":"open"})).is_err());
    let result = Tasks.execute(
        &wb.db,
        &json!({"action":"stop","task_id":child.id}),
        &ctx,
        |_| Err(ToolError::Exec("lost commit".into())),
    );
    assert!(result.is_err());
    assert!(!child.halt.load(Ordering::Relaxed));
    assert_eq!(ctx.tasks.running_subagents(&key), 1);
    call(json!({"action":"stop","task_id":child.id})).unwrap();
    assert!(child.halt.load(Ordering::Relaxed));
    assert_eq!(ctx.tasks.running_subagents(&key), 1);
}

#[test]
fn r09_stopped_running_child_stays_unknown_after_reopen() {
    let ops = vec![
        (
            json!({"host_tool":"subagent","task":"compare","confirmed_event_id":7}),
            json!({"dispatched":true,"status":"running","task_id":"task-1"}),
        ),
        (
            json!({"host_tool":"tasks","action":"stop","task_id":"task-1","confirmed_event_id":9}),
            json!({"stopped":true,"schema_version":2,"changed":false,"acknowledged_unfinished":false}),
        ),
    ];
    let board = TaskBoard::default();
    board.restore_operations("root", &ops).unwrap();
    assert_eq!(board.list("root")[0]["status"], "interrupted");
    assert!(board.any_unfinished());
    assert!(board.list("root")[0]["result"].is_null());
}

#[test]
fn r09_legacy_manual_done_retains_unknown_fields() {
    let board = TaskBoard::default();
    let ops = vec![
        (
            json!({"action":"create","title":" Old print  ","confirmed_event_id":2}),
            json!({"task_id":"task-1"}),
        ),
        (
            json!({"action":"close","task_id":"task-1","confirmed_event_id":5}),
            json!({"closed":true}),
        ),
    ];
    board.restore_operations("root", &ops).unwrap();
    let t = &board.list("root")[0];
    assert_eq!(t["title"], " Old print  ");
    assert_eq!(t["status"], "done");
    assert_eq!(t["updated_event_id"], 5);
    for field in ["note", "evidence_action_ids", "schema_version"] {
        assert!(t[field].is_null());
    }
}

#[test]
fn r09_background_creation_failure_supersedes_successful_dispatch_and_stale_occupancy() {
    use crate::trace::EventKind;
    let dir = tempfile::tempdir().unwrap();
    let wb = crate::api::Workbench::for_test(dir.path(), &["printer"], None).unwrap();
    let db = &wb.db;
    let mut ctx = wb.ctx_for("a0", None);
    let event = |kind, p| db.append_event("p1", kind, p, Some("a0"), None).unwrap();
    let root = event(
        EventKind::TurnStarted,
        json!({"instruction":"Prepare a synthetic print job.","subagent":false,"activation_root_turn_id":null}),
    );
    ctx.trigger_turn_id = Some(root);
    ctx.activation_root_turn_id = Some(root);
    let request = event(
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":root}),
    );
    let key = activation_key(&ctx);
    let scope = receipts::Activation::from_ctx(&ctx).unwrap();
    let mut origin = None;
    wb.registry
        .tracked_nested(
            db,
            &ctx,
            &json!({"task":"Compare swatches"}),
            Some(&json!([request, "swatch"]).to_string()),
            |action, call, ctx| {
                let slot = ctx.tasks.dispatch(&key, "Compare swatches").unwrap();
                let record = DispatchRecord {
                    action,
                    call,
                    origin: None,
                    allocated: Some(slot.id.clone()),
                    creation_failed: false,
                };
                let reservation = record
                    .append(db, ctx, Some(&slot.id), "reserved", None)
                    .unwrap();
                origin = Some(ChildOrigin {
                    reservation,
                    parent_turn: root,
                    action: action.to_owned(),
                    task: slot.id.clone(),
                });
                Ok(CallOutcome::Done(
                    json!({"dispatched":true,"task_id":slot.id,"status":"running"}),
                ))
            },
        )
        .unwrap();
    let accepted = receipts::snapshot(db, scope).unwrap();
    let stale = TaskBoard::default();
    stale.restore_snapshot(&key, &accepted).unwrap();
    // Same host fact as an accepted worker failing to open its DB. Running
    // dispatch success precedes the failure here, with no intervening list.
    let (release, wait) = std::sync::mpsc::channel();
    ctx.tasks.attach(
        &key,
        "task-1",
        std::thread::spawn(move || {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(20));
        }),
    );
    dispatch_outcome(
        db,
        &ctx,
        &origin.unwrap(),
        "creation_failed",
        Some("worker_database_unavailable"),
    );
    ctx.tasks.finish(
        &key,
        "task-1",
        "failed",
        None,
        Some("fixture database unavailable".into()),
    );
    let failed = receipts::snapshot(db, scope).unwrap();
    assert_eq!(failed.entries[0]["status"], "failed");
    assert!(failed.entries[0]["in_flight"].is_null());
    let occupied = receipts::for_resume(db, scope, &ctx.tasks).unwrap();
    assert_eq!(occupied.entries[0]["status"], "failed");
    assert_eq!(occupied.entries[0]["in_flight"], true);
    release.send(()).unwrap();
    ctx.tasks.join_pending();
    assert!(failed.confirmed_event_id > accepted.confirmed_event_id);
    let live = receipts::for_resume(db, scope, &stale).unwrap();
    assert_eq!(live.entries, failed.entries);
    wb.registry
        .call_with_seq(
            db,
            &ctx,
            "tasks",
            json!({"action":"stop","task_id":"task-1"}),
            Some(&json!([request, "release"]).to_string()),
        )
        .unwrap();
    let stopped = receipts::snapshot(db, scope).unwrap();
    assert_eq!(stopped.entries[0]["in_flight"], false);
    assert_eq!(stopped.entries[0]["status"], "stopped");
    assert_eq!(
        receipts::for_resume(db, scope, &stale).unwrap().entries,
        stopped.entries
    );
    let older = TaskBoard::default();
    older.restore_operations(&key,&[
        (json!({"host_tool":"subagent","task":"Compare swatches","confirmed_event_id":1}),json!({"task_id":"task-1","status":"running"})),
        (json!({"action":"list","confirmed_event_id":2}),json!({"tasks":[{"id":"task-1","kind":"subagent","status":"failed","in_flight":true}]}))
    ]).unwrap();
    assert_eq!(older.list(&key)[0]["in_flight"], true);
    assert_eq!(
        receipts::for_resume(db, scope, &older).unwrap().entries,
        stopped.entries
    );
    assert!(!older.project_unfinished(db, "p1").unwrap());
    // Break only the original ledger request.
    // The accepted parent and the linked failure cannot yield an empty board.
    db.conn()
        .execute(
            "UPDATE tool_actions SET request_id=NULL WHERE tool='subagent'",
            [],
        )
        .unwrap();
    assert!(receipts::snapshot(db, scope).is_err());
}
