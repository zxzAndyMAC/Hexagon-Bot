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
            let text = self.take_visible_output();
            let through = self.through;
            let count = safe(self.counts.normalize().output_total.unwrap_or(0))?;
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
    text: VisibleOutput,
    (output_tokens, active_generation_ms, live_tok_per_sec): (SafeU64, SafeU64, f64),
    through: SafeU64,
    providers: &Providers,
) -> Result<()> {
    let a = &lane.active;
    let emitted = super::emitted_tool_receipts_for_turn(db, &a.session_id, &a.turn_id)?;
    let confirmed = emitted.iter().any(|r| {
        r.status == ToolExecutionStatus::Committed
            && r.digest.as_ref().is_some_and(|d| d.as_str() == "settled")
    });
    let (content, prior, remaining) = super::pending_projection(
        db,
        a,
        through,
        emitted,
        lane.receipt.as_ref(),
        &text,
        Some(lane),
    )?;
    let blank = content.text.trim().is_empty();
    if lane.receipt.is_some()
        && matches!(lane.tool_progress, ToolProgress::None)
        && prior.is_none()
        && !content
            .receipts
            .iter()
            .any(|r| r.status == ToolExecutionStatus::Committed)
    {
        // A rejected proposal alone is not evidence of any completed action.
        return Err(Error::Denied);
    }
    let session = SessionSummary::get(db, &a.session_id)?;
    let coordinated = group_tasks::coordinator::group(db, &session)?.is_some();
    let next = if blank || coordinated {
        None
    } else {
        // Relay uses the verified original suffix, independent of the storage budget.
        lane.successor(db, remaining)?
            .map(|to| (to, remaining.to_owned()))
    };
    let a = &lane.active;
    let t = &a.summary;
    let mut s = a.finish(db)?;
    let (committed_seq, owns_entry) = if content.is_empty() {
        if let Some(seq) = prior {
            if matches!(lane.tool_progress, ToolProgress::Published(id) if id == seq)
                && let Some(fold) = content.reasoning.as_ref()
            {
                sessions::complete_approval(db, &s.session_id, seq, t, fold)?;
            }
            // An engine may end immediately after accepting a steer, without further text.
            let ends_on_steer=s.last_seq>seq && db.query_row(
                "SELECT EXISTS(SELECT 1 FROM wire_timeline WHERE session=? AND seq=? AND json_extract(body,'$.kind.steered_turn_id')=?)",
                rusqlite::params![a.session_id.as_str(),s.last_seq.get() as i64,a.turn_id.as_str()],|r|r.get::<_,bool>(0))?;
            (if ends_on_steer { s.last_seq } else { seq }, true)
        } else if confirmed
            || matches!(lane.tool_progress, ToolProgress::Question)
            || !a.effects(db)?.is_empty()
        {
            (s.last_seq, false)
        } else {
            return Err(Error::Invalid);
        }
    } else {
        let seq = sessions::append(
            db,
            &mut s,
            TimelineEntryKind::AssistantMessage {
                interrupted: false,
                full_text_bytes: None,
                full_text_sha256: None,
                bot_id: t.bot_id.clone(),
                turn_id: t.turn_id.clone(),
                attempt_epoch: t.attempt_epoch,
                backend_id: t.backend_id.clone(),
                model_id: t.model_id.clone(),
                text: content.text,
                reasoning_summary: content.reasoning,
                tool_receipts: content.receipts,
                routing_rationale: lane.rationale.clone(),
            },
        )?;
        (seq, true)
    };
    // Switched attempts already have an import receipt. For a fresh stateless
    // turn, confirm the rebuilt history only with the committed response.
    // Do not claim a concurrent group member's intervening entries.
    if lane.state.epoch() == core::ExecutionEpoch::initial() {
        let own_count: i64 = db.query_row(
            "SELECT count(*) FROM wire_timeline WHERE session=? AND seq>? AND seq<? AND (json_extract(body,'$.kind.steered_turn_id')=?4 OR (json_extract(body,'$.kind.kind')='assistant_message' AND json_extract(body,'$.kind.turn_id')=?4))",
            rusqlite::params![a.session_id.as_str(),through.get() as i64,committed_seq.get() as i64,a.turn_id.as_str()],|row|row.get(0))?;
        let synced = if owns_entry && committed_seq.get() == through.get() + 1 + own_count as u64 {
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
    if coordinated {
        CoordinatorWaveState::finish(db, &a.session_id, t, &text.text, false)?;
    }
    if let Some((to, text)) = next {
        lane.relay(db, &mut s, to, text, providers)?;
    }
    Ok(())
}

#[cfg(test)]
const MAX_PERSISTED_RECEIPTS: usize = 16;

#[cfg(test)]
fn merge_tool_receipts(
    settled: Vec<ToolReceiptSummary>,
    lane_receipt: Option<ToolReceiptSummary>,
) -> Vec<ToolReceiptSummary> {
    super::merge_emitted_and_settled(Vec::new(), settled, lane_receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_receipt(call_id: &str, summary: &str, cmd: &str) -> ToolReceiptSummary {
        ToolReceiptSummary {
            call_id: call_id.into(),
            tool_name: "native_command".into(),
            tier: ToolExecutionTier::WriteOrCommandCard,
            status: ToolExecutionStatus::Committed,
            summary: summary.into(),
            digest: None,
            affected_target: Some(cmd.into()),
            payload: Some(ToolReceiptPayload::Bash {
                command: cmd.into(),
                cwd: Some("/workspace".into()),
                exit_code: Some(0),
                duration_ms: Some(12.into()),
                stdout_tail: Some(cmd.into()),
                stderr_tail: None,
            }),
        }
    }

    #[test]
    fn merge_deduplicates_preserving_order_and_lane_receipt() {
        let settled = vec![
            mk_receipt("c1", "settled-1", "echo 1"),
            mk_receipt("c2", "settled-2", "echo 2"),
        ];
        let mut lane_r = mk_receipt("c1", "lane-rich-1", "echo lane");
        lane_r.digest = Some("a".repeat(64).into());
        let merged = merge_tool_receipts(settled.clone(), Some(lane_r.clone()));
        assert_eq!(merged, settled);

        let mut prior = settled[0].clone();
        prior.status = ToolExecutionStatus::Failed;
        assert_eq!(
            merge_tool_receipts(vec![prior.clone()], Some(lane_r.clone())),
            [prior.clone()]
        );
        prior.status = ToolExecutionStatus::Running;
        assert_eq!(
            merge_tool_receipts(vec![prior], Some(lane_r.clone())),
            [lane_r]
        );

        let distinct = merge_tool_receipts(
            vec![mk_receipt("c1", "s1", "echo 1")],
            Some(mk_receipt("c9", "lane-9", "echo 9")),
        );
        assert_eq!(distinct.len(), 2);
        assert_eq!(distinct[0].call_id, "c1");
        assert_eq!(distinct[1].call_id, "c9");
    }

    #[test]
    fn guardrail_caps_count_and_stays_below_entry_limit_with_multibyte_utf8()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let huge = "你好世界🚀".repeat(600);
        let settled: Vec<_> = (0..22)
            .map(|i| mk_receipt(&format!("c-{i}"), &huge, &huge))
            .collect();
        let lane_r = mk_receipt("lane-tail", &huge, &huge);
        let merged = merge_tool_receipts(settled, Some(lane_r));
        assert_eq!(merged.len(), MAX_PERSISTED_RECEIPTS);
        assert!(merged.iter().any(|r| r.call_id == "lane-tail"));

        let bounded = bound_persisted_receipts(merged, Some("lane-tail"), 20_000, 1_000)?;
        assert!(!bounded.is_empty());
        assert!(bounded.len() <= MAX_PERSISTED_RECEIPTS);
        let serialized_len = json(&bounded)?.len();
        assert!(
            20_000 + serialized_len <= ENTRY_LIMIT,
            "entry bytes {} exceeded ENTRY_LIMIT {}",
            20_000 + serialized_len,
            ENTRY_LIMIT
        );
        Ok(())
    }
}
