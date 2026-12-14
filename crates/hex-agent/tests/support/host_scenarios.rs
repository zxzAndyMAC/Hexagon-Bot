//! Independent in-memory host for the pending core/daemon contracts. No
//! durable CAS, crash recovery or group policy is claimed for these tests.
use super::*;

fn deliver(h: &mut Host, bot: &str, n: u64, p: Payload) -> Check {
    let mut session = FakeAgentBackend {
        script: vec![(1, p)],
        ..Default::default()
    }
    .open(spec(bot, n), &mut Host::default())?;
    session.tick(h, 1)?;
    Ok(())
}
#[derive(Default, Clone)]
struct Lane {
    slot: String,
    epoch: u64,
    pending: Option<String>,
    cleanup: bool,
    old_cancelled: bool,
    visited: HashSet<String>,
    intents: HashSet<u64>,
    starts: HashSet<u64>,
    turn: Option<hex_core::TurnId>,
}
impl Lane {
    fn freeze(&mut self, expected: u64, next: Option<String>) {
        if self.epoch == expected && !self.old_cancelled {
            self.epoch += 1;
            self.pending = next;
            self.old_cancelled = true;
        }
    }
    fn activate(&mut self, h: &mut Host) -> Check {
        if !self.cleanup || h.stopped {
            return Ok(());
        }
        if let Some(next) = self.pending.take()
            && self.visited.insert(next.clone())
        {
            self.intents.insert(self.epoch);
            self.slot = next;
        }
        if self.intents.contains(&self.epoch) && self.starts.insert(self.epoch) {
            let opened = spec("A", self.epoch);
            self.turn = Some(opened.fence.turn_id);
            let _session = FakeAgentBackend::default().open(opened, h)?;
        }
        Ok(())
    }
}
pub(super) fn switches(g: &Value, events: &[&str]) -> Check<Value> {
    let mut h = Host::default();
    let mut lane = Lane {
        slot: g["active"].as_str().unwrap_or("r1").into(),
        epoch: g["epoch"].as_u64().unwrap_or_default(),
        ..Default::default()
    };
    lane.visited.insert(lane.slot.clone());
    let chain = g["chain"]
        .as_array()
        .map(|v| v.iter().map(word).collect::<Check<Vec<_>>>())
        .transpose()?
        .unwrap_or_else(|| vec!["r1", "r2"]);
    let mut draft = g["partial_draft"].as_str().unwrap_or_default().to_owned();
    let mut capsule = HandoffCapsule {
        goal: "goal".into(),
        reply_slot: g["slot"].as_str().unwrap_or_default().into(),
        watermark: g["watermark"].as_u64().unwrap_or_default(),
        ..Default::default()
    };
    let mut paused = false;
    let mut revisions = HashSet::new();
    let mut valid = true;
    let mut applied = vec![];
    let mut synced = g["synced_through_seq"].as_u64().unwrap_or_default();
    let mut hops = 0;
    let mut control = String::new();
    let mut requests = 0;
    let mut attempts = HashSet::new();
    let mut wraps = 0;
    let mut failure = None;
    let mut frozen = None;
    if let Some(map) = g["bot_epochs"].as_object() {
        for (bot, e) in map {
            h.epochs.insert(bot.clone(), num(e)?);
        }
    }
    let initial = spec("A", h.epochs.get("A").copied().unwrap_or(lane.epoch));
    let original_turn = Some(initial.fence.turn_id);
    lane.turn = original_turn;
    let mut original = FakeAgentBackend::default().open(initial, &mut Host::default())?;
    for event in events {
        match event.split(':').collect::<Vec<_>>().as_slice() {
            ["hard_cap", pool] => {
                let next = chain
                    .iter()
                    .filter_map(|s| s.split_once(':'))
                    .find(|(route, p)| *p != *pool && !lane.visited.contains(*route));
                lane.freeze(lane.epoch, next.map(|(r, _)| r.into()));
            }
            ["manual", route] if chain.contains(route) => {
                lane.freeze(lane.epoch, Some((*route).into()))
            }
            ["cleanup", "confirmed"] => lane.cleanup = true,
            ["activate"] | ["timer"] | ["outbox_redelivery"] => lane.activate(&mut h)?,
            ["cancel"] => {
                original.cancel(&mut h)?;
                h.stopped = true;
            }
            ["cancel_old_ack"] => {
                assert!(lane.old_cancelled);
                original.cancel(&mut h)?;
            }
            ["switch_cas", arg] => lane.freeze(
                arg.strip_prefix("expected=").ok_or("epoch")?.parse()?,
                chain.get(1).map(|s| s.to_string()),
            ),
            ["crash"] => {
                frozen = Some(std::mem::take(&mut lane));
            }
            ["restart"] => lane = frozen.take().ok_or("restart")?,
            ["consume_start_twice", "dedup_supported"] => {
                lane.activate(&mut h)?;
                lane.activate(&mut h)?;
            }
            ["switch_tx_rollback"] => {
                let mut staged = lane.clone();
                staged.freeze(lane.epoch, None);
                drop(staged);
            }
            ["text", n, s] => {
                h.epochs.insert("A".into(), lane.epoch);
                deliver(
                    &mut h,
                    "A",
                    n.parse()?,
                    Payload::Delta("a".into(), s.to_string()),
                )?;
            }
            ["transient_on_all_attempts"] => {
                failure = Some(classify(Provider::Platform, 0, "timeout", "", None))
            }
            ["drain_all_timers"] => {
                let f = failure.ok_or("no failure")?;
                for (index, slot) in chain.iter().enumerate() {
                    if !attempts.insert(*slot) {
                        wraps += 1;
                        break;
                    }
                    for retry in 0..=num(&g["retry_cap"])?.min(2) {
                        let mut input = spec("A", index as u64);
                        input.fence.request += retry;
                        let mut run = FakeAgentBackend {
                            script: vec![(1, Payload::Terminal(Stop::Failed(f)))],
                            ..Default::default()
                        }
                        .open(input, &mut h)?;
                        requests += 1;
                        run.tick(&mut h, 1)?;
                        if !matches!(
                            run.terminal(),
                            Some(Stop::Failed(Fault {
                                gate: Gate::BoundedRetry,
                                ..
                            }))
                        ) {
                            break;
                        }
                    }
                }
                paused = attempts.len() == chain.len();
            }
            [bot, "switch"] => *h.epochs.get_mut(*bot).ok_or("bot")? += 1,
            [bot, kind @ ("text" | "late_text"), text] => {
                let epoch = h.epochs[*bot] - u64::from(*kind == "late_text");
                deliver(
                    &mut h,
                    bot,
                    epoch,
                    Payload::Delta((*bot).into(), text.to_string()),
                )?;
            }
            [bot, kind @ ("usage" | "late_usage"), request, value] => {
                let n = h.epochs[*bot] - u64::from(*kind == "late_usage");
                let mut input = spec(bot, n);
                input.fence.session_id = session_id(word(&g["room"])?);
                input.fence.request = request.strip_prefix("req").ok_or("request")?.parse()?;
                let mut session = FakeAgentBackend {
                    script: vec![(
                        1,
                        Payload::Usage {
                            input: None,
                            output: Some(value.parse()?),
                        },
                    )],
                    ..Default::default()
                }
                .open(input, &mut Host::default())?;
                session.tick(&mut h, 1)?;
            }
            ["switch"] => {
                lane.freeze(lane.epoch, Some("r2".into()));
                draft.clear();
            }
            ["room", seq, kind @ ("duplicate" | "user_revision")] => {
                let n = seq.parse::<u64>()?;
                if n > capsule.watermark && revisions.insert(n) {
                    assert_eq!(*kind, "user_revision");
                    capsule.watermark = n;
                    valid = false;
                }
            }
            ["prepare_capsule"] => {
                if let Some(tokens) = g["required_tokens"].as_u64() {
                    capsule.goal = "x".repeat(tokens as usize);
                    if capsule
                        .fit(num(&g["next_input_budget"])? as usize, |s| s.len())
                        .is_err()
                    {
                        paused = num(&g["alternatives"])? == 0;
                    } else {
                        lane.activate(&mut h)?
                    }
                } else {
                    capsule.render()?;
                }
            }
            ["append", text] => {
                deliver(
                    &mut h,
                    "A",
                    lane.epoch,
                    Payload::Delta(capsule.reply_slot.clone(), text.to_string()),
                )?;
                draft += &h.visible();
            }
            ["switch_back"] => {
                for n in synced + 1..=num(&g["visible_through"])? {
                    capsule.facts.push(n.to_string());
                }
                capsule.render()?;
            }
            ["ack_visible_gap"] => {
                for s in &capsule.facts {
                    let n = s.parse::<u64>()?;
                    assert_eq!(n, synced + 1);
                    applied.push(n);
                    synced = n;
                }
            }
            ["user_wave"] => {
                control = "User".into();
                hops = 0;
            }
            [bot, "mention", next] if bot != next => {
                if hops < num(&g["max_bot_hops"])? {
                    deliver(
                        &mut h,
                        bot,
                        0,
                        Payload::Delta("mention".into(), next.to_string()),
                    )?;
                    hops += 1;
                    control = next.to_string();
                } else {
                    control = "User".into()
                }
            }
            _ => return Err(format!("unknown {event}").into()),
        }
    }
    let starts = lane.starts.len();
    Ok(if g["retry_cap"].is_number() {
        json!({"max_attempts":attempts.len(),"state":if paused{"Paused"}else{"Running"},"wraps":wraps,"max_transport_requests":requests})
    } else if g["chain"].is_array() {
        json!({"route":lane.slot,"epoch":lane.epoch,"visible":h.visible(),"starts_after_cap":starts})
    } else if g["room"].is_string() {
        json!({"bot_epochs":h.epochs,"visible":h.visible(),"billed_tokens":h.charged.values().sum::<u64>()})
    } else if g["partial_draft"].is_string() {
        json!({"slot":capsule.reply_slot,"visible":draft,"partial_in_final":draft.contains(word(&g["partial_draft"])?),"user_revision_count":revisions.len(),"old_plan_valid":valid})
    } else if g["required_tokens"].is_number() {
        json!({"state":if paused{"Paused"}else{"Running"},"goal_truncated":capsule.goal.len()<num(&g["required_tokens"])? as usize,"starts":starts})
    } else if g["synced_through_seq"].is_number() {
        json!({"applied_seq":applied,"synced_through_seq":synced})
    } else if g["max_bot_hops"].is_number() {
        json!({"bot_hops":hops,"control":control})
    } else if events.contains(&"cancel") {
        json!({"terminal":format!("{:?}",original.terminal().ok_or("terminal")?),"terminals":h.terminals(),"new_starts":starts})
    } else if events.contains(&"switch_tx_rollback") {
        json!({"epoch":lane.epoch,"active":lane.slot,"new_starts":starts,"old_cancelled":lane.old_cancelled})
    } else if events.contains(&"crash") {
        json!({"epoch":lane.epoch,"start_intents":lane.intents.len(),"starts":starts})
    } else {
        json!({"epoch":lane.epoch,"active":lane.slot,"turn_changed":lane.turn!=original_turn})
    })
}

fn key(s: &str) -> Check<u64> {
    if s.len() != 1 {
        return Err("action".into());
    }
    Ok(u64::from(s.as_bytes()[0]))
}
pub(super) fn writes(g: &Value, events: &[&str]) -> Check<Value> {
    let mut h = Host {
        writes: g["previous_writes"].as_u64().unwrap_or_default(),
        ..Default::default()
    };
    let initial = h.writes;
    let mut n = g["epoch"].as_u64().unwrap_or(1);
    let id = key(g["action"].as_str().unwrap_or("x"))?;
    if let Some(effect) = g["effect"].as_str() {
        let state = match effect {
            "Committed" => Receipt::Committed(id),
            "Dispatching" => Receipt::Dispatching,
            _ => return Err("effect".into()),
        };
        h.ledger.insert(id, (action(id, "same").args, state));
    }
    let mut reused = false;
    let mut error = None;
    let mut cleanup = Cleanup::Unknown;
    let cli = CliBackend(CliVersion::CodexExecV1);
    let mut session = if g["adapter"] == "opaque_cli" {
        Some(cli.open(spec("A", n), &mut h)?)
    } else {
        None
    };
    let mut late_decisions = None;
    let mut crashed = None;
    let mut claims = HashMap::new();
    for event in events {
        match event.split(':').collect::<Vec<_>>().as_slice() {
            ["no_tool_events"] => assert_eq!(h.actions(), 0),
            ["lose_tool_response"] => h.events.clear(),
            ["cancel"] => session.as_mut().ok_or("session")?.cancel(&mut h)?,
            ["leader_exit"] => session.as_mut().ok_or("session")?.eof(&mut h)?,
            ["cleanup", "partial"] => cleanup = Cleanup::Partial,
            ["crash"] => crashed = Some(std::mem::take(&mut h.ledger)),
            ["restart"] => h.ledger = crashed.take().ok_or("restart")?,
            ["query", "unknown"] => {
                assert_eq!(g["remote_dedupe"], false);
                h.reconcile(&spec("A", n).fence, id)?;
            }
            ["switch"] => {
                if h.current(&spec("A", n).fence) {
                    n += 1;
                }
            }
            ["repropose", name, target @ ("same" | "changed_target")] => {
                let before = h.writes;
                match execute_once(&mut h, &spec("A", n).fence, action(key(name)?, target)) {
                    Ok(receipt) => reused = receipt == id && h.writes == before,
                    Err(e) => error = Some(e),
                }
            }
            [bot, "claim", name] => {
                let slot = (word(&g["task"])?, key(name)?);
                claims.entry(slot).or_insert(*bot);
            }
            [bot, kind @ ("commit" | "retry"), name] => {
                let slot = (word(&g["task"])?, key(name)?);
                if *kind == "retry" || claims.get(&slot) == Some(bot) {
                    execute_once(&mut h, &spec(bot, n).fence, action(slot.1, "same"))?;
                }
            }
            ["tool", "dispatched", name] => {
                h.unknown = true;
                assert_eq!(
                    execute_once(&mut h, &spec("A", n).fence, action(key(name)?, "same")),
                    Err(AgentError::UnknownWrite)
                );
            }
            ["fence", new] => {
                n = new.parse()?;
                h.epochs.insert("A".into(), n);
            }
            ["late_receipt", old, name, "confirmed"] => deliver(
                &mut h,
                "A",
                old.parse()?,
                Payload::ReceiptConfirmed(key(name)?),
            )?,
            ["late_permission", old, name] => {
                let before = h.decisions;
                let denied = execute_once(
                    &mut h,
                    &spec("A", old.parse()?).fence,
                    action(key(name)?, "same"),
                );
                assert!(denied.is_err());
                late_decisions = Some(h.decisions - before)
            }
            _ => return Err(format!("unknown {event}").into()),
        }
    }
    Ok(if let Some(new) = late_decisions {
        json!({"effect_x":state_name(h.lookup(&spec("A",n).fence,&action(id,"same"))?),"new_permissions":new})
    } else if session.is_some() {
        let blocked = needs_reconciliation(cli.mode(), cleanup, false);
        json!({"auto_write_resume":!blocked,"requires_reconciliation":blocked})
    } else if g["task"].is_string() {
        json!({"total_writes":h.writes})
    } else if g["remote_dedupe"].is_boolean() {
        json!({"additional_writes":h.writes-initial,"effect":state_name(h.ledger[&id].1),"dependent_writes_enabled":h.current(&spec("A",n).fence)})
    } else if let Some(e) = error {
        json!({"additional_writes":h.writes-initial,"reason":format!("{e:?}")})
    } else {
        json!({"total_writes":h.writes,"reuse_receipt":reused})
    })
}
fn state_name(s: Receipt) -> &'static str {
    match s {
        Receipt::Committed(_) => "Committed",
        Receipt::Uncertain => "Uncertain",
        Receipt::Dispatching => "Dispatching",
        _ => "Other",
    }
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
    let mut revision = g["draft_revision"].as_u64().unwrap_or_default();
    let mut groups = HashSet::new();
    let mut preview = None;
    let mut chat = false;
    let mut evidence = vec![];
    let mut records = HashMap::new();
    let mut tombstone = None;
    let mut hits = HashMap::new();
    let mut timed_hits = vec![];
    let host = Host::default();
    if let Some(s) = g["memory"].as_str() {
        records.insert(project, s.to_string());
    }
    for event in events {
        match event.split(':').collect::<Vec<_>>().as_slice() {
            ["preview"] => {
                preview = Some(BotComposeWithAi::propose(
                    &mut Inference(draft()),
                    "build",
                    &["r1".into()],
                    100,
                )?)
            }
            ["edit", new] => revision = new.parse()?,
            ["confirm", rev] => {
                let r = rev.parse::<u64>()?;
                if r == revision && preview.is_some() && host.current(&spec("A", 0).fence) {
                    groups.insert(r);
                    chat = true;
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
                evidence.push(Evidence {
                    role,
                    task: 1,
                    id: evidence.len() as u64 + 1,
                    fact: (*kind).into(),
                });
            }
            ["extract"] | ["replay"] => {
                let candidates = extract(project, &evidence)?;
                if g["auto_memory"] == true && tombstone.is_none() {
                    for m in candidates {
                        records.insert(project, m.claim);
                    }
                } else if g["auto_memory"] != true {
                    assert!(candidates.is_empty())
                }
            }
            ["delete", scope] => {
                assert_eq!(*scope, project);
                assert!(records.contains_key(project));
                tombstone = Some(0);
            }
            ["tombstone", t] => tombstone = Some(t.parse::<u64>()?),
            ["undo", t] => {
                if tombstone.is_some_and(|start| {
                    t.parse::<u64>()
                        .is_ok_and(|n| n >= start && n - start <= 5000)
                }) {
                    tombstone = None
                }
            }
            ["retrieve", target] => {
                if let Ok(now) = target.parse::<u64>() {
                    timed_hits.push(usize::from(
                        tombstone.is_none_or(|t| now < t) && records.contains_key(project),
                    ));
                } else {
                    hits.insert(
                        *target,
                        usize::from(tombstone.is_none() && records.contains_key(*target)),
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
                    records.insert(project, m.claim);
                }
            }
            [bot, place @ ("worktree2" | "unbound"), "retrieve"] => {
                let scope = (*place != "unbound").then_some(project);
                let allowed = host.current(&spec(bot, 0).fence)
                    && scope.is_some_and(|s| records.contains_key(s));
                hits.insert(*place, usize::from(allowed));
            }
            _ => return Err(format!("unknown {event}").into()),
        }
    }
    Ok(if preview.is_some() {
        json!({"created_groups":groups.len(),"revision":revision,"auto_login":host.decisions>0,"auto_run":!host.sent.is_empty(),"opens_chat":chat})
    } else if g["memory"].is_string() {
        json!({"before_undo_hits":timed_hits[0],"after_undo_hits":timed_hits[1]})
    } else if g["common_dir_hash"].is_string() {
        json!({"same_repo_hits":hits["worktree2"],"unbound_hits":hits["unbound"]})
    } else if g["auto_memory"] == true {
        json!({"p2_hits":hits["p2"],"p1_after_delete_hits":hits[project]})
    } else {
        json!({"promoted":records.len(),"secret_bytes_stored":records.values().map(|s|s.matches("secret_marker").count()*"secret_marker".len()).sum::<usize>()})
    })
}
