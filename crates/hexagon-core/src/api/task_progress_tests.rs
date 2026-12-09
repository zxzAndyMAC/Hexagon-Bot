//! End-to-end R10/R11 fixtures use the actual parent tool loop, stream and host DB.
use super::*;
use crate::provider::{Role, ScriptedProvider};
use crate::subagent::progress::{TaskProgressRequest, TaskProgressSnapshot};
use crate::turn::{run_turn_streaming, text_response, tool_response};
use serde_json::{json, Value};

fn fixture() -> (tempfile::TempDir, Workbench) {
    let dir = tempfile::tempdir().unwrap();
    let wb = Workbench::open_scoped(
        dir.path(),
        "paper",
        &[
            ("a0".into(), "printer".into()),
            ("a1".into(), "reader".into()),
        ],
        None,
        false,
    )
    .unwrap();
    crate::orchestra::write_agent_status(&wb.db, "p1", "a0", false).unwrap();
    wb.ctx_for("a0", None).skill_hooks.own_fixture(dir.path());
    (dir, wb)
}

fn controlled(provider: ScriptedProvider) -> Arc<ScriptedProvider> {
    let provider = Arc::new(provider);
    crate::provider::handoff::remember_script(&provider);
    provider
}

fn controlled_new(responses: Vec<crate::provider::ChatResponse>) -> Arc<ScriptedProvider> {
    controlled(ScriptedProvider::new(responses))
}

fn controlled_chunked(
    responses: Vec<crate::provider::ChatResponse>,
    chunk: usize,
) -> Arc<ScriptedProvider> {
    controlled(ScriptedProvider::chunked(responses, chunk))
}
fn events_named(wb: &Workbench, kind: &str) -> Vec<(i64, Value)> {
    let mut s = wb
        .db
        .conn()
        .prepare(
            "SELECT id,payload FROM events WHERE json_extract(payload,'$.kind')=?1 ORDER BY id",
        )
        .unwrap();
    s.query_map([kind], |r| {
        Ok((
            r.get(0)?,
            serde_json::from_str(&r.get::<_, String>(1)?).unwrap(),
        ))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}
fn read(wb: &Workbench, dir: &Path, agent: &str, root: i64) -> TaskProgressSnapshot {
    task_progress(
        &wb.db,
        dir,
        &TaskProgressRequest {
            agent_id: agent.into(),
            expected_project_root: dir.canonicalize().unwrap().to_string_lossy().into_owned(),
            activation_root_turn_id: root,
        },
    )
    .unwrap()
}
#[test]
fn r11_draft_resets_once_and_the_owner_sees_only_the_final_reply_and_remaining_note() {
    let (dir, wb) = fixture();
    let provider = controlled_chunked(
        vec![
            tool_response(vec![(
                "step",
                "tasks",
                json!({"action":"create","title":"Check print contrast"}),
            )]),
            text_response("Temporary label draft."),
            tool_response(vec![("read", "tasks", json!({"action":"list"}))]),
            text_response("The contrast still needs checking."),
        ],
        4,
    );
    let mut frames = vec![];
    let result = run_turn_streaming(
        &wb.db,
        provider.as_ref(),
        &wb.registry,
        &wb.ctx_for("a0", None),
        vec![],
        "Inspect the synthetic label.",
        &[],
        false,
        Some(&mut |d| frames.push(d.clone())),
    )
    .unwrap();
    assert!(matches!(result, TurnOutcome::Finished));
    let requests = provider.recorded();
    let checks = events_named(&wb, "task_closeout_check");
    let reserved = checks
        .iter()
        .filter(|(_, v)| v["phase"] == "reserved")
        .collect::<Vec<_>>();
    assert_eq!(reserved.len(), 1);
    let (id, record) = reserved[0];
    let body = record["input"].as_str().unwrap();
    assert!(requests[2].messages.iter().any(|m| m.role == Role::User
        && serde_json::to_string(&m.content)
            .unwrap()
            .contains("Check print contrast")
        && m.content
            .iter()
            .any(|b| matches!(b,crate::provider::ContentBlock::Text{text,..} if text==body))));
    assert_eq!(requests.len(), 4);
    let linked = events_named(&wb, "request_envelope")
        .into_iter()
        .filter(|(_, e)| e["task_closeout_check_id"] == *id)
        .collect::<Vec<_>>();
    assert_eq!(linked.len(), 1);
    assert!(linked[0].1["fingerprint"].as_str().is_some());
    let reset = frames.iter().position(|f| f.reset).unwrap();
    assert!(frames[..reset]
        .iter()
        .map(|f| f.text.as_str())
        .collect::<String>()
        .contains("Temporary label draft."));
    assert!(frames[reset + 1..]
        .iter()
        .map(|f| f.text.as_str())
        .collect::<String>()
        .contains("contrast still"));
    let count = |body: &str| {
        wb.db
            .conn()
            .query_row("SELECT COUNT(*) FROM messages WHERE body=?1", [body], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap()
    };
    assert_eq!(count("Temporary label draft."), 0);
    assert_eq!(count("The contrast still needs checking."), 1);
    let end = events_named(&wb, "task_closeout");
    let fact = &end.last().unwrap().1;
    assert_eq!(fact["counts"]["open"], 1);
    assert_eq!(fact["skip_reason"], "already_consumed");
    assert_eq!(fact["visible"], true);
    assert!(fact.get("verified").is_none());
    let root = record["activation_root_turn_id"].as_i64().unwrap();
    let snapshot = read(&wb, dir.path(), "a0", root);
    assert_eq!(snapshot.counts.unwrap().open, 1);
    assert!(read(&wb, dir.path(), "a1", root).counts.is_none());
    assert!(task_progress(
        &wb.db,
        dir.path(),
        &TaskProgressRequest {
            expected_project_root: "/different".into(),
            agent_id: "a0".into(),
            activation_root_turn_id: root
        }
    )
    .is_err());
    assert!(wb.tasks.project_unfinished(&wb.db, "p1").unwrap());
}

#[test]
fn r10_real_progress_distinguishes_open_blocked_stopped_and_empty_after_reopen() {
    let (dir, mut wb) = fixture();
    let provider = Arc::new(ScriptedProvider::new(vec![
        tool_response(vec![
            (
                "a",
                "tasks",
                json!({"action":"create","title":"Print a sheet"}),
            ),
            (
                "b",
                "tasks",
                json!({"action":"create","title":"Spare sheet"}),
            ),
        ]),
        tool_response(vec![
            (
                "block",
                "tasks",
                json!({"action":"update","task_id":"task-1","status":"blocked","note":"Missing paper"}),
            ),
            (
                "stop",
                "tasks",
                json!({"action":"stop","task_id":"task-2","note":"Withdrawn"}),
            ),
        ]),
        text_response("Waiting for paper."),
        text_response("Direct answer."),
    ]));
    wb.register_provider("default", provider.clone());
    wb.run_instance("a0", "Review two mock printouts.").unwrap();
    let fact = events_named(&wb, "task_closeout").pop().unwrap().1;
    assert_eq!(fact["skip_reason"], "blocked_or_waiting");
    assert_eq!(fact["check_consumed"], false);
    let root = fact["activation_root_turn_id"].as_i64().unwrap();
    let snap = read(&wb, dir.path(), "a0", root);
    // This is a synthetic desktop fixture. --show-output can export both actual
    // IPC payloads to reproduce the same read-only display outside the test.
    use crate::trace::window::{TimelineFilter, TimelineWindowCursor, TimelineWindowRequest};
    let window = timeline_window(
        &wb.db,
        dir.path(),
        &TimelineWindowRequest {
            expected_project_root: snap.project_root.clone(),
            filter: TimelineFilter::All,
            agent_id: None,
            cursor: TimelineWindowCursor::Latest,
            limit: 200,
        },
    )
    .unwrap();
    println!(
        "paper_workbench_fixture={}",
        json!({"progress":snap,"window":window,"closeout":fact})
    );
    let c = snap.counts.unwrap();
    assert_eq!((c.done, c.stopped, c.blocked, c.children), (0, 1, 1, 0));
    assert_eq!(snap.entries[1].id, "task-2");
    wb.run_instance("a0", "Give a direct reply.").unwrap();
    assert_eq!(provider.recorded().len(), 4);
    let newer = events_named(&wb, "task_closeout").pop().unwrap().1;
    assert_eq!(newer["visible"], false);
    assert_eq!(newer["skip_reason"], "no_tasks");
    assert_ne!(newer["activation_root_turn_id"], root);
    drop(wb);
    let reopened = Workbench::open_scoped(dir.path(), "paper", &[], None, false).unwrap();
    reopened
        .ctx_for("a0", None)
        .skill_hooks
        .own_fixture(dir.path());
    let previous = read(&reopened, dir.path(), "a0", root);
    assert_eq!(previous.confirmed_event_id, snap.confirmed_event_id);
    assert_eq!(previous.entries[0].note.as_deref(), Some("Missing paper"));
}

#[test]
fn r11_check_does_not_upgrade_a_failing_external_oracle() {
    let (dir, mut wb) = fixture();
    // A model can still claim completion. The independent print oracle must fail.
    std::fs::write(dir.path().join("proof.txt"), "contrast: insufficient").unwrap();
    let p = Arc::new(ScriptedProvider::new(vec![
        tool_response(vec![(
            "a",
            "tasks",
            json!({"action":"create","title":"Verify contrast"}),
        )]),
        text_response("Draft"),
        tool_response(vec![(
            "close",
            "tasks",
            json!({"action":"close","task_id":"task-1"}),
        )]),
        text_response("I marked it complete."),
    ]));
    wb.register_provider("default", p);
    wb.run_instance("a0", "Check the proof.").unwrap();
    let f = events_named(&wb, "task_closeout").pop().unwrap().1;
    assert_eq!(f["counts"]["done"], 1);
    assert_eq!(f["visible"], false);
    assert!(f.get("verified").is_none());
    assert_ne!(
        std::fs::read_to_string(dir.path().join("proof.txt")).unwrap(),
        "contrast: sufficient"
    );
}

#[test]
fn r11_unverified_with_or_without_a_previous_snapshot_omits_counts_preserves_reply_and_consumes_no_slot(
) {
    for earlier in [false, true] {
        let (dir, mut wb) = fixture();
        let p = Arc::new(ScriptedProvider::new(vec![
            tool_response(vec![(
                "a",
                "tasks",
                json!({"action":"create","title":"Print square"}),
            )]),
            tool_response(vec![(
                "block",
                "tasks",
                json!({"action":"update","task_id":"task-1","status":"blocked","note":"No paper"}),
            )]),
            text_response("On hold."),
        ]));
        wb.register_provider("default", p);
        wb.run_instance("a0", "Check a paper square.").unwrap();
        let root = events_named(&wb, "task_closeout")[0].1["activation_root_turn_id"]
            .as_i64()
            .unwrap();
        if earlier {
            assert!(read(&wb, dir.path(), "a0", root)
                .confirmed_event_id
                .is_some())
        }
        wb.db
            .conn()
            .execute(
                "UPDATE tool_actions SET request_id=NULL WHERE tool_call_id='a'",
                [],
            )
            .unwrap();
        let corrupted = read(&wb, dir.path(), "a0", root);
        assert!(corrupted.counts.is_none());
        assert!(corrupted.entries.is_empty());
        assert!(corrupted.confirmed_event_id.is_none());
        let mut ctx = wb.ctx_for("a0", None);
        ctx.activation_root_turn_id = Some(root);
        ctx.resume_from_turn_id = Some(root);
        let p = controlled_new(vec![text_response("I cannot confirm the list.")]);
        run_turn_streaming(
            &wb.db,
            p.as_ref(),
            &wb.registry,
            &ctx,
            vec![],
            "Explain the state.",
            &[],
            false,
            None,
        )
        .unwrap();
        assert_eq!(p.recorded().len(), 1);
        assert!(events_named(&wb, "task_closeout_check").is_empty());
        let f = events_named(&wb, "task_closeout").pop().unwrap().1;
        assert_eq!(f["skip_reason"], "task_progress_unverified");
        assert!(f["counts"].is_null());
        assert_eq!(f["visible"], true);
        assert!(wb.tasks.project_unfinished(&wb.db, "p1").unwrap());
    }
}

#[test]
fn r10_confirmed_evidence_links_to_the_original_failing_check_without_exposing_its_body() {
    use crate::tools::{RiskClass, Tool, ToolContext, ToolError};
    struct Paper;
    impl Tool for Paper {
        fn name(&self) -> &str {
            "read_label"
        }
        fn description(&self) -> &str {
            "Read a synthetic paper label"
        }
        fn input_schema(&self) -> Value {
            json!({"type":"object"})
        }
        fn risk(&self) -> RiskClass {
            RiskClass::Read
        }
        fn exec(&self, _: &Db, _: &Value, _: &ToolContext) -> Result<Value, ToolError> {
            Ok(json!({"exit_code":2,"body":"synthetic contrast result"}))
        }
    }
    let (dir, mut wb) = fixture();
    wb.registry.register(Paper);
    wb.register_provider(
        "default",
        Arc::new(ScriptedProvider::new(vec![
            tool_response(vec![
                (
                    "a",
                    "tasks",
                    json!({"action":"create","title":"Verify paper"}),
                ),
                ("b", "read_label", json!({})),
            ]),
            text_response("Draft"),
            text_response("Still open."),
        ])),
    );
    wb.run_instance("a0", "Check the printout.").unwrap();
    let (id,req,root,event):(String,i64,i64,i64)=wb.db.conn().query_row("SELECT a.id,a.request_id,r.root_turn_id,e.id FROM tool_actions a JOIN events e ON e.action_id=a.id AND e.kind='tool_result' JOIN events r ON r.id=a.request_id WHERE a.tool='read_label'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
    let mut ctx = wb.ctx_for("a0", None);
    ctx.activation_root_turn_id = Some(root);
    wb.registry.call_with_seq(&wb.db,&ctx,"tasks",json!({"action":"update","task_id":"task-1","status":"blocked","note":"Low contrast","evidence_action_ids":[id]}),Some(&json!([req,"c"]).to_string())).unwrap();
    let s = read(&wb, dir.path(), "a0", root);
    // The host must find an off-page creation even when only a later work segment is visible.
    use crate::trace::window::{TimelineFilter, TimelineWindowCursor, TimelineWindowRequest};
    let recent = timeline_window(
        &wb.db,
        dir.path(),
        &TimelineWindowRequest {
            expected_project_root: dir.path().to_string_lossy().into_owned(),
            filter: TimelineFilter::All,
            agent_id: Some("a0".into()),
            cursor: TimelineWindowCursor::Around { event_id: event },
            limit: 1,
        },
    )
    .unwrap();
    assert!(!recent.items.iter().any(|i| i.event.id == root));
    assert!(recent
        .turn_windows
        .iter()
        .any(|t| t.task_root_id == Some(root)));
    let reference = &s.entries[0].evidence.as_ref().unwrap()[0];
    assert_eq!(
        (reference.action_id.as_str(), reference.event_id),
        (id.as_str(), event)
    );
    let wire = serde_json::to_string(&s).unwrap();
    assert!(!wire.contains("synthetic contrast result"));
    assert!(!wire.contains("exit_code"));
    let payload: String = wb
        .db
        .conn()
        .query_row("SELECT payload FROM events WHERE id=?1", [event], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(payload.contains("synthetic contrast result"));
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(18))]
    #[test]
    fn r11_one_reservation_survives_reopen_or_resume_and_never_bypasses_a_budget(
        mode in 0u8..6, repeats in 1usize..4, reopen in proptest::bool::ANY
    ){
        let (dir,mut wb)=fixture();
        let mut script=vec![tool_response(vec![("seed","tasks",json!({"action":"create","title":"Read the synthetic label"}))])];
        let update=match mode {
            0|4|5=>None,1=>Some(json!({"action":"update","task_id":"task-1","status":"in_progress"})),
            2=>Some(json!({"action":"update","task_id":"task-1","status":"blocked","note":"Need paper"})),
            _=>Some(json!({"action":"stop","task_id":"task-1","note":"Withdrawn"}))};
        if let Some(update)=update {script.push(tool_response(vec![("revise","tasks",update)]))}
        script.push(text_response("First answer."));
        if mode<2{script.push(text_response("After checking, still open."))}
        let provider=controlled_new(script);
        let mut ctx=wb.ctx_for("a0",None);
        if mode==4{ctx.deadline=Some(std::time::Instant::now())}
        if mode==5{crate::cards::enqueue(&wb.db,"p1",Some("a0"),crate::cards::CardKind::Permission,json!({"marker":"paper"}),None).unwrap();}
        run_turn_streaming(&wb.db,provider.as_ref(),&wb.registry,&ctx,vec![],"Read two paper labels.",&[],false,None).unwrap();
        let fact=events_named(&wb,"task_closeout").pop().unwrap().1;
        let root=fact["activation_root_turn_id"].as_i64().unwrap();
        let count=|wb:&Workbench|events_named(wb,"task_closeout_check").iter().filter(|(_,v)|v["phase"]=="reserved").count();
        proptest::prop_assert_eq!(count(&wb),usize::from(mode<2));
        if mode<2{
            if reopen{drop(wb);wb=Workbench::open_scoped(dir.path(),"paper",&[],None,false).unwrap();wb.ctx_for("a0",None).skill_hooks.own_fixture(dir.path());}
            for _ in 0..repeats {
                let mut ctx=wb.ctx_for("a0",None);ctx.activation_root_turn_id=Some(root);ctx.resume_from_turn_id=Some(root);
                let provider=controlled_new(vec![tool_response(vec![("list","tasks",json!({"action":"list"}))]),text_response("Still open.")]);
                run_turn_streaming(&wb.db,provider.as_ref(),&wb.registry,&ctx,vec![],"Review existing print state.",&[],false,None).unwrap();
                proptest::prop_assert_eq!(provider.recorded().len(),2);proptest::prop_assert_eq!(count(&wb),1);
            }
        }
    }
}

#[test]
fn r11_approval_after_reset_preserves_draft_without_dispatch_and_stop_retains_interruption() {
    for stopped in [false, true] {
        let (_dir, wb) = fixture();
        let provider = controlled_chunked(
            vec![
                tool_response(vec![(
                    "paper",
                    "tasks",
                    json!({"action":"create","title":"Compare labels"}),
                )]),
                text_response("The second label is outstanding."),
            ],
            3,
        );
        let mut saw_reset = false;
        let outcome = run_turn_streaming(
            &wb.db,
            provider.as_ref(),
            &wb.registry,
            &wb.ctx_for("a0", None),
            vec![],
            "Read both labels.",
            &[],
            false,
            Some(&mut |d| {
                if d.reset && !saw_reset && !events_named(&wb, "task_closeout_check").is_empty() {
                    saw_reset = true;
                    if stopped {
                        crate::orchestra::pause(&wb.db, "p1").unwrap();
                    } else {
                        crate::cards::enqueue(
                            &wb.db,
                            "p1",
                            Some("a0"),
                            crate::cards::CardKind::Permission,
                            json!({"marker":"paper"}),
                            None,
                        )
                        .unwrap();
                    }
                }
            }),
        )
        .unwrap();
        assert!(saw_reset);
        assert_eq!(provider.recorded().len(), 2);
        assert_eq!(events_named(&wb, "task_closeout_check").len(), 1);
        assert_eq!(matches!(outcome, TurnOutcome::Interrupted), stopped);
        let n:i64=wb.db.conn().query_row("SELECT count(*) FROM messages WHERE author='a0' AND body='The second label is outstanding.'",[],|r|r.get(0)).unwrap();
        assert_eq!(n, i64::from(!stopped));
        if !stopped {
            let note = events_named(&wb, "task_closeout").pop().unwrap().1;
            assert_eq!(note["skip_reason"], "pending_decision");
            assert_eq!(note["visible"], true);
        }
    }
}
#[test]
fn r11_final_reply_and_remaining_work_note_roll_back_together() {
    let (_dir, wb) = fixture();
    wb.db
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER reject_closeout BEFORE INSERT ON events WHEN
      NEW.kind='system' AND json_extract(NEW.payload,'$.kind')='task_closeout'
      BEGIN SELECT RAISE(ABORT,'synthetic note write failure'); END;",
        )
        .unwrap();
    let provider = controlled_new(vec![text_response("Printed label.")]);
    assert!(run_turn_streaming(
        &wb.db,
        provider.as_ref(),
        &wb.registry,
        &wb.ctx_for("a0", None),
        vec![],
        "Read this label.",
        &[],
        false,
        None
    )
    .is_err());
    let n: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT count(*) FROM messages WHERE author='a0' AND body='Printed label.'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 0);
    assert!(events_named(&wb, "task_closeout").is_empty());
}

#[test]
fn r11_last_available_round_is_shared_by_original_work_and_closeout() {
    let limit = crate::turn::MAX_TOOL_ROUNDS;
    for (allow_check, last_list) in [(false, false), (true, false), (true, true)] {
        let (_dir, wb) = fixture();
        let mut script = vec![tool_response(vec![(
            "create",
            "tasks",
            json!({
                "action":"create", "title":"Inspect the last sheet"
            }),
        )])];
        let reads = limit - 2 - usize::from(allow_check);
        for round in 0..reads {
            script.push(tool_response(vec![(
                &format!("list-{round}"),
                "tasks",
                json!({"action":"list"}),
            )]));
        }
        script.push(text_response("The sheet remains unchecked."));
        if allow_check {
            script.push(if last_list {
                tool_response(vec![("final-list", "tasks", json!({"action":"list"}))])
            } else {
                text_response("The sheet is still outstanding.")
            });
        }
        let provider = controlled_new(script);
        run_turn_streaming(
            &wb.db,
            provider.as_ref(),
            &wb.registry,
            &wb.ctx_for("a0", None),
            vec![],
            "Inspect the printed sheet.",
            &[],
            false,
            None,
        )
        .unwrap();
        assert_eq!(provider.recorded().len(), limit);
        let fact = events_named(&wb, "task_closeout").pop().unwrap().1;
        assert_eq!(fact["check_consumed"], allow_check);
        assert_eq!(
            fact["skip_reason"],
            if allow_check && !last_list {
                "already_consumed"
            } else {
                "round_budget"
            }
        );
        assert_eq!(fact["counts"]["open"], 1);
        if last_list {
            assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM messages WHERE author='a0' AND body='The sheet remains unchecked.'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
            assert!(wb.db.conn().query_row("SELECT EXISTS(SELECT 1 FROM tool_actions WHERE tool_call_id='final-list' AND state='succeeded')",[],|r|r.get::<_,bool>(0)).unwrap());
        }
    }
}

#[test]
fn r10_interleaved_parent_and_child_share_agent_but_keep_distinct_paged_boundaries() {
    use crate::trace::window::{TimelineFilter, TimelineWindowCursor, TimelineWindowRequest};
    let (dir, wb) = fixture();
    let p = controlled_chunked(
        vec![
            tool_response(vec![(
                "paper",
                "tasks",
                json!({"action":"create","title":"Print sheet"}),
            )]),
            text_response("Draft paper."),
            tool_response(vec![("parent-list", "tasks", json!({"action":"list"}))]),
            text_response("Awaiting paper."),
        ],
        3,
    );
    let mut child = None;
    let mut ids = None;
    run_turn_streaming(&wb.db,p.as_ref(),&wb.registry,&wb.ctx_for("a0",None),vec![],"Inspect paper.",&[],false,Some(&mut |d|{
        if d.text.is_empty(){return;}
        let root=d.root_turn_id.unwrap();
        if d.call==1 && child.is_none(){
            child=Some(wb.db.append_event("p1",EventKind::TurnStarted,json!({"agent":"a0","subagent":true,"instruction":"Read the second sheet","parent_turn_id":root,"activation_root_turn_id":root}),Some("a0"),None).unwrap());
        }else if d.call==3 && ids.is_none(){
            let child=child.unwrap();
            // The live page contains just the result; both same-agent turns
            // are still open and the call is supplied only by boundary_pairs.
            let result=wb.db.conn().query_row("SELECT max(id) FROM events WHERE kind='tool_result' AND id>?1",[child],|r|r.get::<_,i64>(0)).unwrap();
            let page=timeline_window(&wb.db,dir.path(),&TimelineWindowRequest{
                expected_project_root:dir.path().to_string_lossy().into_owned(),agent_id:Some("a0".into()),
                filter:TimelineFilter::All,cursor:TimelineWindowCursor::Around{event_id:result},limit:1,
            }).unwrap();
            assert_eq!(page.items.len(),1);
            assert_eq!(page.items[0].event.id,result);
            let call=page.boundary_pairs.iter().find(|item|item.event.kind==EventKind::ToolCalled).unwrap();
            assert_eq!(call.indexed_turn_id,Some(root));
            assert!(page.turn_windows.iter().any(|t|t.start_id==root && t.end_id.is_none() && t.task_root_id==Some(root)));
            assert!(page.turn_windows.iter().any(|t|t.start_id==child && t.end_id.is_none() && t.task_root_id.is_none()));
            let end=wb.db.append_event("p1",EventKind::TurnFinished,json!({"outcome_code":"finished","turn_id":child,"subagent":true,"activation_root_turn_id":root}),Some("a0"),None).unwrap();
            ids=Some((root,child,end));
        }
    })).unwrap();
    let (root, child, end) = ids.unwrap();
    let called: i64 = wb
        .db
        .conn()
        .query_row(
            "SELECT id FROM events WHERE kind='tool_called' AND id>?1 AND id<?2",
            rusqlite::params![child, end],
            |r| r.get(0),
        )
        .unwrap();
    for event_id in [child, called, end] {
        let page = timeline_window(
            &wb.db,
            dir.path(),
            &TimelineWindowRequest {
                expected_project_root: dir.path().to_string_lossy().into_owned(),
                agent_id: Some("a0".into()),
                filter: TimelineFilter::All,
                cursor: TimelineWindowCursor::Around { event_id },
                limit: 1,
            },
        )
        .unwrap();
        if event_id == called {
            assert_eq!(page.items[0].indexed_turn_id, Some(root));
            assert!(page.items[0].event.payload["turn_id"].is_null());
        }
        let parent = page
            .turn_windows
            .iter()
            .find(|t| t.start_id == root)
            .unwrap();
        assert_eq!(parent.task_root_id, Some(root));
        assert!(parent.end_id.unwrap() > end);
        let nested = page
            .turn_windows
            .iter()
            .find(|t| t.start_id == child)
            .unwrap();
        assert_eq!((nested.end_id, nested.task_root_id), (Some(end), None));
    }
}

#[test]
fn r11_late_corrupt_receipt_prevents_transport_preserves_draft_and_nulls_counts() {
    let (_dir, wb) = fixture();
    wb.db.conn().execute_batch("CREATE TEMP TRIGGER damage_paper_receipt AFTER INSERT ON usage
      WHEN NEW.record_kind='request' AND EXISTS(SELECT 1 FROM events WHERE id=NEW.origin_event_id AND json_type(payload,'$.task_closeout_check_id')='integer')
      BEGIN UPDATE tool_actions SET request_id=NULL WHERE tool_call_id='paper'; END;").unwrap();
    let p = controlled_new(vec![
        tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Verify print contrast"}),
        )]),
        text_response("The contrast is outstanding."),
    ]);
    run_turn_streaming(
        &wb.db,
        p.as_ref(),
        &wb.registry,
        &wb.ctx_for("a0", None),
        vec![],
        "Check paper.",
        &[],
        false,
        None,
    )
    .unwrap();
    assert_eq!(p.recorded().len(), 2);
    let note = events_named(&wb, "task_closeout").pop().unwrap().1;
    assert_eq!(note["skip_reason"], "task_progress_unverified");
    assert!(note["counts"].is_null());
    assert!(note["confirmed_event_id"].is_null());
    assert_eq!(note["check_consumed"], true);
    assert_eq!(events_named(&wb, "task_closeout_check").len(), 1);
    assert_eq!(wb.db.conn().query_row("SELECT count(*) FROM messages WHERE author='a0' AND body='The contrast is outstanding.'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
    assert_eq!(wb.db.conn().query_row("SELECT request_state FROM usage WHERE record_kind='request' ORDER BY id DESC LIMIT 1",[],|r|r.get::<_,String>(0)).unwrap(),"not_sent");
}

#[test]
fn r11_time_budget_still_applies_after_the_closeout_response_asks_for_tools() {
    use crate::tools::{RiskClass, Tool, ToolContext, ToolError};
    struct PaperDrying(std::time::Instant);
    impl Tool for PaperDrying {
        fn name(&self) -> &str {
            "paper_drying"
        }
        fn description(&self) -> &str {
            "Wait for a synthetic paper proof to dry"
        }
        fn input_schema(&self) -> Value {
            json!({"type":"object"})
        }
        fn risk(&self) -> RiskClass {
            RiskClass::Read
        }
        fn exec(&self, _: &Db, _: &Value, _: &ToolContext) -> Result<Value, ToolError> {
            std::thread::sleep(self.0.saturating_duration_since(std::time::Instant::now()));
            Ok(json!({"paper":"dry"}))
        }
    }
    let (_dir, wb) = fixture();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let mut ctx = wb.ctx_for("a0", None);
    ctx.deadline = Some(deadline);
    wb.registry.register(PaperDrying(deadline));
    let p = controlled_new(vec![
        tool_response(vec![(
            "paper",
            "tasks",
            json!({"action":"create","title":"Read print proof"}),
        )]),
        text_response("The proof is still outstanding."),
        tool_response(vec![
            ("list", "tasks", json!({"action":"list"})),
            ("wait", "paper_drying", json!({})),
        ]),
    ]);
    run_turn_streaming(
        &wb.db,
        p.as_ref(),
        &wb.registry,
        &ctx,
        vec![],
        "Read the print proof.",
        &[],
        false,
        None,
    )
    .unwrap();
    assert_eq!(p.recorded().len(), 3);
    let note = events_named(&wb, "task_closeout").pop().unwrap().1;
    assert_eq!(note["skip_reason"], "time_budget");
    assert_eq!(note["counts"]["open"], 1);
}
