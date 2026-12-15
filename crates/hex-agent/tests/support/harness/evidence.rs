use super::*;
use ToolPhase::*;

const TEMP: &str = "@@\n-old\n+one\n+two";
const OWN: &str = "@@\n-a\n-b\n+c";

fn frame(parts: Vec<Value>, result: Value) -> Value {
    let mut frame = update(parts);
    frame["rawOutput"] = result;
    frame
}

fn start(part: Value, output: Value) -> Value {
    let mut first = frame(vec![part], output);
    first["sessionUpdate"] = json!("tool_call");
    first["kind"] = json!("edit");
    first
}

fn counts(
    h: &Host,
    i: usize,
    call: &str,
    path: &str,
    phase: ToolPhase,
) -> Check<Option<(u32, u32)>> {
    let t = rich(h, i)?;
    assert_eq!((t.call.as_str(), t.phase), (call, phase));
    let FileEdit { path: p, diff } = &t.detail else {
        return Err("not an edit".into());
    };
    assert_eq!(p, path);
    Ok(diff.as_ref().map(|s| (s.added, s.removed)))
}

#[test]
fn provisional_is_withdrawn_as_soon_as_second_file_arrives() -> Check {
    for (x, expected) in [
        (synthetic("x", "one"), Some((1, 1))),
        (json!({"type":"diff","path":"x"}), None),
    ] {
        let first = start(x, json!({"diff":TEMP}));
        let h = replay(None, vec![first.clone(), finish()])?;
        assert_eq!(counts(&h, 0, "a", "x", Started)?, Some((2, 1)));
        assert_eq!(counts(&h, 1, "a", "x", Completed)?, Some((2, 1)));
        let h = replay(
            None,
            vec![
                first,
                frame(vec![synthetic("y", "one\ntwo\nthree")], Value::Null),
                finish(),
            ],
        )?;
        assert_eq!(counts(&h, 0, "a", "x", Started)?, Some((2, 1)));
        assert_eq!(counts(&h, 1, "a", "x", Updated)?, expected);
        assert_eq!(counts(&h, 2, "a#1", "y", Updated)?, Some((3, 1)));
        assert_eq!(counts(&h, 3, "a", "x", Completed)?, expected);
        assert_eq!(counts(&h, 4, "a#1", "y", Completed)?, Some((3, 1)));
    }
    Ok(())
}

#[test]
fn scoped_beats_provisional_in_both_orders() -> Check {
    let scoped = json!({"path":"x","diff":OWN});
    let unscoped = json!({"diff":TEMP});
    for (first, next) in [(scoped.clone(), unscoped.clone()), (unscoped, scoped)] {
        let h = replay(
            None,
            vec![
                start(synthetic("x", "one"), first),
                frame(vec![], next),
                finish(),
            ],
        )?;
        assert_eq!(
            counts(&h, h.events.len() - 1, "a", "x", Completed)?,
            Some((1, 2))
        );
    }
    Ok(())
}

#[test]
fn provisional_preserves_latest_independent_evidence() -> Check {
    let h = replay(
        None,
        vec![
            start(synthetic("y", "one"), json!({"diff":TEMP})),
            frame(vec![synthetic("y", "a\nb\nc")], Value::Null),
            frame(vec![synthetic("x", "z")], Value::Null),
            finish(),
        ],
    )?;
    assert_eq!(counts(&h, 1, "a", "y", Updated)?, Some((2, 1)));
    assert_eq!(
        counts(&h, h.events.len() - 2, "a", "y", Completed)?,
        Some((3, 1))
    );
    assert_eq!(
        counts(&h, h.events.len() - 1, "a#1", "x", Completed)?,
        Some((1, 1))
    );
    Ok(())
}

#[test]
fn invalid_patch_does_not_promote_or_erase_synthetic_evidence() -> Check {
    for invalid in [
        json!({"path":"x","structuredPatch":[]}),
        json!({"path":"x","structuredPatch":[{"lines":[]}]}),
        json!({"path":"x","structuredPatch":[{"lines":[1]}]}),
        json!({"path":"x","structuredPatch":[{"lines":["not a patch","+not counted"]}]}),
        json!({"path":"x","diff":"@@\n"}),
        json!({"path":"x","diff":"not a patch"}),
    ] {
        let h = replay(
            None,
            vec![
                start(synthetic("x", "one"), Value::Null),
                frame(vec![], invalid),
                frame(vec![synthetic("x", "one\ntwo")], Value::Null),
                finish(),
            ],
        )?;
        assert_eq!(
            counts(&h, h.events.len() - 1, "a", "x", Completed)?,
            Some((2, 1))
        );
    }
    Ok(())
}

#[test]
fn valid_alternatives_survive_invalid_and_duplicate_material() -> Check {
    for mut x in [
        json!({"diff":"invalid","structuredPatch":[{"lines":["-a","-b","+c"]}]}),
        json!({"diff":"","patch":OWN}),
        json!({"diff":"invalid","unified_diff":OWN}),
    ] {
        x["type"] = json!("diff");
        x["path"] = json!("x");
        let missing = json!({"path":"x","type":"diff","structuredPatch":[]});
        let h = replay(None, vec![frame(vec![x, missing], Value::Null), finish()])?;
        assert_eq!(counts(&h, 1, "a", "x", Completed)?, Some((1, 2)));
    }
    Ok(())
}

#[test]
fn equal_text_is_evidence_of_zero_but_missing_text_is_unknown() -> Check {
    for (x, expected) in [
        (synthetic("x", "old"), Some((0, 0))),
        (json!({"path":"x","type":"diff","structuredPatch":[]}), None),
    ] {
        let h = replay(None, vec![start(x, Value::Null), finish()])?;
        assert_eq!(counts(&h, 1, "a", "x", Completed)?, expected);
    }
    Ok(())
}

#[test]
fn claude_snapshot_only_inherits_same_call_and_exact_path() -> Check {
    let long = "l".repeat(1024);
    for (id, path, next, shown, expected) in [
        ("a", "x", "x", "x", Some((2, 1))),
        ("a", "x", "y", "y", None),
        ("b", "x", "x", "x", None),
        (
            "a",
            "sensitive-marker1",
            "sensitive-marker2",
            "[redacted]",
            None,
        ),
        (
            "a",
            "sensitive-marker1",
            "sensitive-marker1",
            "[redacted]",
            Some((2, 1)),
        ),
        (
            "a",
            &format!("{long}x"),
            &format!("{long}y"),
            long.as_str(),
            None,
        ),
    ] {
        let h = replay(
            Some(ClaudeStreamV1),
            vec![
                json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"Edit","input":{"file_path":path,"diff":TEMP}}}}),
                json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":"Edit","input":{"file_path":next}}]}}),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"content":"done"}]}}),
            ],
        )?;
        assert_eq!(counts(&h, 1, id, shown, Started)?, expected);
        assert_eq!(counts(&h, 2, id, shown, Completed)?, expected);
    }
    Ok(())
}

#[test]
fn scoped_original_keeps_its_file_across_expansion_and_terminal_updates() -> Check {
    for early in [true, false] {
        let own = json!({"path":"x","structuredPatch":[{"lines":["-a","-b","+new"]}]});
        let temp = json!({"diff":TEMP});
        let first = if early { own.clone() } else { temp.clone() };
        let next = if early { temp } else { own };
        let mut end = finish();
        end["rawOutput"] = json!({"path":"y","structuredPatch":[{"lines":["+y"]}]});
        let h = replay(
            None,
            vec![
                start(synthetic("x", "1"), first),
                frame(vec![synthetic("y", "2")], next),
                end,
            ],
        )?;
        let n = h.events.len();
        assert_eq!(counts(&h, n - 2, "a", "x", Completed)?, Some((1, 2)));
        assert_eq!(counts(&h, n - 1, "a#1", "y", Completed)?, Some((1, 0)));
    }
    Ok(())
}

#[test]
fn claude_result_patch_requires_matching_path_when_supplied() -> Check {
    for (target, expected) in [("x", Some((1, 2))), ("y", Some((2, 1)))] {
        let h = replay(
            Some(ClaudeStreamV1),
            vec![
                json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"a","name":"Edit","input":{"file_path":"x"}}}}),
                claude_edit(json!({"file_path":"x","diff":TEMP})),
                claude_result(json!({"path":target,"diff":OWN})),
            ],
        )?;
        assert_eq!(counts(&h, 0, "a", "x", Started)?, None);
        assert_eq!(counts(&h, 1, "a", "x", Started)?, Some((2, 1)));
        assert_eq!(counts(&h, 2, "a", "x", Completed)?, expected);
    }
    Ok(())
}

#[test]
fn result_only_path_can_disprove_but_not_restore_single_file_scope() -> Check {
    let first = start(synthetic("x", "one"), json!({"diff":TEMP}));
    for (path, expected) in [("y", (1, 1)), ("x", (1, 0))] {
        let mut end = finish();
        end["rawOutput"] = json!({"path":path,"diff":"+y"});
        let h = replay(None, vec![first.clone(), end])?;
        assert_eq!(counts(&h, 0, "a", "x", Started)?, Some((2, 1)));
        assert_eq!(counts(&h, 1, "a", "x", Completed)?, Some(expected));
    }
    for key in ["rawOutput", "rawInput"] {
        let mut other = frame(vec![], Value::Null);
        other[key] = json!({"filename":"y"});
        let h = replay(
            None,
            vec![
                first.clone(),
                other,
                frame(vec![synthetic("x", "a\nb\nc")], json!({"diff":OWN})),
                finish(),
            ],
        )?;
        assert_eq!(counts(&h, 1, "a", "x", Updated)?, Some((1, 1)));
        assert_eq!(counts(&h, 2, "a", "x", Updated)?, Some((3, 1)));
        assert_eq!(counts(&h, 3, "a", "x", Completed)?, Some((3, 1)));
    }
    Ok(())
}

fn claude_edit(input: Value) -> Value {
    json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"a","name":"Edit","input":input}]}})
}

fn claude_result(output: Value) -> Value {
    json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a"}]},"tool_use_result":output})
}

#[test]
fn all_path_aliases_must_agree_before_classification_or_patch_use() -> Check {
    let path = "sensitive-marker1";
    let first = claude_edit(json!({"file_path":path,"diff":TEMP}));
    for key in ["path", "file_path", "filename", "directory", "dir_path"] {
        let other = if key == "file_path" {
            "path"
        } else {
            "file_path"
        };
        for invalid in [json!("sensitive-marker2"), json!(""), Value::Null, json!(1)] {
            let conflict = json!({(other):path,(key):invalid,"diff":OWN});
            for bad in [
                claude_result(conflict.clone()),
                claude_edit(conflict.clone()),
            ] {
                let err = replay(Some(ClaudeStreamV1), vec![first.clone(), bad])
                    .err()
                    .ok_or("accepted ambiguous Claude path")?;
                assert_eq!(
                    err.downcast_ref::<AgentError>(),
                    Some(&AgentError::InvalidFrame)
                );
            }
            let mut part = conflict.clone();
            part["type"] = json!("diff");
            assert!(replay(None, vec![frame(vec![part], Value::Null)]).is_err());
            assert!(replay(None, vec![start(synthetic(path, "x"), conflict)]).is_err());
        }
        let result = claude_result(json!({(other):path,(key):path,"diff":OWN}));
        let h = replay(Some(ClaudeStreamV1), vec![first.clone(), result])?;
        assert_eq!(counts(&h, 1, "a", "[redacted]", Completed)?, Some((1, 2)));
    }
    Ok(())
}

fn codex(event: &str, mut item: Value) -> Value {
    item["id"] = json!("a");
    json!({"type":event,"item":item})
}

fn codex_edit() -> Value {
    codex(
        "item.started",
        json!({"type":"tool_call","name":"Edit","arguments":{"path":"x"}}),
    )
}

fn completed_edit(mut item: Value) -> Check<Option<(u32, u32)>> {
    item["type"] = json!("tool_call");
    let h = replay(
        Some(CodexExecV1),
        vec![codex_edit(), codex("item.completed", item)],
    )?;
    counts(&h, 1, "a", "x", Completed)
}

#[path = "codex_layers.rs"]
mod codex_layers;

#[test]
fn codex_completion_without_name_uses_actual_frame_evidence() -> Check {
    for (item, expected) in [
        (json!({"path":"x","diff":"+a"}), Some((1, 0))),
        (
            json!({"path":"x","result":{"path":"x","diff":OWN}}),
            Some((1, 2)),
        ),
        (json!({"path":"y","diff":"+wrong"}), None),
        (
            json!({"path":"x","diff":TEMP,"result":{"path":"x","diff":OWN}}),
            Some((1, 2)),
        ),
    ] {
        assert_eq!(completed_edit(item)?, expected);
    }
    let mut first = codex_edit();
    first["item"]["arguments"]["diff"] = json!(TEMP);
    let end = codex("item.completed", json!({"type":"tool_call","path":"x"}));
    let h = replay(Some(CodexExecV1), vec![first, end])?;
    assert_eq!(counts(&h, 1, "a", "x", Completed)?, Some((2, 1)));
    Ok(())
}

#[test]
fn claude_terminal_freezes_identity_results_and_fallback() -> Check {
    let first = claude_edit(json!({"file_path":"x","diff":TEMP}));
    let end = claude_result(json!({"path":"x","diff":OWN}));
    for failed in [false, true] {
        let mut end = end.clone();
        end["message"]["content"][0]["is_error"] = json!(failed);
        let h = replay(
            Some(ClaudeStreamV1),
            vec![
                first.clone(),
                end.clone(),
                claude_edit(json!({"path":"y"})),
                claude_result(json!({"path":"y","diff":"+bad"})),
                first.clone(),
                end,
                claude_edit(json!({})),
            ],
        )?;
        assert_eq!(h.events.len(), 2);
        let phase = if failed { Failed } else { Completed };
        assert_eq!(counts(&h, 1, "a", "x", phase)?, Some((1, 2)));
    }
    Ok(())
}

#[test]
fn acp_terminal_ignores_late_paths_without_spending_capacity() -> Check {
    for (status, phase) in [
        ("completed", Completed),
        ("failed", Failed),
        ("cancelled", Failed),
    ] {
        let mut end = finish();
        end["status"] = json!(status);
        let mut frames = vec![
            start(synthetic("x", "one"), Value::Null),
            end.clone(),
            frame(vec![synthetic("y", "z")], Value::Null),
            frame(vec![], json!({"path":"x","diff":OWN})),
            end,
        ];
        let mut other = frame(
            (0..63).map(|i| synthetic(&i.to_string(), "a")).collect(),
            Value::Null,
        );
        other["toolCallId"] = json!("b");
        frames.push(other);
        let h = replay(None, frames)?;
        assert_eq!(h.events.len(), 65);
        assert_eq!(counts(&h, 1, "a", "x", phase)?, Some((1, 1)));
        assert_eq!(rich(&h, 64)?.call, "b#62");
    }
    Ok(())
}

#[test]
fn codex_partial_changes_finish_all_files_once_by_path() -> Check {
    let start = codex(
        "item.started",
        json!({"type":"file_change","changes":[{"path":"x","diff":TEMP},{"path":"y","diff":OWN}]}),
    );
    let end = codex(
        "item.completed",
        json!({"type":"file_change","changes":[{"path":"y","diff":"+y"}]}),
    );
    let args = codex(
        "item.started",
        json!({"type":"file_change","arguments":{"path":"x","diff":TEMP}}),
    );
    let empty = codex("item.completed", json!({"type":"file_change"}));
    let h = replay(Some(CodexExecV1), vec![args, empty])?;
    assert_eq!(counts(&h, 1, "a", "x", Completed)?, Some((2, 1)));
    let h = replay(
        Some(CodexExecV1),
        vec![start.clone(), end.clone(), start, end],
    )?;
    assert_eq!(h.events.len(), 4);
    assert_eq!(counts(&h, 2, "a", "x", Completed)?, Some((2, 1)));
    assert_eq!(counts(&h, 3, "a#1", "y", Completed)?, Some((1, 0)));
    Ok(())
}

#[test]
fn terminal_unknown_cannot_reopen_as_recognized_edit() -> Check {
    let use_tool =
        json!({"type":"tool_use","tool_id":"a","tool_name":"Edit","parameters":{"path":"x"}});
    let end = json!({"type":"tool_result","tool_id":"a","status":"success"});
    for (version, frames) in [
        (Some(GeminiStreamV1), vec![end.clone(), use_tool, end]),
        (
            Some(ClaudeStreamV1),
            vec![claude_result(Value::Null), claude_edit(json!({"path":"x"}))],
        ),
        (
            None,
            vec![finish(), start(synthetic("x", "x"), Value::Null)],
        ),
    ] {
        let h = replay(version, frames)?;
        assert_eq!(h.events, [Payload::ToolObserved("a".into())]);
    }
    Ok(())
}
