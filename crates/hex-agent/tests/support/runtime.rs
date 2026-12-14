//! Integration tests use public drivers, real core reducers and a recording I/O port.
use super::*;
use c::{
    DecisionInput as Input, DomainEffect as Effect, MeasurementSource, RunState, SlotHealth,
    SwitchoverPauseReason,
};
use hex_core as c;

fn tick(h: &mut Host, lane: &mut TurnRuntime, session: &mut Session, at: u64) -> Result<()> {
    h.now = at;
    session.tick(&mut lane.port(h), at)
}
fn complete_cleanup(h: &mut Host, lane: &mut TurnRuntime) -> Result<()> {
    lane.control(
        h,
        Input::CleanupConfirmed {
            partial_opaque_cleanup: false,
        },
    )?;
    lane.control(h, Input::Activate)
}
fn demo(bot: &str, fail: bool) -> Check<FakeAgentBackend> {
    let a = attribution(&spec(bot, 0).fence, "p1");
    Ok(FakeAgentBackend::demo(0, a.account.ok_or("account")?, fail))
}
#[test]
fn quota_429_drains_before_next_slot_and_reuses_receipt() -> Check {
    let mut h = Host::default();
    let (mut lane, first, mut run) = start(&mut h, "A", &demo("A", true)?)?;
    tick(&mut h, &mut lane, &mut run, 100)?;
    tick(&mut h, &mut lane, &mut run, 200)?;
    assert!(matches!(h.events.last(),Some(Payload::Intent{name,..}) if name=="check"));
    let mut intent = action(1, "fixture");
    intent.fingerprint.tool = "check".into();
    let key = intent.key.clone();
    let committed = lane.execute_once(&mut h, &first, intent)?;
    tick(&mut h, &mut lane, &mut run, 600)?;
    assert_eq!(lane.state().run_state(), &RunState::Running);
    let speed = lane.speed(first.request).ok_or("meter")?;
    assert_eq!(speed.ttft_ms(), Some(100));
    assert_eq!(speed.live_tok_per_sec(h.now()), Some(12.0));
    assert_eq!(speed.visible_tok_per_sec(h.now()), Some(10.0));
    assert!(h.events.iter().any(|p|matches!(p,Payload::Quota(q) if !q.authoritative && q.measurement_source==MeasurementSource::Estimated)));
    tick(&mut h, &mut lane, &mut run, 700)?;
    assert!(
        matches!(run.terminal(),Some(Stop::Failed(s)) if s.code==c::ProviderErrorCode::InsufficientQuota)
    );
    assert_eq!(lane.state().run_state(), &RunState::Draining);
    assert_eq!(lane.state().epoch(), epoch(1));
    assert!(matches!(
        lane.state().chain().health(0),
        Some(SlotHealth::CoolingDown { .. })
    ));
    assert!(
        matches!(&h.effects[h.effects.len()-2..],[Effect::CancelAttempt{epoch:old},Effect::PersistStartIntent{slot_index:1,epoch:new,..}] if *old==epoch(0)&&*new==epoch(1))
    );
    lane.control(&mut h, Input::Activate)?;
    assert_eq!(lane.state().starts_emitted(), 1);
    complete_cleanup(&mut h, &mut lane)?;
    assert_eq!(lane.state().starts_emitted(), 2);
    assert!(matches!(
        h.effects.last(),
        Some(Effect::StartAttempt { slot_index: 1, .. })
    ));
    let next = spec("A", 1);
    let second = next.fence.clone();
    let driver = FakeAgentBackend {
        script: vec![
            (800, Payload::Delta("answer".into(), "。".into())),
            (
                810,
                Payload::Usage {
                    counts: c::TokenCounts {
                        output: Some(2),
                        ..Default::default()
                    },
                    basis: c::CounterBasis::Final,
                    source: MeasurementSource::Exact,
                },
            ),
            (820, Payload::Terminal(Stop::Completed)),
        ],
        open_error: None,
    };
    assert!(matches!(
        lane.open(&mut h, &driver, spec("A", 1), attribution(&second, "p2")),
        Err(AgentError::Conflict)
    ));
    let mut resumed = lane.open(
        &mut h,
        &driver,
        with_receipt(next, &key, &committed),
        attribution(&second, "p2"),
    )?;
    let mut repeat = action(1, "fixture");
    repeat.fingerprint.tool = "check".into();
    assert_eq!(lane.execute_once(&mut h, &second, repeat)?, committed);
    assert_eq!((h.writes, h.decisions), (1, 1));
    tick(&mut h, &mut lane, &mut resumed, 820)?;
    assert_eq!(lane.state().emitted_visible_text(), "检查完成。");
    assert_eq!(lane.state().action_ledger().dispatch_count_for(&key), 1);
    assert_eq!(lane.state().terminal_count(), 1);
    assert_eq!(h.usage.total_output_tokens(), 8);
    for (f, tokens) in [(first, 6), (second, 2)] {
        let record = h
            .usage
            .record_for(f.attempt, f.request, "generation")
            .ok_or("record")?;
        assert_eq!(
            (
                record.attempt_epoch,
                record.backend_id,
                record.counts.output
            ),
            (f.token.epoch, f.backend_id, Some(tokens))
        );
        assert_eq!(record.measurement_source, MeasurementSource::Exact);
    }
    Ok(())
}

#[test]
fn group_switch_fences_old_stream_while_peer_continues() -> Check {
    let mut h = Host::default();
    let mut a = FakeAgentBackend::quota_429(20);
    a.script.extend([
        (10, Payload::Delta("a".into(), "a".into())),
        (30, Payload::Delta("a".into(), "late".into())),
        (
            30,
            Payload::Intent {
                call: "old".into(),
                name: "write".into(),
                args: json!({}),
            },
        ),
        (
            30,
            Payload::Usage {
                counts: c::TokenCounts {
                    output: Some(4),
                    ..Default::default()
                },
                source: MeasurementSource::Exact,
                basis: c::CounterBasis::Final,
            },
        ),
        (31, Payload::Terminal(Stop::Completed)),
    ]);
    let b = FakeAgentBackend {
        script: vec![
            (15, Payload::Delta("b".into(), "b".into())),
            (25, Payload::Delta("b".into(), "c".into())),
            (40, Payload::Terminal(Stop::Completed)),
        ],
        open_error: None,
    };
    let (mut la, fa, mut old) = start(&mut h, "A", &a)?;
    let (mut lb, fb, mut peer) = start(&mut h, "B", &b)?;
    tick(&mut h, &mut la, &mut old, 10)?;
    tick(&mut h, &mut lb, &mut peer, 15)?;
    tick(&mut h, &mut la, &mut old, 20)?;
    tick(&mut h, &mut lb, &mut peer, 25)?;
    assert_eq!(lb.state().run_state(), &RunState::Running);
    complete_cleanup(&mut h, &mut la)?;
    let s = spec("A", 1);
    let attr = attribution(&s.fence, "p2");
    let mut next = la.open(
        &mut h,
        &FakeAgentBackend {
            script: vec![
                (35, Payload::Delta("a".into(), "d".into())),
                (35, Payload::Terminal(Stop::Completed)),
            ],
            open_error: None,
        },
        s,
        attr,
    )?;
    tick(&mut h, &mut la, &mut old, 31)?;
    tick(&mut h, &mut la, &mut next, 35)?;
    tick(&mut h, &mut lb, &mut peer, 40)?;
    assert_eq!(lb.state().emitted_visible_text(), "bc");
    assert_eq!(la.state().emitted_visible_text(), "ad");
    // The item view coalesces each speaker. The committed stream retains arrival order.
    assert_eq!(h.visible(), "adbc");
    let log = h
        .effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::EmitVisibleText { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(log, ["a", "b", "c", "d"]);
    assert_eq!(h.actions(), 0);
    assert_eq!(
        (la.state().epoch(), lb.state().epoch()),
        (epoch(1), fb.token.epoch)
    );
    assert_eq!(
        (lb.state().starts_emitted(), lb.state().terminal_count()),
        (1, 1)
    );
    assert!(h.effects.iter().any(|e| matches!(e,Effect::RecordUsage{delta,late_fenced:true} if delta.attempt_id==fa.attempt && delta.origin==Origin::Reconcile)));
    assert_eq!(h.usage.total_output_tokens(), 4);
    Ok(())
}

#[test]
fn uncertain_write_blocks_replay_until_correlated_confirmation() -> Check {
    let mut h = Host {
        unknown: true,
        ..Default::default()
    };
    let (mut lane, f, mut s) = start(&mut h, "A", &FakeAgentBackend::quota_429(20))?;
    let key = action(1, "x").key;
    assert_eq!(
        lane.execute_once(&mut h, &f, action(1, "x")),
        Err(AgentError::UnknownWrite)
    );
    assert!(matches!(
        lane.state().action_ledger().state_of(&key),
        Some(c::ActionState::OutcomeUnknown(_))
    ));
    assert_eq!(lane.state().run_state(), &RunState::Reconciling);
    assert_eq!(h.effects.last(), Some(&Effect::RequestReadOnlyReconcile));
    tick(&mut h, &mut lane, &mut s, 20)?;
    lane.control(&mut h, Input::ReconciledSafe)?;
    complete_cleanup(&mut h, &mut lane)?;
    assert_eq!(lane.state().starts_emitted(), 1);
    assert_eq!(
        lane.execute_once(&mut h, &f, action(1, "x")),
        Err(AgentError::UnknownWrite)
    );
    assert_eq!(
        lane.execute_once(&mut h, &f, action(2, "x")),
        Err(AgentError::UnknownWrite)
    );
    assert_eq!(
        lane.confirm(&mut h, &f, key.clone(), receipt(action_id(9))),
        Err(AgentError::Conflict)
    );
    lane.confirm(&mut h, &f, key.clone(), receipt(action_id(1)))?;
    assert!(matches!(
        lane.state().action_ledger().state_of(&key),
        Some(c::ActionState::Committed(_))
    ));
    lane.control(&mut h, Input::ReconciledSafe)?;
    assert_eq!(lane.state().run_state(), &RunState::Draining);
    assert_eq!((h.decisions, h.writes), (1, 1));
    Ok(())
}

#[test]
fn bare_429_pauses_and_estimated_full_quota_never_switches() -> Check {
    for fail in [false, true] {
        let mut d = demo("A", false)?;
        if fail {
            d.script.push((
                650,
                Payload::Terminal(Stop::Failed(control_signal(
                    Provider::OpenAi,
                    429,
                    "",
                    "",
                    None,
                ))),
            ));
        }
        let mut h = Host::default();
        let (mut lane, _, mut s) = start(&mut h, "A", &d)?;
        tick(&mut h, &mut lane, &mut s, 700)?;
        assert_eq!(lane.state().epoch(), epoch(0));
        assert_eq!(lane.state().starts_emitted(), 1);
        assert!(lane.state().exhausted_pools().is_empty());
        assert_eq!(
            lane.state().run_state(),
            &if fail {
                RunState::Paused(SwitchoverPauseReason::AmbiguousProbeOnly)
            } else {
                RunState::Finished(c::SwitchoverOutcome::Completed)
            }
        );
    }
    Ok(())
}

#[test]
fn http_control_uses_real_fsm_and_paired_handles() -> Check {
    let mut h = Host::default();
    let mut lane = TurnRuntime::new(state("A", 0, &["p1", "p1", "p2"]));
    lane.control(&mut h, Input::Start)?;
    let driver = api(Api::OpenAiResponses);
    let mut s = api_spec("A", 0);
    let f = s.fence.clone();
    let foreign = c::PlatformHandlePair::bootstrap(&mut c::SeededEntropy::from_seed(72)).0;
    s.credential_ref = Some(foreign.mint_secret_handle("foreign"));
    assert!(matches!(
        lane.open(&mut h, &driver, s, attribution(&f, "p1")),
        Err(AgentError::Denied)
    ));
    let mut s = api_spec("A", 0);
    s.run = foreign.mint_run_ref(fixture_uuid(14, "run"), c::ExecutionHostId::local_host());
    assert!(matches!(
        lane.open(&mut h, &driver, s, attribution(&f, "p1")),
        Err(AgentError::Denied)
    ));
    assert!(h.sent.is_empty() && h.starts.is_empty());
    let mut s = lane.open(&mut h, &driver, api_spec("A", 0), attribution(&f, "p1"))?;
    s.headers(429, None)?;
    for b in br#"{"error":{"code":"insufficient_quota"}}"#.chunks(2) {
        s.feed(&mut lane.port(&mut h), b)?;
    }
    s.eof(&mut lane.port(&mut h))?;
    assert_eq!(lane.state().pending_target_slot(), Some(2));
    assert!(
        lane.state()
            .exhausted_pools()
            .contains(&c::PoolId::new("p1"))
    );
    Ok(())
}
#[test]
fn readiness_capsule_and_handshake_fail_closed() -> Check {
    let mut h = Host::default();
    let mut probe = acp_spec("A", 0);
    probe.backend.auth = Auth::Unknown;
    probe.backend.protocol = c::ProtocolAxis::Unknown;
    probe.backend.session_ready = Ready::Unknown;
    let mut s = AcpBackend {
        initialize_id: 9,
        load_session: None,
    }
    .open(probe, &mut h)?;
    line(
        &mut s,
        &mut h,
        json!({"jsonrpc":"2.0","id":9,"result":{"protocolVersion":1}}),
    )?;
    assert_eq!(s.backend().protocol, c::ProtocolAxis::Acp);
    assert!(!s.backend().is_dispatch_ready(h.now()));
    assert_eq!(h.sent.len(), 1);
    let fake = FakeAgentBackend::default();
    for i in 0..6 {
        let mut s = spec("A", 1);
        match i {
            0 => s.backend.installation = c::InstallationAxis::Ambiguous,
            1 => s.backend.auth = Auth::Configured,
            2 => s.backend.protocol = c::ProtocolAxis::Incompatible,
            3 => s.backend.session_ready = Ready::Unknown,
            4 => s.prompt.goal = "tampered".into(),
            _ => {
                h.redactor.register_canary("sensitive-canary");
                let mut input = capsule(s.fence.token);
                input.payload_bytes = b"sensitive-canary".to_vec();
                s.prompt = HandoffCapsule::build(input);
            }
        }
        assert!(matches!(fake.open(s, &mut h), Err(AgentError::Denied)));
    }
    assert_eq!(h.starts.len(), 1);
    Ok(())
}
#[test]
fn fake_composition_and_scoped_memory_use_core_contracts() -> Check {
    let mut fake = FakeAgentBackend::default();
    let mut unavailable = spec("A", 1).backend;
    unavailable.session_ready = Ready::Unknown;
    let ready = spec("A", 0).backend;
    let mut ids = c::DeterministicIdGen::new(1, 3);
    let (mut draft, details) = BotComposeWithAi::compose(
        &mut fake,
        "review",
        &[ready.clone(), unavailable],
        c::LogicalTime::ZERO,
        100,
        fixture_uuid(13, "draft"),
        Default::default(),
    )?;
    assert_eq!(details.first, "Reviewer");
    assert_eq!(draft.bots[0].backend_chain, [ready.id]);
    let result = draft.confirm(draft.revision, &[ready.id].into(), &mut ids)?;
    assert!(result.opens_chat && !result.auto_login && !result.auto_run);
    let ev = [
        (EvidenceRole::Failure, "failed"),
        (EvidenceRole::VerifiedFix, "fix verified"),
        (EvidenceRole::ExplicitUser, "short replies"),
        (EvidenceRole::ExplicitUser, "sk-test"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (role, fact))| Evidence {
        id: i as u64,
        role,
        fact: fact.into(),
        task: 1,
    })
    .collect::<Vec<_>>();
    let candidates = MemoryDistiller::extract(&mut fake, "current", &ev, 100)?;
    assert_eq!(candidates.len(), 2);
    let workspace = c::WorkspaceScope::from_git_common_dir("/fixture/repo", "tree");
    let mut ledger = c::MemoryLedger::new(c::SecretRedactor::new());
    let mut pitfall = None;
    for item in candidates {
        let id = c::MemoryId::generate(&mut ids);
        let (scope, kind, trust) = match item.kind {
            Kind::Pitfall => {
                pitfall = Some(id);
                (
                    c::MemoryScope::Workspace(workspace.scope_id().ok_or("scope")?),
                    c::MemoryKind::Pitfall,
                    c::ProvenanceTrust::VerifiedFixLoop,
                )
            }
            Kind::Preference => (
                c::MemoryScope::UserPreference,
                c::MemoryKind::Preference,
                c::ProvenanceTrust::UserExplicit,
            ),
            _ => return Err("unexpected promotion".into()),
        };
        ledger.add_entry(
            &workspace,
            c::MemoryEntry {
                id,
                scope,
                kind,
                content: item.claim,
                source: c::MemorySource::AutoDistilled,
                provenance: c::MemoryProvenance {
                    trust,
                    evidence_refs: item.evidence_refs.iter().map(u64::to_string).collect(),
                    verified: true,
                },
                confidence_bps: c::BasisPoints::FULL,
                pinned: false,
                revision: c::Revision::initial(),
                supersedes: None,
                created_at: c::TimestampMs::ZERO,
                tombstoned_at: None,
            },
        )?;
    }
    let mut query = c::MemoryQuery {
        workspace: c::WorkspaceScope::Unbound,
        group_id: None,
        bot_id: None,
        include_user_preferences: true,
    };
    assert_eq!(ledger.retrieve(&query).len(), 1);
    query.workspace = c::WorkspaceScope::from_git_common_dir("/fixture/repo", "other tree");
    let id = pitfall.ok_or("pitfall")?;
    assert_eq!(ledger.retrieve(&query)[0].id, id);
    ledger.tombstone(id, c::LogicalTime::ZERO)?;
    assert_eq!(ledger.retrieve(&query).len(), 1);
    ledger.undo_tombstone(id, c::LogicalTime::new(4999))?;
    assert_eq!(ledger.retrieve(&query).len(), 2);
    Ok(())
}

#[test]
fn retry_keeps_attempt_rotates_request_and_fences_old_cost() -> Check {
    let mut h = Host::default();
    let d = FakeAgentBackend {
        script: vec![
            (
                1,
                Payload::Terminal(Stop::Failed(control_signal(
                    Provider::Platform,
                    0,
                    "timeout",
                    "",
                    None,
                ))),
            ),
            (300, Payload::Delta("a".into(), "retired".into())),
            (
                300,
                Payload::Usage {
                    counts: c::TokenCounts {
                        output: Some(2),
                        ..Default::default()
                    },
                    basis: c::CounterBasis::Final,
                    source: MeasurementSource::Exact,
                },
            ),
        ],
        open_error: None,
    };
    let (mut lane, f, mut old) = start(&mut h, "A", &d)?;
    tick(&mut h, &mut lane, &mut old, 1)?;
    let RunState::Cooling(wake) = *lane.state().run_state() else {
        return Err("retry".into());
    };
    h.now = wake.as_u64();
    lane.control(&mut h, Input::Tick)?;
    assert!(matches!(
        h.effects.last(),
        Some(Effect::StartAttempt {
            transport_request_num: 2,
            ..
        })
    ));
    let fake = FakeAgentBackend::default();
    let mut s = spec("A", 0);
    assert!(matches!(
        lane.open(&mut h, &fake, spec("A", 0), attribution(&f, "p1")),
        Err(AgentError::Stale)
    ));
    s.fence.request = request(99);
    let current = lane.open(&mut h, &fake, s, attribution(&f, "p1"))?;
    assert_eq!(current.dispatch().attempt, f.attempt);
    assert_ne!(current.dispatch().request, f.request);
    tick(&mut h, &mut lane, &mut old, 300)?;
    assert_eq!(lane.state().emitted_visible_text(), "");
    assert!(
        matches!(h.effects.last(),Some(Effect::RecordUsage{delta,late_fenced:true}) if delta.request_id==f.request)
    );
    assert_eq!(lane.state().run_state(), &RunState::Running);
    Ok(())
}

#[test]
fn opaque_acp_and_cli_stream_through_runtime_and_pause_on_partial_cleanup() -> Check {
    for acp in [true, false] {
        let mut h = Host::default();
        let init = state("A", 0, &["p1", "p2"]);
        let mut lane = TurnRuntime::new(c::SwitchoverState::new(
            init.session_id(),
            init.bot_id(),
            init.turn_id(),
            init.epoch(),
            init.chain().clone(),
            Mode::Opaque,
        ));
        lane.control(&mut h, Input::Start)?;
        let (driver, s, frames): (Box<dyn AgentDriver>, _, _) = if acp {
            (
                Box::new(AcpBackend {
                    initialize_id: 1,
                    load_session: None,
                }),
                acp_spec("A", 0),
                vec![
                    json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
                    json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}),
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ok"}}}}),
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"a"}}}),
                ],
            )
        } else {
            (
                Box::new(CliBackend(CliVersion::CodexExecV1)),
                cli_spec("A", 0),
                vec![
                    json!({"type":"item.updated","item":{"id":"m","type":"agent_message","text":"o"}}),
                    json!({"type":"item.completed","item":{"id":"m","type":"agent_message","text":"ok"}}),
                    json!({"type":"item.started","item":{"id":"t","type":"command_execution"}}),
                ],
            )
        };
        let f = s.fence.clone();
        let mut session = lane.open(&mut h, driver.as_ref(), s, attribution(&f, "p1"))?;
        for frame in frames {
            for chunk in format!("{frame}\n").as_bytes().chunks(3) {
                session.feed(&mut lane.port(&mut h), chunk)?;
            }
        }
        assert_eq!(lane.state().emitted_visible_text(), "ok");
        assert!(
            h.events
                .iter()
                .any(|p| matches!(p, Payload::ToolObserved(_)))
        );
        assert_eq!(
            lane.execute_once(&mut h, &f, action(1, "same")),
            Err(AgentError::Denied)
        );
        lane.control(
            &mut h,
            Input::ManualSwitch {
                target_slot_index: 1,
                expected_epoch: Some(epoch(0)),
                capsule_required_tokens: 10,
                target_input_budget: 100,
            },
        )?;
        session.cancel(&mut lane.port(&mut h))?;
        session.eof(&mut lane.port(&mut h))?;
        lane.control(
            &mut h,
            Input::CleanupConfirmed {
                partial_opaque_cleanup: true,
            },
        )?;
        lane.control(&mut h, Input::Activate)?;
        assert_eq!(lane.state().run_state(), &RunState::Reconciling);
        assert!(!lane.state().auto_write_resume());
        assert_eq!(lane.state().starts_emitted(), 1);
    }
    Ok(())
}

#[test]
fn pause_excludes_ten_seconds_from_live_rate() -> Check {
    let mut h = Host::default();
    let mut d = demo("A", false)?;
    for (t, _) in &mut d.script {
        if *t > 100 {
            *t += 10000;
        }
    }
    let (mut lane, f, mut s) = start(&mut h, "A", &d)?;
    tick(&mut h, &mut lane, &mut s, 100)?;
    lane.pause(
        f.request,
        c::PauseReason::PermissionPending,
        true,
        c::LogicalTime::new(150),
    )?;
    lane.pause(
        f.request,
        c::PauseReason::PermissionPending,
        false,
        c::LogicalTime::new(10150),
    )?;
    tick(&mut h, &mut lane, &mut s, 10600)?;
    let meter = lane.speed(f.request).ok_or("meter")?;
    assert_eq!(meter.active_generation_ms_at(h.now()), 500);
    assert_eq!(meter.wall_ms_at(h.now()), 10600);
    assert_eq!(meter.live_tok_per_sec(h.now()), Some(12.0));
    Ok(())
}
