use super::*;
fn template(
    c: &mut Peer,
    prompt: &str,
    preferred_kind: Option<ComposeDraftKind>,
) -> Test<AssemblyDraft> {
    let A::ComposeDraftStarted { draft_id } = c.cmd(C::StartComposeDraft {
        request: ComposeDraftRequest {
            prompt: prompt.into(),
            preferred_kind,
            preferred_backend_id: None,
            workspace_scope_id: None,
        },
    })?
    else {
        return Err("start".into());
    };
    let sub = next_id();
    c.sub(&sub, draft_topic(&draft_id), None)?;
    assert!(matches!(
        c.event(&sub, 1)?,
        StreamPayload::ComposeDraft {
            event: ComposeDraftStreamEvent::DraftDelta { .. }
        }
    ));
    let StreamPayload::ComposeDraft {
        event: ComposeDraftStreamEvent::DraftReady { draft, .. },
    } = c.event(&sub, 2)?
    else {
        return Err("ready".into());
    };
    c.unsub(&sub)?;
    Ok(draft)
}
#[test]
fn offline_group_counts_and_roles_follow_requested_order() -> Test {
    let home = tempfile::tempdir()?;
    let d = Daemon::launch(home.path(), false)?;
    let mut c = d.client()?;
    let before = c.bots()?;
    for (prompt, count) in [
        ("Create a group of three Bots for software development", 3),
        ("Create a GROUP of 4 bots", 4),
        ("a team of five members", 5),
        ("创建一个群组，包含产品经理、开发和测试三位成员", 3),
        ("创建一个群组，包含产品经理、开发和测试", 3),
        ("建立一个团队，包含 4 名成员", 4),
        ("16 bots", 16),
        ("一个群组", 2),
        ("产品经理、开发和测试", 3),
        ("Create a team with designer, developer and tester", 3),
        ("Create a single Bot to assist my team", 1),
        ("研究群体心理的助手", 1),
        ("a bot that reviews three files", 1),
    ] {
        let draft = template(&mut c, prompt, None)?;
        assert_eq!(draft.bots.len(), count, "{prompt}");
        assert_eq!(
            draft.kind,
            if count > 1 {
                ComposeDraftKind::Group
            } else {
                ComposeDraftKind::Bot
            }
        );
        if count > 1 {
            let group = draft.group.ok_or("group")?;
            let ids = draft
                .bots
                .iter()
                .map(|b| b.temp_id.clone())
                .collect::<Vec<_>>();
            assert_eq!(group.member_temp_ids, ids);
            assert_eq!(
                ids.iter().collect::<std::collections::HashSet<_>>().len(),
                count
            );
        }
        if prompt.contains("产品经理") {
            for (b, role) in draft.bots.iter().zip(["产品经理", "开发", "测试"]) {
                assert_eq!(b.display_name, role);
                assert!(b.soul_markdown.contains(role));
            }
        }
    }
    assert_eq!(
        template(&mut c, "a team of three bots", Some(ComposeDraftKind::Bot))?
            .bots
            .len(),
        1
    );
    assert_eq!(before, c.bots()?);
    d.stop()
}
fn text(events: &[StreamDeltaEvent]) -> String {
    events
        .iter()
        .filter_map(|e| {
            if let StreamDeltaEvent::TextDelta { delta, .. } = e {
                Some(delta.as_str())
            } else {
                None
            }
        })
        .collect()
}
#[test]
fn code_demo_streams_rust_fence_and_replays_verbatim() -> Test {
    let home = tempfile::tempdir()?;
    let d = Daemon::launch(home.path(), false)?;
    let mut c = d.client()?;
    let mut p = d.client()?;
    let id = c.direct()?;
    p.sub("code", timeline(&id), None)?;
    c.chat(&id, "/demo code")?;
    let events = p.turn("code", 1)?;
    let code = text(&events);
    assert!(
        code.starts_with("```rust\n")
            && code.ends_with("\n```")
            && code.lines().count() >= 5
            && code.contains("fn main()")
    );
    let snap = c.load(&id)?;
    assert!(
        matches!(&snap.entries.last().ok_or("last")?.kind, TimelineEntryKind::AssistantMessage{text,..} if text==&code)
    );
    c.chat(&id, "/demo code extra")?;
    let ordinary = p.turn("code", events.len() as u64 + 1)?;
    assert!(!text(&ordinary).contains("```rust"));
    assert!(text(&ordinary).contains("Offline demo"));
    d.stop()?;
    let d = Daemon::launch(home.path(), false)?;
    let mut p = d.client()?;
    p.sub("again", timeline(&id), None)?;
    assert_eq!(events, p.turn("again", 1)?);
    d.stop()
}
