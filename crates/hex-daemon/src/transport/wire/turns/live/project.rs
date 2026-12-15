mod completion;
use super::*;
use completion::finish;

impl Active {
    fn emit_delta(
        &self,
        db: &Connection,
        delta: String,
        event: impl Fn(SafeU64, String) -> StreamDeltaEvent,
    ) -> Result<()> {
        // A JSON-escaped control character can occupy six bytes on the wire.
        const CHUNK: usize = (MAX_FRAME - 4096) / 6;
        if delta.len() <= CHUNK || json(&delta)?.len() <= MAX_FRAME - 4096 {
            return self.emit(db, |seq| event(seq, delta));
        }
        let mut rest = delta.as_str();
        while !rest.is_empty() {
            let (piece, tail) = rest.split_at(rest.floor_char_boundary(CHUNK));
            self.emit(db, |seq| event(seq, piece.to_owned()))?;
            rest = tail;
        }
        Ok(())
    }
}

impl Lane {
    pub(super) fn check(&self, db: &Connection) -> Result<()> {
        admission::open(
            db,
            &admission::owner_key(&self.active.turn_id, self.draft.is_some()),
        )?;
        if let Some(snapshot) = &self.utility {
            return snapshot.check(db);
        }
        if let Some(id) = &self.draft {
            return compose::online::check(db, id).map(|_| ());
        }
        let saved = Active::get(db, &self.active.turn_id)?;
        require(
            saved.session_id == self.active.session_id && saved.summary == self.active.summary,
        )?;
        let s = SessionSummary::get(db, &saved.session_id)?;
        workspace::check(db, &s)?;
        if let Some(root) = &self.resources.root {
            root.check(db, s.workspace.scope_id().ok_or(Error::Denied)?)?;
        }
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
    pub(super) fn guard(&self, text: &str) -> Result<()> {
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
        require(self.lane.utility.is_none() || tool.is_none())?;
        let clock = self.now();
        let mut sample = None;
        let mut late = false;
        let mut measured = self.counts;
        let mut delta = None;
        for effect in effects {
            self.meter.effect(clock, effect);
            match effect {
                Effect::EmitVisibleText { text, .. } => {
                    self.output.push_str(text);
                    self.guard(&self.output)?;
                    delta = Some(text.clone())
                }
                Effect::RecordUsage { delta, late_fenced } => {
                    late = *late_fenced || delta.request_id != self.request_id;
                    // Repeated cumulative cache snapshots are not bucket corrections.
                    if delta.basis == core::CounterBasis::Cumulative
                        && delta.sample_id.is_some()
                        && self.projector.record(delta).is_some_and(|previous| {
                            previous.counts == delta.counts
                                && previous.incomplete == delta.incomplete
                                && previous.measurement_source == delta.measurement_source
                                && previous.billing_mode == delta.billing_mode
                                && previous.observed_at <= delta.observed_at
                        })
                    {
                        continue;
                    }
                    let outcome = self
                        .projector
                        .ingest(*delta.clone())
                        .map_err(|_| Error::Invalid)?;
                    if !outcome.deduplicated {
                        let record = self.projector.record(delta).ok_or(Error::Invalid)?;
                        measured = record.counts;
                        if !late {
                            self.actual = spend::actual(self.price.as_ref(), record);
                            self.counts = measured;
                        }
                        sample = Some(usage::Point {
                            attempt_id: parse(&delta.attempt_id.to_string())?,
                            request_id: parse(&delta.request_id.to_string())?,
                            draft: self.lane.draft.is_some(),
                            seq: parse(delta.sample_id.as_ref().ok_or(Error::Invalid)?.as_str())?,
                            input_delta: outcome.billable_input_delta,
                            output_delta: outcome.billable_output_delta,
                            inclusive: measured.cache_read_included_in_input,
                            late,
                            cache_read: measured.cache_read.map(safe).transpose()?,
                            cache_write: measured.cache_write.map(safe).transpose()?,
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
        let thinking = if let Some(agent::Payload::ThinkingDelta(s)) = event.map(|e| &e.payload)
            && self.lane.draft.is_none()
            && self.lane.utility.is_none()
            && let Some(route) = self
                .rt
                .providers
                .route(&self.lane.active.summary.backend_id)
        {
            match (route.native(), route.api) {
                (Some(crate::platform::Agent::Codex), _) | (None, agent::Api::OpenAiResponses) => {
                    self.reasoning.push_str(s);
                    self.guard(&self.reasoning)?;
                    Some(s.clone())
                }
                // Chat's existing public progress event does not constitute a summary.
                (None, agent::Api::OpenAiChat) => {
                    self.guard(s)?;
                    Some(s.clone())
                }
                // The Anthropic thinking block and opaque ACP thoughts are private.
                _ => None,
            }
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
        let submitted =
            if (delta.is_some() || thinking.is_some()) && lane.active.sent_effort.is_none() {
                lane.active.sent_effort = lane
                    .state
                    .active_slot_index()
                    .and_then(|i| lane.effort(i))
                    .map(str::to_owned);
                lane.active.sent_effort.is_some()
            } else {
                false
            };
        let retiring = effects
            .iter()
            .any(|e| matches!(e, Effect::PersistStartIntent { .. }));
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
        let terminal = matches!(event.map(|e| &e.payload), Some(agent::Payload::Terminal(_)))
            && !late
            && self.lane.draft.is_none()
            && self.lane.utility.is_none();
        let observed = terminal
            .then(|| {
                self.rt
                    .providers
                    .route(&self.lane.active.summary.backend_id)
            })
            .flatten();
        if completed && !self.reasoning.is_empty() && observed.is_some() {
            lane.reasoning = Some(ReasoningFold {
                summary_text: std::mem::take(&mut self.reasoning),
                duration_ms: active,
                tok_per_sec: rate.filter(|v| v.is_finite()),
            });
        }
        let notify = sample.is_some();
        let run = self.run.to_string();
        let direct = self.cwd.is_none();
        let text =
            if completed && direct && self.lane.draft.is_none() && self.lane.utility.is_none() {
                Some(std::mem::take(&mut self.output))
            } else {
                None
            };
        let through = self.through;
        let final_rate = metrics.live_tok_s.unwrap_or(0.);
        let stop = self.token.clone();
        let actual = self.actual;
        let self_is_dispatched = self.dispatched;
        let providers = self.rt.providers.clone();
        let grant = self.grant()?;
        let (saved, imported) = self.rt.store.db.write(move |db| {
            let mut imported = None;
            let a = &lane.active;
            let t = &a.summary;
            if let Some(point) = sample {
                let origin = usage::Sample::reservation(
                    db,
                    &point.request_id.to_string(),
                    &point.attempt_id.to_string(),
                )?;
                let normalized = measured.normalize();
                usage::Sample {
                    attempt: point.key(),
                    point: Some(point),
                    input: safe(
                        normalized
                            .uncached_input
                            .unwrap_or(0)
                            .saturating_add(normalized.cache_read.unwrap_or(0))
                            .saturating_add(normalized.cache_write.unwrap_or(0)),
                    )?,
                    output: safe(normalized.output_total.unwrap_or(0))?,
                    speed_output: Some(safe(normalized.output_total.unwrap_or(0))?),
                    active: if late { SafeU64::ZERO } else { active },
                    ttft: if late { SafeU64::ZERO } else { ttft },
                    ..origin
                }
                .save(db)?;
                if late || stop.is_cancelled() || lane.check(db).is_err() {
                    return Ok((lane, imported));
                }
            }
            if late {
                return Ok((lane, imported));
            }
            lane.check(db)?;
            require(!stop.is_cancelled())?;
            if completed {
                require(
                    self_is_dispatched
                        && !lane.halted
                        && t.state != TurnState::PausedUnknownSideEffect,
                )?;
                if direct {
                    spend::settle(db, &grant.request, actual)?;
                }
            }
            if lane.utility.is_some() {
                if matches!(effects.as_slice(), [Effect::StartAttempt { .. }]) {
                    grant.reserve(db, &lane)?;
                } else if completed {
                    grant.advance(db, &lane, "dispatched", "completed")?;
                }
                return Ok((lane, imported));
            }
            if let Some(id) = &lane.draft {
                if matches!(effects.as_slice(), [Effect::StartAttempt { .. }]) {
                    grant.reserve(db, &lane)?;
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
                grant.reserve(db, &lane)?;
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
                // The reducer cannot see approvals and questions already committed by this host.
                require(!lane.has_tool())?;
                let old = t.attempt_epoch.get();
                lane.drain(db, effects, reason)?;
                journal::switch(db, &mut lane, old)?;
                return Ok((lane, imported));
            }
            if completed {
                if let Some(text) = text {
                    grant.advance(db, &lane, "dispatched", "completed")?;
                    finish(
                        db,
                        &mut lane,
                        text,
                        (safe(counts.output.unwrap_or(0))?, active, final_rate),
                        through,
                        &providers,
                    )?;
                } else {
                    // Opaque processes still owe a verified group exit.
                    grant.advance(db, &lane, "dispatched", "draining")?;
                }
                return Ok((lane, imported));
            }
            if submitted {
                a.save(db)?;
                selection::refresh(db, a)?;
            }
            if let Some(tool) = tool {
                lane.observe_tool(db, tool)?;
                return Ok((lane, imported));
            }
            if let Some(delta) = thinking {
                a.emit_delta(db, delta, |seq, delta| StreamDeltaEvent::ReasoningDelta {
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
                a.emit_delta(db, delta, |seq, delta| StreamDeltaEvent::TextDelta {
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
        let source_attempt = self.lane.attempt.clone();
        self.lane = saved;
        if self.lane.draft.is_none() {
            owner.lane = Some(self.lane.clone());
        }
        drop(owner);
        if retiring {
            usage::retire(&self.rt.store, &self.rt.ledger, Some(source_attempt))?;
        }
        if imported.is_some() {
            self.imported = imported;
        }
        self.completed |= completed;
        if let Some(route) = observed {
            route.observed(completed);
        }
        if self.lane.halted || self.lane.active.summary.state == TurnState::PausedUnknownSideEffect
        {
            self.token.cancel()
        }
        self.rt.changes.notify();
        if notify {
            usage::notify(&self.rt.store, &self.rt.ledger)
        }
        Ok(())
    }
}
