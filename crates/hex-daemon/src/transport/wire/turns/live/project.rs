mod completion;
use super::*;
use completion::finish;

const MAX_REASONING_BUFFER_BYTES: usize = 65_536;
const MAX_REASONING_FOLD_BYTES: usize = 32_768;

// Use the same UTF-8 cuts for preflight and publication. A new leading
// byte can change whether a piece is safe to display on its own.
fn delta_parts(delta: &str) -> Result<impl Iterator<Item = &str>> {
    const CHUNK: usize = (MAX_FRAME - 4096) / 6;
    let split = delta.len() > CHUNK && json(&delta)?.len() > MAX_FRAME - 4096;
    let mut rest = delta;
    Ok(std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = if split {
            rest.floor_char_boundary(CHUNK.min(rest.len()))
        } else {
            rest.len()
        };
        let (part, tail) = rest.split_at(end);
        rest = tail;
        Some(part)
    }))
}

impl Active {
    pub(super) fn emit_delta(
        &self,
        db: &Connection,
        delta: String,
        mut event: impl FnMut(SafeU64, String) -> StreamDeltaEvent,
    ) -> Result<()> {
        for piece in delta_parts(&delta)? {
            self.emit(db, |seq| event(seq, piece.to_owned()))?;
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
        if let Some(route) = &self.explicit_route {
            return require(route.matches(
                &chain,
                &catalog::demo_slots(db)?,
                &saved.summary.backend_id,
                &saved.summary.model_id,
            ));
        }
        require(chain.slots.iter().any(|x| {
            x.backend_id == saved.summary.backend_id
                && x.model_id == saved.summary.model_id
                && x.health == FallbackSlotHealth::Ready
        }))
    }
}
// The SQLite writer needs the same canaries and byte-level credential guard
// when prefix subtraction or the entry budget changes the visible text.
pub(super) struct VisibleOutput {
    pub(super) text: String,
    redactor: core::SecretRedactor,
    secret: zeroize::Zeroizing<Vec<u8>>,
}

#[derive(Default)]
pub(super) struct SafePartialState {
    pub(super) visible: Option<(VisibleOutput, SafeU64, SafeU64, TurnCancel)>,
    pub(super) channel: Option<crate::platform::probe_cache::InferenceLease>,
    redaction_blocked: bool,
}

impl Drop for SafePartialState {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        if let Some((output, ..)) = &mut self.visible {
            output.text.zeroize();
        }
    }
}

impl Control {
    pub(super) fn bind_channel(
        &self,
        channel: crate::platform::probe_cache::InferenceLease,
    ) -> Result<()> {
        self.partial.lock().map_err(|_| Error::Stopped)?.channel = Some(channel);
        Ok(())
    }
    pub(super) fn block_partial(&self, token: &TurnCancel) {
        let mut partial = self.partial.lock().unwrap_or_else(|e| e.into_inner());
        token.revoke_output();
        *partial = SafePartialState::default();
        partial.redaction_blocked = true;
    }
    pub(super) fn take_partial(&self) -> Result<SafePartialState> {
        let mut partial = self.partial.lock().map_err(|_| Error::Stopped)?;
        let saved = std::mem::take(&mut *partial);
        partial.redaction_blocked = true;
        Ok(saved)
    }
}

impl SafePartialState {
    pub(super) fn append(&self, db: &Connection, active: &Active) -> Result<Option<&TurnCancel>> {
        let Some((visible, through, epoch, token)) = &self.visible else {
            return Ok(None);
        };
        if self.redaction_blocked
            || *epoch != active.summary.attempt_epoch
            || token.output_revoked()
            || self.channel.as_ref().is_some_and(|c| c.is_revoked())
            || visible.check(&visible.text).is_err()
            || w3_work::inspect(&visible.text).is_err()
        {
            return Ok(None);
        }
        let effects = active.effects(db)?;
        let (content, _, suffix) =
            pending_projection(db, active, *through, effects.clone(), None, visible, None)?;
        if suffix.trim().is_empty() || w3_work::inspect(suffix).is_err() {
            return Ok(None);
        }
        let t = &active.summary;
        let mut s = SessionSummary::get(db, &active.session_id)?;
        sessions::append(
            db,
            &mut s,
            TimelineEntryKind::AssistantMessage {
                interrupted: true,
                bot_id: t.bot_id.clone(),
                turn_id: t.turn_id.clone(),
                attempt_epoch: *epoch,
                backend_id: t.backend_id.clone(),
                model_id: t.model_id.clone(),
                text: suffix.to_owned(),
                full_text_bytes: None,
                full_text_sha256: None,
                reasoning_summary: None,
                tool_receipts: content
                    .receipts
                    .into_iter()
                    .filter(|r| effects.iter().any(|e| e.call_id == r.call_id))
                    .collect(),
                routing_rationale: None,
            },
        )?;
        Ok(Some(token))
    }
}

// Only the partial projections are speculative. A lost fence rewinds their
// timeline, overflow and FTS writes together, keeping the cancellation terminal.
pub(super) fn commit_cancel(
    tx: rusqlite::Transaction<'_>,
    partials: &[(Active, SafePartialState, &steer::SteerMailbox)],
    #[cfg(test)] control: Option<&Control>,
) -> Result<()> {
    tx.execute_batch("SAVEPOINT partials")?;
    for _ in 0..=partials.len() {
        let mut outputs = Vec::new();
        let mut channels = Vec::new();
        let mut confirmed = Vec::new();
        for (active, partial, mailbox) in partials {
            if let Some(token) = partial.append(&tx, active)? {
                outputs.push(token);
                channels.extend(partial.channel.as_ref());
            }
            confirmed.push((mailbox, mailbox.stage_confirmed(&tx, active, usize::MAX)?));
            active.cancelled(&tx)?;
        }
        #[cfg(test)]
        if let Some(hook) = control.and_then(|c| c.staged.as_ref()) {
            hook(&tx)?;
        }
        let mut leases = channels.iter().map(|c| c.revocation()).collect();
        if let Some(_guards) = TurnCancel::publication_guards(&mut outputs, &mut leases)
            && channels.iter().all(|c| !c.is_revoked())
        {
            tx.commit()?;
            for (mailbox, outcomes) in confirmed {
                mailbox.committed(outcomes);
            }
            return Ok(());
        }
        tx.execute_batch("ROLLBACK TO partials")?;
    }
    Err(Error::Stopped)
}

impl VisibleOutput {
    pub(super) fn check(&self, text: &str) -> Result<()> {
        guard_visible(&self.redactor, &self.secret, text)
    }
    #[cfg(test)]
    pub(super) fn fixture(text: &str, marker: &[u8]) -> Self {
        Self {
            text: text.to_owned(),
            redactor: core::SecretRedactor::new(),
            secret: zeroize::Zeroizing::new(marker.to_vec()),
        }
    }
}

fn guard_secret_bytes(secret: &[u8], text: &str) -> Result<()> {
    require(secret.is_empty() || !text.as_bytes().windows(secret.len()).any(|v| v == secret))
}

pub(super) fn guard_visible(
    redactor: &core::SecretRedactor,
    secret: &[u8],
    text: &str,
) -> Result<()> {
    require(
        text.len() as u64 <= MAX_ASSISTANT_FULL_TEXT_BYTES
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r')),
    )?;
    redactor
        .inspect(text)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    guard_secret_bytes(secret, text).map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))
}

fn append_visible(
    output: &mut String,
    delta: &str,
    redactor: &core::SecretRedactor,
    secret: &[u8],
) -> Result<()> {
    // Rejection invalidates the entire candidate, including a possible
    // credential prefix in the previous frame. Never restore just the prefix.
    let mut candidate = zeroize::Zeroizing::new(std::mem::take(output));
    if !candidate.is_empty() {
        guard_visible(redactor, secret, delta)?;
    }
    candidate.push_str(delta);
    guard_visible(redactor, secret, &candidate)?;
    *output = std::mem::take(&mut *candidate);
    Ok(())
}

// Identical cumulative snapshots carry no new bucket information. All other
// corrections still pass through UsageProjector's identity and policy checks.
pub(super) fn project_usage<'a>(
    projector: &'a mut UsageProjector,
    delta: &core::UsageDelta,
    draft: bool,
    late: bool,
) -> Result<Option<(usage::Point, &'a core::UsageRecord)>> {
    // An inclusive cache jump cannot reclassify already billed prompt tokens.
    if delta.basis == core::CounterBasis::Cumulative
        && delta.counts.cache_read_included_in_input
        && delta.counts.cache_read.is_some()
        && projector.record(delta).is_some_and(|old| {
            old.counts
                .normalize()
                .uncached_input
                .zip(delta.counts.normalize().uncached_input)
                .is_some_and(|(before, after)| after < before)
        })
    {
        return Err(Error::Invalid);
    }
    if delta.basis == core::CounterBasis::Cumulative
        && delta.sample_id.is_some()
        && projector.record(delta).is_some_and(|previous| {
            previous.counts == delta.counts
                && previous.incomplete == delta.incomplete
                && previous.measurement_source == delta.measurement_source
                && previous.billing_mode == delta.billing_mode
                && previous.observed_at <= delta.observed_at
        })
    {
        return Ok(None);
    }
    // Reject unrepresentable fields before advancing the ledger.
    let seq = parse(delta.sample_id.as_ref().ok_or(Error::Invalid)?.as_str())?;
    for n in [
        delta.counts.cache_read,
        delta.counts.cache_write,
        delta.counts.normalize().total,
    ]
    .into_iter()
    .flatten()
    {
        safe(n)?;
    }
    let outcome = projector
        .ingest(delta.clone())
        .map_err(|_| Error::Invalid)?;
    if outcome.deduplicated {
        return Ok(None);
    }
    let record = projector.record(delta).ok_or(Error::Invalid)?;
    let measured = record.counts;
    let point = usage::Point {
        attempt_id: parse(&delta.attempt_id.to_string())?,
        request_id: parse(&delta.request_id.to_string())?,
        draft,
        seq,
        input_delta: outcome.billable_input_delta,
        output_delta: outcome.billable_output_delta,
        inclusive: measured.cache_read_included_in_input,
        late,
        cache_read: measured.cache_read.map(safe).transpose()?,
        cache_write: measured.cache_write.map(safe).transpose()?,
        source: match delta.measurement_source {
            core::MeasurementSource::Exact => MeasurementSource::Exact,
            core::MeasurementSource::ObservedLocal => MeasurementSource::ObservedLocal,
            core::MeasurementSource::Estimated => MeasurementSource::Estimated,
        },
    };
    Ok(Some((point, record)))
}

pub(super) fn save_usage(
    db: &Connection,
    point: usage::Point,
    measured: core::TokenCounts,
    active: SafeU64,
    ttft: SafeU64,
) -> Result<()> {
    save_timed_usage(db, point, measured, active, ttft, None)
}

fn save_timed_usage(
    db: &Connection,
    point: usage::Point,
    measured: core::TokenCounts,
    active: SafeU64,
    ttft: SafeU64,
    speed_output: Option<u64>,
) -> Result<()> {
    let late = point.late;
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
        speed_output: Some(safe(speed_output.or(normalized.output_total).unwrap_or(0))?),
        active: if late { SafeU64::ZERO } else { active },
        ttft: if late { SafeU64::ZERO } else { ttft },
        ..origin
    }
    .save(db)
}

impl Host {
    pub(super) fn ingest_rate_limit_headers(&self, headers: &[(String, String)]) {
        if headers.is_empty() {
            return;
        }
        let Some(route) = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
        else {
            return;
        };
        let Ok(pool) = route.pool.parse::<Uuid>() else {
            return;
        };
        let provider = match route.api {
            agent::Api::AnthropicMessages => "anthropic",
            agent::Api::OpenAiChat | agent::Api::OpenAiResponses => "openai",
        };
        let changes = self.rt.changes.clone();
        self.rt
            .ledger
            .observe_http_rate_limit_headers_async(pool, provider, headers, move || {
                changes.notify();
            });
    }
    pub(super) fn guard(&self, text: &str) -> Result<()> {
        require(text.len() <= 65536 && !text.contains(['\0', '\x1b']))?;
        self.redactor.inspect(text).map_err(|_| Error::Denied)?;
        guard_secret_bytes(&self.secret, text)
    }

    // HTTP chunks are not token boundaries. Keep an unfinished token outside
    // both the timer-driven coalescer and the recoverable assistant output.
    pub(super) fn record_partial(&self, next: &str) -> Result<()> {
        let mut state = self.control.partial.lock().map_err(|_| Error::Stopped)?;
        if !state.redaction_blocked && !self.token.is_cancelled() && !self.token.output_revoked() {
            let (visible, ..) = state.visible.get_or_insert_with(|| {
                (
                    VisibleOutput {
                        text: String::new(),
                        redactor: self.redactor.clone(),
                        secret: self.secret.clone(),
                    },
                    self.through,
                    self.lane.active.summary.attempt_epoch,
                    self.token.clone(),
                )
            });
            visible.text.push_str(next);
        }
        Ok(())
    }
    pub(super) fn publishable(&mut self, text: &str, finish: bool) -> Result<Option<String>> {
        let mut next = std::mem::take(&mut self.pending_text);
        next.push_str(text);
        if self.cwd.is_none() {
            require((self.output.len() + next.len()) as u64 <= MAX_ASSISTANT_FULL_TEXT_BYTES)?;
            let mut candidate = zeroize::Zeroizing::new(self.output.clone());
            candidate.push_str(&next);
            // Keep frame boundaries for hard markers without splitting entropy tokens.
            let mut partial = false;
            for result in [
                self.redactor.inspect_framed(&candidate, &self.frame_starts),
                self.redactor.inspect(&next),
            ] {
                match result {
                    Ok(()) => (),
                    Err(core::SecretFinding::HighEntropyToken) if !finish => partial = true,
                    Err(_) => return Err(Error::Rpc(ErrorCode::SecretRedactionBlocked)),
                }
            }
            guard_secret_bytes(&self.secret, &candidate)
                .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
            let tail = candidate
                .rsplit(|c: char| !c.is_ascii_graphic())
                .next()
                .unwrap_or_default();
            // Short plain words can stream immediately. Mixed identifiers and
            // incomplete credentials wait for a delimiter or the final scan.
            if !finish
                && (partial
                    || self.redactor.pending_secret_prefix(tail)
                    || !tail.is_empty() && self.secret.starts_with(tail.as_bytes())
                    || tail.len() > 16
                    || !tail
                        .bytes()
                        .enumerate()
                        .all(|(i, b)| b.is_ascii_lowercase() || i == 0 && b.is_ascii_uppercase()))
            {
                self.pending_text = next;
                return Ok(None);
            }
        }
        append_visible(&mut self.output, &next, &self.redactor, &self.secret)?;
        Ok(Some(std::mem::take(&mut *next)))
    }

    fn discard_output(&mut self) {
        use zeroize::Zeroize;
        self.control.block_partial(&self.token);
        self.pending_text.zeroize();
        self.frame_starts.clear();
        self.output.zeroize();
    }

    pub(super) fn take_visible_output(&mut self) -> VisibleOutput {
        if self.token.output_revoked() {
            self.discard_output();
        }
        self.frame_starts.clear();
        VisibleOutput {
            text: std::mem::take(&mut self.output),
            redactor: self.redactor.clone(),
            secret: self.secret.clone(),
        }
    }

    pub(super) fn native_failure(
        &mut self,
        runtime: &mut agent::TurnRuntime,
        err: Error,
    ) -> Result<agent::Stop> {
        self.native_failure_after(runtime, err, 0)
    }

    pub(super) fn native_failure_after(
        &mut self,
        runtime: &mut agent::TurnRuntime,
        err: Error,
        last_seq: u64,
    ) -> Result<agent::Stop> {
        use std::sync::atomic::Ordering::Acquire;
        // Never synthesize a 503 from quota, auth or rate-limit evidence.
        if !matches!(err, Error::Rpc(ErrorCode::BackendUnavailable))
            || self.token.is_cancelled()
            || self.control.manual_pending()
            || self.lane.draft.is_some()
            || self.lane.utility.is_some()
            || self.lane.explicit_route.is_some()
            || !self.output.is_empty()
            || !self.reasoning.is_empty()
            || self.lane.has_tool()
            || self.unknown_side_effect.load(Acquire)
            || self.redaction_blocked.get()
            || !self
                .emitted_tool_receipts
                .lock()
                .is_ok_and(|r| r.is_empty())
            || self.shadow_boundary.is_some()
        {
            return Err(err);
        }
        let state = runtime.state();
        let signal = core::FailureSignal {
            adapter_version: 1,
            origin: core::SignalOrigin::ControlChannel,
            provider: core::ProviderFamily::Platform,
            correlated_to_active_request: true,
            code: core::ProviderErrorCode::ServiceUnavailable503,
            retry_after_ms: None,
            server_forbids_retry: true,
            has_conflicting_evidence: false,
            has_unknown_write_in_flight: false,
            display_locale_hint: None,
        };
        let (next, effects) = core::SwitchoverFsm::step(
            state.clone(),
            Input::DriverFailed {
                epoch: state.epoch(),
                signal: signal.clone(),
                has_emitted_output: false,
            },
            self.now(),
        );
        // Check the reducer's actual target, including cooldown and attempted-slot exclusions.
        let Some(target) = next
            .pending_target_slot()
            .and_then(|i| state.chain().slot(i))
        else {
            return Err(err);
        };
        let fence = self.dispatch_fence(state)?;
        let source = state.chain().slot(fence.slot).ok_or(Error::Stale)?;
        let Some(engine) = self
            .rt
            .providers
            .route(&self.lane.active.summary.backend_id)
            .and_then(|r| r.native())
        else {
            return Err(err);
        };
        let Some(route) = self
            .rt
            .providers
            .route(&BackendId::new(target.backend_id.to_string()))
        else {
            return Err(err);
        };
        use crate::platform::Agent::{Agy, Claude, Codex, Gemini};
        let same_api = match engine {
            Codex => matches!(
                route.api,
                agent::Api::OpenAiChat | agent::Api::OpenAiResponses
            ),
            Claude => route.api == agent::Api::AnthropicMessages,
            _ => false,
        };
        // Reuse the registry's no-dispatch HTTP readiness and cooldown check.
        let ready = if route.native().is_none() {
            self.rt
                .providers
                .pick_internal_route(
                    Some(&route.id),
                    super::super::providers::InternalRoutePolicy::HttpOnly,
                )
                .is_some()
        } else {
            matches!(
                route.dispatch_readiness(route.live_probe().is_some_and(|l| l.direct())),
                Ok((_, agent::Ready::Ready, _))
            )
        };
        if source.backend_id == target.backend_id
            || source.pool_id == target.pool_id
            || route.native() == Some(engine)
            || (route.native().is_none() && !route.local_service() && same_api)
            || matches!((engine, route.native()), (Agy | Gemini, Some(Agy | Gemini)))
            || !ready
            || !self.current(&fence)
        {
            return Err(err);
        }
        self.lease.take();
        let stop = agent::Stop::Failed(signal);
        let event = agent::Event {
            fence,
            seq: last_seq + 1,
            origin: agent::Origin::Live,
            payload: agent::Payload::Terminal(stop.clone()),
        };
        if *state.run_state() == core::RunState::Opening {
            // Before open there is no transport request registered on the event port.
            self.project(&next, &effects, Some(&event))?;
            *runtime = agent::TurnRuntime::new(next);
        } else {
            runtime.port(self).emit(event).map_err(|_| Error::Stale)?;
        }
        Ok(stop)
    }

    pub(super) fn project(
        &mut self,
        state: &core::SwitchoverState,
        effects: &[Effect],
        event: Option<&agent::Event>,
    ) -> Result<()> {
        let mailbox = self.control.manual.clone();
        let mut owner = mailbox.lock().map_err(|_| Error::Stopped)?;
        if self.token.output_revoked() {
            self.discard_output();
            self.coalescer.reset();
        }
        if matches!(
            event.map(|e| &e.payload),
            Some(agent::Payload::Terminal(agent::Stop::Failed(signal))) if signal.server_forbids_retry && signal.origin==core::SignalOrigin::ControlChannel && signal.provider==core::ProviderFamily::Platform
        ) {
            require(owner.request.is_none())?;
        }
        let tool = self.tool(event)?;
        require(self.lane.utility.is_none() || tool.is_none())?;
        let clock = self.now();
        let mut sample = None;
        let mut late = false;
        let mut measured = self.counts;
        let mut incoming = zeroize::Zeroizing::new(String::new());
        if matches!(event.map(|e| &e.payload), Some(agent::Payload::ThinkingDelta(s)) if !s.is_empty())
        {
            self.meter
                .record(clock.as_u64(), hex_telemetry::timing::Phase::Reasoning);
        }
        for effect in effects {
            match effect {
                Effect::EmitVisibleText { text, .. } => {
                    if self.cwd.is_none() && !text.is_empty() {
                        self.frame_starts
                            .push(self.output.len() + self.pending_text.len() + incoming.len());
                    }
                    incoming.push_str(text);
                    require(!self.token.output_revoked())?;
                    self.meter.effect(clock, effect);
                }
                Effect::RecordUsage { delta, late_fenced } => {
                    late = *late_fenced || delta.request_id != self.request_id;
                    let projected =
                        project_usage(&mut self.projector, delta, self.lane.draft.is_some(), late);
                    let projected = match projected {
                        // Keep the normal lane, cancellation and output checks below.
                        Err(Error::Invalid) if self.cwd.is_some() => None,
                        other => other?,
                    };
                    if let Some((point, record)) = projected {
                        measured = record.counts;
                        if !late {
                            self.meter.record_usage(clock, delta);
                            self.actual = spend::actual(self.price.as_ref(), record);
                            self.counts = measured;
                            if delta.measurement_source == core::MeasurementSource::Exact {
                                self.has_exact_usage = true;
                            }
                        }
                        sample = Some(point);
                    }
                }
                _ => {}
            }
        }
        let finish_text = matches!(event.map(|e| &e.payload), Some(agent::Payload::Terminal(_)))
            || effects
                .iter()
                .any(|e| matches!(e, Effect::TurnTerminated { .. }));
        let mut delta = None;
        if !incoming.is_empty() || finish_text && !self.pending_text.is_empty() {
            delta = match self.publishable(&incoming, finish_text) {
                Ok(text) => text,
                Err(err) => {
                    if matches!(err, Error::Rpc(ErrorCode::SecretRedactionBlocked)) {
                        self.mark_redaction_blocked();
                    }
                    self.discard_output();
                    self.coalescer.reset();
                    return Err(err);
                }
            };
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
                // Accumulate public OpenAiChat reasoning_content (<= 64 KiB) for ReasoningFold persistence.
                (None, agent::Api::OpenAiChat) => {
                    if self.reasoning.len() < MAX_REASONING_BUFFER_BYTES {
                        let rem = MAX_REASONING_BUFFER_BYTES - self.reasoning.len();
                        let end = s.floor_char_boundary(rem);
                        self.reasoning.push_str(&s[..end]);
                    }
                    self.guard(&self.reasoning)?;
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
        let rate_source = if self.has_exact_usage {
            MeasurementSource::Exact
        } else {
            MeasurementSource::Estimated
        };
        let active = safe(metrics.active_generation_ms)?;
        let first_ttft = metrics.ttft_ms.map(safe).transpose()?;
        let ttft = first_ttft.unwrap_or(SafeU64::ZERO);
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
            let mut summary_text = std::mem::take(&mut self.reasoning);
            if summary_text.len() > MAX_REASONING_FOLD_BYTES {
                let end = summary_text.floor_char_boundary(MAX_REASONING_FOLD_BYTES);
                summary_text.truncate(end);
            }
            lane.reasoning = Some(ReasoningFold {
                summary_text,
                duration_ms: active,
                tok_per_sec: rate.filter(|v| v.is_finite()),
            });
        }
        let regular = self.lane.draft.is_none() && self.lane.utility.is_none();
        let has_control_effect = matches!(
            effects.as_slice(),
            [Effect::StartAttempt { .. }]
                | [
                    Effect::CancelAttempt { .. },
                    Effect::PersistStartIntent { .. }
                ]
        );
        let non_delta = late
            || completed
            || retiring
            || terminal
            || submitted
            || sample.is_some()
            || tool.is_some()
            || has_control_effect
            || !regular;
        let emit_gate = self.coalescer.gate();
        let _emit_guard = emit_gate.lock().map_err(|_| Error::Stopped)?;
        if let Some(next) = delta.as_deref()
            && let Err(err) = self.coalescer.check_next_text(next, |batch| {
                guard_visible(&self.redactor, &self.secret, batch)?;
                for part in delta_parts(batch)? {
                    if part.len() != batch.len() {
                        guard_visible(&self.redactor, &self.secret, part)?;
                    }
                }
                Ok(())
            })
        {
            if matches!(err, Error::Rpc(ErrorCode::SecretRedactionBlocked)) {
                self.mark_redaction_blocked();
            }
            self.discard_output();
            // Do not join a flusher waiting for the emission gate held here.
            self.coalescer.drain_all(None, rate, rate_source)?;
            return Err(err);
        }
        if regular && let Some(next) = delta.as_deref() {
            self.record_partial(next)?;
        }
        let mut flush = if !non_delta && delta.is_some() && thinking.is_none() {
            let f = self.coalescer.buffer_text(
                &self.rt,
                &self.token,
                &lane,
                delta.as_deref().unwrap_or(""),
                (first_ttft, rate, rate_source),
                false,
            )?;
            if f.is_empty() {
                self.lane = lane;
                owner.lane = Some(self.lane.clone());
                return Ok(());
            }
            f
        } else if !non_delta && thinking.is_some() && delta.is_none() {
            let f = self.coalescer.buffer_reasoning(
                &self.rt,
                &self.token,
                &lane,
                thinking.as_deref().unwrap_or(""),
                active,
                (rate, rate_source),
            )?;
            if f.is_empty() {
                self.lane = lane;
                owner.lane = Some(self.lane.clone());
                return Ok(());
            }
            f
        } else {
            let mut f = self.coalescer.drain_all(first_ttft, rate, rate_source)?;
            if let Some(t) = thinking {
                match &mut f.reasoning {
                    Some((buf, ms, r)) => {
                        buf.push_str(&t);
                        *ms = active;
                        *r = rate;
                    }
                    None => f.reasoning = Some((t, active, rate)),
                }
            }
            if let Some(d) = delta {
                match &mut f.text {
                    Some(buf) => buf.push_str(&d),
                    None => f.text = Some(d),
                }
            }
            if f.ttft_ms.is_none() && f.text.as_deref().is_some_and(|s| !s.is_empty()) {
                f.ttft_ms = self.coalescer.claim_text_ttft(first_ttft)?;
            }
            f
        };
        if flush.rate.is_none() {
            flush.rate = rate;
        }
        let notify = sample.is_some();
        let run = self.run.to_string();
        let final_rate = metrics.live_tok_s.unwrap_or(0.);
        let speed_output = if late { None } else { metrics.speed_output };
        let direct = self.cwd.is_none();
        let text =
            if completed && direct && self.lane.draft.is_none() && self.lane.utility.is_none() {
                Some(self.take_visible_output())
            } else {
                None
            };
        let through = self.through;
        let stop = self.token.clone();
        let actual = self.actual;
        let self_is_dispatched = self.dispatched;
        let providers = self.rt.providers.clone();
        let spool = self.rt.spool.clone();
        let tool_redactor = tools::redactor_with_canary(&self.secret);
        let unknown_flag = self.unknown_side_effect.clone();
        let cache_meta = (completed && direct && self.has_exact_usage)
            .then(|| self.cache_meta.clone())
            .flatten();
        let grant = self.grant()?;
        let (saved, imported) = self.rt.store.db.write(move |db| {
            let mut imported = None;
            let a = &lane.active;
            let t = &a.summary;
            if let Some(point) = sample {
                save_timed_usage(db, point, measured, active, ttft, speed_output)?;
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
                if !flush.is_empty() {
                    coalesce::emit_pending_flush(db, a, flush)?;
                }
                if let Some(meta) = cache_meta {
                    context::cache::record_cache_telemetry(db, &a.session_id, &meta, counts)?;
                }
                if let Some(text) = text {
                    grant.advance(db, &lane, "dispatched", "completed")?;
                    finish(
                        db,
                        &mut lane,
                        text,
                        (
                            safe(counts.normalize().output_total.unwrap_or(0))?,
                            active,
                            final_rate,
                        ),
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
                if !flush.is_empty() {
                    coalesce::emit_pending_flush(db, a, flush)?;
                }
                lane.observe_tool(db, spool.as_deref(), &tool_redactor, tool)?;
                if lane.active.summary.state == TurnState::PausedUnknownSideEffect {
                    unknown_flag.store(true, std::sync::atomic::Ordering::Release);
                }
                return Ok((lane, imported));
            }
            coalesce::emit_pending_flush(db, a, flush)?;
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
        if self.lane.active.summary.state == TurnState::PausedUnknownSideEffect {
            self.unknown_side_effect
                .store(true, std::sync::atomic::Ordering::Release);
        }
        if self.lane.halted || self.lane.active.summary.state == TurnState::PausedUnknownSideEffect
        {
            self.token.cancel()
        }
        if completed && self.has_exact_usage && ttft != SafeU64::ZERO && self.lane.draft.is_none() {
            usage::finish_visible_timing(
                &self.rt.store,
                &self.rt.ledger,
                format!("{}/{}/0", self.lane.attempt, self.request_id),
                ttft,
                active,
            );
        } else if notify {
            usage::notify(&self.rt.store, &self.rt.ledger);
        }
        self.rt.changes.notify();
        Ok(())
    }
}

#[cfg(test)]
mod visible_output_tests {
    use super::*;
    use proptest::{
        prelude::*,
        test_runner::{RngSeed, TestRunner},
    };

    #[test]
    fn sec8_source_and_assistant_assignment_boundaries_are_distinct() -> Result<()> {
        let scanner = core::SecretRedactor::new();
        for (key, left, right) in [
            ("token", "<html><script>const token = ", "'abc12345';"),
            (
                "session",
                "const cfg = { session: ",
                "'local-demo', mode: 'preview' };",
            ),
            ("passwd", "g5_sh_passwd=", "err,"),
        ] {
            let body = format!("{left}{right}");
            assert!(scanner.inspect_workspace_source(&body).is_ok());
            assert_eq!(
                scanner.inspect(&body),
                Err(core::SecretFinding::CredentialAssignment(key))
            );
            let mut visible = String::new();
            append_visible(&mut visible, left, &scanner, &[])?;
            assert!(append_visible(&mut visible, right, &scanner, &[]).is_err());
            assert!(visible.is_empty());
            assert!(guard_visible(&scanner, &[], &body).is_err());
        }
        for code in [
            "let token: String; let session: String;",
            "-----BEGIN CERTIFICATE-----",
            "g5_sh_passwd",
            "g5_sh_passwd_path=err,",
            "<html><script>const label = 'abc12345'; const cfg = { profile: 'local-demo', mode: 'preview' };</script>",
        ] {
            guard_visible(&scanner, &[], code)?;
        }
        Ok(())
    }

    #[test]
    fn r5_visible_output_checks_every_boundary_and_empties_on_rejection() -> Result<()> {
        let mut redactor = core::SecretRedactor::new();
        redactor.register_canary("offline-canary");
        let secret = b"offline-host-marker";
        let mut output = String::new();
        append_visible(&mut output, &"a".repeat(262_144), &redactor, secret)?;
        assert!(append_visible(&mut output, "b", &redactor, secret).is_err());
        assert!(output.is_empty());
        let mut runner = TestRunner::new(ProptestConfig {
            cases: 256,
            rng_seed: RngSeed::Fixed(0xd850_0101),
            failure_persistence: None,
            ..Default::default()
        });
        let result = runner.run(&(0..32usize, 0..32usize, 0..64usize), |(a, b, leading)| {
            for marker in [
                "password=fixturecredential",
                "offline-host-marker",
                "offline-canary",
                "AKIAIOSFODNN7EXAMPLE",
            ] {
                let left = a.min(b).min(marker.len());
                let right = a.max(b).min(marker.len());
                let mut text = "前文 ".repeat(leading);
                let mut denied = false;
                for piece in [&marker[..left], &marker[left..right], &marker[right..]] {
                    if append_visible(&mut text, piece, &redactor, secret).is_err() {
                        denied = true;
                        break;
                    }
                }
                prop_assert!(denied && text.is_empty());
            }
            Ok(())
        });
        assert!(result.is_ok(), "{result:?}");
        Ok(())
    }

    #[test]
    fn inv_v412_sec2_04_guard_visible_returns_secret_redaction_blocked() {
        let mut redactor = core::SecretRedactor::new();
        redactor.register_canary("canary-v413-marker");
        for secret in [
            "canary-v413-marker",
            "sk-ant-api03-1234567890abcdefghijklmnop",
            "ghp_1234567890abcdefghijklmnopqrstuvwxyz",
            "AKIAIOSFODNN7EXAMPLE",
            "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
            "Bearer supersecrettoken12345",
        ] {
            assert!(
                matches!(
                    guard_visible(&redactor, b"host-secret-bytes", secret),
                    Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
                ),
                "real secret must produce SecretRedactionBlocked: {secret}"
            );
        }
        assert!(matches!(
            guard_visible(
                &redactor,
                b"host-secret-bytes",
                "prefix host-secret-bytes suffix"
            ),
            Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))
        ));
    }
}

#[test]
fn inv_v414_sec6_revoked_or_blocked_partial_never_reaches_timeline() -> Result<()> {
    use crate::platform::{
        Agent,
        probe_cache::{InferenceLease, InferenceTarget},
    };
    let home = tempfile::tempdir()?;
    let store = Store::open(home.path())?;
    store.db.write(|db| {
        let bot = Bot::all(db)?
            .into_iter()
            .next()
            .ok_or(Error::Invalid)?
            .bot_id;
        let s = sessions::create(
            db,
            SessionTarget::DirectBot {
                bot_id: bot.clone(),
            },
            WorkspaceScope::Unbound,
            None,
        )?;
        let tid = TurnId::new(fresh());
        let active = Active {
            sent_effort: None,
            online: true,
            turn_id: tid.clone(),
            session_id: s.session_id.clone(),
            summary: TurnSummary {
                turn_id: tid,
                bot_id: bot,
                attempt_epoch: SafeU64::ZERO,
                backend_id: BackendId::new(fresh()),
                model_id: "fixture".into(),
                state: TurnState::Streaming,
                started_at_ms: now()?,
                finished_at_ms: None,
            },
        };
        for case in 0..4 {
            let control = Control::default();
            let token = TurnCancel::default();
            let visible =
                VisibleOutput::fixture("visible reply", if case == 0 { b"reply" } else { b"" });
            control.partial.lock().map_err(|_| Error::Stopped)?.visible =
                Some((visible, s.last_seq, SafeU64::ZERO, token.clone()));
            match case {
                0 => (),
                1 => control.block_partial(&token),
                2 => token.revoke_output(),
                _ => {
                    let revoke = TurnCancel::default();
                    let target = InferenceTarget {
                        agent: Agent::Codex,
                        backend: fresh(),
                        model: fresh(),
                        session: fresh(),
                        subject: fresh(),
                        request: fresh(),
                        protocol: agent::live::NativeProtocol::CodexAppServer,
                        mode: core::SessionPermissionMode::ReadOnlyPlan,
                        binary: core::sha256(b"fixture"),
                        installation: fresh(),
                        root: (1, 1),
                    };
                    control.bind_channel(InferenceLease::new(
                        &target,
                        std::time::Instant::now() + std::time::Duration::from_secs(60),
                        revoke.clone(),
                    ))?;
                    revoke.cancel();
                }
            }
            control.cancel();
            control.take_partial()?.append(db, &active)?;
            assert_eq!(SessionSummary::get(db, &s.session_id)?.last_seq, s.last_seq);
            assert!(
                control
                    .partial
                    .lock()
                    .map_err(|_| Error::Stopped)?
                    .visible
                    .is_none()
            );
        }
        Ok(())
    })
}
