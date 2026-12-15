//! One tool-free request on the selected background binding. Reuse the live
//! host's grant, credential, cancellation, output guard and usage projection.
use super::*;
use rusqlite::OptionalExtension;

#[derive(Clone)]
pub(in crate::transport::wire) struct Snapshot {
    session: SessionSummary,
    group: Option<Group>,
    backend: BackendId,
}

fn selected(db: &Connection) -> Result<Option<BackendId>> {
    Ok(db
        .query_row(
            "SELECT backend FROM background_utility_route WHERE singleton=1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(BackendId::new))
}

impl Snapshot {
    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        let s = w3_work::idle(db, &self.session.session_id)?;
        require(s == self.session && selected(db)?.as_ref() == Some(&self.backend))?;
        if let Some(group) = &self.group {
            require(Group::get(db, &group.group_id)? == *group)?;
        }
        Ok(())
    }
}

pub(in crate::transport::wire) fn infer(
    k: &Kernel,
    session: &SessionSummary,
    group: Option<Group>,
    prompt: String,
) -> Result<Option<String>> {
    let Some(backend) = k.store.db.call(|db| selected(db))? else {
        return Ok(None);
    };
    let snapshot = Snapshot {
        session: session.clone(),
        group,
        backend: backend.clone(),
    };
    let route = k.providers.route(&backend).ok_or(Error::Denied)?;
    require(route.composer && route.native().is_none())?;
    let slot = FallbackSlot {
        backend_id: backend,
        model_id: route.model.clone(),
        effort: None,
        permission_profile: None,
        health: FallbackSlotHealth::Ready,
    };
    let rt = Runtime {
        store: k.store.clone(),
        changes: k.changes.clone(),
        ledger: k.telemetry.clone(),
        providers: k.providers.clone(),
        spool: None,
    };
    let attempt = Uuid::now_v7();
    let mut host = background_host(
        rt,
        fresh().into(),
        slot,
        attempt,
        TurnCancel::default(),
        prompt,
    )?;
    host.lane.draft = None;
    host.lane.utility = Some(snapshot);
    host.lane.active.session_id = session.session_id.clone();
    let result = k
        .turn_host
        .utility(attempt, host.token.clone(), || submit(&mut host));
    k.store.db.write(move |db| {
        db.execute("UPDATE live_grants SET phase=CASE WHEN phase='dispatched' THEN 'fenced' ELSE 'closed' END
                    WHERE attempt=? AND phase IN ('reserved','claimed','dispatched')",[attempt.to_string()])?;
        Ok(())
    })?;
    usage::retire(&k.store, &k.telemetry, Some(attempt.to_string()))?;
    k.changes.notify();
    result.map(Some)
}

fn submit(host: &mut Host) -> Result<String> {
    let mut runtime = agent::TurnRuntime::new(host.lane.state.clone());
    runtime
        .control(host, Input::Start)
        .map_err(|_| Error::Denied)?;
    let prompt = host.prompt(None)?;
    let t = host.lane.active.summary.clone();
    let limit = host
        .rt
        .store
        .db
        .call(move |db| context::input_budget(db, &t.backend_id, &t.model_id))?;
    let input = agent::render(&prompt, &core::SecretRedactor::new()).map_err(|_| Error::Denied)?;
    if input.len().div_ceil(4) > limit as usize {
        return Err(Error::Rpc(ErrorCode::ContextOverflow));
    }
    let stop = host.request(&mut runtime, prompt)?;
    require(host.completed && stop == agent::Stop::Completed && host.output.len() <= 8192)?;
    host.guard(&host.output)?;
    Ok(std::mem::take(&mut host.output))
}
