use super::*;
use std::{fs, path::PathBuf};

#[test]
fn support_bundle_preserves_recovery_and_exports_only_selected_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let emit = |kind, p| {
        db.append_event("p1", kind, p, Some("a"), Some("s"))
            .unwrap()
    };
    let mut originals = vec![];
    for kind in ["model_request_checkpoint", "artist_image_request"] {
        for large in [false, true] {
            let marker = format!("PRIVATE_{kind}_{large}");
            let payload = json!({"kind":kind,"turn_id":root,"request_id":"req1","prompt":marker,"checkpoint":{"messages":[marker],"env":{"key":marker},"headers":{"Authorization":marker},"image":marker},"pad":if large{"x".repeat(70000)}else{String::new()}});
            let id = emit(EventKind::System, payload.clone());
            let raw: String = db
                .conn()
                .query_row("SELECT payload FROM events WHERE id=?1", [id], |r| r.get(0))
                .unwrap();
            let stored: Value = serde_json::from_str(&raw).unwrap();
            let file = stored["spilled"].as_str().map(PathBuf::from);
            assert_eq!(file.is_some(), large);
            if let Some(path) = &file {
                assert_eq!(
                    serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
                    payload
                );
            }
            originals.push((id, raw, file, payload));
        }
    }
    let envelope = emit(
        EventKind::System,
        json!({"kind":"request_envelope","turn_id":root,"messages":["PRIVATE_message"],"request":{"screen":"PRIVATE_pixels"}}),
    );
    db.conn().execute("INSERT INTO usage(project_id,agent_id,stage_run_id,model,record_kind,request_id,purpose,request_state,cost_millicents,cost_known,origin_kind,origin_root,origin_event_id) VALUES('p1','a','s','PRIVATE_model','request','PRIVATE_req','turn','failed',0,0,'request_envelope',?1,?2)",params![root,envelope]).unwrap();
    let water = emit(
        EventKind::TurnFailed,
        json!({"turn_id":root,"outcome_code":"failed","reason":"PRIVATE_failure"}),
    );
    let other = fresh(&db);
    assert!(other > water);
    let bundle = support::collect(&db, "p1", dir.path(), 7, root, water, None).unwrap();
    let out = dir.path().join("bundle.json");
    bundle.stage(&out).unwrap().persist_noclobber(&out).unwrap();
    let text = fs::read_to_string(&out).unwrap();
    let doc: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(doc["format"], "hexagon-support-bundle");
    assert_eq!(doc["version"], 1);
    assert_eq!(doc["status"], "failed");
    assert_eq!(doc["scope"]["generation"], 7);
    assert_eq!(doc["scope"]["event_watermark"], water);
    assert!(!doc["scope"]["state_read_at"].as_str().unwrap().is_empty());
    assert!(doc["events"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["id"].as_i64().unwrap() <= water));
    assert!(doc["relations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["from"] == root && r["to"] == water));
    assert_eq!(doc["requests"][0]["origin_event"], envelope);
    assert!(
        doc["requests"][0]["known_cost_mc"].is_null() && doc["requests"][0]["timing"].is_null()
    );
    assert!(doc["omissions"]
        .as_array()
        .unwrap()
        .contains(&json!("spill_content_not_loaded")));
    assert!(!text.contains("PRIVATE") && !text.contains(dir.path().to_str().unwrap()));
    for (id, raw, file, payload) in originals {
        assert_eq!(
            db.conn()
                .query_row("SELECT payload FROM events WHERE id=?1", [id], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            raw
        );
        if let Some(path) = file {
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
                payload
            );
        }
    }
    assert!(support::collect(&db, "p1", dir.path(), 7, envelope, water, None).is_err());
    assert!(support::collect(&db, "p1", dir.path(), 7, root, other + 1, None).is_err());
}

#[test]
fn support_bundle_stops_at_page_limit_and_degrades_unknown_labels() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let mut water = root;
    for _ in 0..104 {
        water = db
            .append_event(
                "p1",
                EventKind::System,
                json!({"kind":"request_envelope","turn_id":root}),
                Some("a"),
                Some("s"),
            )
            .unwrap();
    }
    db.conn()
        .execute(
            "UPDATE events SET payload=?2,created_at='PRIVATE_future_timestamp' WHERE id=?1",
            params![
                root + 1,
                r#"{"kind":"PRIVATE_future_type","x":{"key":"PRIVATE"}}"#
            ],
        )
        .unwrap();
    let bundle = support::collect(&db, "p1", dir.path(), 1, root, water, None).unwrap();
    let doc = serde_json::to_value(bundle).unwrap();
    assert_eq!(doc["scope"]["event_count"], 100);
    assert_eq!(doc["scope"]["event_page_limited"], true);
    assert_eq!(doc["events"][1]["kind"], "unknown");
    assert!(doc["events"][1]["at"].is_null());
    assert!(!doc.to_string().contains("PRIVATE"));
    assert!(doc["omissions"]
        .as_array()
        .unwrap()
        .contains(&json!("no_attributed_request")));
}

#[test]
fn support_bundle_distinguishes_partial_zero_and_missing_cost() {
    let dir = tempfile::tempdir().unwrap();
    let db = fixture(dir.path());
    let root = fresh(&db);
    let envelope = db
        .append_event(
            "p1",
            EventKind::System,
            json!({"kind":"request_envelope","turn_id":root}),
            Some("a"),
            Some("s"),
        )
        .unwrap();
    for (request, cost, known) in [("req1", 19, false), ("req2", 0, true), ("req3", 0, false)] {
        db.conn().execute("INSERT INTO usage(project_id,agent_id,stage_run_id,model,record_kind,request_id,purpose,request_state,cost_millicents,cost_known,origin_kind,origin_root,origin_event_id) VALUES('p1','a','s','private','request',?1,'turn','failed',?2,?3,'request_envelope',?4,?5)",params![request,cost,known,root,envelope]).unwrap();
    }
    let doc = serde_json::to_value(
        support::collect(&db, "p1", dir.path(), 7, root, envelope, None).unwrap(),
    )
    .unwrap();
    let rows = doc["requests"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        (
            rows[0]["known_cost_mc"].as_i64(),
            rows[0]["cost_complete"].as_bool()
        ),
        (Some(19), Some(false))
    );
    assert_eq!(
        (
            rows[1]["known_cost_mc"].as_i64(),
            rows[1]["cost_complete"].as_bool()
        ),
        (Some(0), Some(true))
    );
    assert!(rows[2]["known_cost_mc"].is_null());
}
