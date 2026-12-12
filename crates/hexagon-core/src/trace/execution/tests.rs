use super::*;
use crate::trace::EventKind;
use proptest::prelude::*;
use serde_json::{json, Value};

fn fixture(path: &std::path::Path) -> Db {
    let db = Db::open(path.join("state.db")).unwrap();
    db.conn()
        .execute(
            "INSERT INTO projects(id,dir,name,mode) VALUES('p1',?1,'demo','pack')",
            [path.to_str()],
        )
        .unwrap();
    db.conn().execute_batch("INSERT INTO agents(id,project_id,role) VALUES('a','p1','QA'),('b','p1','PM');
        INSERT INTO stage_runs(id,project_id,stage_name,seq) VALUES('s','p1','Build',1),('s2','p1','Verify',2);").unwrap();
    db
}
mod attempt_cases;
mod evidence_cases;

fn start(db: &Db, agent: &str, stage: &str, p: Value) -> i64 {
    db.append_event("p1", EventKind::TurnStarted, p, Some(agent), Some(stage))
        .unwrap()
}
fn fresh(db: &Db) -> i64 {
    start(
        db,
        "a",
        "s",
        json!({"subagent":false,"activation_root_turn_id":null}),
    )
}
fn page(db: &Db) -> ExecutionListPage {
    list(db, "p1", "/one", 1, &Default::default()).unwrap()
}

#[test]
fn live_spill_failure_retains_valid_relations_and_reports_missing_payload() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    std::fs::create_dir_all(dir.path().join(".hexagon")).unwrap();
    std::fs::write(dir.path().join(".hexagon/spill"), "unavailable").unwrap();
    start(
        &db,
        "a",
        "s",
        json!({"subagent":true, "activation_root_turn_id":root,
                                 "instruction":"x".repeat(70_000)}),
    );
    let page = page(&db);
    assert!(page.missing_spill);
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0].children, 1);
}

#[test]
fn pagination_freezes_membership_and_validates_project_incarnation_and_filters() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    for _ in 0..104 {
        fresh(&db);
    }
    let first = page(&db);
    assert_eq!(first.rows.len(), 50);
    fresh(&db);
    let mut req = ExecutionListRequest {
        cursor: first.next_cursor,
        limit: Some(500),
        ..Default::default()
    };
    let next = list(&db, "p1", "/one", 1, &req).unwrap();
    assert_eq!(next.rows.len(), 54);
    assert_eq!(next.watermark, first.watermark);
    assert!(next.rows.first().unwrap().root_turn_id < first.rows.last().unwrap().root_turn_id);
    assert!(list(&db, "p1", "/one", 2, &req).is_err());
    let other = tempfile::tempdir().unwrap();
    let second = fixture(other.path());
    fresh(&second);
    assert!(list(&second, "p1", "/two", 1, &req).is_err());
    req.filter.search = Some("QA".into());
    assert!(list(&db, "p1", "/one", 1, &req).is_err());
    assert_eq!(
        list(
            &db,
            "p1",
            "/one",
            1,
            &ExecutionListRequest {
                limit: Some(999),
                ..Default::default()
            }
        )
        .unwrap()
        .rows
        .len(),
        100
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]
    #[test]
    fn activation_edges_require_a_strictly_prior_matching_main_parent(wrong_agent in any::<bool>(),wrong_stage in any::<bool>(),child in any::<bool>(),bad_parent in any::<bool>()) {
        let dir=tempfile::tempdir().unwrap(); let db=fixture(dir.path());
        let root=fresh(&db);
        let independent=fresh(&db);
        let parent=if bad_parent {root+10} else {root};
        let p=if child { json!({"subagent":true,"activation_root_turn_id":parent}) } else {
            json!({"subagent":false,"activation_root_turn_id":root,"resume_from_turn_id":parent})};
        let id=start(&db,if wrong_agent {"b"} else {"a"},if wrong_stage {"s2"} else {"s"},p);
        let result=page(&db);
        let valid= !wrong_agent && !wrong_stage && !bad_parent;
        prop_assert_eq!(result.rows.len(),if valid{2}else{3});
        let original=result.rows.iter().find(|r|r.root_turn_id==root).unwrap();
        prop_assert_eq!(original.children,u32::from(valid && child));
        prop_assert_eq!(original.resumes,u32::from(valid && !child));
        prop_assert!(result.rows.iter().any(|r|r.root_turn_id==independent));
        if !valid {
            prop_assert_eq!(result.rows.iter().find(|r|r.root_turn_id==id).unwrap().gap.as_deref(),Some("invalid_chain"));
        }
    }
}

#[test]
fn recognized_legacy_permission_wait_keeps_the_exact_question() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let id = fresh(&db);
    for (outcome, status, q) in [
        ("Ok(AwaitingPermission(\"q1\"))", "waiting", Some("q1")),
        ("Ok(AwaitingPermission(\"untrusted\"))", "unknown", None),
    ] {
        db.append_event(
            "p1",
            EventKind::TurnFinished,
            json!({"turn_id":id,"outcome":outcome}),
            Some("a"),
            Some("s"),
        )
        .unwrap();
        let row = page(&db).rows.remove(0);
        assert_eq!(row.status, status);
        assert_eq!(row.question_id.as_deref(), q);
    }
}

#[test]
fn terminals_and_costs_only_follow_matching_explicit_refs() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let child = start(
        &db,
        "a",
        "s",
        json!({"subagent":true,"activation_root_turn_id":root}),
    );
    let add = |kind, p| {
        db.append_event("p1", kind, p, Some("a"), Some("s"))
            .unwrap()
    };
    add(
        EventKind::TurnFinished,
        json!({"turn_id":child,"outcome_code":"finished","subagent":true}),
    );
    add(EventKind::TurnFinished, json!({"outcome_code":"finished"}));
    assert_eq!(page(&db).rows[0].status, "unknown");
    let q = crate::cards::enqueue(
        &db,
        "p1",
        Some("a"),
        crate::cards::CardKind::Permission,
        json!({}),
        None,
    )
    .unwrap();
    add(
        EventKind::TurnFinished,
        json!({"turn_id":root,"outcome_code":"awaiting_permission","question_id":q}),
    );
    assert_eq!(page(&db).rows[0].status, "waiting");
    let resume = start(
        &db,
        "a",
        "s",
        json!({"subagent":false,"resume_from_turn_id":root,"activation_root_turn_id":root}),
    );
    add(
        EventKind::TurnFailed,
        json!({"outcome_code":"stopped","turn_id":resume,"code":"ambiguous"}),
    );
    let row = page(&db).rows.remove(0);
    assert_eq!(row.status, "stopped");
    assert_eq!(row.known_cost_mc, None);
    db.conn().execute("INSERT INTO usage(project_id,agent_id,stage_run_id,record_kind,request_id,cost_known,cost_millicents) VALUES('p1','a','s','request','request1',1,1234)",[]).unwrap();
    for _ in 0..2 {
        add(
            EventKind::System,
            json!({"kind":"model_request_checkpoint","turn_id":root,"request_id":"request1"}),
        );
    }
    assert_eq!(page(&db).rows[0].known_cost_mc, Some(1234));
    let run2 = fresh(&db);
    add(
        EventKind::System,
        json!({"kind":"model_request_checkpoint","turn_id":run2,"request_id":"request1"}),
    );
    assert!(page(&db).rows.iter().all(|r| r.known_cost_mc.is_none()));
    for (query, count) in [
        ("ambiguous", 1),
        ("QA", 2),
        ("Build", 2),
        ("request1", 2),
        ("private prompt", 0),
    ] {
        let req = ExecutionListRequest {
            filter: ExecutionFilter {
                search: Some(query.into()),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(list(&db, "p1", "/one", 1, &req).unwrap().rows.len(), count);
    }
}

#[test]
fn large_spills_are_indexed_atomically_and_backfill_resumes_without_guessing() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = start(
        &db,
        "a",
        "s",
        json!({"subagent":false,"activation_root_turn_id":null,"instruction":"x".repeat(70_000)}),
    );
    let child = start(
        &db,
        "a",
        "s",
        json!({"subagent":true,"activation_root_turn_id":root,"instruction":"y".repeat(9 * 1024 * 1024)}),
    );
    let receipt = db
        .append_event(
            "p1",
            EventKind::System,
            json!({"kind":"activation_observation","turn_id":child,"subagent":true,
        "activation_root_turn_id":root,"content":"z".repeat(70_000)}),
            Some("a"),
            Some("s"),
        )
        .unwrap();
    assert_eq!(page(&db).rows[0].children, 1);
    let relation = || {
        db.conn()
            .query_row(
                "SELECT root_turn_id,turn_id FROM events WHERE id=?1",
                [receipt],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    assert_eq!(relation(), (root, child));
    for _ in 0..70 {
        fresh(&db);
    }
    // Simulate 0067 payloads without the new index. No SELECT performs a write.
    db.conn()
        .execute(
            "UPDATE events SET execution_facts=NULL,root_turn_id=NULL,turn_id=NULL",
            [],
        )
        .unwrap();
    assert!(page(&db).indexing);
    assert_eq!(advance(&db, "p1", dir.path()).unwrap(), 64);
    let partial = page(&db);
    assert!(partial.indexing);
    assert_eq!(partial.watermark, 64);
    drop(db);
    let db = Db::open(dir.path().join("state.db")).unwrap();
    assert_eq!(advance(&db, "p1", dir.path()).unwrap(), 9);
    assert_eq!(advance(&db, "p1", dir.path()).unwrap(), 0);
    let req = ExecutionListRequest {
        limit: Some(100),
        ..Default::default()
    };
    let complete = list(&db, "p1", "/one", 1, &req).unwrap();
    assert_eq!(complete.rows.len(), 71);
    assert_eq!(complete.rows.last().unwrap().children, 1);
    assert!(!complete.indexing);
    let outside = dir.path().join("outside.json");
    std::fs::write(
        &outside,
        r#"{"subagent":false,"activation_root_turn_id":null}"#,
    )
    .unwrap();
    db.conn()
        .execute(
            "UPDATE events SET payload=?1,execution_facts=NULL WHERE id=?2",
            params![json!({"spilled":outside,"bytes":50}).to_string(), root],
        )
        .unwrap();
    assert_eq!(advance(&db, "p1", dir.path()).unwrap(), 1);
    let missing = list(&db, "p1", "/one", 1, &req).unwrap();
    assert!(missing.missing_spill);
    assert_eq!(
        missing.rows.last().unwrap().gap.as_deref(),
        Some("missing_spill")
    );
}

#[test]
fn long_resume_chain_can_be_indexed_in_separate_batches() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let mut parent = root;
    for _ in 0..140 {
        parent = start(
            &db,
            "a",
            "s",
            json!({"subagent":false,"resume_from_turn_id":parent,"activation_root_turn_id":root}),
        );
    }
    db.conn()
        .execute(
            "UPDATE events SET execution_facts=NULL,turn_id=NULL,root_turn_id=NULL",
            [],
        )
        .unwrap();
    // A live continuation may arrive before the historical parent was indexed.
    start(
        &db,
        "a",
        "s",
        json!({"subagent":false,"resume_from_turn_id":parent,"activation_root_turn_id":root}),
    );
    for count in [64, 64, 14] {
        assert_eq!(advance(&db, "p1", dir.path()).unwrap(), count);
    }
    let p = page(&db);
    assert_eq!(p.rows.len(), 1);
    assert_eq!(p.rows[0].resumes, 141);
}

#[test]
fn fifty_thousand_event_overview_plan_and_payload() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let tx = db.conn().unchecked_transaction().unwrap();
    for n in 0..1000 {
        let root = fresh(&db);
        let mut parent = root;
        for i in 0..49 {
            if n == 0 && i < 48 {
                parent = start(
                    &db,
                    "a",
                    "s",
                    json!({"subagent":false,"activation_root_turn_id":root,"resume_from_turn_id":parent}),
                );
            } else if n == 1 && i == 0 {
                start(
                    &db,
                    "a",
                    "s",
                    json!({"subagent":true,"activation_root_turn_id":root,"instruction":"x".repeat(70_000)}),
                );
            } else {
                db.append_event(
                    "p1",
                    EventKind::System,
                    json!({"seq":i}),
                    Some("a"),
                    Some("s"),
                )
                .unwrap();
            }
        }
    }
    tx.commit().unwrap();
    drop(db);
    let db = Db::open(dir.path().join("state.db")).unwrap();
    for phase in ["cold connection", "warm connection"] {
        let clock = std::time::Instant::now();
        let rows = page(&db);
        let elapsed = clock.elapsed();
        assert_eq!(rows.latest_event, 50_000);
        assert_eq!(rows.rows.len(), 50);
        let bytes = serde_json::to_vec(&rows).unwrap().len();
        assert!(bytes < 32 * 1024);
        eprintln!("I03 {phase}: {elapsed:?}, {bytes} bytes, 50 roots / 50000 events");
    }
    let mut sparse = ExecutionListRequest::default();
    sparse.filter.search = Some("no such tool".into());
    let mut scanned = 0;
    loop {
        let result = list(&db, "p1", "/one", 1, &sparse).unwrap();
        assert!(result.rows.is_empty());
        scanned += 1;
        sparse.cursor = result.next_cursor;
        if sparse.cursor.is_none() {
            break;
        }
    }
    assert_eq!(
        scanned, 4,
        "1000 sparse candidates require four bounded pages"
    );
    let sql = format!("EXPLAIN QUERY PLAN {ROOTS}");
    let mut st = db.conn().prepare(&sql).unwrap();
    let details=st.query_map(named_params!{":project":"p1",":water":50_000,":before":i64::MAX,":floor":0,
        ":stage":None::<String>,":agent":None::<String>,":status":None::<String>,":from":None::<String>,
        ":until":None::<String>,":search":None::<String>,":limit":51},|r|r.get::<_,String>(3)).unwrap()
        .collect::<Result<Vec<_>,_>>().unwrap();
    eprintln!("{}", details.join("\n"));
    assert!(details.iter().any(|s| s.contains("execution_roots")));
    assert!(
        !details.iter().any(|s| s.contains("idx_events_project")),
        "Per-root lookups must never scan the project history"
    );
    assert!(!details
        .iter()
        .any(|s| s.starts_with("SCAN r") || s.starts_with("SCAN m") || s.starts_with("SCAN e")));
}

mod support_cases;

/// R2C 防混线钉死（spec §4.3）：kernel 翻译行（source='kernel'）永不被
/// execution 索引消费——advance() 跳过、execution_facts 恒 NULL、不进
/// legacy 执行链。扫描闸审计 2026-12-12 抓获：无排除谓词时 kernel 行
/// （execution_facts NULL+kind 在索引词表内）被当待索引行错误派生。
#[test]
fn kernel_sourced_rows_never_enter_execution_index() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let legacy_root = fresh(&db);
    // 模拟 exporter 翻译行：kind 在索引词表内+execution_facts NULL——
    // 无排除谓词时必被 advance() 吃掉。
    db.conn()
        .execute(
            "INSERT INTO events(project_id,kind,payload,agent_id,created_at,source) VALUES('p1','turn_started','{\"kernel_turn_id\":\"kt1\",\"export_key\":\"kev-ts-9\"}','a',datetime('now'),'kernel')",
            [],
        )
        .unwrap();
    while advance(&db, "p1", dir.path()).unwrap() > 0 {}
    // legacy 行照常索引（对照组证明 advance 真的跑了）。
    let legacy_indexed: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE id=?1 AND execution_facts IS NOT NULL",
            [legacy_root],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(legacy_indexed, 1, "control: legacy rows indexed");
    // kernel 行永不索引——execution_facts/root/turn 全 NULL 保持。
    let kernel_dirty: i64 = db
        .conn()
        .query_row(
            "SELECT COUNT(*) FROM events WHERE source='kernel' AND (execution_facts IS NOT NULL OR root_turn_id IS NOT NULL OR turn_id IS NOT NULL OR action_id IS NOT NULL)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kernel_dirty, 0, "kernel rows stay out of execution index");
}
