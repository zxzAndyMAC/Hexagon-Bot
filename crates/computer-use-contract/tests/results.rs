use base64::{engine::general_purpose::STANDARD, Engine};
use computer_use_contract::{client::Client, serve, Computer, Reply, TOOL};
use proptest::prelude::*;
use serde_json::{json, Value};
use std::io::{pipe, BufReader, Cursor};

const PNG: &[u8] = include_bytes!("fixtures/pixel.png");
const ROWS: &str = include_str!("fixtures/results.v1.json");

struct StaticReply {
    meta: Value,
    image: Option<Vec<u8>>,
}

impl Computer for StaticReply {
    fn call(&mut self, _: &Value) -> Reply {
        Reply {
            metadata: self.meta.clone(),
            png: self.image.clone(),
        }
    }
}

// Real pipes, same client/framer/router as the production binary. The static
// handler lives only in this integration test and cannot be selected on stdin.
fn fixture_result(meta: &Value, image: Option<Vec<u8>>) -> Value {
    let (requests, stdin) = pipe().unwrap();
    let (stdout, replies) = pipe().unwrap();
    let handler = StaticReply {
        meta: meta.clone(),
        image,
    };
    let server = std::thread::spawn(move || serve(BufReader::new(requests), replies, handler));
    let mut client = Client::connect(BufReader::new(stdout), stdin).unwrap();
    let result = client
        .request(
            "tools/call",
            json!({"name":"computer","arguments":{
        "protocol_version":1,"session_id":"sample","action":{"type":"screenshot"}}}),
        )
        .unwrap();
    drop(client);
    server.join().unwrap().unwrap();
    result
}

#[test]
fn all_static_states_roundtrip_and_only_image_content_carries_the_generated_pixel() {
    let rows: Vec<Value> = serde_json::from_str(ROWS).unwrap();
    assert_eq!(rows.len(), 7);
    for row in rows {
        let complete = row["status"] == "completed";
        let result = fixture_result(&row, complete.then(|| PNG.to_vec()));
        assert_eq!(result["structuredContent"], row);
        assert_eq!(
            result["content"][0],
            json!({"type":"text","text":row.to_string()})
        );
        assert_eq!(
            result["content"].as_array().unwrap().len(),
            if complete { 2 } else { 1 }
        );
        if complete {
            let image = &result["content"][1];
            assert_eq!(image["type"], "image");
            assert_eq!(image["mimeType"], "image/png");
            let bytes = STANDARD.decode(image["data"].as_str().unwrap()).unwrap();
            assert_eq!(bytes, PNG);
            let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
            let mut pixel = [0; 4];
            let info = reader.next_frame(&mut pixel).unwrap();
            assert_eq!((info.width, info.height), (1, 1));
            assert_eq!(pixel, [24, 96, 192, 255]);
        }
    }
}

#[test]
fn contradictory_receipts_or_mismatched_sessions_do_not_emit_metadata_or_images() {
    let rows: Vec<Value> = serde_json::from_str(ROWS).unwrap();
    let completed = &rows[0];
    for (key, value) in [
        ("outcome_unknown", json!(true)),
        ("session_id", json!("foreign")),
        ("image_base64", json!("secret")),
        ("diagnostics", json!({"raw":"secret"})),
    ] {
        let mut row = completed.clone();
        row[key] = value;
        let result = fixture_result(&row, Some(PNG.to_vec()));
        assert_eq!(result["structuredContent"]["status"], "unknown");
        assert_eq!(result["structuredContent"]["session_id"], "sample");
        assert_eq!(result["structuredContent"]["next_step"], "reobserve");
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
        assert!(!result.to_string().contains("secret"));
    }
    for image in [vec![0; 16], vec![0; 1024 * 1024 + 1]] {
        assert_eq!(
            fixture_result(completed, Some(image))["structuredContent"]["status"],
            "unknown"
        );
    }
}

proptest! {
    #[test]
    fn outcome_uncertainty_is_exclusive_to_possibly_dispatched_unknown(
        row in 0usize..7, unknown in any::<bool>(),
        dispatch in prop::sample::select(vec!["not_executed","dispatched","confirmed","possibly_dispatched"])
    ) {
        let rows:Vec<Value>=serde_json::from_str(ROWS).unwrap();
        let mut value=rows[row].clone();
        value["outcome_unknown"]=json!(unknown);
        value["dispatch"]=json!(dispatch);
        let valid=jsonschema::validator_for(&TOOL["outputSchema"]).unwrap().is_valid(&value);
        prop_assert_eq!(valid, unknown==(value["status"]=="unknown") && dispatch==rows[row]["dispatch"]);
    }
}

#[test]
fn stale_references_and_cancel_on_either_side_of_dispatch_keep_distinct_evidence() {
    let rows: Vec<Value> = serde_json::from_str(ROWS).unwrap();
    let mut stale = rows
        .iter()
        .find(|row| row["status"] == "failed")
        .unwrap()
        .clone();
    for (code, next) in [
        ("stale_session", "none"),
        ("stale_observation", "reobserve"),
    ] {
        stale["error_code"] = json!(code);
        stale["next_step"] = json!(next);
        assert_eq!(fixture_result(&stale, None)["structuredContent"], stale);
    }
    let mut after = rows
        .iter()
        .find(|row| row["status"] == "cancelled")
        .unwrap()
        .clone();
    assert_eq!(
        fixture_result(&after, None)["structuredContent"]["dispatch"],
        "not_executed"
    );
    after["dispatch"] = json!("possibly_dispatched");
    assert_eq!(
        fixture_result(&after, None)["structuredContent"]["outcome_unknown"],
        true
    );
}

#[test]
fn truncated_png_or_wrong_target_size_cannot_be_published_as_a_completed_observation() {
    let rows: Vec<Value> = serde_json::from_str(ROWS).unwrap();
    let result = fixture_result(&rows[0], Some(PNG[..8].to_vec()));
    assert_eq!(result["structuredContent"]["status"], "unknown");
    let mut wrong_size = rows[0].clone();
    wrong_size["target"]["width"] = json!(2);
    assert_eq!(
        fixture_result(&wrong_size, Some(PNG.to_vec()))["content"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn successful_screenshot_requires_pixels_and_both_observation_references() {
    let rows: Vec<Value> = serde_json::from_str(ROWS).unwrap();
    for (image, receipt) in [(None, true), (Some(PNG.to_vec()), false)] {
        let mut complete = rows[0].clone();
        if !receipt {
            complete.as_object_mut().unwrap().remove("observation_id");
            complete
                .as_object_mut()
                .unwrap()
                .remove("target_generation");
        }
        let reply = fixture_result(&complete, image);
        assert_eq!(reply["structuredContent"]["status"], "unknown");
        assert_eq!(reply["content"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn permission_refusal_requires_reobservation() {
    let rows: Vec<Value> = serde_json::from_str(ROWS).unwrap();
    let mut denied = rows
        .iter()
        .find(|v| v["status"] == "failed")
        .unwrap()
        .clone();
    denied["error_code"] = json!("permission_denied");
    denied["next_step"] = json!("reobserve");
    assert_eq!(fixture_result(&denied, None)["structuredContent"], denied);
    denied["next_step"] = json!("none");
    assert!(!jsonschema::validator_for(&TOOL["outputSchema"])
        .unwrap()
        .is_valid(&denied));
}
