use super::*;
use ToolPhase::*;

fn start(x: &str, y: &str) -> Value {
    json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"edit",
        "content":[synthetic(x,"x"),synthetic(y,"y\nmore")]})
}

fn check_file(
    h: &Host,
    i: usize,
    call: &str,
    phase: ToolPhase,
    path: &str,
    counts: (u32, u32),
) -> Check {
    let event = rich(h, i)?;
    assert_eq!(event.original_call, "a");
    assert_eq!(event.call, call);
    assert_eq!(event.phase, phase);
    let FileEdit {
        path: actual,
        diff: Some(d),
    } = &event.detail
    else {
        return Err("patch missing".into());
    };
    assert_eq!(actual, path);
    assert_eq!((d.added, d.removed), counts);
    Ok(())
}

#[test]
fn output_only_patch_targets_y_and_finishes_both_files() -> Check {
    let mut done = finish();
    done["rawOutput"] = json!({"path":"y","diff":"@@\n-one\n-two\n+new"});
    let h = replay(None, vec![start("x", "y"), done])?;
    check_file(&h, 0, "a", Started, "x", (1, 1))?;
    check_file(&h, 1, "a#1", Started, "y", (2, 1))?;
    check_file(&h, 2, "a", Completed, "x", (1, 1))?;
    assert_eq!(h.events.len(), 4);
    check_file(&h, 3, "a#1", Completed, "y", (1, 2))
}

#[test]
fn call_terminal_without_content_finishes_every_file() -> Check {
    for (status, phase) in [
        ("completed", Completed),
        ("failed", Failed),
        ("cancelled", Failed),
    ] {
        let mut done = finish();
        done["status"] = json!(status);
        let h = replay(None, vec![start("x", "y"), done])?;
        assert_eq!(h.events.len(), 4);
        check_file(&h, 2, "a", phase, "x", (1, 1))?;
        check_file(&h, 3, "a#1", phase, "y", (2, 1))?;
    }
    Ok(())
}

#[test]
fn reordered_partial_and_unscoped_updates_keep_file_identity() -> Check {
    let mut done = finish();
    done["rawOutput"] = json!({"diff":"@@\n+unscoped"});
    let h = replay(
        None,
        vec![
            start("x", "y"),
            update(vec![synthetic("y", "p"), synthetic("x", "q\nr")]),
            update(vec![synthetic("y", "1\n2\n3")]),
            done,
        ],
    )?;
    check_file(&h, 2, "a", Updated, "x", (2, 1))?;
    check_file(&h, 3, "a#1", Updated, "y", (1, 1))?;
    check_file(&h, 4, "a#1", Updated, "y", (3, 1))?;
    check_file(&h, 5, "a", Completed, "x", (2, 1))?;
    check_file(&h, 6, "a#1", Completed, "y", (3, 1))
}

#[test]
fn synthetic_can_refresh_until_superseded_by_real_patch() -> Check {
    let first = json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"edit","content":[synthetic("x","1")]});
    let raw = |s: &str| update(vec![json!({"type":"diff","path":"x","diff":s})]);
    let h = replay(
        None,
        vec![
            first,
            update(vec![synthetic("x", "1\n2")]),
            raw("@@\n-a\n-b\n+c"),
            update(vec![synthetic("x", "1\n2\n3")]),
            raw("@@\n+n\n+m"),
            finish(),
        ],
    )?;
    for (i, counts) in [
        (0, (1, 1)),
        (1, (2, 1)),
        (2, (1, 2)),
        (3, (1, 2)),
        (4, (2, 0)),
        (5, (2, 0)),
    ] {
        let phase = match i {
            0 => Started,
            5 => Completed,
            _ => Updated,
        };
        check_file(&h, i, "a", phase, "x", counts)?;
    }
    Ok(())
}

#[test]
fn identities_survive_equal_redacted_or_truncated_displays() -> Check {
    for (prefix, shown) in [
        ("sensitive-marker".into(), "[redacted]".to_string()),
        ("k".repeat(1024), "k".repeat(1024)),
    ] {
        let (x, y) = (format!("{prefix}1"), format!("{prefix}2"));
        let mut done = finish();
        done["rawOutput"] = json!({"file_path":y,"diff":"@@\n+second"});
        let h = replay(None, vec![start(&x, &y), done])?;
        check_file(&h, 2, "a", Completed, &shown, (1, 1))?;
        check_file(&h, 3, "a#1", Completed, &shown, (1, 0))?;
        assert!(!format!("{:?}", h.events).contains(&y));
    }
    Ok(())
}

#[test]
fn partial_frames_cannot_exceed_file_limit() -> Check {
    let frames = (0..64)
        .map(|i| update(vec![synthetic(&format!("f{i}"), "v")]))
        .collect::<Vec<_>>();
    assert_eq!(replay(None, frames.clone())?.events.len(), 64);
    let mut excessive = frames;
    excessive.push(update(vec![synthetic("overflow", "v")]));
    let err = replay(None, excessive).err().ok_or("accepted file 65")?;
    assert_eq!(
        err.downcast_ref::<AgentError>(),
        Some(&AgentError::TooLarge)
    );
    Ok(())
}

#[test]
fn identical_paths_in_separate_calls_and_conflicting_scope() -> Check {
    let mut other = start("y", "x");
    other["toolCallId"] = json!("b");
    let mut done = finish();
    done["rawOutput"] = json!({"path":"y","diff":"@@\n+only-a"});
    let mut end_b = finish();
    end_b["toolCallId"] = json!("b");
    let h = replay(None, vec![start("x", "y"), other, done, end_b])?;
    check_file(&h, 4, "a", Completed, "x", (1, 1))?;
    check_file(&h, 5, "a#1", Completed, "y", (1, 0))?;
    let b = rich(&h, 6)?;
    assert_eq!(
        (&*b.original_call, &*b.call, b.phase),
        ("b", "b", Completed)
    );
    assert!(
        matches!(&b.detail,FileEdit{path,diff:Some(d)} if path=="y" && (d.added,d.removed)==(1,1))
    );
    let mut conflict = finish();
    conflict["rawOutput"] = json!({"path":"y","file_path":"x","diff":"@@\n+conflict"});
    assert!(replay(None, vec![start("x", "y"), conflict]).is_err());
    Ok(())
}

#[test]
fn scope_evidence_survives_unknown_before_edit_and_locations() -> Check {
    for (target, expected) in [("x", (2, 0)), ("y", (1, 1))] {
        for use_location in [true, false] {
            let mut earlier = update(vec![]);
            if use_location {
                earlier["locations"] = json!([{"path":"x"},{"path":target}]);
            } else {
                earlier["rawOutput"] = json!({"path":target});
            }
            let mut edit = update(vec![synthetic("x", "new")]);
            edit["rawOutput"] = json!({"diff":"+a\n+b"});
            let h = replay(None, vec![earlier, edit, finish()])?;
            assert_eq!(h.events[0], Payload::ToolObserved("a".into()));
            check_file(&h, 1, "a", Updated, "x", expected)?;
            check_file(&h, 2, "a", Completed, "x", expected)?;
        }
    }
    Ok(())
}
