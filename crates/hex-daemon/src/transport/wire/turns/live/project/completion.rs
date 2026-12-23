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
            let final_text = if blank { String::new() } else { text };
            let settled =
                tools::approval_broker::settled_receipts_for_turn(db, &a.session_id, &t.turn_id)?;
            let lane_call_id = lane.receipt.as_ref().map(|r| r.call_id.clone());
            let merged = merge_tool_receipts(settled, lane.receipt.clone());
            let tool_receipts = if merged.is_empty() {
                merged
            } else {
                let next_seq = s.last_seq.checked_add(1).ok_or(Error::Invalid)?;
                let probe = |body_text: String, fold: Option<ReasoningFold>| -> Result<usize> {
                    Ok(json(&TimelineEntry {
                        seq: next_seq,
                        session_id: s.session_id.clone(),
                        timestamp_ms: s.updated_at_ms,
                        kind: TimelineEntryKind::AssistantMessage {
                            bot_id: t.bot_id.clone(),
                            turn_id: t.turn_id.clone(),
                            attempt_epoch: t.attempt_epoch,
                            backend_id: t.backend_id.clone(),
                            model_id: t.model_id.clone(),
                            text: body_text,
                            reasoning_summary: fold,
                            tool_receipts: Vec::new(),
                            routing_rationale: lane.rationale.clone(),
                        },
                    })?
                    .len())
                };
                let base_bytes = probe(final_text.clone(), lane.reasoning.clone())?;
                let min_fold = lane.reasoning.as_ref().map(|f| {
                    let mut clipped = f.clone();
                    truncate_utf8_field(&mut clipped.summary_text, 272);
                    clipped
                });
                let min_bytes = probe("x… [truncated]".into(), min_fold)?;
                bound_persisted_receipts(merged, lane_call_id.as_deref(), base_bytes, min_bytes)?
            };
            let seq = sessions::append(
                db,
                &mut s,
                TimelineEntryKind::AssistantMessage {
                    bot_id: t.bot_id.clone(),
                    turn_id: t.turn_id.clone(),
                    attempt_epoch: t.attempt_epoch,
                    backend_id: t.backend_id.clone(),
                    model_id: t.model_id.clone(),
                    text: final_text,
                    reasoning_summary: lane.reasoning.clone(),
                    tool_receipts,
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

const ENTRY_LIMIT: usize = 32 * 1024;
const MAX_PERSISTED_RECEIPTS: usize = 16;
const MIN_RECEIPT_BUDGET_BYTES: usize = 4 * 1024;
const ENTRY_SAFETY_MARGIN_BYTES: usize = 1024;

fn merge_tool_receipts(
    settled: Vec<ToolReceiptSummary>,
    lane_receipt: Option<ToolReceiptSummary>,
) -> Vec<ToolReceiptSummary> {
    let mut merged: Vec<ToolReceiptSummary> = Vec::with_capacity(settled.len() + 1);
    for receipt in settled {
        if let Some(slot) = merged.iter_mut().find(|r| r.call_id == receipt.call_id) {
            *slot = receipt;
        } else {
            merged.push(receipt);
        }
    }
    if let Some(lr) = lane_receipt {
        let lane_call_id = lr.call_id.clone();
        if let Some(slot) = merged.iter_mut().find(|r| r.call_id == lane_call_id) {
            *slot = lr;
        } else {
            merged.push(lr);
        }
        if merged.len() > MAX_PERSISTED_RECEIPTS {
            if let Some(pos) = merged.iter().position(|r| r.call_id == lane_call_id)
                && pos >= MAX_PERSISTED_RECEIPTS
            {
                let preserved = merged.remove(pos);
                merged.truncate(MAX_PERSISTED_RECEIPTS - 1);
                merged.push(preserved);
            } else {
                merged.truncate(MAX_PERSISTED_RECEIPTS);
            }
        }
    } else if merged.len() > MAX_PERSISTED_RECEIPTS {
        merged.truncate(MAX_PERSISTED_RECEIPTS);
    }
    merged
}

fn truncate_utf8_field(s: &mut String, max_bytes: usize) {
    if s.len() <= max_bytes {
        return;
    }
    const ELLIPSIS: &str = "…";
    if max_bytes <= ELLIPSIS.len() {
        s.truncate(s.floor_char_boundary(max_bytes));
        return;
    }
    let cut = s.floor_char_boundary(max_bytes - ELLIPSIS.len());
    s.truncate(cut);
    s.push_str(ELLIPSIS);
}

fn truncate_opt(opt: &mut Option<String>, cap: usize, drop: bool) {
    if drop {
        *opt = None;
    } else if let Some(v) = opt {
        truncate_utf8_field(v, cap);
    }
}

fn truncate_receipt(r: &mut ToolReceiptSummary, cap: usize, drop_optional: bool) {
    truncate_utf8_field(&mut r.summary, cap);
    if let Some(t) = &mut r.affected_target {
        truncate_utf8_field(t, cap);
    }
    let Some(payload) = &mut r.payload else {
        return;
    };
    match payload {
        ToolReceiptPayload::Explore {
            op,
            path,
            pattern,
            excerpt,
            ..
        } => {
            truncate_utf8_field(op, cap);
            truncate_opt(path, cap, false);
            truncate_opt(pattern, cap, false);
            truncate_opt(excerpt, cap, drop_optional);
        }
        ToolReceiptPayload::FileEdit {
            path, diff_excerpt, ..
        } => {
            truncate_utf8_field(path, cap);
            truncate_opt(diff_excerpt, cap, drop_optional);
        }
        ToolReceiptPayload::Bash {
            command,
            cwd,
            stdout_tail,
            stderr_tail,
            ..
        } => {
            truncate_utf8_field(command, cap);
            truncate_opt(cwd, cap, false);
            truncate_opt(stdout_tail, cap, drop_optional);
            truncate_opt(stderr_tail, cap, drop_optional);
        }
        ToolReceiptPayload::Mcp {
            server,
            tool,
            input_summary,
            output_summary,
        } => {
            truncate_utf8_field(server, cap);
            truncate_utf8_field(tool, cap);
            truncate_opt(input_summary, cap, drop_optional);
            truncate_opt(output_summary, cap, drop_optional);
        }
        ToolReceiptPayload::Approval {
            tool_name,
            target,
            guardian_risk_note,
            ..
        } => {
            truncate_utf8_field(tool_name, cap);
            truncate_utf8_field(target, cap);
            truncate_opt(guardian_risk_note, cap, drop_optional);
        }
    }
}

fn bound_persisted_receipts(
    mut receipts: Vec<ToolReceiptSummary>,
    lane_call_id: Option<&str>,
    entry_base_bytes: usize,
    entry_min_bytes: usize,
) -> Result<Vec<ToolReceiptSummary>> {
    if receipts.is_empty() {
        return Ok(receipts);
    }
    let hard_ceiling = ENTRY_LIMIT.saturating_sub(entry_min_bytes + ENTRY_SAFETY_MARGIN_BYTES);
    let budget = ENTRY_LIMIT
        .saturating_sub(entry_base_bytes)
        .max(MIN_RECEIPT_BUDGET_BYTES)
        .min(hard_ceiling);
    if json(&receipts)?.len() <= budget {
        return Ok(receipts);
    }
    for &(cap, drop_optional) in &[(512, false), (160, false), (64, true)] {
        for r in &mut receipts {
            truncate_receipt(r, cap, drop_optional);
        }
        if json(&receipts)?.len() <= budget {
            return Ok(receipts);
        }
    }
    while !receipts.is_empty() && json(&receipts)?.len() > budget {
        if let Some(idx) = receipts
            .iter()
            .position(|r| lane_call_id != Some(r.call_id.as_str()))
        {
            receipts.remove(idx);
        } else {
            receipts.pop();
        }
    }
    Ok(receipts)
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
        let merged = merge_tool_receipts(settled, Some(lane_r.clone()));
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].call_id, "c1");
        assert_eq!(merged[0].summary, "lane-rich-1");
        assert_eq!(merged[0].digest, lane_r.digest);
        assert_eq!(merged[1].call_id, "c2");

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
