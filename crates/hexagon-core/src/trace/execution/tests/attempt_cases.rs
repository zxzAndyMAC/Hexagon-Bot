use super::*;
use crate::trace::execution::attempts::{list, AttemptQuery, AttemptScope};

#[test]
fn old_receipts_and_image_intents_are_never_paired_by_proximity() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let event = |p| {
        db.append_event("p1", EventKind::System, p, Some("a"), Some("s"))
            .unwrap()
    };
    let envelope = event(json!({"kind":"request_envelope","turn_id":root}));
    let image = event(json!({"kind":"artist_image_request","proposal_id":"ap1"}));
    let checkpoint =
        event(json!({"kind":"model_request_checkpoint","turn_id":root,"request_id":"request1"}));
    event(json!({"kind":"model_request_checkpoint","turn_id":root,"request_id":"request1"}));
    let retry = event(json!({"kind":"provider_retry","attempt":1,"call":1}));
    for (id, purpose, state, cost) in [
        ("request1", "turn", "failed", 17),
        ("request2", "turn", "succeeded", 31),
        ("request3", "artist_image", "succeeded", 0),
        ("request4", "turn", "not_sent", 0),
        ("request5", "turn", "outcome_unknown", 0),
    ] {
        db.conn().execute("INSERT INTO usage(project_id,agent_id,stage_run_id,record_kind,request_id,purpose,request_state,cost_millicents,cost_known) VALUES('p1',?1,'s','request',?2,?3,?4,?5,?6)",params![(purpose=="turn").then_some("a"),id,purpose,state,cost,cost>0]).unwrap();
    }
    let read = |scope| {
        list(
            &db,
            "p1",
            "/one",
            1,
            &AttemptQuery {
                scope,
                cursor: None,
                limit: None,
            },
        )
        .unwrap()
    };
    assert!(read(AttemptScope::Event { event: envelope })
        .attempts
        .is_empty());
    assert!(read(AttemptScope::Event { event: retry })
        .attempts
        .is_empty());
    assert_eq!(
        read(AttemptScope::Event { event: checkpoint }).attempts[0].booked_mc,
        17
    );
    let detached = read(AttemptScope::Detached);
    assert_eq!(detached.attempts.len(), 4);
    assert!(detached
        .attempts
        .iter()
        .all(|a| a.origin_kind.is_none() && a.origin_event.is_none()));
    assert_eq!(detached.attempts[2].state.as_deref(), Some("not_sent"));
    assert_eq!(
        detached.attempts[3].state.as_deref(),
        Some("outcome_unknown")
    );
    assert_eq!(read(AttemptScope::ImageGaps).missing_image_events, [image]);
    assert_eq!(page(&db).rows[0].known_cost_mc, Some(17));
    assert_eq!(crate::usage::spent_mc(&db, "p1").unwrap(), 48);
    let first = list(
        &db,
        "p1",
        "/one",
        1,
        &AttemptQuery {
            scope: AttemptScope::Detached,
            cursor: None,
            limit: Some(1),
        },
    )
    .unwrap();
    assert!(first.attempts.is_empty()); // first candidate was linked
    let mut next = AttemptQuery {
        scope: AttemptScope::Detached,
        cursor: first.next,
        limit: Some(1),
    };
    assert_eq!(
        list(&db, "p1", "/one", 1, &next).unwrap().attempts[0].request,
        "request2"
    );
    assert!(list(&db, "p1", "/two", 1, &next).is_err());
    assert!(list(&db, "p1", "/one", 2, &next).is_err());
    assert!(list(&db, "p2", "/one", 1, &next).is_err());
    next.scope = AttemptScope::ImageGaps;
    assert!(list(&db, "p1", "/one", 1, &next).is_err());
}

#[test]
fn upgrading_w7_preserves_missing_spill_checkpoint_and_booked_price() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("state.db");
    let old = Db::create_migrated_until(&file, "0069_execution_evidence");
    old.execute_batch(r#"INSERT INTO projects(id,dir,name,mode) VALUES('p1','/moved-away','old','pack');
    INSERT INTO agents(id,project_id,role) VALUES('a','p1','QA');
    INSERT INTO events(id,project_id,agent_id,kind,payload,execution_facts) VALUES(1,'p1','a','turn_started','{}','{"role":"root"}');
    INSERT INTO events(id,project_id,agent_id,kind,payload,execution_facts,root_turn_id,turn_id)
      VALUES(2,'p1','a','system','{"kind":"model_request_checkpoint","spilled":"/missing/file","bytes":99999}','{"ledger":"request9"}',1,1);
    INSERT INTO usage(project_id,agent_id,record_kind,request_id,request_state,cost_known,cost_millicents)
      VALUES('p1','a','request','request9','failed',1,431);
    "#).unwrap();
    drop(old);
    let db = Db::open(&file).unwrap();
    let q = AttemptQuery {
        scope: AttemptScope::Event { event: 2 },
        cursor: None,
        limit: None,
    };
    let rows = list(&db, "p1", "/moved", 1, &q).unwrap().attempts;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].origin_kind.as_deref(), rows[0].booked_mc),
        (Some("checkpoint"), 431)
    );
    assert_eq!(page(&db).rows[0].known_cost_mc, Some(431));
    let waterfall = list(
        &db,
        "p1",
        "/moved",
        1,
        &AttemptQuery {
            scope: AttemptScope::Activation { root: 1, water: 2 },
            cursor: None,
            limit: None,
        },
    )
    .unwrap();
    assert_eq!(waterfall.attempts.len(), 1);
    assert_eq!(waterfall.attempts[0].request, "request9");
    assert!(waterfall.attempts[0].timing.is_none());
}

#[test]
fn checkpoint_only_exposes_stamped_attempt_from_its_own_activation() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let independent = fresh(&db);
    let event = |p| {
        db.append_event("p1", EventKind::System, p, Some("a"), Some("s"))
            .unwrap()
    };
    let envelope = event(json!({"kind":"request_envelope","turn_id":root}));
    db.conn().execute("INSERT INTO usage(project_id,agent_id,stage_run_id,record_kind,request_id,origin_kind,origin_event_id,origin_root,request_state) VALUES('p1','a','s','request','request1','request_envelope',?1,?2,'failed')",params![envelope,root]).unwrap();
    for (activation, expected) in [(root, 1usize), (independent, 0)] {
        let id = event(
            json!({"kind":"model_request_checkpoint","turn_id":activation,"request_id":"request1"}),
        );
        let q = AttemptQuery {
            scope: AttemptScope::Event { event: id },
            cursor: None,
            limit: None,
        };
        assert_eq!(
            list(&db, "p1", "/one", 1, &q).unwrap().attempts.len(),
            expected
        );
        // I11: the envelope stays the request origin. A checkpoint's separate
        // witness may link that same attempt only inside its proved activation.
        let bundle = support::collect(&db, "p1", dir.path(), 1, activation, id, None).unwrap();
        let doc = serde_json::to_value(bundle).unwrap();
        let checkpoint = doc["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap();
        assert_eq!(
            checkpoint["checkpoint_attempt_alias"].as_u64(),
            (expected == 1).then_some(1)
        );
        assert_eq!(
            doc["omissions"]
                .as_array()
                .unwrap()
                .contains(&json!("request_link_not_in_page")),
            expected == 0
        );
    }
}
