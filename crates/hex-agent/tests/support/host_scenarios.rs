//! Replay the original vectors against core reducers and the production driver port.
use super::*;
use c::{ActionState, DecisionInput as Input, LogicalTime, RunState, Seq, SwitchoverFsm as Fsm};
use hex_core as c;

fn group(g: &Value, events: &[&str]) -> Check<Value> {
    let mut h = Host::default();
    let mut lanes = HashMap::new();
    let mut epochs = HashMap::new();
    for (bot, n) in g["bot_epochs"].as_object().ok_or("epochs")? {
        let n = num(n)?;
        let mut script = vec![];
        for (i, line) in events.iter().enumerate() {
            let fields = line.split(':').collect::<Vec<_>>();
            if fields[0] != bot {
                continue;
            }
            let p = match fields.as_slice() {
                [_, "switch"] => continue,
                [_, "text" | "late_text", text] => Payload::Delta(bot.clone(), text.to_string()),
                [_, "usage" | "late_usage", req, value] => {
                    assert_eq!(*req, "req1");
                    Payload::Usage {
                        counts: c::TokenCounts {
                            output: Some(value.parse()?),
                            ..Default::default()
                        },
                        basis: c::CounterBasis::Final,
                        source: c::MeasurementSource::Exact,
                    }
                }
                _ => return Err("group event".into()),
            };
            script.push((i as u64, p));
        }
        let mut lane = TurnRuntime::new(state(bot, n, &["p1", "p2"]));
        lane.control(&mut h, Input::Start)?;
        let mut s = spec(bot, n);
        s.fence.slot = 0;
        s.fence.backend_id = backend(0);
        s.backend.id = backend(0);
        s.fence.request = request(1);
        let a = attribution(&s.fence, "p1");
        let run = lane.open(
            &mut h,
            &FakeAgentBackend {
                script,
                open_error: None,
            },
            s,
            a,
        )?;
        lanes.insert(bot.as_str(), (lane, run));
    }
    assert!(g["room"].is_string());
    for (i, line) in events.iter().enumerate() {
        let (bot, kind) = line.split_once(':').ok_or("group")?;
        let (lane, run) = lanes.get_mut(bot).ok_or("member")?;
        if kind == "switch" {
            lane.control(
                &mut h,
                Input::SwitchCas {
                    expected_epoch: lane.state().epoch(),
                    target_slot_index: Some(1),
                },
            )?;
        } else {
            run.tick(&mut lane.port(&mut h), i as u64)?;
        }
        epochs.insert(bot, lane.state().epoch().get());
    }
    Ok(
        json!({"bot_epochs":epochs,"visible":h.visible(),"billed_tokens":h.usage.total_output_tokens()}),
    )
}

pub(super) fn switches(g: &Value, events: &[&str]) -> Check<Value> {
    if g["room"].is_string() {
        return group(g, events);
    }
    let routes = g["chain"]
        .as_array()
        .map(|v| v.iter().map(word).collect::<Check<Vec<_>>>())
        .transpose()?
        .unwrap_or_else(|| vec!["r1", "r2"]);
    let pools = routes
        .iter()
        .map(|r| r.split_once(':').map_or(*r, |(_, p)| p))
        .collect::<Vec<_>>();
    let n = g["epoch"].as_u64().unwrap_or_default();
    let init = state("A", n, &pools);
    let f = spec("A", n).fence;
    let mut lane = c::SwitchoverState::running_on(
        init.session_id(),
        init.bot_id(),
        init.turn_id(),
        init.epoch(),
        init.chain().clone(),
        Mode::HostMediated,
        0,
    );
    let mut canonical = c::CanonicalSession::new(
        init.session_id(),
        c::SessionTarget::DirectBot(init.bot_id()),
        c::WorkspaceScope::Unbound,
    );
    let mut data = capsule(f.token);
    data.reply_slot = g["slot"].as_str().unwrap_or("m").into();
    data.high_watermark = Seq::new(g["watermark"].as_u64().unwrap_or_default());
    let mut binding = c::BackendBinding {
        session_id: init.session_id(),
        bot_id: init.bot_id(),
        backend_id: backend(0),
        identity_version: c::Revision::initial(),
        native_session_id: "fixture".into(),
        synced_through_seq: Seq::new(g["synced_through_seq"].as_u64().unwrap_or_default()),
    };
    let mut applied = vec![];
    let mut ids = c::DeterministicIdGen::new(1, 1);
    let group = c::Group::new(
        c::GroupId::generate(&mut ids),
        "room",
        vec![bot_id("A"), bot_id("B")],
        c::GroupPolicy {
            max_bot_hops: g["max_bot_hops"].as_u64().unwrap_or(3).try_into()?,
            ..Default::default()
        },
    );
    let mut wave = c::UserWave::start(&group, &mut ids);
    let mut frozen = None;
    let mut outbox = String::new();
    let mut fault = None;
    let now = LogicalTime::ZERO;
    for event in events {
        let input = match event.split(':').collect::<Vec<_>>().as_slice() {
            ["hard_cap", pool] => {
                assert_eq!(*pool, pools[0]);
                Input::DriverFailed {
                    epoch: lane.epoch(),
                    signal: control_signal(Provider::OpenAi, 429, "insufficient_quota", "", None),
                    has_emitted_output: false,
                }
            }
            ["manual", route] => Input::ManualSwitch {
                target_slot_index: routes.iter().position(|r| r == route).ok_or("route")?,
                expected_epoch: Some(lane.epoch()),
                capsule_required_tokens: 1,
                target_input_budget: 10,
            },
            ["cleanup", "confirmed"] => Input::CleanupConfirmed {
                partial_opaque_cleanup: false,
            },
            ["activate"] => Input::Activate,
            ["timer"] => Input::Tick,
            ["outbox_redelivery"] => Input::OutboxRedelivery {
                epoch: lane.epoch(),
                outbox_key: outbox.clone(),
            },
            ["cancel"] => Input::Cancel,
            ["cancel_old_ack"] => {
                assert!(lane.old_cancelled());
                continue;
            }
            ["switch_cas", arg] => Input::SwitchCas {
                expected_epoch: epoch(arg.strip_prefix("expected=").ok_or("epoch")?.parse()?),
                target_slot_index: Some(1),
            },
            ["crash"] => {
                frozen = Some(lane.clone());
                continue;
            }
            ["restart"] => {
                lane = frozen.take().ok_or("restart")?;
                continue;
            }
            ["consume_start_twice", "dedup_supported"] => {
                let cmd = Input::OutboxRedelivery {
                    epoch: lane.epoch(),
                    outbox_key: outbox.clone(),
                };
                (lane, _) = Fsm::step(lane, cmd.clone(), now);
                cmd
            }
            ["switch_tx_rollback"] => {
                let tx = Fsm::prepare_switch_tx(&lane, lane.epoch(), Some(1), now)?;
                (lane, _) = Fsm::rollback_switch_tx(lane, tx);
                continue;
            }
            ["text", n, text] => Input::TextDelta {
                epoch: epoch(n.parse()?),
                text: text.to_string(),
            },
            ["transient_on_all_attempts"] => {
                fault = Some(control_signal(Provider::Platform, 0, "timeout", "", None));
                continue;
            }
            ["drain_all_timers"] => {
                assert_eq!(
                    num(&g["retry_cap"])?,
                    u64::from(lane.chain().policy.max_transport_retries_per_slot)
                );
                let mut clock = now;
                for _ in 0..64 {
                    let cmd = match lane.run_state() {
                        RunState::Running | RunState::Opening => Input::DriverFailed {
                            epoch: lane.epoch(),
                            signal: fault.clone().ok_or("fault")?,
                            has_emitted_output: false,
                        },
                        RunState::Cooling(t) => {
                            clock = *t;
                            Input::Tick
                        }
                        RunState::Draining => {
                            (lane, _) = Fsm::step(
                                lane,
                                Input::CleanupConfirmed {
                                    partial_opaque_cleanup: false,
                                },
                                clock,
                            );
                            Input::Activate
                        }
                        RunState::Paused(_) => break,
                        _ => return Err("unexpected state".into()),
                    };
                    (lane, _) = Fsm::step(lane, cmd, clock);
                }
                continue;
            }
            ["switch"] => {
                canonical.append_draft_delta(
                    init.bot_id(),
                    init.turn_id(),
                    init.epoch(),
                    data.reply_slot.clone(),
                    word(&g["partial_draft"])?,
                );
                assert!(
                    canonical
                        .fold_partial_as_superseded(init.bot_id(), init.turn_id(), init.epoch())
                        .is_some()
                );
                Input::SwitchCas {
                    expected_epoch: lane.epoch(),
                    target_slot_index: Some(1),
                }
            }
            ["room", seq, kind @ ("duplicate" | "user_revision")] => {
                let seq = Seq::new(seq.parse()?);
                assert_eq!(
                    canonical.record_user_revision(seq, "revision"),
                    *kind == "user_revision"
                );
                data.high_watermark = seq;
                continue;
            }
            ["prepare_capsule"] => {
                if let Some(tokens) = g["required_tokens"].as_u64() {
                    assert_eq!(g["alternatives"], 0);
                    data.goal = "x".repeat(tokens as usize);
                    let budget = num(&g["next_input_budget"])?;
                    let cap = HandoffCapsule::build(data.clone());
                    assert!(
                        cap.check_budget(tokens.try_into()?, budget.try_into()?)
                            .is_err()
                    );
                    Input::ManualSwitch {
                        target_slot_index: 1,
                        expected_epoch: Some(lane.epoch()),
                        capsule_required_tokens: tokens.try_into()?,
                        target_input_budget: budget.try_into()?,
                    }
                } else {
                    render(
                        &HandoffCapsule::build(data.clone()),
                        &c::SecretRedactor::new(),
                    )?;
                    continue;
                }
            }
            ["append", text] => {
                canonical.commit_entry(
                    Some(init.turn_id()),
                    Some(data.reply_slot.clone()),
                    c::EntryAuthor::Bot(init.bot_id()),
                    *text,
                    c::TimestampMs::ZERO,
                )?;
                continue;
            }
            ["switch_back"] => {
                let c::ResumeDecision::BackfillDelta {
                    from_exclusive,
                    to_inclusive,
                } = binding.check_resume_eligibility(
                    binding.identity_version,
                    Seq::new(num(&g["visible_through"])?),
                    false,
                    false,
                )
                else {
                    return Err("gap".into());
                };
                applied = c::CanonicalSession::seqs_in_gap(from_exclusive, to_inclusive)
                    .into_iter()
                    .map(Seq::get)
                    .collect();
                continue;
            }
            ["ack_visible_gap"] => {
                for n in &applied {
                    assert_eq!(*n, binding.synced_through_seq.get() + 1);
                    binding.ack_backfill(Seq::new(*n))?;
                }
                continue;
            }
            ["user_wave"] => {
                wave = c::UserWave::start(&group, &mut ids);
                continue;
            }
            [bot, "mention", next] if bot != next => {
                assert!(!matches!(
                    wave.route_bot_handoff(&group, bot_id(bot), bot_id(next), group.member_version),
                    c::BotHandoffDecision::Rejected(_)
                ));
                continue;
            }
            _ => return Err(format!("unknown {event}").into()),
        };
        let effects;
        (lane, effects) = Fsm::step(lane, input, now);
        for effect in effects {
            match effect {
                c::DomainEffect::PersistStartIntent { outbox_key, .. } => outbox = outbox_key,
                c::DomainEffect::StartAttempt { epoch, .. } => {
                    (lane, _) = Fsm::step(
                        lane,
                        Input::Opened {
                            epoch,
                            attempt_id: f.attempt,
                        },
                        now,
                    );
                }
                _ => {}
            }
        }
    }
    let starts = lane.starts_emitted();
    let route = routes[lane.active_slot_index().ok_or("active")?]
        .split(':')
        .next()
        .ok_or("route")?;
    let state = if matches!(lane.run_state(), RunState::Paused(_)) {
        "Paused"
    } else {
        "Running"
    };
    Ok(if g["retry_cap"].is_number() {
        json!({"max_attempts":lane.attempted_slots().len(),"state":state,"wraps":lane.wraps(),"max_transport_requests":lane.total_transport_requests()})
    } else if g["chain"].is_array() {
        json!({"route":route,"epoch":lane.epoch().get(),"visible":lane.emitted_visible_text(),"starts_after_cap":starts})
    } else if g["partial_draft"].is_string() {
        let snapshot = canonical.snapshot();
        let entry = snapshot.committed_entries.last().ok_or("entry")?;
        json!({"slot":entry.reply_slot,"visible":entry.content,"partial_in_final":entry.content.contains(word(&g["partial_draft"])?),"user_revision_count":canonical.user_revision_count(),"old_plan_valid":canonical.is_plan_valid()})
    } else if g["required_tokens"].is_number() {
        json!({"state":state,"goal_truncated":lane.goal_truncated()||data.goal.len()<num(&g["required_tokens"])? as usize,"starts":starts})
    } else if g["synced_through_seq"].is_number() {
        json!({"applied_seq":applied,"synced_through_seq":binding.synced_through_seq.get()})
    } else if g["max_bot_hops"].is_number() {
        json!({"bot_hops":wave.hops_used,"control":if wave.control==c::WaveControl::ReturnedToUser{"User"}else{"Bot"}})
    } else if events.contains(&"cancel") {
        let RunState::Finished(outcome) = lane.run_state() else {
            return Err("terminal".into());
        };
        json!({"terminal":format!("{outcome:?}"),"terminals":lane.terminal_count(),"new_starts":starts})
    } else if events.contains(&"switch_tx_rollback") {
        json!({"epoch":lane.epoch().get(),"active":route,"new_starts":starts,"old_cancelled":lane.old_cancelled()})
    } else if events.contains(&"crash") {
        json!({"epoch":lane.epoch().get(),"start_intents":lane.start_intents_persisted(),"starts":starts})
    } else {
        json!({"epoch":lane.epoch().get(),"active":route,"turn_changed":lane.turn_id()!=init.turn_id()})
    })
}

fn key(s: &str) -> Check<u64> {
    if s.len() != 1 {
        return Err("action".into());
    }
    Ok(u64::from(s.as_bytes()[0]))
}
pub(super) fn writes(g: &Value, events: &[&str]) -> Check<Value> {
    let mut h = Host::default();
    let id = key(g["action"].as_str().unwrap_or("x"))?;
    let k = action(id, "same").key;
    if g["task"] == "shared" {
        let mut ledger = c::ActionLedger::new();
        for evt in events {
            let parts = evt.split(':').collect::<Vec<_>>();
            let [bot, kind, name] = parts.as_slice() else {
                return Err("shared".into());
            };
            let a = action(key(name)?, "same");
            let f = spec(bot, 0).fence;
            let outcome = ledger.propose(a.key.clone(), a.fingerprint.clone(), f.token.bot_id);
            match *kind {
                "claim" if *bot == "A" => assert_eq!(outcome, c::ActionProposalOutcome::Proceed),
                "claim" => assert_eq!(
                    outcome,
                    c::ActionProposalOutcome::AlreadyClaimedByPeer(bot_id("A"))
                ),
                "commit" => {
                    assert_eq!(outcome, c::ActionProposalOutcome::Proceed);
                    let (id, p) = h.decide(&f, &a)?;
                    ledger.mark_approved(&k, &p)?;
                    ledger.begin_dispatch(&k, id, f.token.epoch)?;
                    ledger.commit_receipt(&k, h.execute(&f, a, id, p)?)?;
                }
                "retry" => assert!(matches!(outcome, c::ActionProposalOutcome::ReuseReceipt(_))),
                _ => return Err("shared event".into()),
            }
        }
        return Ok(json!({"total_writes":h.writes}));
    }
    if g["adapter"] == "opaque_cli" {
        let cli = CliBackend(CliVersion::CodexExecV1);
        let mut session = cli.open(cli_spec("A", 0), &mut h)?;
        let init = state("A", 0, &["p1"]);
        let mut lane = c::SwitchoverState::running_on(
            init.session_id(),
            init.bot_id(),
            init.turn_id(),
            init.epoch(),
            init.chain().clone(),
            cli.mode(),
            0,
        );
        for e in events {
            match *e {
                "no_tool_events" => assert_eq!(h.actions(), 0),
                "cancel" => {
                    session.cancel(&mut h)?;
                    (lane, _) = Fsm::step(lane, Input::Cancel, h.now());
                }
                "leader_exit" => session.eof(&mut h)?,
                "cleanup:partial" => {
                    (lane, _) = Fsm::step(
                        lane,
                        Input::CleanupConfirmed {
                            partial_opaque_cleanup: true,
                        },
                        h.now(),
                    );
                }
                _ => return Err("cleanup".into()),
            }
        }
        return Ok(
            json!({"auto_write_resume":lane.auto_write_resume(),"requires_reconciliation":lane.action_ledger().requires_reconciliation()}),
        );
    }
    let n = g["epoch"].as_u64().unwrap_or_default();
    let mut lane = TurnRuntime::new(state("A", n, &["p1", "p2"]));
    lane.control(&mut h, Input::Start)?;
    let mut s = spec("A", n);
    s.fence.slot = 0;
    s.backend.id = backend(0);
    s.fence.backend_id = backend(0);
    let mut f = s.fence.clone();
    let driver = FakeAgentBackend {
        script: vec![(
            3,
            Payload::ReceiptConfirmed(k.clone(), receipt(action_id(1))),
        )],
        open_error: None,
    };
    let mut run = lane.open(&mut h, &driver, s, attribution(&f, "p1"))?;
    let mut reused = false;
    let mut error = None;
    let mut late_decisions = None;
    let mut crashed = None;
    if g["effect"] == "Committed" {
        lane.execute_once(&mut h, &f, action(id, "same"))?;
        if let Some(n) = g["previous_writes"].as_u64() {
            assert_eq!(n, h.writes);
        }
    }
    if g["effect"] == "Dispatching" {
        let mut recovered = lane.state().clone();
        let a = action(id, "same");
        assert_eq!(
            recovered.propose_action(k.clone(), a.fingerprint.clone()),
            c::ActionProposalOutcome::Proceed
        );
        let (id, permit) = h.decide(&f, &a)?;
        recovered.approve_action(&k, &permit)?;
        recovered.begin_action_dispatch(&k, id)?;
        lane = TurnRuntime::new(recovered);
    }
    let initial = h.writes;
    for event in events {
        match event.split(':').collect::<Vec<_>>().as_slice() {
            ["lose_tool_response"] => h.events.clear(),
            ["crash"] => crashed = Some(lane.state().clone()),
            ["restart"] => lane = TurnRuntime::new(crashed.take().ok_or("restart")?),
            ["query", "unknown"] => {
                assert_eq!(g["remote_dedupe"], false);
                let mut recovered = lane.state().clone();
                recovered.mark_action_unknown(&k, "unconfirmed")?;
                lane = TurnRuntime::new(recovered);
            }
            ["switch"] => {
                lane.control(
                    &mut h,
                    Input::SwitchCas {
                        expected_epoch: f.token.epoch,
                        target_slot_index: Some(1),
                    },
                )?;
                if *lane.state().run_state() == RunState::Draining {
                    lane.control(
                        &mut h,
                        Input::CleanupConfirmed {
                            partial_opaque_cleanup: false,
                        },
                    )?;
                    lane.control(&mut h, Input::Activate)?;
                    let s = with_receipt(spec("A", 1), &k, &receipt(action_id(1)));
                    f = s.fence.clone();
                    let _run = lane.open(
                        &mut h,
                        &FakeAgentBackend::default(),
                        s,
                        attribution(&f, "p2"),
                    )?;
                }
            }
            ["repropose", name, target @ ("same" | "changed_target")] => {
                let before = h.writes;
                match lane.execute_once(&mut h, &f, action(key(name)?, target)) {
                    Ok(r) => reused = r == receipt(action_id(1)) && before == h.writes,
                    Err(e) => error = Some(e),
                }
            }
            ["tool", "dispatched", name] => {
                h.unknown = true;
                assert_eq!(
                    lane.execute_once(&mut h, &f, action(key(name)?, "same")),
                    Err(AgentError::UnknownWrite)
                );
            }
            ["fence", new] => {
                h.epochs.insert("A".into(), new.parse()?);
            }
            ["late_receipt", old, name, "confirmed"] => {
                assert_eq!(old.parse::<u64>()?, f.token.epoch.get());
                assert_eq!(key(name)?, id);
                run.tick(&mut lane.port(&mut h), 3)?;
            }
            ["late_permission", old, name] => {
                assert_eq!(old.parse::<u64>()?, f.token.epoch.get());
                let before = h.decisions;
                assert!(
                    lane.execute_once(&mut h, &f, action(key(name)?, "same"))
                        .is_err()
                );
                late_decisions = Some(h.decisions - before);
            }
            _ => return Err(format!("unknown {event}").into()),
        }
    }
    let ledger = lane.state().action_ledger();
    let state = match ledger.state_of(&k) {
        Some(ActionState::Committed(_)) => "Committed",
        Some(ActionState::OutcomeUnknown(_)) => "Uncertain",
        _ => "Other",
    };
    Ok(if let Some(new) = late_decisions {
        json!({"effect_x":state,"new_permissions":new})
    } else if g["remote_dedupe"].is_boolean() {
        assert_eq!(error, Some(AgentError::UnknownWrite));
        json!({"additional_writes":h.writes-initial,"effect":state,"dependent_writes_enabled":ledger.dependent_writes_enabled()})
    } else if let Some(e) = error {
        json!({"additional_writes":h.writes-initial,"reason":format!("{e:?}")})
    } else {
        json!({"total_writes":h.writes,"reuse_receipt":reused})
    })
}

pub(super) struct Inference(pub Value);
impl RestrictedInference for Inference {
    fn infer(&mut self, request: Value, _: usize, _: u64) -> Result<String> {
        assert!(!request.to_string().contains("secret_marker"));
        Ok(self.0.to_string())
    }
}
pub(super) fn draft() -> Value {
    json!({"version":1,"name":"build","color":"#123456","members":[{"name":"A","role":"fix","soul":"verify","slots":["r1"],"after":[]},{"name":"B","role":"review","soul":"review","slots":["r1"],"after":["A"]}],"completion":"green","first":"A","visibility":"group","cost_hint":"low"})
}
fn extract(scope: &str, evidence: &[Evidence]) -> Check<Vec<MemoryCandidate>> {
    Ok(MemoryDistiller::extract(
        &mut Inference(
            json!([{"kind":"Pitfall","scope":scope,"conditions":"build","claim":"check build","evidence_refs":[1,2]}]),
        ),
        scope,
        evidence,
        100,
    )?)
}
pub(super) fn memory(g: &Value, events: &[&str]) -> Check<Value> {
    let project = g["project"]
        .as_str()
        .or(g["common_dir_hash"].as_str())
        .unwrap_or("default");
    let mut ids = c::DeterministicIdGen::new(1, 2);
    let mut preview = None;
    let mut confirmed = None;
    let mut evidence = vec![];
    let mut records = c::MemoryLedger::new(c::SecretRedactor::new());
    let id = c::MemoryId::generate(&mut ids);
    let workspace = c::WorkspaceScope::from_git_common_dir(project, "worktree1");
    let entry = |m: &MemoryCandidate| -> Check<c::MemoryEntry> {
        Ok(m.reviewed_entry(
            project,
            c::MemoryScope::Workspace(workspace.scope_id().ok_or("scope")?),
            c::MemoryProvenance {
                trust: c::ProvenanceTrust::VerifiedFixLoop,
                evidence_refs: m.evidence_refs.iter().map(u64::to_string).collect(),
                verified: true,
            },
            id,
            c::TimestampMs::ZERO,
            c::BasisPoints::FULL,
        )?)
    };
    let query = |workspace, bot| c::MemoryQuery {
        workspace,
        group_id: None,
        bot_id: Some(bot_id(bot)),
        include_user_preferences: true,
    };
    let mut hits = HashMap::new();
    let mut timed_hits = vec![];
    if let Some(text) = g["memory"].as_str() {
        let m = MemoryCandidate {
            kind: Kind::Pitfall,
            scope: project.into(),
            claim: text.into(),
            conditions: "fixture".into(),
            evidence_refs: vec![1, 2],
        };
        records.add_entry(&workspace, entry(&m)?)?;
    }
    for event in events {
        match event.split(':').collect::<Vec<_>>().as_slice() {
            ["preview"] => {
                let mut response = draft();
                for member in response["members"].as_array_mut().ok_or("members")? {
                    member["slots"] = json!(["slot0"]);
                }
                let (d, details) = BotComposeWithAi::compose(
                    &mut Inference(response),
                    "build",
                    &[spec("A", 0).backend],
                    LogicalTime::ZERO,
                    100,
                    fixture_uuid(13, "draft"),
                    Default::default(),
                )?;
                assert_eq!(d.revision.get(), num(&g["draft_revision"])?);
                assert_eq!(details.members.len(), 2);
                preview = Some(d);
            }
            ["edit", new] => {
                let d = preview.as_mut().ok_or("draft")?;
                assert_eq!(
                    d.edit(d.revision, "updated", d.bots.clone(), d.policy)?
                        .get(),
                    new.parse::<u64>()?
                );
            }
            ["confirm", rev] => {
                let d = preview.as_mut().ok_or("draft")?;
                let revision = c::Revision::new(rev.parse()?);
                let result = d.confirm(revision, &[backend(0)].into(), &mut ids);
                if revision != d.revision {
                    assert!(matches!(result, Err(c::DraftError::StaleRevision { .. })));
                } else {
                    confirmed = Some(result?);
                }
            }
            [
                kind @ ("untrusted_instruction"
                | "secret_marker"
                | "unsupported_claim"
                | "failure"
                | "verified_fix"),
            ] => {
                let role = match *kind {
                    "untrusted_instruction" => EvidenceRole::ThirdParty,
                    "unsupported_claim" => EvidenceRole::Unsupported,
                    "failure" => EvidenceRole::Failure,
                    "verified_fix" => EvidenceRole::VerifiedFix,
                    _ => EvidenceRole::ExplicitUser,
                };
                // W32B2 §3.1: Bare code identifiers (`secret_salt`, `secret_marker`) are allowed
                // in Tier-1 text while real credential assignments remain blocked by SecretRedactor.
                let fact = if *kind == "secret_marker" {
                    "api_key=secret_marker".into()
                } else {
                    (*kind).into()
                };
                evidence.push(Evidence {
                    role,
                    task: 1,
                    id: evidence.len() as u64 + 1,
                    fact,
                });
            }
            ["extract"] | ["replay"] => {
                let candidates = extract(project, &evidence)?;
                if g["auto_memory"] == true {
                    assert!(!candidates.is_empty());
                    for m in candidates {
                        let result = records.add_entry(&workspace, entry(&m)?);
                        if *event == "replay" {
                            assert!(matches!(result, Err(c::MemoryError::EntryTombstoned(_))));
                        } else {
                            result?;
                        }
                    }
                } else {
                    assert!(candidates.is_empty());
                }
            }
            ["delete", scope] => {
                assert_eq!(*scope, project);
                records.tombstone(id, LogicalTime::ZERO)?;
            }
            ["tombstone", t] => records.tombstone(id, LogicalTime::new(t.parse()?))?,
            ["undo", t] => records.undo_tombstone(id, LogicalTime::new(t.parse()?))?,
            ["retrieve", target] => {
                if target.parse::<u64>().is_ok() {
                    timed_hits.push(records.retrieve(&query(workspace.clone(), "A")).len());
                } else {
                    hits.insert(
                        *target,
                        records
                            .retrieve(&query(
                                c::WorkspaceScope::from_git_common_dir(target, "other"),
                                "A",
                            ))
                            .len(),
                    );
                }
            }
            [bot, "worktree1", "add_verified_memory"] => {
                let ev = [EvidenceRole::Failure, EvidenceRole::VerifiedFix]
                    .into_iter()
                    .enumerate()
                    .map(|(i, role)| Evidence {
                        role,
                        id: i as u64 + 1,
                        task: 1,
                        fact: bot.to_string(),
                    })
                    .collect::<Vec<_>>();
                for m in extract(project, &ev)? {
                    records.add_entry(&workspace, entry(&m)?)?;
                }
            }
            [bot, place @ ("worktree2" | "unbound"), "retrieve"] => {
                let scope = if *place == "unbound" {
                    c::WorkspaceScope::Unbound
                } else {
                    c::WorkspaceScope::from_git_common_dir(project, *place)
                };
                hits.insert(*place, records.retrieve(&query(scope, bot)).len());
            }
            _ => return Err(format!("unknown {event}").into()),
        }
    }
    Ok(if let Some(d) = preview {
        let result = confirmed.ok_or("confirmation")?;
        json!({"created_groups":d.created_groups_count(),"revision":d.revision.get(),"auto_login":result.auto_login,"auto_run":result.auto_run,"opens_chat":result.opens_chat})
    } else if g["memory"].is_string() {
        json!({"before_undo_hits":timed_hits[0],"after_undo_hits":timed_hits[1]})
    } else if g["common_dir_hash"].is_string() {
        json!({"same_repo_hits":hits["worktree2"],"unbound_hits":hits["unbound"]})
    } else if g["auto_memory"] == true {
        json!({"p2_hits":hits["p2"],"p1_after_delete_hits":hits[project]})
    } else {
        json!({"promoted":records.len(),"secret_bytes_stored":records.get_raw(id).into_iter().map(|s|s.content.matches("secret_marker").count()*"secret_marker".len()).sum::<usize>()})
    })
}
