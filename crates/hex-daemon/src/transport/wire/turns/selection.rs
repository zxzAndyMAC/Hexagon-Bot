use super::*;

#[derive(Serialize, Deserialize)]
struct ModelChoiceSnapshot {
    id: String,
    selection: ResolvedModelSelection,
    handoff: Option<Box<HandoffCapsule>>,
}
record!(ModelChoiceSnapshot, String, id);
fn key(session: &SessionId, bot: &BotId) -> String {
    format!("{session}/{bot}")
}
fn checked(db: &Connection, session: Option<&SessionId>, bot: &BotId) -> Result<FallbackChain> {
    if let Some(id) = session {
        let s = SessionSummary::get(db, id)?;
        workspace::check(db, &s)?;
        if let Some(scope) = s.workspace.scope_id() {
            admission::check_bind(db, scope)?;
        }
        require(handoff::route(db, &s.target, std::slice::from_ref(bot))?.contains(bot))?;
    }
    let b = Bot::get(db, bot)?;
    FallbackChain::get(db, &b.fallback_chain_id)
}
pub(in crate::transport::wire) fn descriptor(id: String) -> ModelDescriptor {
    ModelDescriptor {
        id,
        display_name: None,
        context_window: None,
        max_output_tokens: None,
        supports_tools: false,
        supports_vision: false,
        effort_spec: EffortSpec::Unknown,
    }
}
pub(in crate::transport::wire) fn options(
    k: &Kernel,
    session: Option<SessionId>,
    bot: BotId,
) -> Result<R> {
    let list = k.backends(false)?;
    let providers = k.providers.clone();
    k.store.db.call(move |db| {
        let chain = checked(db, session.as_ref(), &bot)?;
        let demo = catalog::demo_slots(db)?;
        let online = providers.live_chain(&chain);
        let mut options = Vec::new();
        for slot in &chain.slots {
            let backend = list.iter().find(|b| b.backend_id == slot.backend_id);
            let available = slot.health == FallbackSlotHealth::Ready
                && providers.selectable(slot, online, &demo)
                && backend.is_some()
                && (!online
                    || providers
                        .valid_now_for_turn(&slot.backend_id, false)
                        .is_ok());
            let model = backend
                .and_then(|b| b.model_descriptors.iter().find(|m| m.id == slot.model_id))
                .cloned()
                .unwrap_or_else(|| descriptor(slot.model_id.clone()));
            options.push(AgentOptionEntry {
                backend_id: slot.backend_id.clone(),
                display_name: backend
                    .map_or_else(|| "Unavailable".into(), |b| b.display_name.clone()),
                brand_key: backend.and_then(|b| b.brand_key.clone()),
                product_icon_key: backend.and_then(|b| b.product_icon_key.clone()),
                kind: backend.map_or(BackendKind::DirectLlm, |b| b.kind),
                selectable: available,
                unavailable_reason: (!available).then(|| "BackendUnavailable".into()),
                models: vec![model],
                capability_rev: chain.updated_at_ms,
            });
        }
        let active_selection = session
            .as_ref()
            .map(|id| ModelChoiceSnapshot::find(db, &key(id, &bot)))
            .transpose()?
            .flatten()
            .map(|r| r.selection)
            .filter(|r| r.rev == chain.updated_at_ms);
        Ok(R::AgentOptions {
            options: BotAgentOptionsSnapshot {
                bot_id: bot,
                session_id: session,
                chain_rev: chain.updated_at_ms,
                options,
                active_selection,
            },
        })
    })
}
pub(super) fn validate(db: &Connection, c: &C, providers: &Providers) -> Result<()> {
    let C::SelectTurnModel {
        session_id,
        bot_id,
        backend_id,
        model_id,
        expected_rev,
        effort,
        ..
    } = c
    else {
        return Err(Error::Invalid);
    };
    let chain = checked(db, Some(session_id), bot_id)?;
    require(chain.updated_at_ms == *expected_rev)?;
    let demo = catalog::demo_slots(db)?;
    let online = providers.live_chain(&chain);
    let slot = chain
        .slots
        .iter()
        .find(|x| x.backend_id == *backend_id && x.model_id == *model_id)
        .ok_or(Error::Denied)?;
    if slot.health != FallbackSlotHealth::Ready || !providers.selectable(slot, online, &demo) {
        return Err(Error::Denied);
    }
    if online {
        providers.valid_now_for_turn(backend_id, false)?;
    }
    if let Some(route) = providers.route(backend_id) {
        route.effort_for_model(model_id, effort.as_deref())?;
    } else {
        resolve(&EffortSpec::Unknown, effort.as_deref())?;
    }
    Ok(())
}
pub(super) fn publish(
    db: &Connection,
    session: &SessionId,
    bot: &BotId,
    handoff: Option<Box<HandoffCapsule>>,
    policy: MidTurnSwitchPolicy,
) -> Result<A> {
    let id = key(session, bot);
    let chain = FallbackChain::get(db, &Bot::get(db, bot)?.fallback_chain_id)?;
    let saved = chain.slots.first().ok_or(Error::Invalid)?;
    let running = Active::all(db)?
        .into_iter()
        .find(|a| a.session_id == *session && a.summary.bot_id == *bot);
    let active = running.as_ref().map(|a| &a.summary);
    let choice = Choice::find(db, &id)?;
    let selection = ResolvedModelSelection {
        session_id: session.clone(),
        bot_id: bot.clone(),
        rev: chain.updated_at_ms,
        saved_backend_id: saved.backend_id.clone(),
        saved_model_id: saved.model_id.clone(),
        saved_effort: saved.effort.clone(),
        next_turn_backend_id: choice
            .as_ref()
            .map_or_else(|| saved.backend_id.clone(), |c| c.backend.clone()),
        next_turn_model_id: choice
            .as_ref()
            .map_or_else(|| saved.model_id.clone(), |c| c.model.clone()),
        next_turn_effort: choice.map_or_else(|| saved.effort.clone(), |c| c.effort),
        active_backend_id: active.as_ref().map(|t| t.backend_id.clone()),
        active_model_id: active.map(|t| t.model_id.clone()),
        active_effort: running.and_then(|a| a.sent_effort),
        applied_policy: policy,
        resolved_at_ms: now()?,
    };
    ModelChoiceSnapshot {
        id,
        selection: selection.clone(),
        handoff: handoff.clone(),
    }
    .save(db)?;
    Ok(A::TurnModelSelected {
        resolution: Box::new(selection),
        handoff,
    })
}
pub(super) fn refresh(db: &Connection, a: &Active) -> Result<()> {
    if let Some(old) = ModelChoiceSnapshot::find(db, &key(&a.session_id, &a.summary.bot_id))? {
        let handoff = old.handoff.filter(|h| {
            h.to_backend_id == a.summary.backend_id
                && h.to_model_id == a.summary.model_id
                && old.selection.active_backend_id.is_some()
        });
        publish(
            db,
            &a.session_id,
            &a.summary.bot_id,
            handoff,
            old.selection.applied_policy,
        )?;
    } else if a.sent_effort.is_some() {
        publish(
            db,
            &a.session_id,
            &a.summary.bot_id,
            None,
            MidTurnSwitchPolicy::NextTurnOnly,
        )?;
    }
    Ok(())
}
pub(super) fn revalidate_efforts(
    db: &Connection,
    routes: &[std::sync::Arc<providers::Route>],
) -> Result<()> {
    for c in Choice::all(db)? {
        if c.effort.is_some()
            && routes.iter().any(|r| {
                r.id == c.backend && r.effort_for_model(&c.model, c.effort.as_deref()).is_err()
            })
        {
            Choice::remove(db, &c.id)?;
            if ModelChoiceSnapshot::find(db, &c.id)?.is_some() {
                ModelChoiceSnapshot::remove(db, &c.id)?;
            }
        }
    }
    Ok(())
}
pub(super) fn revoke(db: &Connection, backend: &BackendId) -> Result<()> {
    for c in Choice::all(db)? {
        if c.backend == *backend {
            Choice::remove(db, &c.id)?;
        }
    }
    for row in ModelChoiceSnapshot::all(db)? {
        let v = row.selection;
        if v.next_turn_backend_id == *backend || v.active_backend_id.as_ref() == Some(backend) {
            ModelChoiceSnapshot::remove(db, &row.id)?;
        }
    }
    Ok(())
}
pub(super) fn prune(db: &Connection) -> Result<()> {
    for row in ModelChoiceSnapshot::all(db)? {
        let v = row.selection;
        if let Some(bot) = Bot::find(db, &v.bot_id)?
            && let Some(chain) = FallbackChain::find(db, &bot.fallback_chain_id)?
            && chain.updated_at_ms == v.rev
            && let Some(session) = SessionSummary::find(db, &v.session_id)?
            && handoff::route(db, &session.target, std::slice::from_ref(&bot.bot_id))
                .is_ok_and(|ids| ids.contains(&bot.bot_id))
        {
            continue;
        }
        ModelChoiceSnapshot::remove(db, &row.id)?;
    }
    Ok(())
}
pub(in crate::transport::wire) fn snapshot(
    db: &Connection,
    session: &SessionId,
) -> Result<Vec<StreamPayload>> {
    let s = SessionSummary::get(db, session)?;
    workspace::check(db, &s)?;
    Ok(ModelChoiceSnapshot::all(db)?
        .into_iter()
        .filter(|v| v.selection.session_id == *session)
        .map(|v| StreamPayload::ModelSelectionResolved {
            selection: Box::new(v.selection),
            handoff: v.handoff,
        })
        .collect())
}
pub(super) fn ack(db: &Connection, session: &SessionId, bot: &BotId) -> Result<A> {
    let row = ModelChoiceSnapshot::get(db, &key(session, bot))?;
    Ok(A::TurnModelSelected {
        resolution: Box::new(row.selection),
        handoff: row.handoff,
    })
}

use hex_agent::{Api, ConfirmedEffort, Effort, EffortLevel as Level, EffortSupport};
pub(super) const LEVELS: [(core::EffortLevel, Level); 6] = [
    (core::EffortLevel::Minimal, Level::Minimal),
    (core::EffortLevel::Low, Level::Low),
    (core::EffortLevel::Medium, Level::Medium),
    (core::EffortLevel::High, Level::High),
    (core::EffortLevel::XHigh, Level::XHigh),
    (core::EffortLevel::Max, Level::Max),
];
pub(in crate::transport::wire) fn spec(proof: &ConfirmedEffort) -> EffortSpec {
    match (&proof.support, proof.api) {
        (EffortSupport::Levels(levels), Api::OpenAiChat | Api::OpenAiResponses) => {
            return self::levels(levels);
        }
        (
            EffortSupport::Thinking {
                min_budget,
                max_budget,
                max_output,
            },
            Api::AnthropicMessages,
        ) if *max_output >= 2048 => {
            let min = (*min_budget).max(1);
            let max = (*max_budget).min(2047);
            if min <= max {
                return EffortSpec::Budget { min, max, step: 1 };
            }
        }
        _ => {}
    }
    EffortSpec::Unknown
}
pub(super) fn levels(levels: &[Level]) -> EffortSpec {
    let values: Vec<_> = LEVELS
        .iter()
        .filter(|(_, l)| levels.contains(l))
        .map(|(c, _)| c.to_string())
        .collect();
    if values.is_empty() {
        EffortSpec::Unknown
    } else {
        EffortSpec::Levels {
            values,
            default_value: None,
        }
    }
}
pub(super) fn resolve(spec: &EffortSpec, raw: Option<&str>) -> Result<Option<Effort>> {
    use hex_core::{EffortCapability as Cap, EffortSelection as Pick, ResolvedEffort};
    let cap = match spec {
        EffortSpec::Levels { values, .. } => Cap::Levels {
            allowed: values
                .iter()
                .filter_map(|v| core::EffortLevel::parse_wire(v))
                .collect(),
            default: None,
        },
        EffortSpec::Budget { min, max, step } => Cap::Budget {
            min_tokens: *min,
            max_tokens: *max,
            step_tokens: *step,
            default_tokens: None,
        },
        _ => Cap::Unknown,
    };
    let pick = match raw {
        None => Pick::ModelDefault,
        Some(v) if matches!(cap, Cap::Budget { .. }) => {
            Pick::BudgetTokens(v.parse().map_err(|_| Error::Invalid)?)
        }
        Some(v) => Pick::Level(core::EffortLevel::parse_wire(v).ok_or(Error::Invalid)?),
    };
    Ok(
        match core::EffortPolicy::validate_selection(&cap, &pick).map_err(|_| Error::Invalid)? {
            ResolvedEffort::UseModelDefault => None,
            ResolvedEffort::BudgetTokens(n) => Some(Effort::Budget(n)),
            ResolvedEffort::Level(l) => Some(Effort::Level(
                LEVELS
                    .into_iter()
                    .find(|(c, _)| *c == l)
                    .ok_or(Error::Invalid)?
                    .1,
            )),
        },
    )
}
pub(super) fn confirmation(api: Api, model: &str, spec: &EffortSpec) -> Result<ConfirmedEffort> {
    let support = match spec {
        EffortSpec::Levels { values, .. } => EffortSupport::Levels(
            LEVELS
                .into_iter()
                .filter(|(c, _)| values.iter().any(|v| v == c.as_str()))
                .map(|(_, l)| l)
                .collect(),
        ),
        EffortSpec::Budget { min, max, .. } => EffortSupport::Thinking {
            min_budget: *min,
            max_budget: *max,
            max_output: 2048,
        },
        _ => return Err(Error::Invalid),
    };
    Ok(ConfirmedEffort {
        api,
        model: model.into(),
        support,
    })
}

pub(in crate::transport::wire) fn next_choice(
    db: &Connection,
    session: &SessionId,
    bot: &BotId,
) -> Result<Option<(BackendId, String)>> {
    Ok(Choice::find(db, &key(session, bot))?.map(|c| (c.backend, c.model)))
}
