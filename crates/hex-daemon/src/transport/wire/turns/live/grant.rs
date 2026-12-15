//! Bind a single transport to its reservation. No URL, prompt or credential
//! participates in the persisted record. The grant binds the committed service revision.
use super::*;
use rusqlite::{OptionalExtension, params};

#[derive(Clone)]
pub(super) struct Grant {
    pub request: String,
    run: String,
    policy: Uuid,
    providers: Providers,
    accepted_at: SafeU64,
    accepted_route: Option<std::sync::Arc<providers::Route>>,
}
impl Host {
    pub(super) fn grant(&self) -> Result<Grant> {
        Ok(Grant {
            request: self.request_id.to_string(),
            run: self.run.to_string(),
            policy: self.rt.providers.policy_id()?,
            providers: self.rt.providers.clone(),
            accepted_route: self
                .rt
                .providers
                .route(&self.lane.active.summary.backend_id),
            accepted_at: now()?,
        })
    }
}
impl Grant {
    fn fingerprint(&self, db: &Connection, lane: &Lane, completing: bool) -> Result<String> {
        lane.check(db)?;
        let a = &lane.active;
        let t = &a.summary;
        // A catalog refresh may already have projected an expired proof away.
        // Only terminal TTL uses admission time. SQL and the live binding stamp stay current.
        let (binding, at) = if completing {
            (
                self.accepted_route.clone().ok_or(Error::Denied)?,
                self.accepted_at,
            )
        } else {
            (
                self.providers.route(&t.backend_id).ok_or(Error::Denied)?,
                now()?,
            )
        };
        require(binding.id == t.backend_id)?;
        lane.resources.check_at(&self.providers, &binding, at)?;
        let (scope, generation, prior) = if let Some(id) = &lane.draft {
            let row = compose::online::check(db, id)?;
            let generation = row
                .scope
                .as_ref()
                .map(|s| workspace::generation(db, s))
                .transpose()?;
            (row.scope, generation, None)
        } else {
            let session = SessionSummary::get(db, &a.session_id)?;
            let scope = session.workspace.scope_id().cloned();
            let generation = scope
                .as_ref()
                .map(|s| workspace::generation(db, s))
                .transpose()?;
            let prior: Option<(Uuid, Uuid, i64)> = db
                .query_row(
                    "SELECT id,native_session_id,synced_through_seq FROM backend_bindings
                 WHERE session_id=? AND bot_id=? AND backend_id=?",
                    params![
                        parse::<Uuid>(a.session_id.as_str())?,
                        parse::<Uuid>(t.bot_id.as_str())?,
                        parse::<Uuid>(t.backend_id.as_str())?
                    ],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            require(
                prior.is_none_or(|(_, _, seq)| seq >= 0 && seq as u64 <= session.last_seq.get()),
            )?;
            (scope, generation, prior)
        };
        if let Some(g) = &generation {
            admission::open(db, g)?;
        }
        let slot = lane.state.active_slot_index().ok_or(Error::Stale)?;
        let route = lane.state.chain().slot(slot).ok_or(Error::Stale)?;
        require(
            route.backend_id.to_string() == t.backend_id.as_str() && route.model_id == t.model_id,
        )?;
        binding.verify_service(
            db,
            &t.model_id,
            lane.draft.is_some() || lane.utility.is_some(),
            at,
        )?;
        let fingerprint = json(&(
            &self.request,
            &self.run,
            (self.policy, self.providers.binding_stamp(&t.backend_id)?),
            &a.session_id,
            &t.bot_id,
            &t.turn_id,
            &lane.attempt,
            t.attempt_epoch,
            slot,
            &t.backend_id,
            &t.model_id,
            (route.pool_id.as_str(), lane.effort(slot)),
            scope,
            generation,
            prior,
        ))?;
        Ok(core::sha256(fingerprint.as_bytes()).to_hex())
    }
    pub fn reserve(&self, db: &Connection, lane: &Lane) -> Result<()> {
        let a = &lane.active;
        let t = &a.summary;
        let (workspace, group) = if let Some(id) = &lane.draft {
            (compose::Draft::get(db, id)?.scope, None)
        } else {
            let s = SessionSummary::get(db, &a.session_id)?;
            (
                s.workspace.scope_id().cloned(),
                match s.target {
                    SessionTarget::GroupChat { group_id } => Some(group_id),
                    _ => None,
                },
            )
        };
        let origin = usage::Sample {
            attempt: String::new(),
            point: None,
            session: a.session_id.clone(),
            workspace,
            bot: t.bot_id.clone(),
            group,
            backend: t.backend_id.clone(),
            model: t.model_id.clone(),
            at: now()?,
            input: SafeU64::ZERO,
            output: SafeU64::ZERO,
            speed_output: Some(SafeU64::ZERO),
            active: SafeU64::ZERO,
            ttft: SafeU64::ZERO,
        };
        db.execute(
            "INSERT INTO live_grants(request,run,turn,attempt,draft,fingerprint,phase,origin)
            VALUES (?,?,?,?,?,?,'reserved',?)",
            params![
                self.request,
                self.run,
                a.turn_id.as_str(),
                lane.attempt,
                lane.draft.is_some() || lane.utility.is_some(),
                self.fingerprint(db, lane, false)?,
                json(&origin)?
            ],
        )?;
        Ok(())
    }
    pub fn advance(&self, db: &Connection, lane: &Lane, from: &str, to: &str) -> Result<()> {
        let fingerprint = self.fingerprint(db, lane, (from, to) == ("dispatched", "completed"))?;
        if to == "dispatched" {
            self.providers.valid_now(&lane.active.summary.backend_id)?;
        }
        require(
            db.execute(
                "UPDATE live_grants SET phase=? WHERE request=? AND run=? AND turn=?
            AND attempt=? AND draft=? AND fingerprint=? AND phase=?",
                params![
                    to,
                    self.request,
                    self.run,
                    lane.active.turn_id.as_str(),
                    lane.attempt,
                    lane.draft.is_some() || lane.utility.is_some(),
                    fingerprint,
                    from
                ],
            )? == 1,
        )
    }
}

#[cfg(test)]
#[path = "../providers/settlement.rs"]
mod settlement;
