//! Summaries replace only a bot's visible prompt prefix, never the canonical timeline.
use super::*;
use hex_core::{
    PrivacyShield, Revision, SecretRedactor, Seq,
    condenser::{MAX_SUMMARY_BYTES, SummaryContext, validate_summary},
    plan_anchor::{
        MAX_PLAN_ANCHOR_BYTES, PlanCard as CorePlanCard, PlanStep as CorePlanStep,
        PlanVersion as CorePlanVersion,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

/// Hard timeout budget for online semantic compaction inference (`15s`, `P0-7`).
pub const SEMANTIC_COMPACT_TIMEOUT: Duration = Duration::from_secs(15);

static COMPACT_DEADLINE_MS: AtomicU64 = AtomicU64::new(15_000);

fn background_utility_backend(db: &Connection) -> Result<Option<BackendId>> {
    Ok(db
        .query_row(
            "SELECT backend FROM background_utility_route WHERE singleton=1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(BackendId::new))
}

/// Unified online compaction route selector shared identically by automatic compaction and
/// manual `CompactSessionContext` (`P0-7`, `INV-ADE-24`):
/// 1. Prefer `background_utility_route` whenever configured.
/// 2. Otherwise, in real production / enrolled service hosts (`providers.dynamic() == true`),
///    fall back to the session/bot's active online non-native route (`selected(db, s, &bot)`).
/// 3. Legacy `--loopback-v1` synthetic fixtures (`providers.dynamic() == false`) keep offline
///    compaction when `background_utility_route` is unset.
pub(in crate::transport::wire) fn resolve_online_backend(
    db: &Connection,
    s: &SessionSummary,
    b: &BotId,
    providers: &Providers,
) -> Result<Option<BackendId>> {
    if let Some(backend) = background_utility_backend(db)? {
        return Ok(Some(backend));
    }
    if !providers.dynamic() {
        return Ok(None);
    }
    if let Ok(bot) = Bot::get(db, b)
        && let Ok(slot) = selected(db, s, &bot)
        && providers
            .pick_internal_route(
                Some(&slot.backend_id),
                turns::providers::InternalRoutePolicy::HttpOnly,
            )
            .is_some()
    {
        return Ok(Some(slot.backend_id));
    }
    Ok(providers
        .pick_internal_route(None, turns::providers::InternalRoutePolicy::HttpOnly)
        .map(|route| route.id.clone()))
}

pub(in crate::transport::wire) fn compact_deadline() -> Duration {
    Duration::from_millis(COMPACT_DEADLINE_MS.load(Ordering::Acquire).max(1))
}

/// RAII guard overriding the online semantic compaction hard deadline (e.g. `120ms` in tests)
/// and restoring the previous value (`15s` default) on drop.
pub struct ScopedCompactDeadline(u64);

impl ScopedCompactDeadline {
    #[must_use]
    pub fn set(deadline: Duration) -> Self {
        let ms = deadline.as_millis().clamp(1, u128::from(u64::MAX)) as u64;
        let prev = COMPACT_DEADLINE_MS.swap(ms, Ordering::AcqRel);
        Self(prev)
    }
}

impl Drop for ScopedCompactDeadline {
    fn drop(&mut self) {
        COMPACT_DEADLINE_MS.store(self.0, Ordering::Release);
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Digest {
    pub goal: String,
    pub outcome: String,
    #[serde(default)]
    pub focus: String,
}

/// Structured 6-field semantic compaction JSON validated by A2 `hex_core::condenser::validate_summary`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::transport::wire) struct SemanticDigest {
    pub goal: String,
    pub approved_plan_ref: String,
    pub architecture_decisions: Vec<String>,
    pub touched_files: Vec<String>,
    pub verified_tests: Vec<String>,
    pub open_issues: Vec<String>,
}

/// Generation stamp captured before compaction and re-verified inside the commit transaction
/// so stale or superseded results are discarded with 0 writes (`INV-ADE-24`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::transport::wire) struct CompactionStamp {
    pub scope_id: String,
    pub session_id: String,
    pub bot_id: String,
    pub workspace_generation: u64,
    pub through_seq: u64,
    pub masked_through_seq: Option<u64>,
    pub plan_id: String,
    pub plan_revision: u64,
}

#[derive(Default)]
pub(super) struct Transcript {
    previous: Digest,
    previous_raw: Option<String>,
    previous_semantic: Option<SemanticDigest>,
    lines: Vec<(&'static str, String)>,
    size: u64,
    units: u64,
    bytes: usize,
    through: u64,
    own: bool,
    legacy_history: bool,
}

pub(super) fn saved(db: &Connection, id: &SessionId, bot: &BotId) -> Result<Transcript> {
    let act = epochs::active_for_bot(db, id, bot)?;
    let saved = db
        .query_row(
            "SELECT through_seq,body FROM context_summaries WHERE session=? AND bot=?",
            params![id.as_str(), bot.as_str()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let mut t = Transcript::default();
    if let Some((seq, body)) = saved {
        let seq_u64: u64 = seq.try_into().map_err(|_| Error::Invalid)?;
        if act.boundary_seq == 0 || seq_u64 > act.boundary_seq {
            t.through = seq_u64;
            t.bytes = body.len() + 1;
            t.size = body.chars().count() as u64;
            t.units = units(&body);
            if let Ok(sem) = serde_json::from_str::<SemanticDigest>(&body) {
                t.previous = Digest {
                    goal: sem.goal.clone(),
                    outcome: sem.verified_tests.join("; "),
                    focus: sem.open_issues.join("; "),
                };
                t.previous_semantic = Some(sem);
                t.previous_raw = Some(body);
            } else {
                t.previous = decode(body)?;
            }
        }
    }
    if t.through <= act.boundary_seq && act.boundary_seq > 0 {
        t.through = act.boundary_seq;
        if let Some(ref cap_id) = act.capsule_id
            && let Some(cap_body) = epochs::active_capsule_digest_json(db, cap_id)?
        {
            t.bytes = cap_body.len() + 1;
            t.size = cap_body.chars().count() as u64;
            t.units = units(&cap_body);
            t.previous_raw = Some(cap_body);
        }
    }
    t.legacy_history = act.boundary_seq == 0 && t.through == 0 && t.previous.goal.is_empty();
    Ok(t)
}

// Decode each row once for a group. Visibility, ownership and saved prefixes
// are per recipient, including when a member has never received a turn.
pub(super) fn read_many(
    db: &Connection,
    s: &SessionSummary,
    bots: &[BotId],
    end: u64,
    include_goal: bool,
) -> Result<Vec<Transcript>> {
    let mut transcripts = bots
        .iter()
        .map(|b| saved(db, &s.session_id, b))
        .collect::<Result<Vec<_>>>()?;
    // Handoff may stop at an earlier completion than a late card included
    // in a saved summary. Rebuild that prefix from the append-only timeline,
    // never crossing below the active context epoch boundary.
    for (bot, t) in bots.iter().zip(&mut transcripts) {
        if t.through > end {
            let bseq = epochs::active_for_bot(db, &s.session_id, bot)?.boundary_seq;
            *t = Transcript {
                through: bseq.min(end),
                legacy_history: bseq == 0,
                ..Default::default()
            };
        }
    }
    let through = transcripts.iter().map(|t| t.through).min().unwrap_or(end);
    if through == end {
        return Ok(transcripts);
    }
    let legacy = if through == 0 {
        w3_work::through(db, &s.session_id)?
    } else {
        0
    };
    let mut q = db.prepare_cached(
        "SELECT t.body,r.body FROM wire_timeline t LEFT JOIN wire_records r
         ON r.kind=? AND r.id=t.session || '/' || t.seq
         WHERE t.session=? AND t.seq>? AND t.seq<=? ORDER BY t.seq DESC",
    )?;
    for row in q.query_map(
        params![
            routing::GroupDelivery::NAME,
            s.session_id.as_str(),
            through as i64,
            end as i64
        ],
        |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?)),
    )? {
        let (body, delivery) = row?;
        let entry = sessions::history_entry(db, &s.session_id, body)?;
        if matches!(entry.kind, TimelineEntryKind::WorkspaceChanged { .. }) {
            break;
        }
        let delivery = delivery.map(decode::<routing::GroupDelivery>).transpose()?;
        let pending = include_goal && s.is_running && entry.seq == s.last_seq;
        for (bot, t) in bots.iter().zip(&mut transcripts) {
            if entry.seq.get() > t.through {
                let received = delivery.as_ref().map(|d| d.bots.contains(bot));
                let old = t.through == 0 && entry.seq.get() <= legacy;
                t.observe(&entry.kind, bot, received, pending, old);
            }
        }
    }
    for t in &mut transcripts {
        t.lines.reverse();
    }
    Ok(transcripts)
}

pub(super) fn read(
    db: &Connection,
    s: &SessionSummary,
    bot: &BotId,
    end: u64,
    include_goal: bool,
) -> Result<Transcript> {
    read_many(db, s, std::slice::from_ref(bot), end, include_goal)?
        .pop()
        .ok_or(Error::Invalid)
}

// Without a model tokenizer, allow four ASCII characters or one Unicode
// scalar per token so UTF-8 history compacts before the rendered byte limit.
fn units(text: &str) -> u64 {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 4 }).sum()
}

impl Transcript {
    fn observe(
        &mut self,
        kind: &TimelineEntryKind,
        bot: &BotId,
        received: Option<bool>,
        pending: bool,
        legacy: bool,
    ) {
        let (role, text) = match kind {
            TimelineEntryKind::AssistantMessage {
                bot_id,
                text,
                tool_receipts,
                ..
            } if bot_id == bot => {
                // A receipt owns the preceding goal, but contributes no assistant prose.
                if text.trim().is_empty() {
                    self.own |= !tool_receipts.is_empty();
                    return;
                }
                self.own = true;
                ("assistant", text)
            }
            TimelineEntryKind::AssistantMessage { text, .. }
                if received == Some(true) && (self.own || pending) =>
            {
                self.own = false;
                ("relay", text)
            }
            TimelineEntryKind::UserMessage {
                text,
                mentions,
                steered_turn_id,
                ..
            } => {
                let visible = received
                    .unwrap_or_else(|| mentions.is_empty() || mentions.contains(bot))
                    && (self.own || pending);
                if steered_turn_id.is_none() {
                    self.own = false;
                }
                if !visible {
                    return;
                }
                ("user", text)
            }
            _ => return,
        };
        let marked;
        let text = if matches!(
            kind,
            TimelineEntryKind::AssistantMessage {
                interrupted: true,
                ..
            }
        ) {
            marked = super::response_text(text.clone(), true);
            &marked
        } else {
            text
        };
        let short;
        let text = if legacy {
            short = extract(text, None);
            &short
        } else {
            text
        };
        self.size += (role.len() + text.chars().count() + 2) as u64;
        self.units += (role.len() + 2) as u64 + units(text);
        if self.bytes <= HISTORY_BYTES {
            self.lines.push((role, text.clone()));
        } else if role == "user" && (self.legacy_history || self.previous.goal.is_empty()) {
            self.previous.goal = extract(text, None);
        }
        self.bytes += text.len() + role.len() + 2;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub(super) fn size(&self) -> u64 {
        self.size
    }

    pub(super) fn conversation(&self, goal: Option<&str>) -> (u64, usize) {
        let count = self.units + goal.map_or(0, |text| units(text) + 6);
        (count.div_ceil(4), self.bytes)
    }

    pub(super) fn history(&self) -> Result<String> {
        if self.bytes > HISTORY_BYTES {
            return Err(Error::Exhausted);
        }
        let mut lines = vec![];
        let has_prev_digest = !self.previous.goal.is_empty()
            || !self.previous.outcome.is_empty()
            || !self.previous.focus.is_empty();
        if let Some(raw) = &self.previous_raw {
            lines.push(raw.clone());
        } else if has_prev_digest {
            lines.push(json(&self.previous)?);
        }
        lines.extend(
            self.lines
                .iter()
                .map(|(role, text)| format!("{role} {text}")),
        );
        Ok(lines.join("\n"))
    }
}

pub(in crate::transport::wire) fn history(
    db: &Connection,
    s: &SessionSummary,
    b: &BotId,
) -> Result<String> {
    read(db, s, b, s.last_seq.get(), false)?.history()
}

pub(super) fn focus(hint: Option<&str>) -> Result<Option<&str>> {
    let hint = hint.map(str::trim).filter(|h| !h.is_empty());
    if let Some(h) = hint {
        valid(h.len() <= 512)?;
        clean(h)?;
    }
    Ok(hint)
}

// Extract intent, focus evidence and final outcome on word/Unicode boundaries.
pub(super) fn extract(text: &str, hint: Option<&str>) -> String {
    if text.chars().count() <= 144 {
        return text.trim().to_owned();
    }
    // Keep complete short clauses, or a bounded passage for unpunctuated prose.
    let mut clauses = text
        .split_inclusive(['.', '!', '?', '\n', '。', '！', '？'])
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let first = clauses.next().unwrap_or_default();
    let last = clauses.next_back().unwrap_or(first);
    let mut parts = vec![first.chars().take(64).collect::<String>()];
    if let Some(h) = hint
        && let Some((_, rest)) = text.split_once(h)
    {
        let phrase = format!("{h}{}", rest.chars().take(48).collect::<String>());
        if !parts[0].contains(&phrase) {
            parts.push(phrase);
        }
    }
    let suffix = last.char_indices().rev().nth(47).map_or(0, |(i, _)| i);
    if last != first || last.chars().count() > 64 {
        parts.push(last[suffix..].to_owned());
    }
    parts.join(" … ")
}

// Only a recognized leading address is metadata. Never rewrite the timeline
// or exempt the remainder of the message from the usual summary checks.
pub(super) fn relay_text<'a>(text: &'a str, members: &[BotId]) -> Cow<'a, str> {
    if let Some((word, id)) = routing::address(text)
        && members.contains(&BotId::new(id.to_string()))
    {
        return Cow::Owned(text.replacen(word, "@member", 1));
    }
    Cow::Borrowed(text)
}

fn summary_text<'a>((role, text): &'a (&str, String), members: &[BotId]) -> Cow<'a, str> {
    if *role == "assistant"
        && let Some(plan) = w3_work::plan_body(text)
    {
        return Cow::Borrowed(plan);
    }
    if matches!(*role, "assistant" | "relay") {
        relay_text(text, members)
    } else {
        Cow::Borrowed(text)
    }
}

impl Transcript {
    fn offline(&self, hint: Option<&str>, members: &[BotId]) -> Digest {
        let last = |role| {
            self.lines
                .iter()
                .rev()
                .find(|(r, _)| *r == role)
                .map(|line| summary_text(line, members))
        };
        let evidence = hint
            .and_then(|h| self.lines.iter().rev().find(|(_, v)| v.contains(h)))
            .map(|line| summary_text(line, members));
        let mut goal = self.previous.goal.clone();
        if let Some(latest) = last("user").or_else(|| last("relay")).as_deref() {
            let first = if goal.is_empty() {
                self.lines
                    .iter()
                    .find(|(r, _)| *r == "user")
                    .map_or(latest, |(_, v)| v.as_str())
            } else {
                &goal
            };
            goal = if first == latest {
                extract(latest, hint)
            } else {
                format!("{} / {}", extract(first, hint), extract(latest, None))
            };
        }
        Digest {
            goal,
            outcome: last("assistant")
                .as_deref()
                .map_or_else(|| self.previous.outcome.clone(), |v| extract(v, hint)),
            focus: {
                let mut base = evidence.as_deref().map_or_else(
                    || hint.unwrap_or(&self.previous.focus).to_owned(),
                    |v| extract(v, hint),
                );
                if let Some(prev) = &self.previous_semantic {
                    let mut carry = Vec::new();
                    if !prev.touched_files.is_empty() {
                        let files: Vec<&str> = prev
                            .touched_files
                            .iter()
                            .filter_map(|p| std::path::Path::new(p).file_name()?.to_str())
                            .collect();
                        if !files.is_empty() {
                            carry.push(format!("files: {}", files.join(", ")));
                        }
                    }
                    if !prev.architecture_decisions.is_empty() {
                        carry.push(format!(
                            "decisions: {}",
                            prev.architecture_decisions.join("; ")
                        ));
                    }
                    if !carry.is_empty() {
                        let extra = carry.join(" | ");
                        if !base.contains(&extra) {
                            let candidate = if base.is_empty() {
                                extra
                            } else {
                                format!("{base} | {extra}")
                            };
                            if clean(&candidate).is_ok() {
                                base = candidate;
                            }
                        }
                    }
                }
                base
            },
        }
    }
    pub(super) fn previous_semantic(&self) -> Option<&SemanticDigest> {
        self.previous_semantic.as_ref()
    }
    pub(super) fn semantic_prompt(
        &self,
        approved_plan_ref: &str,
        hint: Option<&str>,
    ) -> Result<Option<String>> {
        let mut messages = vec![];
        let mut bytes = 0;
        for (role, text) in self.lines.iter().rev() {
            bytes += text.len();
            if bytes > 24576 {
                break;
            }
            messages.push((role, text));
        }
        // A long answer can exhaust the whole prompt budget. Fall back to the
        // local extractor instead of charging for an empty transcript.
        if messages.is_empty() {
            return Ok(None);
        }
        messages.reverse();
        json(&serde_json::json!({
            "task": "Summarize the transcript as strict 6-field JSON (<= 4096 bytes) with exact keys: goal (string), approved_plan_ref (exact string provided), architecture_decisions (string[]), touched_files (string[]), verified_tests (string[]), open_issues (string[]). Preserve prior touched_files and architecture_decisions. Return JSON only, with zero secrets or private reasoning.",
            "approved_plan_ref": approved_plan_ref,
            "focus_hint": hint,
            "previous": self.previous,
            "previous_semantic": self.previous_semantic,
            "messages": messages
        })).map(Some)
    }
}

/// Runs an online summarization callback on a detached thread with a true hard deadline
/// (`recv_timeout`), signalling cancellation immediately on timeout without waiting for a hung
/// upstream (`P0-7`).
pub(super) fn run_bounded_online_summary<F>(timeout: Duration, runner: F) -> Option<String>
where
    F: FnOnce(Arc<AtomicBool>) -> Option<String> + Send + 'static,
{
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_worker = cancel.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("semantic-compact".into())
        .spawn(move || {
            let res = runner(cancel_worker);
            let _ = tx.send(res);
        });
    if spawned.is_err() {
        return None;
    }
    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(_) => {
            cancel.store(true, Ordering::Release);
            None
        }
    }
}

/// Preserves key `architecture_decisions` and `touched_files` from a previous semantic summary
/// across repeated re-compaction rounds while guaranteeing serialized JSON stays `<= 4 KiB`.
pub(super) fn merge_previous_semantic(
    prev: Option<&SemanticDigest>,
    raw_json: &str,
) -> Option<String> {
    let cleaned = strip_json_fence(raw_json);
    let Some(prev) = prev else {
        return (cleaned.len() <= MAX_SUMMARY_BYTES).then(|| cleaned.to_owned());
    };
    let mut next: SemanticDigest = serde_json::from_str(cleaned).ok()?;
    for decision in &prev.architecture_decisions {
        if !decision.trim().is_empty() && !next.architecture_decisions.contains(decision) {
            next.architecture_decisions.push(decision.clone());
        }
    }
    for file in &prev.touched_files {
        if !file.trim().is_empty() && !next.touched_files.contains(file) {
            next.touched_files.push(file.clone());
        }
    }
    loop {
        let serialized = serde_json::to_string(&next).ok()?;
        if serialized.len() <= MAX_SUMMARY_BYTES {
            return Some(serialized);
        }
        if !next.open_issues.is_empty() {
            next.open_issues.pop();
        } else if !next.verified_tests.is_empty() {
            next.verified_tests.pop();
        } else if next.architecture_decisions.len() > prev.architecture_decisions.len() {
            next.architecture_decisions.pop();
        } else if next.touched_files.len() > prev.touched_files.len() {
            next.touched_files.pop();
        } else {
            return None;
        }
    }
}

pub(in crate::transport::wire) fn capture_compaction_stamp(
    db: &Connection,
    s: &SessionSummary,
    bot: &BotId,
    through: u64,
) -> Result<CompactionStamp> {
    let scope_id = s
        .workspace
        .scope_id()
        .map_or_else(|| "unbound".to_owned(), |id| id.as_str().to_owned());
    let ws_gen = speculative::workspace_generation(db, s)?.max(0) as u64;
    let masked = cache::read_masked_through_seq(db, &s.session_id)?.map(Seq::get);
    let (plan_id, plan_revision) = match w3_work::latest_approved_plan(db, s)? {
        Some((card, rev)) => (card.plan_id.as_str().to_owned(), rev),
        None => (String::new(), 0),
    };
    Ok(CompactionStamp {
        scope_id,
        session_id: s.session_id.as_str().to_owned(),
        bot_id: bot.as_str().to_owned(),
        workspace_generation: ws_gen,
        through_seq: through,
        masked_through_seq: masked,
        plan_id,
        plan_revision,
    })
}

fn strip_json_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .and_then(|rest| rest.strip_suffix("```"))
        .unwrap_or(trimmed);
    stripped.trim()
}

/// Validates a 6-field JSON semantic summary against live DB state via A2 `validate_summary`.
///
/// Returns `Ok(Some(exact_json))` only when valid, `<= 4 KiB`, secret/privacy clean, and
/// matching the live `(scope, session, bot, workspace_generation, through_seq, plan_anchor)`.
pub(in crate::transport::wire) fn validate_semantic_against_db(
    db: &Connection,
    s: &SessionSummary,
    bot: &BotId,
    through: u64,
    raw_json: &str,
) -> Result<Option<String>> {
    let cleaned = strip_json_fence(raw_json);
    if cleaned.len() > MAX_SUMMARY_BYTES {
        return Ok(None);
    }
    let stamp = capture_compaction_stamp(db, s, bot, through)?;
    let plan_opt = w3_work::latest_approved_plan(db, s)?;
    let shield = PrivacyShield::absent();
    let redactor = SecretRedactor::new();

    if let Some((card, rev)) = plan_opt {
        let version = CorePlanVersion {
            scope_id: stamp.scope_id.as_str(),
            session_id: stamp.session_id.as_str(),
            plan_id: card.plan_id.as_str(),
            revision: Revision::new(rev.saturating_add(1)),
        };
        let core_card = CorePlanCard {
            version,
            approved: true,
            title: card.title.as_str(),
            steps: card
                .steps
                .iter()
                .map(|st| CorePlanStep {
                    step_id: st.step_id.as_str(),
                    summary: st.summary.as_str(),
                    completed: st.completed,
                    evidence: st.evidence_summary.as_deref(),
                })
                .collect(),
        };
        let Ok(anchor) = core_card.anchor(version, MAX_PLAN_ANCHOR_BYTES) else {
            return Ok(None);
        };
        let ctx = SummaryContext {
            scope_id: stamp.scope_id.as_str(),
            session_id: stamp.session_id.as_str(),
            bot_id: stamp.bot_id.as_str(),
            workspace_generation: stamp.workspace_generation,
            through_seq: Seq::new(stamp.through_seq),
            masked_through_seq: stamp.masked_through_seq.map(Seq::new),
            anchor: Some(&anchor),
        };
        return Ok(validate_summary(cleaned, ctx, ctx, &shield, &redactor)
            .ok()
            .map(str::to_owned));
    }

    let ctx = SummaryContext {
        scope_id: stamp.scope_id.as_str(),
        session_id: stamp.session_id.as_str(),
        bot_id: stamp.bot_id.as_str(),
        workspace_generation: stamp.workspace_generation,
        through_seq: Seq::new(stamp.through_seq),
        masked_through_seq: stamp.masked_through_seq.map(Seq::new),
        anchor: None,
    };
    Ok(validate_summary(cleaned, ctx, ctx, &shield, &redactor)
        .ok()
        .map(str::to_owned))
}

pub(in crate::transport::wire) fn save_semantic(
    db: &Connection,
    s: &SessionSummary,
    b: &BotId,
    through: u64,
    validated_json: &str,
) -> Result<()> {
    valid(validated_json.len() <= MAX_SUMMARY_BYTES)?;
    db.execute(
        "INSERT OR REPLACE INTO context_summaries VALUES(?,?,?,?)",
        params![
            s.session_id.as_str(),
            b.as_str(),
            through as i64,
            validated_json
        ],
    )?;
    cache::save_masked_through_seq(db, &s.session_id, None)?;
    Ok(())
}

pub(super) fn digest(
    db: &Connection,
    s: &SessionSummary,
    b: &BotId,
    members: &[BotId],
    through: SafeU64,
    hint: Option<&str>,
) -> Result<Digest> {
    let addresses = match s.target {
        SessionTarget::GroupChat { .. } => members,
        SessionTarget::DirectBot { .. } => &[],
    };
    Ok(read(db, s, b, through.get(), false)?.offline(hint, addresses))
}

impl Digest {
    pub(super) fn checked(&self) -> Result<String> {
        for value in [&self.goal, &self.outcome, &self.focus] {
            if !value.is_empty() {
                clean(value)?;
            }
        }
        let body = json(self)?;
        valid(body.len() <= 4096)?;
        Ok(body)
    }

    pub(super) fn shrinks(&self, size: u64) -> bool {
        self.checked()
            .is_ok_and(|s| (s.chars().count() as u64) < size)
    }
}

pub(super) fn derive_offline_digest(
    db: &Connection,
    s: &SessionSummary,
    t: &Transcript,
) -> Result<Digest> {
    let addresses = match &s.target {
        SessionTarget::GroupChat { group_id } => Group::get(db, group_id)?.member_bot_ids,
        SessionTarget::DirectBot { .. } => vec![],
    };
    Ok(t.offline(None, &addresses))
}

pub(super) fn save(
    db: &Connection,
    s: &SessionSummary,
    b: &BotId,
    through: u64,
    d: &Digest,
) -> Result<()> {
    let body = d.checked()?;
    db.execute(
        "INSERT OR REPLACE INTO context_summaries VALUES(?,?,?,?)",
        params![s.session_id.as_str(), b.as_str(), through as i64, body],
    )?;
    cache::save_masked_through_seq(db, &s.session_id, None)?;
    Ok(())
}

pub(super) fn automatic(
    db: &Connection,
    s: &SessionSummary,
    b: &BotId,
    through: u64,
    t: &Transcript,
) -> Result<bool> {
    if t.lines.is_empty() {
        return Ok(false);
    }
    if through == s.last_seq.get() && speculative::try_activate(db, s, b, t, None)? {
        return Ok(true);
    }
    let d = derive_offline_digest(db, s, t)?;
    if d.shrinks(t.size) {
        save(db, s, b, through, &d)?;
        return Ok(true);
    }
    Ok(false)
}

/// Runs default production automatic compaction **completely outside** any SQLite write
/// transaction by passing the host [`Kernel`] directly (zero process registries), using the
/// unified [`resolve_online_backend`] selector (`background_utility_route` -> active online
/// route), hard `recv_timeout(deadline)` cutoff (`15s` default) with `TurnHost` cancellation,
/// and a short CAS write tx that discards with 0 writes on session/Plan drift (`P0-7`,
/// `INV-ADE-24`).
pub(super) fn automatic_with_kernel(
    k: &Kernel,
    session_id: &SessionId,
    bot_id: &BotId,
    through: u64,
) -> Result<bool> {
    let sid = session_id.clone();
    let bid = bot_id.clone();
    let providers = k.providers.clone();
    let Some((s, t, captured, online_backend)) = k.store.db.call(move |db| {
        let s = SessionSummary::get(db, &sid)?;
        let t = read(db, &s, &bid, through, false)?;
        if t.lines.is_empty() {
            return Ok(None);
        }
        let captured = capture_compaction_stamp(db, &s, &bid, through)?;
        let online_backend = resolve_online_backend(db, &s, &bid, &providers)?;
        Ok(Some((s, t, captured, online_backend)))
    })?
    else {
        return Ok(false);
    };

    if through == s.last_seq.get() {
        let fast_sid = session_id.clone();
        let fast_bid = bot_id.clone();
        let activated = k.store.db.write(move |db| {
            let live_s = SessionSummary::get(db, &fast_sid)?;
            if live_s.last_seq.get() != through {
                return Ok(false);
            }
            let live_t = read(db, &live_s, &fast_bid, through, false)?;
            speculative::try_activate(db, &live_s, &fast_bid, &live_t, None)
        })?;
        if activated {
            k.store.db.mark_reclaim_pending();
            return Ok(true);
        }
    }

    let deadline = compact_deadline();
    let prior_through = t.through;
    let prev_sem = t.previous_semantic().cloned();
    let online_raw = if let Some(backend) = online_backend
        && let Some(prompt) = t.semantic_prompt(&captured.plan_id, None)?
    {
        k.turn_host.running()?;
        let cancel = hex_agent::live::TurnCancel::default();
        let cancel_for_infer = cancel.clone();
        let providers = k.providers.clone();
        match k.turn_host.utility(uuid::Uuid::now_v7(), cancel, || {
            utility::infer_bounded(providers, backend, prompt, deadline, Some(cancel_for_infer))
        }) {
            Ok(text) => text,
            Err(Error::Stopped) => return Err(Error::Stopped),
            Err(_) => None,
        }
    } else {
        None
    };

    let host = k.turn_host.clone();
    let commit_sid = session_id.clone();
    let commit_bid = bot_id.clone();
    let committed = k.store.db.write(move |db| {
        host.running()?;
        let live_s = SessionSummary::get(db, &commit_sid)?;
        if live_s.is_running
            || live_s.archived
            || live_s.last_seq.get() != through
            || saved(db, &commit_sid, &commit_bid)?.through != prior_through
            || capture_compaction_stamp(db, &live_s, &commit_bid, through)? != captured
        {
            return Ok(false);
        }
        let live_t = read(db, &live_s, &commit_bid, through, false)?;
        if let Some(ref raw) = online_raw
            && let Some(merged) = merge_previous_semantic(prev_sem.as_ref(), raw)
            && let Some(validated) =
                validate_semantic_against_db(db, &live_s, &commit_bid, through, &merged)?
            && (validated.chars().count() as u64) < live_t.size
        {
            save_semantic(db, &live_s, &commit_bid, through, &validated)?;
            speculative::delete_bot_row(db, &commit_sid, &commit_bid)?;
            return Ok(true);
        }
        let d = derive_offline_digest(db, &live_s, &live_t)?;
        if d.shrinks(live_t.size) {
            save(db, &live_s, &commit_bid, through, &d)?;
            speculative::delete_bot_row(db, &commit_sid, &commit_bid)?;
            return Ok(true);
        }
        Ok(false)
    })?;
    if committed {
        k.store.db.mark_reclaim_pending();
    }
    Ok(committed)
}

enum ResolvedSummary {
    Semantic(String),
    Offline(Digest),
}

pub(in crate::transport::wire) fn compact(
    k: &Kernel,
    peer: &Session,
    id: SessionId,
    hint: Option<String>,
) -> Result<(A, Vec<BotId>)> {
    let hint = focus(hint.as_deref())?;
    refresh_mcp(k, peer, &id)?;
    let providers = k.providers.clone();
    let (s, group, inputs) = k.store.db.call(move |db| {
        let s = w3_work::idle(db, &id)?;
        let group = match &s.target {
            SessionTarget::DirectBot { .. } => None,
            SessionTarget::GroupChat { group_id } => Some(Group::get(db, group_id)?),
        };
        let mut inputs = vec![];
        let bots = members(db, &s)?;
        let histories = read_many(db, &s, &bots, s.last_seq.get(), false)?;
        for (b, t) in bots.into_iter().zip(histories) {
            if !t.lines.is_empty() {
                let stamp = capture_compaction_stamp(db, &s, &b, s.last_seq.get())?;
                let backend = resolve_online_backend(db, &s, &b, &providers)?;
                inputs.push((b, t, stamp, backend));
            }
        }
        Ok((s, group, inputs))
    })?;
    // Zero-LLM `< 5ms` speculative pre-compaction activation when `focus_hint.is_none()`.
    // Pre-validates ALL bots read-only first and wraps `context_summaries` writes in a
    // SQLite SAVEPOINT so partial hits or non-shrinkage NEVER leave partial commits.
    if !inputs.is_empty() {
        let fast_sid = s.session_id.clone();
        let fast_hint = hint.map(str::to_owned);
        let fast_bots: Vec<BotId> = inputs.iter().map(|(b, _, _, _)| b.clone()).collect();
        if let Some(ack) = k.store.db.write(move |db| {
            let cur = w3_work::idle(db, &fast_sid)?;
            if fast_hint.is_some() {
                speculative::invalidate_session(db, &fast_sid)?;
                return Ok(None);
            }
            let before = usage(db, &fast_sid)?;
            let mut validated = Vec::with_capacity(fast_bots.len());
            let mut stale = Vec::new();
            for bot in &fast_bots {
                let t = read(db, &cur, bot, cur.last_seq.get(), false)?;
                let (existed, summary) = speculative::validate_candidate(db, &cur, bot, &t, None)?;
                if let Some(d) = summary {
                    validated.push((bot.clone(), d));
                } else if existed {
                    stale.push(bot.clone());
                }
            }
            if validated.len() != fast_bots.len() {
                for bot in &stale {
                    speculative::delete_bot_row(db, &fast_sid, bot)?;
                }
                return Ok(None);
            }
            db.execute_batch("SAVEPOINT speculative_fast_path;")?;
            let applied = (|| -> Result<Option<(A, Vec<BotId>)>> {
                let mut committed_bots = Vec::with_capacity(validated.len());
                for (bot, candidate) in &validated {
                    match candidate {
                        speculative::CandidateSummary::Semantic(raw) => {
                            save_semantic(db, &cur, bot, cur.last_seq.get(), raw)?;
                        }
                        speculative::CandidateSummary::Offline(digest) => {
                            save(db, &cur, bot, cur.last_seq.get(), digest)?;
                        }
                    }
                    committed_bots.push(bot.clone());
                    speculative::delete_bot_row(db, &fast_sid, bot)?;
                }
                let after = usage(db, &fast_sid)?;
                if after.used_tokens < before.used_tokens {
                    Ok(Some((
                        A::SessionContextCompacted {
                            session_id: fast_sid.clone(),
                            before,
                            after,
                            compacted_at_ms: now()?,
                        },
                        committed_bots,
                    )))
                } else {
                    Ok(None)
                }
            })();
            match applied {
                Ok(Some(ack)) => {
                    db.execute_batch("RELEASE SAVEPOINT speculative_fast_path;")?;
                    Ok(Some(ack))
                }
                Ok(None) => {
                    db.execute_batch(
                        "ROLLBACK TO SAVEPOINT speculative_fast_path; \
                         RELEASE SAVEPOINT speculative_fast_path;",
                    )?;
                    speculative::invalidate_session(db, &fast_sid)?;
                    Ok(None)
                }
                Err(err) => {
                    let _ = db.execute_batch(
                        "ROLLBACK TO SAVEPOINT speculative_fast_path; \
                         RELEASE SAVEPOINT speculative_fast_path;",
                    );
                    Err(err)
                }
            }
        })? {
            k.store.db.mark_reclaim_pending();
            return Ok(ack);
        }
    }
    let mut summaries: Vec<(BotId, ResolvedSummary, u64, CompactionStamp)> = vec![];
    let deadline = compact_deadline();
    for (bot, t, stamp, online_backend) in inputs {
        k.turn_host.running()?;
        let online_raw = if let Some(backend) = online_backend
            && let Some(prompt) = t.semantic_prompt(&stamp.plan_id, hint)?
        {
            let cancel = hex_agent::live::TurnCancel::default();
            let cancel_for_infer = cancel.clone();
            let providers = k.providers.clone();
            match k.turn_host.utility(uuid::Uuid::now_v7(), cancel, || {
                utility::infer_bounded(providers, backend, prompt, deadline, Some(cancel_for_infer))
            }) {
                Ok(text) => text,
                Err(Error::Stopped) => return Err(Error::Stopped),
                Err(_) => None,
            }
        } else {
            None
        };
        let semantic = if let Some(ref raw) = online_raw
            && let Some(merged) = merge_previous_semantic(t.previous_semantic(), raw)
        {
            let s_clone = s.clone();
            let b_clone = bot.clone();
            let through = s.last_seq.get();
            k.store
                .db
                .call(move |db| {
                    validate_semantic_against_db(db, &s_clone, &b_clone, through, &merged)
                })?
                .filter(|validated| (validated.chars().count() as u64) < t.size)
        } else {
            None
        };
        if let Some(validated_json) = semantic {
            summaries.push((
                bot,
                ResolvedSummary::Semantic(validated_json),
                t.through,
                stamp,
            ));
        } else {
            let legacy_online = online_raw
                .and_then(|v| decode::<Digest>(v).ok())
                .filter(|d| {
                    !d.goal.trim().is_empty()
                        && !d.outcome.trim().is_empty()
                        && (d.outcome == t.previous.outcome
                            || t.lines.iter().any(|(role, _)| *role == "assistant"))
                        && d.shrinks(t.size)
                });
            let d = legacy_online.unwrap_or_else(|| {
                let addresses = group
                    .as_ref()
                    .map_or(&[][..], |g| g.member_bot_ids.as_slice());
                t.offline(hint, addresses)
            });
            if d.shrinks(t.size) {
                summaries.push((bot, ResolvedSummary::Offline(d), t.through, stamp));
            }
        }
    }
    let host = k.turn_host.clone();
    let ack = k.store.db.write(move |db| {
        host.running()?;
        let session_id = s.session_id.clone();
        require(w3_work::idle(db, &session_id)? == s)?;
        if let Some(g) = group {
            require(Group::get(db, &g.group_id)? == g)?;
        }
        let before = usage(db, &session_id)?;
        let mut committed_bots = Vec::with_capacity(summaries.len());
        for (bot, resolved, prior, stamp) in summaries {
            require(saved(db, &session_id, &bot)?.through == prior)?;
            // Discard stale compaction if a newer plan was approved or workspace/seq advanced.
            require(capture_compaction_stamp(db, &s, &bot, s.last_seq.get())? == stamp)?;
            match resolved {
                ResolvedSummary::Semantic(raw) => {
                    save_semantic(db, &s, &bot, s.last_seq.get(), &raw)?;
                }
                ResolvedSummary::Offline(d) => {
                    save(db, &s, &bot, s.last_seq.get(), &d)?;
                }
            }
            committed_bots.push(bot);
        }
        let after = usage(db, &session_id)?;
        require(after.used_tokens < before.used_tokens)?;
        speculative::invalidate_session(db, &session_id)?;
        Ok((
            A::SessionContextCompacted {
                session_id,
                before,
                after,
                compacted_at_ms: now()?,
            },
            committed_bots,
        ))
    })?;
    k.store.db.mark_reclaim_pending();
    Ok(ack)
}

#[test]
fn inv_v411_sec8_no_empty_compaction_requests() -> Result<()> {
    let mut t = Transcript::default();
    t.lines.push(("user", "G".to_owned()));
    t.lines
        .push(("assistant", format!("{} last word", "🙂".repeat(65530))));
    assert!(t.semantic_prompt("", None)?.is_none());
    let digest = t.offline(None, &[]);
    assert_eq!(digest.goal, "G");
    assert!(digest.outcome.ends_with("last word"));
    Ok(())
}
