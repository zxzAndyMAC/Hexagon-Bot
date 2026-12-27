use super::Test;
use crate::{approval, bridge::Lane};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tauri::ipc::InvokeBody;

const SID: &str = "01960c1a-7b2e-7a11-8f30-aa2b3c4d5e02";
const SKILL: &str = ".hexagon/skills/forest-bell/SKILL.md";

fn accepts(command: Value) -> bool {
    approval::native_frame(&InvokeBody::Json(json!({
        "frame":{"type":"command","request_id":"v42","command":command}
    })))
    .is_ok()
}

fn query(q: Value) -> Test<bool> {
    let frame = serde_json::from_value(json!({"type":"query","request_id":"v42","query":q}))?;
    Ok(Lane::Query.validate(&frame).is_ok())
}

fn frame_id() -> Value {
    json!({"session_id":SID,"target_generation":1,"document_epoch":3,"sequence":5})
}

#[test]
fn native_frame_only_coerces_exact_integers_to_float_fields() {
    let mut pick = json!({"op":"pick_browser_element","session_id":SID,"frame_id":frame_id(),
        "point":{"x":0,"y":41,"width":1280,"height":750}});
    let bound = 1_i64 << 53;
    for x in [json!(0), json!(-5), json!(0.5), json!(bound), json!(-bound)] {
        pick["point"]["x"] = x;
        assert!(accepts(pick.clone()), "{pick}");
    }
    for x in [
        json!(bound + 1),
        json!(-bound - 1),
        json!(i64::MIN),
        json!(u64::MAX),
        json!("5"),
    ] {
        pick["point"]["x"] = x;
        assert!(!accepts(pick.clone()), "{pick}");
    }
    pick["point"]["x"] = json!(5);
    for (key, value) in [
        ("sequence", json!(5.0)),
        ("document_epoch", json!(3.0)),
        ("extra", Value::Null),
        ("session_id", json!("foreign")),
    ] {
        let mut invalid = pick.clone();
        invalid["frame_id"][key] = value;
        assert!(!accepts(invalid));
    }
    pick["point"]["extra"] = json!(1);
    assert!(!accepts(pick));

    let mut send = json!({"op":"send_message","session_id":SID,"text":"review","mentions":[],
    "attachments":[{"kind":"element_annotation","annotation":{
        "trust":"untrusted_web_content","url":"http://localhost","css_selector":"button",
        "dom_snippet":"<button>","bbox":{"x":-1,"y":2,"width":120,"height":40},
        "viewport_dpr":2,"user_note":"check","document_epoch":3,"frame_seq":5
    }}]});
    assert!(accepts(send.clone()));
    send["attachments"][0]["annotation"]["bbox"]["extra"] = json!([]);
    assert!(!accepts(send));
}

#[test]
fn manual_brush_or_real_elements_only() -> Test {
    // Offline one-pixel PNG. The live frame binding is checked in the daemon suite.
    let png = crate::invoke::decode_base64_strict(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
    ).map_err(|e| format!("{e:?}"))?;
    let mut submit = json!({"op":"submit_visual_annotation_bundle","session_id":SID,"human_confirmed":true,
        "bundle":{"document_epoch":3,"elements":[],"requires_human_confirmation":true,
            "brush":{"document_epoch":3,"screenshot_ref":approval::hex(&Sha256::digest(png)),
                "requires_human_confirmation":true,"strokes":[{"kind":{"kind":"freehand"},
                "points":[{"x_permille":10,"y_permille":500}],"anchored_element_indices":[]}]}}});
    assert!(accepts(submit.clone()));
    for (pointer, bad) in [
        ("/human_confirmed", json!(false)),
        ("/bundle/requires_human_confirmation", json!(false)),
        ("/bundle/brush/requires_human_confirmation", json!(false)),
        ("/bundle/brush/document_epoch", json!(2)),
        ("/bundle/brush/screenshot_ref", json!("f".repeat(63))),
        ("/bundle/brush/screenshot_ref", json!("g".repeat(64))),
        ("/bundle/brush/strokes", json!([])),
        ("/bundle/brush/strokes/0/points", json!([])),
        ("/bundle/brush/strokes/0/points/0/x_permille", json!(1001)),
        ("/bundle/brush/strokes/0/kind", json!({"kind":"arrow"})),
        (
            "/bundle/brush/strokes/0/anchored_element_indices",
            json!([1]),
        ),
    ] {
        let mut invalid = submit.clone();
        *invalid.pointer_mut(pointer).ok_or("brush fixture")? = bad;
        assert!(!accepts(invalid), "{pointer}");
    }
    let brush = submit["bundle"]["brush"].take();
    assert!(!accepts(submit.clone()));
    submit["bundle"]["css_diffs"] = json!({"document_epoch":3,"entries":[
        {"ref_index":1,"selector":"button","property":"color","before":"red","after":"green"}]});
    assert!(!accepts(submit.clone()));
    submit["bundle"]["elements"] = json!([{"frame_id":frame_id(),"document_epoch":3,
        "tag":"button","css_selector":"button","bbox":{"x":0,"y":0,"width":120,"height":40}}]);
    assert!(accepts(submit.clone()));
    submit["bundle"]["css_diffs"]["entries"][0]["before"] = json!("");
    assert!(accepts(submit.clone()));
    let mut bad_css = submit.clone();
    bad_css["bundle"]["css_diffs"]["entries"][0]["after"] = json!("");
    assert!(!accepts(bad_css));
    submit["bundle"]["brush"] = brush;
    submit["bundle"]["brush"]["strokes"][0]["anchored_element_indices"] = json!([1]);
    assert!(accepts(submit.clone()));
    submit["bundle"]["brush"]["strokes"][0]["anchored_element_indices"] = json!([2]);
    assert!(!accepts(submit));
    Ok(())
}

#[test]
fn workspace_skill_exception_is_anchored_and_route_specific() -> Test {
    let create = |path: &str, kind: &str| {
        accepts(json!({"op":"create_workspace_entry","session_id":SID,
        "scope_id":"ws","rel_path":path,"kind":kind}))
    };
    let map = |paths: Value| {
        query(json!({"op":"get_repo_map","workspace_scope_id":"ws",
        "session_id":SID,"mentioned_paths":paths}))
    };
    for dir in [
        ".hexagon",
        ".hexagon/skills",
        ".hexagon/skills/forest-bell",
        &format!(".hexagon/skills/{}", "a".repeat(64)),
    ] {
        assert!(create(dir, "directory"), "{dir}");
        assert!(!create(dir, "file"));
        assert!(!map(json!([dir]))?);
    }
    assert!(create(SKILL, "file"));
    assert!(!create(SKILL, "directory"));
    for op in [
        "stage_git_paths",
        "unstage_git_paths",
        "discard_git_working_paths",
    ] {
        assert!(accepts(
            json!({"op":op,"workspace_scope_id":"ws","rel_paths":[SKILL]})
        ));
    }
    let rename = |from: &str, to: &str| {
        accepts(
            json!({"op":"rename_workspace_entry","scope_id":"ws","session_id":SID,
        "from_rel_path":from,"to_rel_path":to}),
        )
    };
    assert!(rename(
        ".hexagon/skills/demo",
        ".hexagon/skills/forest-bell"
    ));
    assert!(!rename(".hexagon", "public"));
    assert!(!rename("unvetted", ".hexagon/skills/demo"));
    assert!(accepts(
        json!({"op":"apply_git_hunk_index","workspace_scope_id":"ws",
        "rel_path":SKILL,"hunk_patch":"@@ -0,0 +1 @@","expected_file_sha256":"f".repeat(64)})
    ));
    assert!(accepts(
        json!({"op":"begin_workspace_file_write","session_id":SID,
        "workspace_scope_id":"ws","rel_path":SKILL,"total_bytes":3})
    ));
    assert!(accepts(
        json!({"op":"send_message","session_id":SID,"text":"review","attachments":[],
        "mentions":[],"diff_annotations":[{"rel_path":SKILL,"side":"new","start_line":1,
        "end_line":1,"comment":"read"}]})
    ));
    assert!(query(
        json!({"op":"inspect_workspace_entry_for_trash","scope_id":"ws",
        "session_id":SID,"rel_path":SKILL})
    )?);
    assert!(query(
        json!({"op":"read_workspace_file_chunk","session_id":SID,"workspace_scope_id":"ws",
        "rel_path":SKILL,"offset_bytes":0,"max_bytes":512})
    )?);
    assert!(query(
        json!({"op":"get_git_working_diff","workspace_scope_id":"ws",
        "rel_path":SKILL,"staged":false})
    )?);
    assert!(map(json!([SKILL, "weather.js"]))?);
    assert!(map(json!(vec![SKILL; 64]))?);
    assert!(!map(json!(vec![SKILL; 65]))?);
    assert!(!crate::files::safe(".hexagon"));
    let revert = |path: &str| {
        accepts(
            json!({"op":"revert_turn_hunk","session_id":SID,"turn_id":SID,
        "rel_path":path,"expected_sha256":"f".repeat(64),"hunk_index":0}),
        )
    };
    assert!(revert("weather.js") && !revert(SKILL));
    for path in [
        ".hexagon/hooks.json",
        ".hexagon/v2/state",
        "~/.hexagon/skills/demo/SKILL.md",
        "a/.hexagon/skills/demo/SKILL.md",
        "/.hexagon/skills/demo/SKILL.md",
        ".hexagon/skills/../SKILL.md",
        ".hexagon/skills//SKILL.md",
        ".hexagon/skills/target/SKILL.md",
        ".hexagon/skills/id_rsa/SKILL.md",
        ".hexagon/skills/not.valid/SKILL.md",
        ".hexagon/skills/demo/skill.md",
        ".hexagon/skills/demo/SKILL.md/other",
        r".hexagon\skills\demo\SKILL.md",
        &format!(".hexagon/skills/{}/SKILL.md", "a".repeat(65)),
    ] {
        assert!(
            !create(path, "file") && !create(path, "directory"),
            "{path}"
        );
        assert!(!map(json!([SKILL, path]))?, "{path}");
        assert!(
            !accepts(json!({"op":"stage_git_paths","workspace_scope_id":"ws",
            "rel_paths":[SKILL,path]})),
            "{path}"
        );
    }
    Ok(())
}
