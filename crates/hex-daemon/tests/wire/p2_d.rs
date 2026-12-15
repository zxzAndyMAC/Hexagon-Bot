use super::*;

#[test]
fn policy_is_validated_per_session_and_survives_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let policy = |pct, tokens| C::SetContextPolicy {
        session_id: id.clone(),
        auto_compact_threshold_pct: Some(pct),
        working_budget_tokens: Some(SafeU64::from_u32(tokens)),
    };
    for pct in [50, 90] {
        assert!(
            matches!(c.cmd(policy(pct, 4096))?, A::ContextPolicyUpdated {
            auto_compact_threshold_pct: Some(saved), working_budget_tokens: Some(n), ..
        } if saved == pct && n.get() == 4096)
        );
    }
    for (pct, tokens) in [(49, 4096), (91, 4096), (75, 0), (75, u32::MAX)] {
        assert_eq!(
            c.call(policy(pct, tokens))?,
            Err(ErrorCode::ValidationFailed)
        );
    }
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let usage = c.load(&id)?.context_usage.ok_or("usage")?;
    assert_eq!(usage.auto_compact_threshold_pct, Some(90));
    assert_eq!(usage.working_budget_tokens, Some(4096.into()));
    let b = usage.breakdown.ok_or("breakdown")?;
    assert!(b.system_rules.get() > 0 && b.output_reserve.get() > 0);
    assert_eq!(
        usage.used_tokens.get(),
        [
            b.system_rules,
            b.mcp_schemas,
            b.memory,
            b.conversation,
            b.output_reserve
        ]
        .iter()
        .map(|n| n.get())
        .sum::<u64>()
    );
    let other = c.direct()?;
    assert_ne!(c.load(&other)?.context_usage, Some(usage));
    d.stop()
}

fn group(c: &mut Peer) -> Test<(SessionId, Vec<BotId>)> {
    let first = c.bots()?.remove(0);
    let mut members = vec![first.bot_id];
    for name in ["Blue", "Green"] {
        let A::BotSaved { bot } = c.cmd(C::UpsertBot {
            bot_id: None,
            display_name: name.into(),
            color_token: "accent".into(),
            soul_markdown: "Read carefully".into(),
            fallback_chain_id: first.fallback_chain_id.clone(),
            tool_permissions: ToolPermissionProfile::ReadOnly,
            default_workspace_id: None,
            capability_overrides: None,
            look_around: None,
        })?
        else {
            return Err("bot".into());
        };
        members.push(bot.bot_id);
    }
    let A::GroupSaved { group } = c.cmd(C::UpsertGroup {
        group_id: None,
        display_name: "Review".into(),
        color_token: "accent".into(),
        member_bot_ids: members.clone(),
        policy: GroupPolicy {
            routing_mode: GroupRoutingMode::SmartRoute { max_active_bots: 1 },
            max_bot_hops: 3,
        },
    })?
    else {
        return Err("group".into());
    };
    Ok((
        c.create(SessionTarget::GroupChat {
            group_id: group.group_id,
        })?,
        members,
    ))
}
fn targeted(id: &SessionId, target: ReplyTarget) -> C {
    let mut cmd = send_text(id, "review this");
    if let C::SendMessage { reply_target, .. } = &mut cmd {
        *reply_target = Some(target);
    }
    cmd
}

#[test]
fn broadcast_bypasses_smart_cap_and_single_rejects_nonmembers() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, members) = group(&mut c)?;
    let mut p = d.client()?;
    p.sub("route", timeline(&id), None)?;
    let single = |bot_id| targeted(&id, ReplyTarget::SingleBot { bot_id });
    assert!(
        c.call(single(uuid::Uuid::now_v7().to_string().into()))?
            .is_err()
    );
    assert!(c.load(&id)?.entries.is_empty());
    c.cmd(single(members[2].clone()))?;
    let mut events = p.turn("route", 1)?;
    assert!(matches!(&events[0],StreamDeltaEvent::TurnStarted{bot_id,..} if bot_id==&members[2]));
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = c.cmd(targeted(&id, ReplyTarget::All))?
    else {
        return Err("send".into());
    };
    assert_eq!(dispatched_turn_ids.len(), 3);
    for _ in 0..3 {
        events.extend(p.turn("route", events.len() as u64 + 1)?);
    }
    c.cmd(targeted(&id, ReplyTarget::Smart))?;
    let events = p.turn("route", events.len() as u64 + 1)?;
    assert!(matches!(&events[0],StreamDeltaEvent::TurnStarted{bot_id,..} if bot_id==&members[0]));
    d.stop()
}

#[test]
fn handoff_is_atomic_read_only_and_idempotent_across_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let mut p = d.client()?;
    p.sub("parent", timeline(&id), None)?;
    c.chat(&id, "Finish the green report")?;
    p.turn("parent", 1)?;
    let before = c.load(&id)?;
    let command_id = CommandId::new(uuid::Uuid::now_v7().to_string());
    let cmd = |focus: &str| C::HandoffSession {
        command_id: command_id.clone(),
        session_id: id.clone(),
        focus_hint: Some(focus.into()),
    };
    let ack = c.cmd(cmd("green"))?;
    let A::SessionHandedOff { summary, capsule } = &ack else {
        return Err("handoff".into());
    };
    assert_eq!(summary.parent_session_id.as_ref(), Some(&id));
    assert_eq!(capsule.synced_through_seq, before.head_seq);
    assert!(capsule.goal_summary.contains("green"));
    assert!(c.load(&summary.session_id)?.entries.is_empty());
    assert!(c.call(cmd("different"))?.is_err());
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert_eq!(c.cmd(cmd("green"))?, ack);
    assert!(c.call(send_text(&id, "append"))?.is_err());
    let chain = c.chains()?.remove(0);
    let bot_id = c.bots()?.remove(0).bot_id;
    let slot = &chain.slots[1];
    assert!(
        c.call(C::SelectTurnModel {
            session_id: id.clone(),
            bot_id: bot_id.clone(),
            backend_id: slot.backend_id.clone(),
            model_id: slot.model_id.clone(),
            effort: None,
            expected_rev: chain.updated_at_ms,
            policy: MidTurnSwitchPolicy::NextTurnOnly,
        })?
        .is_err()
    );
    assert!(
        c.call(C::SwitchTurnBackend {
            session_id: id.clone(),
            bot_id,
            turn_id: None,
            target_backend_id: slot.backend_id.clone(),
            target_model_id: slot.model_id.clone(),
            policy: MidTurnSwitchPolicy::NextTurnOnly,
        })?
        .is_err()
    );
    let old = c.load(&id)?;
    assert!(old.summary.archived);
    assert_eq!(old.entries, before.entries);
    c.chat(&summary.session_id, "continue")?;
    d.stop()
}

#[path = "p2_d/models.rs"]
mod models;

#[test]
fn invalid_recipients_never_commit_even_with_a_valid_mention() -> Test {
    use proptest::{prelude::*, test_runner::*};
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, members) = group(&mut c)?;
    let peer = std::cell::RefCell::new(c);
    let mut runner = TestRunner::new(Config {
        rng_seed: RngSeed::Fixed(0xd035_0277),
        cases: 32,
        failure_persistence: None,
        ..Config::default()
    });
    runner.run(
        &(any::<u64>(), 0..3usize, any::<bool>()),
        |(n, index, bad_mention)| {
            let outsider = BotId::new(format!(
                "01234567-abcd-789a-8abc-{:012x}",
                n & 0xffff_ffff_ffff
            ));
            let mut cmd = targeted(
                &id,
                ReplyTarget::SingleBot {
                    bot_id: if bad_mention {
                        members[index].clone()
                    } else {
                        outsider.clone()
                    },
                },
            );
            if let C::SendMessage { mentions, .. } = &mut cmd {
                mentions.push(members[index].clone());
                if bad_mention {
                    mentions.push(outsider);
                }
            }
            let response = peer
                .borrow_mut()
                .call(cmd)
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert_eq!(response, Err(ErrorCode::ValidationFailed));
            Ok(())
        },
    )?;
    assert!(peer.into_inner().load(&id)?.entries.is_empty());
    d.stop()
}

#[test]
fn completing_a_turn_compacts_the_prompt_but_keeps_the_canonical_message() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    c.cmd(C::SetContextPolicy {
        session_id: id.clone(),
        auto_compact_threshold_pct: Some(60),
        working_budget_tokens: Some(4096.into()),
    })?;
    let mut p = d.client()?;
    p.sub("auto", timeline(&id), None)?;
    let text = "old detail ".repeat(600);
    c.chat(&id, &text)?;
    p.turn("auto", 1)?;
    let snapshot = c.load(&id)?;
    assert!(
        matches!(&snapshot.entries[0].kind,TimelineEntryKind::UserMessage{text:stored,..} if stored==&text)
    );
    let usage = snapshot.context_usage.ok_or("usage")?;
    assert_eq!(usage.window_tokens, SafeU64::ZERO);
    assert!(usage.breakdown.ok_or("parts")?.conversation.get() < 200);
    d.stop()
}

#[test]
fn handoff_rejects_unverified_reasoning_without_archiving_the_source() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let mut p = d.client()?;
    p.sub("handoff", timeline(&id), None)?;
    c.chat(&id, "Verify the status")?;
    p.turn("handoff", 1)?;
    let before = c.load(&id)?;
    let request = C::HandoffSession {
        session_id: id.clone(),
        command_id: next_id().into(),
        focus_hint: Some("thinking_signature".into()),
    };
    assert_eq!(c.call(request)?, Err(ErrorCode::SecretRedactionBlocked));
    assert_eq!(c.load(&id)?, before);
    d.stop()
}

#[test]
fn the_latest_goal_cannot_be_truncated_to_fit_a_tiny_working_budget() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    c.cmd(C::SetContextPolicy {
        session_id: id.clone(),
        auto_compact_threshold_pct: Some(75),
        working_budget_tokens: Some(2304.into()),
    })?;
    assert_eq!(
        c.call(send_text(&id, &"retain my goal ".repeat(180)))?,
        Err(ErrorCode::ContextOverflow)
    );
    assert!(c.load(&id)?.entries.is_empty());
    d.stop()
}

#[test]
fn offline_summary_preserves_a_phrase_in_the_middle_and_the_original_goal() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let mut p = d.client()?;
    p.sub("focus", timeline(&id), None)?;
    let mut seq = 1;
    for text in [
        format!(
            "Prepare the annual report {} green section deadline Friday {}",
            "filler ".repeat(90),
            "detail ".repeat(90)
        ),
        "Please continue".into(),
    ] {
        c.chat(&id, &text)?;
        seq += p.turn("focus", seq)?.len() as u64;
    }
    c.cmd(C::CompactSessionContext {
        session_id: id.clone(),
        focus_hint: Some("green section".into()),
    })?;
    let A::SessionHandedOff { capsule, .. } = c.cmd(C::HandoffSession {
        session_id: id,
        command_id: next_id().into(),
        focus_hint: None,
    })?
    else {
        return Err("handoff".into());
    };
    assert!(
        capsule.goal_summary.contains("annual report")
            && capsule.goal_summary.contains("Please continue")
    );
    assert!(
        capsule
            .goal_summary
            .contains("green section deadline Friday")
    );
    d.stop()
}

#[test]
fn context_counts_only_live_mcp_schemas_and_selected_memory_without_spawning() -> Test {
    let h = home()?;
    let marker = h.path().join("spawn");
    let services = wave::registration(
        hex_daemon::transport::HostServices::default(),
        "local",
        None,
        &marker,
        134217728,
        None,
    )?
    .with_mcp_schema("local", "run", "{}")?;
    let mut host = wave::Host::start(&h.path().join("runtime"), services)?;
    let mut c = host.client()?;
    let id = c.direct()?;
    let server = wave::servers(&mut c, None)?.remove(0).server_id;
    let parts = |c: &mut Peer| -> Test<ContextBreakdown> {
        Ok(c.load(&id)?
            .context_usage
            .and_then(|u| u.breakdown)
            .ok_or("breakdown")?)
    };
    let initial = parts(&mut c)?;
    assert_eq!(initial.mcp_schemas.get(), 0);
    assert_eq!(initial.memory.get(), 0);
    c.cmd(note(MemoryScope::UserPreference, None, "Global rule"))?;
    wave::control(
        &mut c,
        &server,
        McpServerControlAction::Enable { secret_ref: None },
    )?;
    let active = parts(&mut c)?;
    assert_eq!(active.mcp_schemas.get(), 31);
    assert_eq!(active.memory.get(), 3);
    wave::control(&mut c, &server, McpServerControlAction::Disable)?;
    assert_eq!(parts(&mut c)?.mcp_schemas.get(), 0);
    assert_eq!(
        wave::servers(&mut c, None)?.remove(0).spawn_count,
        SafeU64::ZERO
    );
    assert!(!marker.exists());
    host.stop()
}
