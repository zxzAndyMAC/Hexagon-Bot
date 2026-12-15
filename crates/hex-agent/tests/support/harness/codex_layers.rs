use super::*;

#[test]
fn codex_outer_patch_survives_empty_objects() -> Check {
    let item = json!({"arguments":{},"result":{},"path":"x","diff":"+a"});
    assert_eq!(completed_edit(item)?, Some((1, 0)));
    Ok(())
}

#[test]
fn codex_checks_aliases_even_on_shadowed_layers() -> Check {
    for item in [
        json!({"arguments":{},"result":{},"path":"x","file_path":"y","diff":"+a"}),
        json!({"arguments":{},"path":"x","filename":"y","result":{"path":"x","diff":OWN}}),
        json!({"arguments":{"path":"x","directory":"y"},"result":{"path":"x","diff":OWN}}),
        json!({"arguments":{"path":"x","diff":TEMP},"result":{"path":"x","dir_path":null}}),
    ] {
        let err = completed_edit(item)
            .err()
            .ok_or("accepted conflicting paths")?;
        assert_eq!(
            err.downcast_ref::<AgentError>(),
            Some(&AgentError::InvalidFrame)
        );
    }
    Ok(())
}

#[test]
fn codex_unscoped_result_cannot_cross_paths() -> Check {
    for item in [
        json!({"arguments":{},"path":"y","result":{"diff":"+a"}}),
        json!({"path":"x","arguments":{"path":"y"},"result":{"diff":"+a"}}),
        json!({"arguments":{"diff":TEMP},"result":{"path":"y","diff":"+a"}}),
        json!({"arguments":{"path":"x"},"diff":TEMP,"result":{"path":"y"}}),
    ] {
        assert_eq!(completed_edit(item)?, None);
    }
    Ok(())
}

#[test]
fn codex_prefers_matching_result_then_item_then_arguments() -> Check {
    let args = json!({"path":"x","diff":TEMP});
    let item = json!({"arguments":args,"path":"x","file_path":"x","diff":"+a"});
    for (result, expected) in [
        (json!({"path":"x","diff":OWN}), (1, 2)),
        (json!({"diff":OWN}), (1, 2)),
        (json!({"path":"y","diff":OWN}), (1, 0)),
        (
            json!({"path":"x","diff":"invalid","structuredPatch":[]}),
            (1, 0),
        ),
    ] {
        let mut end = item.clone();
        end["result"] = result;
        assert_eq!(completed_edit(end)?, Some(expected));
    }
    for (item, expected) in [
        (json!({"arguments":args,"diff":"","result":{}}), (2, 1)),
        (
            json!({"arguments":args,"path":"y","diff":"+wrong","result":{"diff":OWN}}),
            (2, 1),
        ),
        (
            json!({"arguments":{"path":"y"},"path":"y","result":{"path":"x","diff":OWN}}),
            (1, 2),
        ),
        (json!({"arguments":args}), (2, 1)),
    ] {
        assert_eq!(completed_edit(item)?, Some(expected));
    }
    Ok(())
}

#[test]
fn codex_unnamed_update_survives_mismatched_completion_and_late_conflict() -> Check {
    let update = codex(
        "item.updated",
        json!({"type":"tool_call","arguments":{},"diff":"+sensitive-marker","path":"x","result":{}}),
    );
    let end = codex(
        "item.completed",
        json!({"type":"tool_call","name":"Edit","arguments":{"path":"y"},"result":{"diff":OWN}}),
    );
    let late = codex(
        "item.completed",
        json!({"type":"tool_call","path":"x","filename":"y","diff":TEMP}),
    );
    let h = replay(Some(CodexExecV1), vec![codex_edit(), update, end, late])?;
    assert_eq!(h.events.len(), 3);
    assert_eq!(counts(&h, 1, "a", "x", Updated)?, Some((1, 0)));
    assert_eq!(counts(&h, 2, "a", "x", Completed)?, Some((1, 0)));
    Ok(())
}
