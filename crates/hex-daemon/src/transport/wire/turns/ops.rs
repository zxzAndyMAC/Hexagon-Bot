//! Turn-scheduler wiring for `EditAndRegenerate` and `RetryLastTurn`, reusing the exact
//! `preflight`, `PrivacyShield`, `Resources`, and `Lane::start_at` execution pipeline.
use super::*;
use std::sync::Arc;

pub(in crate::transport::wire) fn submit_edit_and_regenerate(
    k: &Kernel,
    s: &Session,
    c: C,
    digest: String,
) -> Result<A> {
    k.gate.application(s)?;
    k.principal(s)?;
    let C::EditAndRegenerate {
        session_id,
        target_user_seq,
        new_text,
        reply_target,
        mentions,
        attachment_tokens,
        ..
    } = &c
    else {
        return Err(Error::Invalid);
    };
    let admission = if start::demo_command(new_text) {
        None
    } else {
        let sid = session_id.clone();
        let target_seq = *target_user_seq;
        let providers = k.providers.clone();
        let reply = reply_target.clone();
        let mentions = mentions.clone();
        let has_tokens = !attachment_tokens.is_empty();
        k.store.db.call(move |db| {
            let (source, _) = session_ops::fork::validate_edit_source(db, &sid, target_seq)?;
            start::preflight(
                db,
                &source,
                &providers,
                &mentions,
                reply.as_ref(),
                has_tokens,
            )
        })?
    };
    let result = submit_edit_inner(k, s, c, digest, admission.clone());
    if result.is_err()
        && let Some(id) = admission
    {
        k.store.db.call(move |db| start::release(db, &id))?;
    }
    result
}

fn submit_edit_inner(
    k: &Kernel,
    s: &Session,
    mut c: C,
    digest: String,
    admission: Option<String>,
) -> Result<A> {
    let C::EditAndRegenerate {
        session_id,
        new_text,
        reply_target,
        mentions,
        attachment_tokens,
        ..
    } = &mut c
    else {
        return Err(Error::Invalid);
    };
    let mut resources = input::Resources::default();
    resources.host = Some(k.turn_host.clone());
    let mut redeemed_attachments = Vec::new();
    resources.redeem(
        k,
        s,
        session_id,
        &mut redeemed_attachments,
        std::mem::take(attachment_tokens),
    )?;
    context::refresh_mcp(k, s, session_id)?;
    resources.workspace_instructions = context::refresh_instructions(k, s, session_id)?;
    let synthetic = C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: new_text.clone(),
        attachments: Vec::new(),
        mentions: mentions.clone(),
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: Vec::new(),
        reply_target: reply_target.clone(),
        diff_annotations: Vec::new(),
    };
    let advice = context::routing::prepare(k, &synthetic)?;
    let (scope, bots) = w3_bots::check_host(
        k,
        s,
        session_id,
        mentions,
        reply_target.clone(),
        advice.clone(),
    )?;
    k.resources.track_managed_proc_session(session_id.clone());
    if let Some(scope) = &scope {
        if k.providers.all().iter().any(|r| r.native().is_some()) {
            resources.root = Some(input::Root::load(k, s, session_id, scope)?);
        } else if !k.providers.all().is_empty() {
            resources.root = input::Root::load(k, s, session_id, scope).ok();
        }
    }
    k.turns.submit(
        c,
        Some(Box::new(input::InputData {
            admission,
            advice,
            bots,
            scope,
            resources: Arc::new(resources),
            redeemed_attachments,
            digest: Some(digest),
        })),
    )
}

pub(super) fn dispatch_edit_and_regenerate(
    db: &Connection,
    lanes: &mut Lanes,
    c: C,
    providers: &Providers,
    data: input::InputData,
) -> Result<A> {
    let C::EditAndRegenerate {
        command_id,
        session_id,
        target_user_seq,
        new_text,
        reply_target,
        mentions,
        attachment_tokens: _,
    } = c
    else {
        return Err(Error::Invalid);
    };
    let digest = data.digest.ok_or(Error::Invalid)?;
    if let Some(cached) = session_ops::fork::lookup_fork_idempotency(db, &command_id, &digest)? {
        if let Some(id) = &data.admission {
            start::release(db, id)?;
        }
        return Ok(cached);
    }
    valid(!new_text.trim().is_empty() && new_text.len() <= 16_384)?;
    let (source, branched_before_seq) =
        session_ops::fork::validate_edit_source(db, &session_id, target_user_seq)?;
    require(lanes.len() < 64)?;
    let mut branch = session_ops::fork::fork_in_tx(db, &session_id, branched_before_seq, None)?;
    context::copy_temp_meters(db, &session_id, &branch.session_id)?;
    let context::routing::Route { bots, rationale } = context::routing::route_with_source(
        db,
        &source,
        &branch,
        &mentions,
        reply_target.as_ref(),
        data.advice.as_ref(),
    )?;
    require(branch.workspace.scope_id() == data.scope.as_ref() && bots.len() == data.bots.len())?;
    if let Some(root) = &data.resources.root {
        root.check(db, data.scope.as_ref().ok_or(Error::Denied)?)?;
    }
    valid(!bots.is_empty() && lanes.len() + bots.len() <= 64)?;
    if let Some(id) = &data.admission {
        start::release(db, id)?;
    }
    branch.is_running = true;
    let user_entry_seq = sessions::append(
        db,
        &mut branch,
        TimelineEntryKind::UserMessage {
            steered_turn_id: None,
            text: new_text.clone(),
            attachments: data.redeemed_attachments,
            mentions,
            reply_to: None,
        },
    )?;
    let mut dispatched_turn_ids = Vec::with_capacity(bots.len());
    for (i, bot_id) in bots.iter().enumerate() {
        let bot = Bot::get(db, bot_id)?;
        require(bot == data.bots[i])?;
        let mut lane = Lane::start(
            db,
            &branch,
            bot,
            new_text.clone(),
            (None, None),
            (data.resources.clone(), rationale.clone()),
            providers,
        )?;
        lane.fault = i == 0 && new_text.trim() == "/demo 429";
        let id = lane.active.turn_id.clone();
        lanes.insert(id.clone(), lane);
        dispatched_turn_ids.push(id);
    }
    let mut branch_session = SessionSummary::get(db, &branch.session_id)?;
    sessions::project_labels(db, std::slice::from_mut(&mut branch_session))?;
    let ack = A::SessionEditedAndRegenerated {
        branch_session,
        source_session_id: session_id.clone(),
        branched_before_seq,
        user_entry_seq,
        dispatched_turn_ids,
    };
    session_ops::fork::save_fork_idempotency(db, &command_id, &session_id, &digest, &ack)?;
    Ok(ack)
}

pub(in crate::transport::wire) fn submit_retry_last_turn(
    k: &Kernel,
    s: &Session,
    command_id: CommandId,
    session_id: SessionId,
    digest: String,
) -> Result<A> {
    k.gate.application(s)?;
    k.principal(s)?;
    let sid = session_id.clone();
    let providers = k.providers.clone();
    let (plan, bots, admission) = k.store.db.call(move |db| {
        let plan = session_ops::retry::plan_retry(db, &sid)?;
        let bots = plan
            .retry_bots
            .iter()
            .map(|id| Bot::get(db, id))
            .collect::<Result<Vec<_>>>()?;
        let admission = if start::demo_command(&plan.text) {
            None
        } else {
            start::preflight_bots(
                db,
                &plan.session,
                &providers,
                &plan.retry_bots,
                !plan.attachments.is_empty(),
            )?
        };
        Ok((plan, bots, admission))
    })?;
    let result = submit_retry_ctx(
        k,
        s,
        RetrySubmit {
            command_id,
            session_id,
            digest,
            plan,
            bots,
            admission: admission.clone(),
        },
    );
    if result.is_err()
        && let Some(id) = admission
    {
        k.store.db.call(move |db| start::release(db, &id))?;
    }
    result
}

struct RetrySubmit {
    command_id: CommandId,
    session_id: SessionId,
    digest: String,
    plan: session_ops::retry::RetryPlan,
    bots: Vec<Bot>,
    admission: Option<String>,
}

fn submit_retry_ctx(k: &Kernel, s: &Session, ctx: RetrySubmit) -> Result<A> {
    let mut resources = input::Resources::default();
    resources.host = Some(k.turn_host.clone());
    let ws_shield = if ctx.plan.attachments.is_empty() {
        hex_core::PrivacyShield::absent()
    } else {
        workspace_policy::shield_for_session(k, s, &ctx.session_id)?
    };
    let mut total = 0;
    let mut text = 0;
    for att in &ctx.plan.attachments {
        if let MessageAttachment::StagedAsset {
            attachment_id,
            asset_kind,
            byte_len,
            ..
        } = att
        {
            let bytes =
                k.assets
                    .read_persisted_for_delivery(attachment_id, *asset_kind, byte_len.get())?;
            resources.push_staged_asset(att, bytes, &ws_shield, (&mut total, &mut text))?;
        }
    }
    context::refresh_mcp(k, s, &ctx.session_id)?;
    resources.workspace_instructions = context::refresh_instructions(k, s, &ctx.session_id)?;
    let scope = ctx.plan.session.workspace.scope_id().cloned();
    for bot in &ctx.bots {
        k.check_capabilities(s, scope.clone(), bot)?;
    }
    k.sync_live_mcp_session(s, &ctx.session_id, scope.clone())?;
    k.resources
        .track_managed_proc_session(ctx.session_id.clone());
    if let Some(scope_id) = &scope {
        if k.providers.all().iter().any(|r| r.native().is_some()) {
            resources.root = Some(input::Root::load(k, s, &ctx.session_id, scope_id)?);
        } else if !k.providers.all().is_empty() {
            resources.root = input::Root::load(k, s, &ctx.session_id, scope_id).ok();
        }
    }
    k.turns.submit(
        C::RetryLastTurn {
            command_id: ctx.command_id,
            session_id: ctx.session_id,
        },
        Some(Box::new(input::InputData {
            admission: ctx.admission,
            advice: None,
            bots: ctx.bots,
            scope,
            resources: Arc::new(resources),
            redeemed_attachments: Vec::new(),
            digest: Some(ctx.digest),
        })),
    )
}

pub(super) fn dispatch_retry_last_turn(
    db: &Connection,
    lanes: &mut Lanes,
    c: C,
    providers: &Providers,
    data: input::InputData,
) -> Result<A> {
    let C::RetryLastTurn {
        command_id,
        session_id,
    } = c
    else {
        return Err(Error::Invalid);
    };
    let digest = data.digest.ok_or(Error::Invalid)?;
    if let Some(cached) = session_ops::retry::lookup_retry_idempotency(db, &command_id, &digest)? {
        if let Some(id) = &data.admission {
            start::release(db, id)?;
        }
        return Ok(cached);
    }
    let plan = session_ops::retry::plan_retry(db, &session_id)?;
    require(
        plan.session.workspace.scope_id() == data.scope.as_ref()
            && plan.retry_bots.len() == data.bots.len()
            && lanes.len() + plan.retry_bots.len() <= 64,
    )?;
    if let Some(root) = &data.resources.root {
        root.check(db, data.scope.as_ref().ok_or(Error::Denied)?)?;
    }
    if let Some(id) = &data.admission {
        start::release(db, id)?;
    }
    let mut s = plan.session;
    s.is_running = true;
    s.save(db)?;
    let mut dispatched_turn_ids = Vec::with_capacity(plan.retry_bots.len());
    for (i, bot_id) in plan.retry_bots.iter().enumerate() {
        let bot = Bot::get(db, bot_id)?;
        require(bot == data.bots[i])?;
        let lane = Lane::start_at(
            db,
            &s,
            bot,
            plan.text.clone(),
            (None, None),
            (data.resources.clone(), None, Some(plan.user_entry_seq)),
            providers,
        )?;
        let id = lane.active.turn_id.clone();
        lanes.insert(id.clone(), lane);
        dispatched_turn_ids.push(id);
    }
    let ack = A::LastTurnRetried {
        session_id: session_id.clone(),
        user_entry_seq: plan.user_entry_seq,
        dispatched_turn_ids,
    };
    session_ops::retry::save_retry_idempotency(db, &command_id, &session_id, &digest, &ack)?;
    Ok(ack)
}
