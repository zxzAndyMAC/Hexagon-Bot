use super::*;
impl Lane {
    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        if let Some(id) = &self.draft {
            return compose::online::check(db, id).map(|_| ());
        }
        let saved = Active::get(db, &self.active.turn_id)?;
        require(
            saved.session_id == self.active.session_id && saved.summary == self.active.summary,
        )?;
        let s = SessionSummary::get(db, &saved.session_id)?;
        workspace::check(db, &s)?;
        let id = &saved.summary.bot_id;
        let bot = Bot::get(db, id)?;
        require(
            bot.soul.soul_rev.get() == self.identity.soul_rev.get()
                && handoff::route(db, &s.target, std::slice::from_ref(id))?.contains(id),
        )?;
        let chain = FallbackChain::get(db, &bot.fallback_chain_id)?;
        require(chain.slots.iter().any(|x| {
            x.backend_id == saved.summary.backend_id
                && x.model_id == saved.summary.model_id
                && x.health == FallbackSlotHealth::Ready
        }))
    }
}
impl Host {
    fn guard(&self, text: &str) -> Result<()> {
        require(text.len() <= 65536 && !text.contains(['\0', '\x1b']))?;
        self.redactor.inspect(text).map_err(|_| Error::Denied)?;
        if !self.secret.is_empty()
            && text
                .as_bytes()
                .windows(self.secret.len())
                .any(|v| v == self.secret.as_slice())
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
    pub(super) fn project(
        &mut self,
        state: &core::SwitchoverState,
        effects: &[Effect],
        event: Option<&agent::Event>,
    ) -> Result<()> {
        let mailbox = self.control.1.clone();
        let mut owner = mailbox.lock().map_err(|_| Error::Stopped)?;
        let tool = self.tool(event)?;
        let clock = self.now();
        let mut sample = None;
        let mut delta = None;
        for effect in effects {
            self.meter.effect(clock, effect);
            match effect {
                Effect::EmitVisibleText { text, .. } => {
                    self.output.push_str(text);
                    self.guard(&self.output)?;
                    delta = Some(text.clone())
                }
                Effect::RecordUsage { delta, .. } => {
                    let outcome = self
                        .projector
                        .ingest(*delta.clone())
                        .map_err(|_| Error::Invalid)?;
                    if !outcome.deduplicated {
                        self.counts = self.projector.record(delta).ok_or(Error::Invalid)?.counts;
                        sample = Some(usage::Point {
                            attempt_id: parse(&delta.attempt_id.to_string())?,
                            request_id: parse(&delta.request_id.to_string())?,
                            draft: self.lane.draft.is_some(),
                            seq: parse(delta.sample_id.as_ref().ok_or(Error::Invalid)?.as_str())?,
                            input_delta: outcome.billable_input_delta,
                            output_delta: outcome.billable_output_delta,
                            cache_read: self.counts.cache_read.map(safe).transpose()?,
                            cache_write: self.counts.cache_write.map(safe).transpose()?,
                            source: match delta.measurement_source {
                                core::MeasurementSource::Exact => MeasurementSource::Exact,
                                core::MeasurementSource::ObservedLocal => {
                                    MeasurementSource::ObservedLocal
                                }
                                core::MeasurementSource::Estimated => MeasurementSource::Estimated,
                            },
                        });
                    }
                }
                _ => {}
            }
        }
        let thinking = if let Some(agent::Payload::ThinkingDelta(s)) = event.map(|e| &e.payload) {
            self.reasoning.push_str(s);
            self.guard(&self.reasoning)?;
            Some(s.clone())
        } else {
            None
        };
        let completed = effects.iter().any(|effect| {
            matches!(
                effect,
                Effect::TurnTerminated {
                    outcome: core::SwitchoverOutcome::Completed
                }
            )
        });
        if matches!(event.map(|e| &e.payload), Some(agent::Payload::Terminal(_))) {
            self.meter
                .record(clock.as_u64(), hex_telemetry::timing::Phase::Stop);
        }
        let metrics = self.meter.metrics();
        let rate = metrics.window_tok_s.or(metrics.live_tok_s);
        let active = safe(metrics.active_generation_ms)?;
        let ttft = safe(metrics.ttft_ms.unwrap_or(0))?;
        let counts = self.counts;
        let mut lane = self.lane.clone();
        lane.state = state.clone();
        let effects = effects.to_vec();
        let reason = match event.map(|e| &e.payload) {
            Some(agent::Payload::Terminal(agent::Stop::Failed(f))) => {
                match core::classify_failure(f).kind {
                    core::FailureKind::QuotaExhausted => SwitchoverReason::QuotaExhausted,
                    core::FailureKind::RateLimited => SwitchoverReason::RateLimited,
                    _ => SwitchoverReason::BackendUnavailable,
                }
            }
            None => SwitchoverReason::ManualSwitch,
            _ => SwitchoverReason::BackendUnavailable,
        };
        let notify = sample.is_some();
        let run = self.run.to_string();
        let stop = self.token.clone();
        let (saved, imported) = self.rt.store.db.write(move |db| {
            let mut imported = None;
            let a = &lane.active;
            let t = &a.summary;
            if let Some(point) = sample {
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
                let normalized = counts.normalize();
                usage::Sample {
                    attempt: point.key(),
                    point: Some(point),
                    session: a.session_id.clone(),
                    workspace,
                    bot: t.bot_id.clone(),
                    group,
                    backend: t.backend_id.clone(),
                    model: t.model_id.clone(),
                    at: now()?,
                    input: safe(
                        normalized
                            .uncached_input
                            .unwrap_or(0)
                            .saturating_add(normalized.cache_read.unwrap_or(0))
                            .saturating_add(normalized.cache_write.unwrap_or(0)),
                    )?,
                    output: safe(normalized.output_total.unwrap_or(0))?,
                    active,
                    ttft,
                }
                .save(db)?;
                if stop.is_cancelled() || lane.check(db).is_err() {
                    return Ok((lane, imported));
                }
            }
            lane.check(db)?;
            require(!stop.is_cancelled())?;
            if let Some(id) = &lane.draft {
                if matches!(effects.as_slice(), [Effect::StartAttempt { .. }]) {
                    compose::online::preview(db, id.clone(), "Generating draft".into())?;
                }
                return Ok((lane, imported));
            }
            if let [
                Effect::StartAttempt {
                    epoch, outbox_key, ..
                },
            ] = effects.as_slice()
            {
                require(epoch.get() == t.attempt_epoch.get())?;
                if lane.pending.is_some() {
                    imported = Some(lane.import_live(db)?);
                    journal::settle(db, &lane)?;
                }
                let a = &lane.active;
                let command = journal::command(db, &lane, "live_start")?;
                db.execute(
                    "INSERT INTO live_starts VALUES(?,0,?,?,?,?)",
                    rusqlite::params![run, command, a.turn_id.as_str(), lane.attempt, outbox_key],
                )?;
                if !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM live_starts WHERE attempt=? AND claimed=1)",
                    [&lane.attempt],
                    |r| r.get(0),
                )? {
                    lane.started(db)?;
                }
                return Ok((lane, imported));
            }
            if matches!(
                effects.as_slice(),
                [
                    Effect::CancelAttempt { .. },
                    Effect::PersistStartIntent { .. }
                ]
            ) {
                let old = t.attempt_epoch.get();
                lane.drain(db, effects, reason)?;
                journal::switch(db, &mut lane, old)?;
                return Ok((lane, imported));
            }
            if let Some(tool) = tool {
                lane.observe_tool(db, tool)?;
                return Ok((lane, imported));
            }
            if let Some(delta) = thinking {
                a.emit(db, |seq| StreamDeltaEvent::ReasoningDelta {
                    session_id: a.session_id.clone(),
                    turn_id: a.turn_id.clone(),
                    bot_id: t.bot_id.clone(),
                    attempt_epoch: t.attempt_epoch,
                    seq,
                    delta,
                    elapsed_ms: active,
                    live_tok_per_sec: rate,
                })?;
            }
            if let Some(delta) = delta {
                a.emit(db, |seq| StreamDeltaEvent::TextDelta {
                    session_id: a.session_id.clone(),
                    turn_id: a.turn_id.clone(),
                    bot_id: t.bot_id.clone(),
                    attempt_epoch: t.attempt_epoch,
                    seq,
                    delta,
                })?;
            }
            if let Some(live_tok_per_sec) = rate {
                usage::publish(
                    db,
                    &a.turn_id,
                    UsageMicroCardTick {
                        live_tok_per_sec,
                        primary_backend_id: Some(t.backend_id.clone()),
                        primary_backend_name: Some(t.model_id.clone()),
                        primary_remaining_percent: None,
                        measurement_source: MeasurementSource::Estimated,
                        timestamp_ms: now()?,
                    },
                )?;
            }
            Ok((lane, imported))
        })?;
        self.lane = saved;
        if self.lane.draft.is_none() {
            owner.lane = Some(self.lane.clone());
        }
        drop(owner);
        if imported.is_some() {
            self.imported = imported;
        }
        self.completed |= completed;
        if self.lane.active.summary.state == TurnState::PausedUnknownSideEffect {
            self.token.cancel()
        }
        self.rt.changes.notify();
        if notify {
            usage::notify(&self.rt.store, &self.rt.ledger)
        }
        Ok(())
    }
    pub(super) fn complete(&mut self) -> Result<()> {
        let lane = self.lane.clone();
        require(lane.receipt.is_none())?;
        require(!self.output.is_empty())?;
        let text = std::mem::take(&mut self.output);
        let output_tokens = safe(self.counts.output.unwrap_or(0))?;
        let active_generation_ms = safe(self.meter.metrics().active_generation_ms)?;
        let live_tok_per_sec = self.meter.metrics().live_tok_s.unwrap_or(0.);
        self.rt.store.db.write(move |db| {
            lane.check(db)?;
            let a = &lane.active;
            let t = &a.summary;
            let mut s = a.finish(db)?;
            let committed_seq = sessions::append(
                db,
                &mut s,
                TimelineEntryKind::AssistantMessage {
                    bot_id: t.bot_id.clone(),
                    turn_id: t.turn_id.clone(),
                    attempt_epoch: t.attempt_epoch,
                    backend_id: t.backend_id.clone(),
                    model_id: t.model_id.clone(),
                    text,
                    reasoning_summary: None,
                    tool_receipts: lane.receipt.clone().into_iter().collect(),
                },
            )?;
            a.emit(db, |seq| StreamDeltaEvent::TurnCompleted {
                session_id: a.session_id.clone(),
                turn_id: a.turn_id.clone(),
                bot_id: t.bot_id.clone(),
                attempt_epoch: t.attempt_epoch,
                seq,
                committed_seq,
                active_generation_ms,
                output_tokens,
                live_tok_per_sec,
            })
        })?;
        self.rt.changes.notify();
        Ok(())
    }
}
