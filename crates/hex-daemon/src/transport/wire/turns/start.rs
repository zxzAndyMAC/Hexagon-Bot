//! A new lane freezes slot capabilities and the selected model window.
use super::*;

#[derive(Clone)]
pub(super) struct ExplicitRoute {
    chain: FallbackChainId,
    rev: SafeU64,
    backend: BackendId,
    model: String,
}
fn only_demo(chain: &FallbackChain, demo: &[FallbackSlot]) -> bool {
    !chain.slots.is_empty()
        && chain.slots.iter().all(|s| {
            demo.iter()
                .any(|d| s.backend_id == d.backend_id && s.model_id == d.model_id)
        })
}
impl ExplicitRoute {
    pub(super) fn matches(
        &self,
        chain: &FallbackChain,
        demo: &[FallbackSlot],
        backend: &BackendId,
        model: &str,
    ) -> bool {
        self.chain == chain.chain_id
            && self.rev == chain.updated_at_ms
            && &self.backend == backend
            && self.model == model
            && only_demo(chain, demo)
    }
}
pub(super) fn demo_command(text: &str) -> bool {
    matches!(
        text.trim(),
        "/demo code" | "/demo 429" | "/demo unknown" | "/demo estimate"
    )
}

/// Fast-Path Exception #2: unbound/pure-chat sessions skip workspace lock/checkpoint setup.
pub(super) fn requires_workspace_checkpoint(s: &SessionSummary) -> bool {
    !outbox::bypasses_workspace_locks(&s.workspace)
}

// Before redeeming media or invoking Smart, reject saturated live routes.
// The writer rechecks each actual recipient, including relays and broadcasts.
pub(super) fn preflight(
    db: &Connection,
    s: &SessionSummary,
    providers: &Providers,
    mentions: &[BotId],
    reply: Option<&ReplyTarget>,
    has_tokens: bool,
) -> Result<Option<String>> {
    let mut bots = context::routing::preview(db, s, mentions, reply, None)?;
    let mut limit = bots.len();
    // Only unaddressed Smart with a configured selector can change the recipients.
    let mut reserve = has_tokens;
    if mentions.is_empty()
        && matches!(reply, Some(ReplyTarget::Smart))
        && let SessionTarget::GroupChat { group_id } = &s.target
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM background_utility_route WHERE singleton=1)",
            [],
            |r| r.get::<_, bool>(0),
        )?
    {
        let group = Group::get(db, group_id)?;
        if let GroupRoutingMode::SmartRoute { max_active_bots } = group.policy.routing_mode {
            limit = usize::from(max_active_bots);
        }
        bots = group.member_bot_ids;
        reserve = true;
    }
    let mut needed = 0;
    for id in bots {
        let bot = Bot::get(db, &id)?;
        if providers.live_chain(&FallbackChain::get(db, &bot.fallback_chain_id)?) {
            needed += 1;
            if needed == limit {
                break;
            }
        }
    }
    let needed = needed as i64;
    w3_bots::check_halt_capacity(db, s, needed)?;
    if !reserve || needed == 0 {
        return Ok(None);
    }
    // Keep other sends from taking these slots during redemption or Smart I/O.
    let id = fresh();
    db.execute(
        "INSERT INTO temp.halt_admission VALUES(?,?,?)",
        rusqlite::params![
            id,
            matches!(s.target, SessionTarget::GroupChat { .. }),
            needed
        ],
    )?;
    Ok(Some(id))
}

pub(super) fn preflight_bots(
    db: &Connection,
    s: &SessionSummary,
    providers: &Providers,
    bots: &[BotId],
    reserve: bool,
) -> Result<Option<String>> {
    let mut needed = 0;
    for id in bots {
        let bot = Bot::get(db, id)?;
        if providers.live_chain(&FallbackChain::get(db, &bot.fallback_chain_id)?) {
            needed += 1;
        }
    }
    let needed = needed as i64;
    w3_bots::check_halt_capacity(db, s, needed)?;
    if !reserve || needed == 0 {
        return Ok(None);
    }
    let id = fresh();
    db.execute(
        "INSERT INTO temp.halt_admission VALUES(?,?,?)",
        rusqlite::params![
            id,
            matches!(s.target, SessionTarget::GroupChat { .. }),
            needed
        ],
    )?;
    Ok(Some(id))
}

pub(super) fn release(db: &Connection, id: &str) -> Result<()> {
    require(db.execute("DELETE FROM temp.halt_admission WHERE id=?", [id])? == 1)
}

impl Lane {
    pub(super) fn start(
        db: &Connection,
        s: &SessionSummary,
        bot: Bot,
        text: String,
        override_slot: (Option<BackendId>, Option<String>),
        (resources, rationale): (std::sync::Arc<input::Resources>, Option<String>),
        providers: &Providers,
    ) -> Result<Self> {
        Self::start_at(
            db,
            s,
            bot,
            text,
            override_slot,
            (resources, rationale, None),
            providers,
        )
    }

    pub(super) fn start_at(
        db: &Connection,
        s: &SessionSummary,
        bot: Bot,
        text: String,
        (b, m): (Option<BackendId>, Option<String>),
        (resources, rationale, user_seq): (
            std::sync::Arc<input::Resources>,
            Option<String>,
            Option<SafeU64>,
        ),
        providers: &Providers,
    ) -> Result<Self> {
        resources.host.as_ref().ok_or(Error::Denied)?.running()?;
        if !requires_workspace_checkpoint(s) {
            require(resources.root.is_none())?;
        }
        w3_bots::check_turn(db, s, &bot)?;
        if cli_interop::has_active_cli_lease(db, &s.session_id, &bot.bot_id)? {
            return Err(Error::Rpc(ErrorCode::Conflict));
        }
        let identity = handoff::context(db, s, &bot)?;
        let mut chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
        let demo = catalog::demo_slots(db)?;
        let ts = now()?;
        let demo_command = demo_command(&text);
        let mut explicit_route = None;
        let mut has_live = providers.live_chain(&chain);
        if !has_live
            && only_demo(&chain, &demo)
            && !demo_command
            && let (Some(id), Some(mid)) = (&b, &m)
            && let Some(route) = providers.route(id)
            && route.matches_model(mid)
        {
            providers.valid_now_for_turn(id, false)?;
            explicit_route = Some(ExplicitRoute {
                chain: chain.chain_id.clone(),
                rev: chain.updated_at_ms,
                backend: id.clone(),
                model: mid.clone(),
            });
            chain.slots.insert(
                0,
                FallbackSlot {
                    backend_id: id.clone(),
                    model_id: mid.clone(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                },
            );
            has_live = true;
        }
        let has_non_demo = !only_demo(&chain, &demo);
        let online = !demo_command && (has_live || has_non_demo);
        let local_demo = demo_command && has_live;
        if local_demo {
            chain.slots = demo.clone();
        }
        let mut fallback_pruned = false;
        let mut index = 0;
        chain.slots.retain_mut(|slot| {
            // An expired cooldown must not survive into the next readiness check.
            if matches!(slot.health,FallbackSlotHealth::CoolingDown{until_ms} if until_ms<=ts) {
                slot.health = FallbackSlotHealth::Ready;
            }
            let keep = matches!(slot.health, FallbackSlotHealth::Ready)
                && providers.selectable(slot, online, &demo);
            fallback_pruned |= online && index == 1 && !keep;
            index += 1;
            keep
        });
        if fallback_pruned {
            super::super::audit::append(
                db,
                AuditEventCategory::RecoveryDecision,
                NeedsYouSeverity::Info,
                Some(&s.session_id),
                "Fallback skipped",
                "Slot 2 is unavailable or cooling down",
                "skipped",
            )?;
        }
        let key = format!("{}/{}", s.session_id, bot.bot_id);
        // A deliberate local demo neither bills nor consumes a pending live model selection.
        let mut chosen = None;
        let (b, m) = if local_demo {
            (None, None)
        } else if let Some(choice) = Choice::find(db, &key)? {
            Choice::remove(db, &key)?;
            if b.is_none() && m.is_none() {
                if choice.rev.is_some() {
                    require(choice.rev == Some(chain.updated_at_ms))?;
                    chosen = Some(choice.effort);
                }
                (Some(choice.backend), Some(choice.model))
            } else {
                if b.as_ref() == Some(&choice.backend)
                    && m.as_deref() == Some(choice.model.as_str())
                    && choice.rev == Some(chain.updated_at_ms)
                {
                    chosen = Some(choice.effort);
                }
                (b, m)
            }
        } else {
            (b, m)
        };
        let index = chain
            .slots
            .iter()
            .position(|x| {
                b.as_ref().is_none_or(|b| *b == x.backend_id)
                    && m.as_ref().is_none_or(|m| *m == x.model_id)
            })
            .ok_or(Error::Exhausted)?;
        let mut primary = chain.slots.remove(index);
        if let Some(effort) = chosen {
            primary.effort = effort;
        }
        if online {
            providers
                .route(&primary.backend_id)
                .ok_or(Error::Denied)?
                .effort_for_model(&primary.model_id, primary.effort.as_deref())?;
        }
        resources.check(providers, &primary.backend_id)?;
        let turn_id = TurnId::new(fresh());
        let history = context::admit_at(
            db,
            s,
            &bot,
            &primary,
            &text,
            (&turn_id, user_seq.unwrap_or(s.last_seq)),
            &resources.items,
        )?;
        chain.slots.insert(0, primary.clone());
        let slots = chain
            .slots
            .iter()
            .map(|x| {
                Ok(core::FallbackSlot {
                    backend_id: parse(x.backend_id.as_str())?,
                    model_id: x.model_id.clone(),
                    pool_id: core::PoolId::new(
                        providers
                            .route(&x.backend_id)
                            .map_or_else(|| x.backend_id.to_string(), |r| r.pool.clone()),
                    ),
                    effort: x.effort.clone(),
                    permission_profile: x.permission_profile.clone(),
                    context_window_tokens: context::window(db, &x.backend_id, &x.model_id)?,
                    allowed_data_egress: if online {
                        core::DataEgressScope::Unrestricted
                    } else {
                        core::DataEgressScope::LocalOnly
                    },
                    capabilities: if providers.vision(&x.backend_id)? {
                        core::CapabilityMask::STREAMING
                            .union(core::CapabilityMask::MULTIMODAL_VISION)
                    } else {
                        core::CapabilityMask::STREAMING
                    },
                })
            })
            .collect::<Result<_>>()?;
        let chain = core::FallbackChain::new(
            parse(chain.chain_id.as_str())?,
            core::Revision::initial(),
            slots,
            core::SwitchoverPolicy::default(),
        );
        let is_native = providers
            .route(&primary.backend_id)
            .is_some_and(|r| r.native().is_some());
        let state = core::SwitchoverState::new(
            parse(s.session_id.as_str())?,
            parse(bot.bot_id.as_str())?,
            parse(turn_id.as_str())?,
            core::ExecutionEpoch::initial(),
            chain,
            if is_native {
                core::ExecutionMode::Opaque
            } else {
                core::ExecutionMode::HostMediated
            },
        );
        let summary = TurnSummary {
            turn_id: turn_id.clone(),
            bot_id: bot.bot_id,
            attempt_epoch: safe(state.epoch().get())?,
            backend_id: primary.backend_id,
            model_id: primary.model_id,
            state: TurnState::Streaming,
            started_at_ms: ts,
            finished_at_ms: None,
        };
        let active = Active {
            sent_effort: None,
            online,
            turn_id,
            session_id: s.session_id.clone(),
            summary,
        };
        let mut lane = Self::new(state, active, text, identity, resources, fresh());
        lane.explicit_route = explicit_route;
        lane.rationale = rationale;
        lane.due += TICK;
        if online {
            lane.check_initial_prompt(db, s, history, !is_native)?;
            require(Active::all(db)?.len() < 64)?;
            w3_bots::check_halt_capacity(db, s, 1)?;
            lane.active.save(db)?;
            live::journal::begin(db, &lane, s)?;
            return Ok(lane);
        }
        let effects = lane.step(Input::Start);
        lane.open(db, effects)?;
        Ok(lane)
    }

    fn check_initial_prompt(
        &self,
        db: &Connection,
        s: &SessionSummary,
        history: String,
        is_direct: bool,
    ) -> Result<()> {
        let redactor = core::SecretRedactor::new();
        let bytes = if is_direct {
            self.resources
                .host
                .as_ref()
                .ok_or(Error::Denied)?
                .running()?;
            let bot = Bot::get(db, &self.active.summary.bot_id)?;
            let assembled = context::assemble::assemble(
                db,
                context::assemble::AssembleInput {
                    extras: None,
                    session: s,
                    bot: &bot,
                    backend_id: &self.active.summary.backend_id,
                    model_id: &self.active.summary.model_id,
                    api: hex_agent::Api::OpenAiChat,
                    endpoint: None,
                    tools: &[],
                    workspace_instructions: self.resources.workspace_instructions.as_deref(),
                    current_user_input: &self.text,
                    through_seq: s.last_seq.get(),
                    observed_at_ms: 0,
                    git_dirty_summary: None,
                    quota_warning: None,
                    citations: Vec::new(),
                    media_tokens: 0,
                    diff_annotations_tail: self.resources.diff_annotations_l3.as_deref(),
                    intent: context::assemble::resolve_turn_intent(
                        0,
                        self.draft.is_some() || self.utility.is_some(),
                        self.resources
                            .diff_annotations_l3
                            .as_deref()
                            .is_some_and(|d| !d.is_empty()),
                    ),
                },
            )?;
            assembled
                .structured
                .validate(&redactor)
                .map_err(|e| match e {
                    hex_agent::AgentError::Budget | hex_agent::AgentError::TooLarge => {
                        Error::Rpc(ErrorCode::ContextOverflow)
                    }
                    _ => Error::Denied,
                })?;
            context::assemble::structured_rendered_len(&assembled.structured)
        } else {
            let prompt = self.prompt(
                s.last_seq.get(),
                history,
                handoff::instruction(
                    db,
                    s,
                    &Bot::get(db, &self.active.summary.bot_id)?,
                    Some((
                        &self.active.summary.backend_id,
                        &self.active.summary.model_id,
                    )),
                )?,
            );
            self.rendered_len(&prompt, &redactor)?
        };
        context::check_rendered(
            db,
            &s.session_id,
            &self.active.summary,
            bytes,
            !self.resources.items.is_empty(),
            None,
        )
    }

    pub(super) fn rendered_len(
        &self,
        prompt: &core::HandoffCapsule,
        redactor: &core::SecretRedactor,
    ) -> Result<usize> {
        self.resources
            .host
            .as_ref()
            .ok_or(Error::Denied)?
            .running()?;
        hex_agent::render(prompt, redactor)
            .map(|rendered| rendered.len())
            .map_err(|e| match e {
                hex_agent::AgentError::Budget => Error::Rpc(ErrorCode::ContextOverflow),
                _ => Error::Denied,
            })
    }

    pub(super) fn prompt(
        &self,
        through: u64,
        timeline_digest: String,
        instruction: &str,
    ) -> core::HandoffCapsule {
        let state = &self.state;
        let mut constraints = Vec::new();
        if !instruction.is_empty() {
            constraints.push(instruction.into());
        }
        if let Some(ws_instr) = &self.resources.workspace_instructions
            && !ws_instr.is_empty()
        {
            constraints.push(ws_instr.clone());
        }
        core::HandoffCapsule::build(core::HandoffCapsuleInput {
            capsule_id: core::CapsuleId::from_uuid(live::uid()),
            session_id: state.session_id(),
            bot_id: state.bot_id(),
            turn_id: state.turn_id(),
            source_epoch: state.epoch(),
            group_id: None,
            high_watermark: core::Seq::new(through),
            policy_revision: core::Revision::initial(),
            goal: self.text.clone(),
            constraints,
            reply_slot: "assistant".into(),
            workspace_snapshot: core::WorkspaceSnapshot {
                scope: core::WorkspaceScope::Unbound,
                git_branch: None,
                git_head: None,
                dirty_files: vec![],
            },
            decisions: vec![],
            completed_tool_receipts: vec![],
            pending_effects: vec![],
            timeline_digest,
            identity_header: self.identity.clone(),
            payload_bytes: vec![],
        })
    }

    pub(super) fn new(
        state: core::SwitchoverState,
        active: Active,
        text: String,
        identity: core::CapsuleIdentityHeader,
        resources: std::sync::Arc<input::Resources>,
        attempt: String,
    ) -> Self {
        let start = Instant::now();
        Self {
            explicit_route: None,
            steps: Default::default(),
            halted: false,
            group: Default::default(),
            next: None,
            resources,
            rationale: None,
            power: None,
            manual_effort: None,
            reasoning: None,
            utility: None,
            draft: None,
            online: active.online,
            sent: None,
            attempt,
            state,
            active,
            text,
            due: start,
            start,
            meter: core::SpeedMeter::new(LogicalTime::new(0)),
            receipt: None,
            tool_progress: Default::default(),
            identity,
            fault: false,
            pending: None,
        }
    }
}

#[test]
fn explicit_route_never_falls_back_to_replaced_chain() -> Result<()> {
    let demo = FallbackSlot {
        backend_id: BackendId::new(fresh()),
        model_id: "demo-offline".into(),
        effort: None,
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    let mut chain = FallbackChain {
        chain_id: FallbackChainId::new(fresh()),
        name: "demo".into(),
        shared: true,
        slots: vec![demo.clone()],
        updated_at_ms: safe(1)?,
    };
    let target = BackendId::new(fresh());
    let route = ExplicitRoute {
        chain: chain.chain_id.clone(),
        rev: chain.updated_at_ms,
        backend: target.clone(),
        model: "neon".into(),
    };
    let check = |c: &FallbackChain, b: &BackendId, m: &str| {
        route.matches(c, std::slice::from_ref(&demo), b, m)
    };
    assert!(check(&chain, &target, "neon"));
    assert!(!check(&chain, &demo.backend_id, "neon"));
    assert!(!check(&chain, &target, "other"));
    chain.updated_at_ms = safe(2)?;
    assert!(!check(&chain, &target, "neon"));
    chain.updated_at_ms = route.rev;
    chain.chain_id = FallbackChainId::new(fresh());
    assert!(!check(&chain, &target, "neon"));
    chain.chain_id = route.chain.clone();
    chain.slots.push(FallbackSlot {
        backend_id: target.clone(),
        model_id: "neon".into(),
        ..demo.clone()
    });
    assert!(!check(&chain, &target, "neon"));
    Ok(())
}
