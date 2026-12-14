use super::*;
impl agent::ResourcePort for Host {
    fn read(&mut self, _: &agent::TurnDispatch, _: agent::ScopedRead) -> agent::Result<String> {
        Err(Denied)
    }
}
impl AgentHostPort for Host {
    fn verifier(&self) -> &core::PlatformHandleVerifier {
        &self.verifier
    }
    fn redactor(&self) -> &core::SecretRedactor {
        &self.redactor
    }
    fn now(&self) -> LogicalTime {
        self.lane.clock()
    }
    fn workspace(&self, r: &agent::RunRef) -> agent::Result<String> {
        if self.run != r.run_id() {
            return Err(Denied);
        }
        self.cwd
            .as_ref()
            .and_then(|p| p.path().to_str())
            .map(String::from)
            .ok_or(Denied)
    }
    fn current(&self, f: &agent::TurnDispatch) -> bool {
        !self.token.is_cancelled()
            && self.bound.as_ref().is_none_or(|x| x == f)
            && f.token.epoch == self.lane.state.epoch()
            && f.token.turn_id == self.lane.state.turn_id()
    }
    fn claim_start(&mut self, s: &agent::OpenSpec) -> agent::Result<()> {
        if self.bound.is_some() || s.run.run_id() != self.run || !self.current(&s.fence) {
            return Err(Denied);
        }
        let lane = self.lane.clone();
        let run = self.run.to_string();
        self.rt
            .store
            .db
            .write(move |db| {
                lane.check(db)?;
                if lane.draft.is_some() {
                    return Ok(());
                }
                require(
                    db.execute(
                        "UPDATE live_starts SET claimed=1 WHERE run=? AND attempt=? AND claimed=0",
                        [&run, &lane.attempt],
                    )? == 1,
                )?;
                require(
                    db.execute(
                        "UPDATE resume_checkpoints SET state='completed' WHERE state='queued'
                AND command=(SELECT command FROM live_starts WHERE run=?)",
                        [run],
                    )? == 1,
                )
            })
            .map_err(|_| Denied)?;
        self.bound = Some(s.fence.clone());
        Ok(())
    }
    fn send(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
        c: Option<&core::SecretHandle>,
        io: agent::Outbound,
    ) -> agent::Result<()> {
        if self.bound.as_ref() != Some(f)
            || r.run_id() != self.run
            || c.is_some() != matches!(io, agent::Outbound::Http(_))
            || !self.current(f)
            || self.queue.len() >= 8
        {
            return Err(Denied);
        }
        self.queue.push_back(io);
        Ok(())
    }
    fn emit(&mut self, _: agent::Event) -> agent::Result<()> {
        Err(Denied)
    }
}
impl LiveHost for Host {
    fn bind(&mut self, s: &agent::OpenSpec) -> agent::Result<Transport> {
        if self.bound.as_ref() != Some(&s.fence)
            || s.run.run_id() != self.run
            || !self.current(&s.fence)
        {
            return Err(Denied);
        }
        let lane = self.lane.clone();
        self.rt
            .store
            .db
            .call(move |db| lane.check(db))
            .map_err(|_| Denied)?;
        let route = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .ok_or(Denied)?;
        if self
            .rt
            .ledger
            .fresh_subscription(route.pool.parse().map_err(|_| Denied)?)
            .map_err(|_| Denied)?
            .is_some_and(|v| v.hard_skip)
        {
            return Err(Denied);
        }
        self.rt
            .providers
            .bind(&self.lane.active.summary.backend_id, &mut self.secret)
            .map_err(|_| Denied)
    }
    fn take(
        &mut self,
        r: &agent::RunRef,
        f: &agent::TurnDispatch,
    ) -> agent::Result<Option<agent::Outbound>> {
        if self.bound.as_ref() != Some(f) || r.run_id() != self.run || !self.current(f) {
            return Err(Denied);
        }
        if !self.queue.is_empty() {
            let lane = self.lane.clone();
            self.rt
                .store
                .db
                .call(move |db| lane.check(db))
                .map_err(|_| Denied)?;
        }
        Ok(self.queue.pop_front())
    }
}
impl agent::RuntimeHost for Host {
    fn timestamp(&self) -> core::TimestampMs {
        core::TimestampMs::new(now().map_or(0, |n| n.get()))
    }
    fn commit(
        &mut self,
        state: &core::SwitchoverState,
        effects: &[Effect],
        event: Option<&agent::Event>,
    ) -> agent::Result<()> {
        self.project(state, effects, event).map_err(|_| Denied)
    }
}
