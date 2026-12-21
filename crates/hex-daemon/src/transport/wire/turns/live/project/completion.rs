//! Terminal projection and accounting share a write transaction. Native transports
//! additionally owe the caller verified process and group exit.
use super::*;

impl Host {
    pub(in crate::transport::wire::turns::live) fn complete(&mut self) -> Result<()> {
        let native = self.cwd.is_some();
        // Release per-turn temp directories before committing/notifying TurnCompleted
        // so subscribers observe an already-clean TMPDIR the instant completion arrives.
        drop(self.cwd.take());
        drop(self.images.take());
        if native {
            let mut lane = self.lane.clone();
            let providers = self.rt.providers.clone();
            let grant = self.grant()?;
            let text = std::mem::take(&mut self.output);
            let through = self.through;
            let count = safe(self.counts.output.unwrap_or(0))?;
            let active = safe(self.meter.metrics().active_generation_ms)?;
            let rate = self.meter.metrics().live_tok_s.unwrap_or(0.);
            let counts = self.counts;
            let cache_meta = self
                .has_exact_usage
                .then(|| self.cache_meta.clone())
                .flatten();
            let actual = self.actual;
            self.lane = self.rt.store.db.write(move |db| {
                grant.advance(db, &lane, "draining", "completed")?;
                spend::settle(db, &grant.request, actual)?;
                if let Some(meta) = cache_meta {
                    context::cache::record_cache_telemetry(
                        db,
                        &lane.active.session_id,
                        &meta,
                        counts,
                    )?;
                }
                finish(
                    db,
                    &mut lane,
                    text,
                    (count, active, rate),
                    through,
                    &providers,
                )?;
                Ok(lane)
            })?;
            self.rt.changes.notify();
        }
        // Run B3 lock-free semantic compaction strictly AFTER the terminal SQLite
        // write transaction commits and returns (`INV-ADE-19`, `INV-ADE-24`).
        if self.lane.online
            && self.lane.draft.is_none()
            && self.lane.utility.is_none()
            && let Some(host) = self.lane.resources.host.as_ref()
            && matches!(
                host.automatic_compact(&self.lane.active.session_id),
                Ok(false)
            )
        {
            let active = self.lane.active.clone();
            let _ = self.rt.store.db.write(move |db| {
                if let Ok(s) = SessionSummary::get(db, &active.session_id)
                    && !s.is_running
                {
                    let _ = context::completed(db, &s, &active.summary);
                }
                Ok(())
            });
        }
        Ok(())
    }
}
pub(super) fn finish(
    db: &Connection,
    lane: &mut Lane,
    text: String,
    (output_tokens, active_generation_ms, live_tok_per_sec): (SafeU64, SafeU64, f64),
    through: SafeU64,
    providers: &Providers,
) -> Result<()> {
    let blank = text.trim().is_empty();
    let next = if blank {
        None
    } else {
        lane.successor(db, &text)?.map(|to| (to, text.clone()))
    };
    let a = &lane.active;
    let t = &a.summary;
    let mut s = a.finish(db)?;
    let (committed_seq, owns_entry) = match (blank, &lane.receipt, lane.tool_progress) {
        (true, None, ToolProgress::Published(seq)) => {
            if let Some(fold) = lane.reasoning.as_ref() {
                sessions::complete_approval(db, &s.session_id, seq, t, fold)?;
            }
            (seq, true)
        }
        (true, None, ToolProgress::Question) => (s.last_seq, false),
        (true, None, ToolProgress::None) => return Err(Error::Invalid),
        (_, Some(r), ToolProgress::None) if r.status != ToolExecutionStatus::Committed => {
            // A rejected proposal alone is not evidence of any completed action.
            return Err(Error::Denied);
        }
        _ => {
            let seq = sessions::append(
                db,
                &mut s,
                TimelineEntryKind::AssistantMessage {
                    bot_id: t.bot_id.clone(),
                    turn_id: t.turn_id.clone(),
                    attempt_epoch: t.attempt_epoch,
                    backend_id: t.backend_id.clone(),
                    model_id: t.model_id.clone(),
                    text: if blank { String::new() } else { text },
                    reasoning_summary: lane.reasoning.clone(),
                    tool_receipts: lane.receipt.clone().into_iter().collect(),
                    routing_rationale: lane.rationale.clone(),
                },
            )?;
            (seq, true)
        }
    };
    // Switched attempts already have an import receipt. For a fresh stateless
    // turn, confirm the rebuilt history only with the committed response.
    // Do not claim a concurrent group member's intervening entries.
    if lane.state.epoch() == core::ExecutionEpoch::initial() {
        let synced = if owns_entry && committed_seq.get() == through.get() + 1 {
            committed_seq
        } else {
            through
        };
        journal::synced(db, lane, synced)?;
    }
    if !lane.online || lane.resources.host.is_none() {
        context::completed(db, &s, t)?;
    }
    a.emit(db, |seq| StreamDeltaEvent::TurnCompleted {
        session_id: a.session_id.clone(),
        turn_id: a.turn_id.clone(),
        bot_id: t.bot_id.clone(),
        attempt_epoch: t.attempt_epoch,
        seq,
        committed_seq,
        active_generation_ms,
        output_tokens: if blank { SafeU64::ZERO } else { output_tokens },
        live_tok_per_sec: if live_tok_per_sec.is_finite() {
            live_tok_per_sec
        } else {
            0.0
        },
    })?;
    if let Some((to, text)) = next {
        lane.relay(db, &mut s, to, text, providers)?;
    }
    Ok(())
}
