use super::*;
use crate::trace::execution::evidence::{detail, graph, EvidenceQuery};
use std::path::Path;

fn query(event: i64) -> EvidenceQuery {
    EvidenceQuery {
        event,
        water: None,
        cursor: None,
        limit: None,
    }
}
fn emit(db: &Db, kind: EventKind, p: Value) -> i64 {
    db.append_event("p1", kind, p, Some("a"), Some("s"))
        .unwrap()
}
fn envelope(db: &Db, root: i64) -> i64 {
    emit(
        db,
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":root,"layers":[{"key":"qa","level":"role","sha":"abcd","text":"PRIVATE"}],"fingerprint":"beef","messages":["PRIVATE"]}),
    )
}
fn action(db: &Db, id: &str, req: Option<i64>, tool: &str, state: &str) {
    db.conn().execute("INSERT INTO tool_actions(id,identity,project_id,agent_id,stage_run_id,request_id,tool_call_id,tool,input_json,input_digest,state) VALUES (?1,?1,'p1','a','s',?2,?1,?3,'\"PRIVATE\"','digest',?4)",params![id,req,tool,state]).unwrap();
}
fn inspect(db: &Db, path: &Path, root: i64, id: i64, water: i64) -> evidence::EvidenceDetail {
    detail(db, "p1", path, root, id, water).unwrap()
}

#[test]
fn permission_receipts_reconciliation_successor_and_current_state_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let db = fixture(path);
    let root = fresh(&db);
    let req = envelope(&db, root);
    action(&db, "a1", Some(req), "fs_read", "pending");
    let call = emit(
        &db,
        EventKind::ToolCalled,
        json!({"action_id":"a1","tool":"fs_read","input":{"path":"plan.md","secret":"PRIVATE"}}),
    );
    let q = crate::cards::enqueue(
        &db,
        "p1",
        Some("a"),
        crate::cards::CardKind::Permission,
        json!({"action_id":"a1","raw_input":"PRIVATE"}),
        None,
    )
    .unwrap();
    db.conn()
        .execute("UPDATE tool_actions SET question_id=?1 WHERE id='a1'", [&q])
        .unwrap();
    let ask = emit(
        &db,
        EventKind::PermissionAsked,
        json!({"question_id":q,"reason":"owner approval"}),
    );
    assert_eq!(inspect(&db, path, root, ask, ask).queued, Some(true));
    crate::cards::answer(&db, &q, "owner").unwrap();
    let deny = emit(
        &db,
        EventKind::PermissionDenied,
        json!({"question_id":q,"layer":"owner"}),
    );
    db.conn()
        .execute(
            "UPDATE tool_actions SET state='denied',error='owner denied' WHERE id='a1'",
            [],
        )
        .unwrap();
    let old = inspect(&db, path, root, call, ask);
    assert!(
        old.outside_water
            && old.queued == Some(false)
            && old.current_state.as_deref() == Some("denied")
    );
    assert!(old
        .fields
        .iter()
        .any(|f| f.name == "path" && f.value == "plan.md"));
    assert!(!serde_json::to_string(&old).unwrap().contains("PRIVATE"));
    let initial = graph(&db, "p1", path, 1, &query(root)).unwrap();
    assert!(initial
        .edges
        .iter()
        .any(|e| e.from == ask && e.to == deny && e.relation == "approval_wait"));
    for proof in initial.edges.iter().filter(|e| e.to == deny || e.to == ask) {
        assert!(proof.source.contains(&q) && proof.source.contains("a1"));
    }
    assert!(!initial
        .edges
        .iter()
        .any(|e| e.to == deny && e.relation == "execution"));
    action(&db, "a2", Some(req), "fs_read", "unknown");
    let again = emit(
        &db,
        EventKind::ToolCalled,
        json!({"action_id":"a2","tool":"fs_read"}),
    );
    let unknown = emit(
        &db,
        EventKind::ToolResult,
        json!({"action_id":"a2","state":"unknown","result":{"error":"interrupted"}}),
    );
    let check = emit(
        &db,
        EventKind::ToolResult,
        json!({"action_id":"a2","state":"unknown","reconciliation_evidence":"receipt unavailable"}),
    );
    action(&db, "a3", None, "fs_read", "succeeded");
    db.conn().execute("INSERT INTO action_resolutions(action_id,decision,reason,actor,next_action_id) VALUES('a2','new_attempt','approved','owner','a3')",[]).unwrap();
    let link = emit(
        &db,
        EventKind::ToolResult,
        json!({"action_id":"a2","resolution":"new_attempt","state":"unknown","next_action_id":"a3"}),
    );
    let success = emit(
        &db,
        EventKind::ToolResult,
        json!({"action_id":"a3","state":"succeeded","result":{"output":{"total_lines":14,"content":"PRIVATE"}}}),
    );
    let saved = inspect(&db, path, root, success, success);
    assert!(saved.truncated && !serde_json::to_string(&saved).unwrap().contains("PRIVATE"));
    let g = graph(&db, "p1", path, 1, &query(root)).unwrap();
    assert!(g.edges.iter().any(|e| e.from == again && e.to == unknown));
    assert!(g
        .edges
        .iter()
        .any(|e| e.from == link && e.to == success && e.relation == "new_attempt"));
    assert!(!g.edges.iter().any(|e| e.from == call && e.to == success));
    let evidence = inspect(&db, path, root, check, success);
    assert!(evidence
        .fields
        .iter()
        .any(|f| f.value == "receipt unavailable"));
    assert!(inspect(&db, path, root, success, success)
        .fields
        .iter()
        .any(|f| f.value == "14"));
    assert!(inspect(&db, path, root, link, success)
        .fields
        .iter()
        .any(|f| f.name == "next_action_id" && f.value == "a3"));
    action(&db, "a4", Some(req), "fs_read", "failed");
    let unstarted = emit(
        &db,
        EventKind::ToolResult,
        json!({"action_id":"a4","state":"failed","executed":false,"reason":"saved_permission_not_executed"}),
    );
    assert!(inspect(&db, path, root, unstarted, unstarted)
        .fields
        .iter()
        .any(|f| f.name == "executed" && f.value == "false"));
}

#[test]
fn protected_material_missing_action_and_spill_have_truthful_projections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let db = fixture(path);
    let root = fresh(&db);
    let req = envelope(&db, root);
    let saved = inspect(&db, path, root, req, req);
    let text = serde_json::to_string(&saved).unwrap();
    assert!(text.contains("beef") && text.contains("abcd") && !text.contains("PRIVATE"));
    let missing = emit(
        &db,
        EventKind::ToolCalled,
        json!({"action_id":"gone","seq":json!([req,"call"]).to_string(),"tool":"fs_read","input":{"path":"x"}}),
    );
    assert_eq!(
        inspect(&db, path, root, missing, missing).gap.as_deref(),
        Some("missing_action")
    );
    let checkpoint = emit(
        &db,
        EventKind::System,
        json!({"kind":"model_request_checkpoint","turn_id":root,"checkpoint":"PRIVATE".repeat(10000)}),
    );
    let d = inspect(&db, path, root, checkpoint, checkpoint);
    assert_eq!(d.gap.as_deref(), Some("restricted"));
    assert!(!d.can_locate && !serde_json::to_string(&d).unwrap().contains("PRIVATE"));
    action(&db, "screen", Some(req), "computer_observe", "succeeded");
    let screen = emit(
        &db,
        EventKind::ToolResult,
        json!({"action_id":"screen","tool":"computer_observe","result":{"output":{"path":"PRIVATE","image":"PRIVATE"}}}),
    );
    let d = inspect(&db, path, root, screen, screen);
    assert!(!d.can_locate && !serde_json::to_string(&d).unwrap().contains("PRIVATE"));
    std::fs::create_dir_all(path.join(".hexagon")).unwrap();
    let large = emit(
        &db,
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":root,"fingerprint":"largehash","body":"PRIVATE".repeat(12000)}),
    );
    let d = inspect(&db, path, root, large, large);
    assert!(d.fields.iter().any(|f| f.value == "largehash"));
    let file: String = db
        .conn()
        .query_row(
            "SELECT json_extract(payload,'$.spilled') FROM events WHERE id=?1",
            [large],
            |r| r.get(0),
        )
        .unwrap();
    std::fs::remove_file(file).unwrap();
    assert_eq!(
        inspect(&db, path, root, large, large).gap.as_deref(),
        Some("missing_spill")
    );
    let stopped = emit(
        &db,
        EventKind::TurnFailed,
        json!({"turn_id":root,"reason":"interrupted_shutdown","outcome_code":"interrupted_shutdown"}),
    );
    let g = graph(&db, "p1", path, 1, &query(root)).unwrap();
    assert_eq!(g.nodes.last().unwrap().id, stopped);
    assert_eq!(g.nodes.last().unwrap().gap.as_deref(), Some("discovery"));
    assert!(detail(&db, "p1", path, root + 1, screen, stopped).is_err());
    assert!(detail(&db, "other", path, root, screen, stopped).is_err());
}

#[test]
fn page_budgets_resume_without_skipping_nodes_or_implying_unloaded_edges() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let db = fixture(path);
    let root = fresh(&db);
    let mut requests = vec![];
    for _ in 0..201 {
        requests.push(envelope(&db, root));
    }
    for req in &requests {
        emit(
            &db,
            EventKind::System,
            json!({"kind":"activation_observation","request_id":req,"turn_id":root}),
        );
    }
    let mut q = query(root);
    let first = graph(&db, "p1", path, 1, &q).unwrap();
    assert_eq!(first.nodes.len(), 100);
    q.limit = Some(1000);
    let first = graph(&db, "p1", path, 1, &q).unwrap();
    assert_eq!(first.nodes.len(), 200);
    q.water = Some(first.water);
    q.cursor = first.next;
    assert!(graph(&db, "p1", path, 2, &q).is_err());
    assert!(graph(&db, "p1", Path::new("/else"), 1, &q).is_err());
    let second = graph(&db, "p1", path, 1, &q).unwrap();
    assert_eq!(second.boundary.len(), 100);
    assert_eq!(second.partial.as_deref(), Some("boundary"));
    let mut ids = first
        .nodes
        .iter()
        .chain(&second.nodes)
        .map(|n| n.id)
        .collect::<Vec<_>>();
    q.cursor = second.next;
    while q.cursor.is_some() {
        let page = graph(&db, "p1", path, 1, &q).unwrap();
        ids.extend(page.nodes.iter().map(|n| n.id));
        q.cursor = page.next;
    }
    assert_eq!(ids, (root..=root + 402).collect::<Vec<_>>());
    let mut previous = root;
    for _ in 0..70 {
        previous = start(
            &db,
            "a",
            "s",
            json!({"subagent":false,"resume_from_turn_id":previous,"activation_root_turn_id":root}),
        );
    }
    let p = graph(&db, "p1", path, 1, &query(root + 403)).unwrap();
    assert_eq!(p.nodes.len(), 64);
    assert_eq!(p.partial.as_deref(), Some("chain"));
    assert!(p.next.is_some());
}

#[test]
fn verified_checkpoint_links_follow_historical_request_receipts_and_never_return_body() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let db = fixture(path);
    let root = fresh(&db);
    let checkpoint = emit(
        &db,
        EventKind::System,
        json!({"kind":"model_request_checkpoint","turn_id":root,"request_id":"request9","checkpoint":{"password":"PRIVATE"}}),
    );
    let q=crate::cards::enqueue(&db,"p1",Some("a"),crate::cards::CardKind::Recovery,json!({"purpose":"turn","sub":"model_request","packet":{"agent_id":"a","run_id":"s","origin_turn_id":root},"checkpoint_event_id":checkpoint}),None).unwrap();
    let failure = emit(
        &db,
        EventKind::System,
        json!({"kind":"model_request_failed","turn_id":root,"purpose":"turn","recovery_id":q,"history":[{"request_id":"request9","code":"timeout"}]}),
    );
    std::fs::create_dir_all(path.join(".hexagon")).unwrap();
    let recovered = emit(
        &db,
        EventKind::System,
        json!({"kind":"model_request_recovered","turn_id":root,"purpose":"turn","recovery_id":q,"history":[{"request_id":"old"},{"request_id":"request9","message":"PRIVATE".repeat(12000),"code":"timeout"}]}),
    );
    db.conn().execute("UPDATE events SET execution_facts=NULL,root_turn_id=NULL,turn_id=NULL WHERE id=?1 AND json_extract(payload,'$.spilled') IS NOT NULL",[recovered]).map(|n|assert_eq!(n,1)).unwrap();
    assert_eq!(advance(&db, "p1", path).unwrap(), 1);
    let graph = graph(&db, "p1", path, 1, &query(root)).unwrap();
    for id in [failure, recovered] {
        assert!(graph
            .edges
            .iter()
            .any(|e| e.from == checkpoint && e.to == id && e.relation == "checkpoint"));
    }
    let d = inspect(&db, path, root, failure, recovered);
    assert_eq!(d.question.as_deref(), Some(q.as_str()));
    assert!(d.fields.iter().any(|f| f.value == "timeout"));
}

#[test]
fn screen_details_expose_only_a_local_reference_for_the_existing_gated_reader() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let db = fixture(path);
    let root = fresh(&db);
    let req = envelope(&db, root);
    action(&db, "screen", Some(req), "browser_observe", "succeeded");
    std::fs::create_dir_all(path.join(".hexagon")).unwrap();
    for (file, valid) in [
        (
            path.join(".hexagon/computer-use/screenshots/0123456789abcdef0123456789abcdef.png"),
            true,
        ),
        (
            path.join("wrong/0123456789abcdef0123456789abcdef.png"),
            false,
        ),
    ] {
        let id = emit(
            &db,
            EventKind::ToolResult,
            json!({"action_id":"screen","tool":"browser_observe","result":{"output":{"image":"PRIVATE".repeat(12000),"result":{"screenshot_path":file}}}}),
        );
        let d = inspect(&db, path, root, id, id);
        assert_eq!(d.screenshot_path.is_some(), valid);
        assert!(!serde_json::to_string(&d).unwrap().contains("PRIVATE"));
        assert!(!file.exists()); // inspection returned a reference without reading pixels.
    }
}

#[test]
fn stale_action_index_has_no_edge_after_the_proof_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let db = fixture(path);
    let root = fresh(&db);
    let req = envelope(&db, root);
    action(&db, "gone", Some(req), "fs_read", "succeeded");
    let call = emit(
        &db,
        EventKind::ToolCalled,
        json!({"tool":"fs_read","action_id":"gone"}),
    );
    db.conn()
        .execute("DELETE FROM tool_actions WHERE id='gone'", [])
        .unwrap();
    let g = graph(&db, "p1", path, 1, &query(root)).unwrap();
    assert!(!g.edges.iter().any(|e| e.to == call));
    assert_eq!(
        g.nodes.last().unwrap().gap.as_deref(),
        Some("missing_action")
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(18))]
    #[test]
    fn screen_and_checkpoint_bodies_are_opaque_to_graph_and_detail(secret in "[A-Z]{9,25}",screen in any::<bool>()) {
        let dir=tempfile::tempdir().unwrap();let path=dir.path();let db=fixture(path);let root=fresh(&db);
        let event=if screen {
            let req=envelope(&db,root);action(&db,"screen",Some(req),"browser_action","failed");
            emit(&db,EventKind::ToolResult,json!({"action_id":"screen","code":secret,"result":{"output":{"path":secret},"error":secret}}))
        }else{emit(&db,EventKind::System,json!({"kind":"model_request_checkpoint","turn_id":root,"checkpoint":{"secret":secret},"code":secret}))};
        let d=inspect(&db,path,root,event,event);let g=graph(&db,"p1",path,1,&query(root)).unwrap();
        prop_assert!(!serde_json::to_string(&(g,d)).unwrap().contains(&secret));
    }
}

#[test]
fn contradictory_request_or_provider_id_never_attaches_and_failed_urls_are_withheld() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let db = fixture(path);
    let root = fresh(&db);
    let req = envelope(&db, root);
    let other = fresh(&db);
    let other_req = envelope(&db, other);
    action(&db, "fetch", Some(req), "web_fetch", "failed");
    for tuple in [json!([other_req, "fetch"]), json!([req, "other"])] {
        let id = emit(
            &db,
            EventKind::ToolCalled,
            json!({"action_id":"fetch","tool":"web_fetch","seq":tuple.to_string()}),
        );
        assert!(graph(&db, "p1", path, 1, &query(id)).is_err());
    }
    let signature = "https://example.test/file?signature=PRIVATE";
    db.conn()
        .execute(
            "UPDATE tool_actions SET error=?1 WHERE id='fetch'",
            [signature],
        )
        .unwrap();
    let id = emit(
        &db,
        EventKind::ToolResult,
        json!({"action_id":"fetch","state":"failed","result":{"error":signature,"code":"http_error"}}),
    );
    let d = inspect(&db, path, root, id, id);
    let output = serde_json::to_string(&d).unwrap();
    assert!(d.truncated && !output.contains("PRIVATE") && output.contains("http_error"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]
    #[test]
    fn spawn_proofs_require_the_recorded_call_scope_and_task(
        wrong_action in any::<bool>(), wrong_parent in any::<bool>(), wrong_root in any::<bool>(),
        wrong_agent in any::<bool>(), wrong_stage in any::<bool>(), wrong_project in any::<bool>(),
        invalid_task in any::<bool>()) {
        let dir=tempfile::tempdir().unwrap();
        let db=fixture(dir.path());
        let root=fresh(&db);
        let other=fresh(&db);
        let req=envelope(&db,root);
        action(&db,"act",Some(req),"subagent","succeeded");
        let call=emit(&db,EventKind::ToolCalled,json!({"tool":"subagent","action_id":"act"}));
        db.conn().execute("INSERT INTO projects(id,dir,name,mode) VALUES('p2','/p2','test','pack')",[]).unwrap();
        let reservation=db.append_event(if wrong_project {"p2"}else{"p1"}, EventKind::System,
            json!({"kind":"child_dispatch","turn_id":if wrong_parent{other}else{root},
            "parent_action":if wrong_action{"other"}else{"act"},"parent_call":call,"activation_root_turn_id":if wrong_root{other}else{root},
            "task_id":if invalid_task{"model supplied"}else{"task-1"},"dispatch_state":"reserved"}),
            Some(if wrong_agent{"b"}else{"a"}),Some(if wrong_stage{"s2"}else{"s"})).unwrap();
        let child=start(&db,"a","s",json!({"subagent":true,"activation_root_turn_id":root,"child_origin":{"reservation":reservation,"task":"task-1","action":"act","parent_turn":root}}));
        let valid=!(wrong_action||wrong_parent||wrong_root||wrong_agent||wrong_stage||wrong_project||invalid_task);
        let page=graph(&db,"p1",dir.path(),1,&query(root)).unwrap();
        prop_assert_eq!(page.edges.iter().any(|e|e.relation=="spawn" && e.from==call && e.to==child),valid);
        let d=inspect(&db,dir.path(),root,child,child);
        prop_assert_eq!(d.related_events.contains(&call),valid);
        prop_assert_eq!(d.child_dispatch.is_empty(),!valid);
    }
}

#[test]
fn dispatch_history_and_watermark_keep_missing_or_future_children_separate() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let req = envelope(&db, root);
    action(&db, "act", Some(req), "subagent", "succeeded");
    let call = emit(
        &db,
        EventKind::ToolCalled,
        json!({"tool":"subagent","action_id":"act"}),
    );
    let reserve = |task| {
        emit(
            &db,
            EventKind::System,
            json!({"kind":"child_dispatch","turn_id":root,"activation_root_turn_id":root,
        "parent_action":"act","parent_call":call,"task_id":task,"dispatch_state":"reserved"}),
        )
    };
    let old = start(
        &db,
        "a",
        "s",
        json!({"subagent":true,"activation_root_turn_id":root,"instruction":"same"}),
    );
    let first = reserve("task-1");
    let second = reserve("task-2");
    let child = |id| {
        start(
            &db,
            "a",
            "s",
            json!({"subagent":true,"activation_root_turn_id":root,"instruction":"same","child_origin":{"reservation":id,"task":if id==first {"task-1"}else{"task-2"},"action":"act","parent_turn":root}}),
        )
    };
    let two = child(second);
    let one = child(first);
    let duplicate = child(first);
    let page = graph(&db, "p1", dir.path(), 1, &query(root)).unwrap();
    assert_eq!(
        page.edges.iter().filter(|e| e.relation == "spawn").count(),
        2
    );
    assert_eq!(
        inspect(&db, dir.path(), root, old, duplicate)
            .gap
            .as_deref(),
        Some("missing_dispatch")
    );
    assert_eq!(
        inspect(&db, dir.path(), root, duplicate, duplicate)
            .gap
            .as_deref(),
        Some("invalid_chain")
    );
    let frozen = inspect(&db, dir.path(), root, call, second);
    assert!(frozen.outside_water);
    assert_eq!(frozen.child_dispatch.len(), 2);
    let full = inspect(&db, dir.path(), root, call, duplicate);
    assert_eq!(
        full.child_dispatch
            .iter()
            .map(|f| f.event)
            .collect::<Vec<_>>(),
        [first, second, two, one]
    );
    let single = graph(
        &db,
        "p1",
        dir.path(),
        1,
        &EvidenceQuery {
            event: one,
            limit: Some(1),
            ..query(root)
        },
    )
    .unwrap();
    assert_eq!(single.nodes[0].id, one);
    assert!(single.boundary.contains(&call));
}

#[test]
fn pending_predecessors_rebuild_dispatch_start_and_return_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    db.conn()
        .execute("UPDATE events SET execution_facts=NULL WHERE id=?1", [root])
        .unwrap();
    let resumed = start(
        &db,
        "a",
        "s",
        json!({"subagent":false,"activation_root_turn_id":root,"resume_from_turn_id":root}),
    );
    let req = envelope(&db, resumed);
    action(&db, "a1", Some(req), "subagent", "succeeded");
    let call = emit(
        &db,
        EventKind::ToolCalled,
        json!({"tool":"subagent","action_id":"a1"}),
    );
    let reserved = emit(
        &db,
        EventKind::System,
        json!({"kind":"child_dispatch","parent_call":call,"parent_action":"a1","task_id":"task-1","turn_id":resumed,"activation_root_turn_id":root,"dispatch_state":"reserved"}),
    );
    let origin =
        json!({"reservation":reserved,"parent_turn":resumed,"action":"a1","task":"task-1"});
    let child = start(
        &db,
        "a",
        "s",
        json!({"subagent":true,"activation_root_turn_id":root,"child_origin":origin,"instruction":"x".repeat(70_000)}),
    );
    let end = emit(
        &db,
        EventKind::System,
        json!({"kind":"child_dispatch_outcome","child_origin":origin,"activation_root_turn_id":root,"dispatch_state":"returned"}),
    );
    let pending: i64 = db
        .conn()
        .query_row(
            "SELECT count(*) FROM events WHERE id>=?1 AND execution_facts IS NULL",
            [root],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 7);
    assert_eq!(
        super::super::index::advance(&db, "p1", dir.path()).unwrap(),
        7
    );
    let page = graph(&db, "p1", dir.path(), 1, &query(root)).unwrap();
    assert!(page
        .edges
        .iter()
        .any(|e| e.from == call && e.to == child && e.relation == "spawn"));
    assert!(page
        .edges
        .iter()
        .any(|e| e.from == child && e.to == end && e.relation == "dispatch_receipt"));
    let facts = inspect(&db, dir.path(), root, call, end).child_dispatch;
    assert_eq!(
        facts.iter().map(|f| f.state.as_str()).collect::<Vec<_>>(),
        ["reserved", "started", "returned"]
    );
}

#[test]
fn conflicting_worker_identity_cannot_claim_a_nearby_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let request = envelope(&db, root);
    action(&db, "act", Some(request), "subagent", "succeeded");
    let call = emit(
        &db,
        EventKind::ToolCalled,
        json!({"tool":"subagent","action_id":"act"}),
    );
    let reservation = emit(
        &db,
        EventKind::System,
        json!({"kind":"child_dispatch","parent_call":call,"parent_action":"act","task_id":"task-2","turn_id":root,"activation_root_turn_id":root,"dispatch_state":"reserved"}),
    );
    for (action, task, parent) in [
        ("act", "task-1", root),
        ("wrong", "task-2", root),
        ("act", "task-2", request),
    ] {
        let child = start(
            &db,
            "a",
            "s",
            json!({"subagent":true,"activation_root_turn_id":root,
            "child_origin":{"action":action,"task":task,"parent_turn":parent,"reservation":reservation}}),
        );
        assert_eq!(
            inspect(&db, dir.path(), root, child, child).gap.as_deref(),
            Some("invalid_chain")
        );
    }
}
