//! Draft generation and utility jobs use the same bounded transport.
use super::*;
pub(in crate::transport::wire) fn generate(
    rt: Runtime,
    id: DraftId,
    slot: FallbackSlot,
    attempt: Uuid,
    token: TurnCancel,
    goal: String,
    kind: ComposeDraftKind,
) -> Result<Box<GeneratedDraft>> {
    let draft_kind = if kind == ComposeDraftKind::Bot {
        DraftKind::Bot
    } else {
        DraftKind::Group
    };
    if let Some(route) = rt.providers.route(&slot.backend_id)
        && route.native().is_some()
    {
        return utility::generate_native_draft(
            &rt.providers,
            &route,
            &id,
            draft_kind,
            &goal,
            Duration::from_secs(45),
            &token,
        );
    }
    let mut host = background_host(rt, id, slot, attempt, token, goal)?;
    let mut runtime = agent::TurnRuntime::new(host.lane.state.clone());
    runtime
        .control(&mut host, Input::Start)
        .map_err(|_| Error::Denied)?;
    let kind = draft_kind;
    let prompt = host.prompt(Some(kind))?;
    let Prepared { spec, attr, .. } = host.prepare(&runtime, prompt)?;
    let r = host
        .rt
        .providers
        .route(&host.lane.active.summary.backend_id)
        .ok_or(Error::Denied)?;
    require(r.composer)?;
    let backend = DraftBackend::Direct {
        api: r.api,
        model: r.model.clone(),
        max_tokens: host.max_tokens()?,
    };
    let expected = r.draft_source()?;
    let fence = spec.fence.clone();
    let token = host.token.clone();
    let request = DraftRequest {
        spec,
        kind,
        backend,
        attribution: attr,
    };
    let mut observed = Observation::default();
    let result = compose_blocking(runtime, &mut host, request, token, &mut observed);
    host.refund_unsent(false, &observed)?;
    let result = match result {
        Ok(DraftOutcome::Ready(generated))
            if generated.source == expected
                && generated.kind == kind
                && generated.request_id == fence.request
                && generated.backend_id == fence.backend_id
                && generated.requested_model.as_ref()
                    == Some(&host.lane.active.summary.model_id) =>
        {
            Ok(generated)
        }
        Ok(DraftOutcome::Stopped(_)) => Err(Error::Stopped),
        _ => Err(Error::Denied),
    };
    if r.local_service() {
        r.observed(result.is_ok());
        host.rt.changes.notify();
    }
    result
}

pub(super) fn background_host(
    rt: Runtime,
    id: DraftId,
    slot: FallbackSlot,
    attempt: Uuid,
    token: TurnCancel,
    goal: String,
) -> Result<Host> {
    let target = slot.clone();
    let window = rt
        .store
        .db
        .call(move |db| context::window(db, &target.backend_id, &target.model_id))?;
    let bot_id = parse(id.as_str())?;
    let state = core::SwitchoverState::new(
        parse(id.as_str())?,
        bot_id,
        parse(id.as_str())?,
        core::ExecutionEpoch::initial(),
        core::FallbackChain::new(
            parse(id.as_str())?,
            core::Revision::initial(),
            vec![core::FallbackSlot {
                backend_id: parse(slot.backend_id.as_str())?,
                model_id: slot.model_id.clone(),
                pool_id: core::PoolId::new(
                    &rt.providers
                        .route(&slot.backend_id)
                        .ok_or(Error::Denied)?
                        .pool,
                ),
                effort: None,
                permission_profile: None,
                context_window_tokens: window,
                allowed_data_egress: core::DataEgressScope::Unrestricted,
                capabilities: core::CapabilityMask::STREAMING,
            }],
            Default::default(),
        ),
        agent::Mode::HostMediated,
    );
    let turn_id = TurnId::new(id.as_str());
    let active = Active {
        sent_effort: None,
        online: true,
        turn_id: turn_id.clone(),
        session_id: SessionId::new(id.as_str()),
        summary: TurnSummary {
            turn_id,
            bot_id: BotId::new(id.as_str()),
            attempt_epoch: safe(state.epoch().get())?,
            backend_id: slot.backend_id,
            model_id: slot.model_id,
            state: TurnState::Streaming,
            started_at_ms: now()?,
            finished_at_ms: None,
        },
    };
    let identity = core::CapsuleIdentityHeader {
        bot_id,
        soul_rev: core::SoulRev::initial(),
        soul_markdown: String::new(),
        memory_snippets: vec![],
    };
    let mut lane = Lane::new(
        state,
        active,
        goal,
        identity,
        Default::default(),
        attempt.to_string(),
    );
    lane.draft = Some(id);
    Ok(Host::new(
        rt,
        lane,
        Control {
            token: std::sync::Arc::new(std::sync::Mutex::new(token)),
            ..Default::default()
        },
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ))
}
