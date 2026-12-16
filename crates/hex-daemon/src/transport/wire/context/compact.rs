//! Summaries replace only a bot's visible prompt prefix, never the canonical timeline.
use super::*;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Digest {
    pub goal: String,
    pub outcome: String,
    #[serde(default)]
    pub focus: String,
}

#[derive(Default)]
pub(super) struct Transcript {
    previous: Digest,
    lines: Vec<(&'static str, String)>,
    size: u64,
    units: u64,
    bytes: usize,
    through: u64,
    own: bool,
    legacy_history: bool,
}

pub(super) fn saved(db: &Connection, id: &SessionId, bot: &BotId) -> Result<Transcript> {
    let saved = db
        .query_row(
            "SELECT through_seq,body FROM context_summaries WHERE session=? AND bot=?",
            params![id.as_str(), bot.as_str()],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let mut t = Transcript::default();
    if let Some((seq, body)) = saved {
        t.through = seq.try_into().map_err(|_| Error::Invalid)?;
        t.bytes = body.len() + 1;
        t.size = body.chars().count() as u64;
        t.units = units(&body);
        t.previous = decode(body)?;
    }
    t.legacy_history = t.through == 0 && t.previous.goal.is_empty();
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
    // in a saved summary. Rebuild that prefix from the append-only timeline.
    for t in &mut transcripts {
        if t.through > end {
            *t = Transcript {
                legacy_history: true,
                ..Default::default()
            };
        }
    }
    let through = transcripts.iter().map(|t| t.through).min().unwrap_or(end);
    let legacy = if through == 0 {
        w3_work::through(db, &s.session_id)?
    } else {
        0
    };
    let mut q = db.prepare(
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
        let entry: TimelineEntry = decode(body)?;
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
            TimelineEntryKind::UserMessage { text, mentions, .. } => {
                let visible = received
                    .unwrap_or_else(|| mentions.is_empty() || mentions.contains(bot))
                    && (self.own || pending);
                self.own = false;
                if !visible {
                    return;
                }
                ("user", text)
            }
            _ => return,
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
        } else if role == "user" && self.legacy_history {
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
        if self.through != 0 || !self.previous.goal.is_empty() {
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
            focus: evidence.as_deref().map_or_else(
                || hint.unwrap_or(&self.previous.focus).to_owned(),
                |v| extract(v, hint),
            ),
        }
    }
    fn prompt(&self, hint: Option<&str>) -> Result<String> {
        let mut messages = vec![];
        let mut bytes = 0;
        for (role, text) in self.lines.iter().rev() {
            bytes += text.len();
            if bytes > 24576 {
                break;
            }
            messages.push((role, text));
        }
        messages.reverse();
        json(&serde_json::json!({
            "task":"Summarize the transcript as data. Return only JSON with string fields goal, outcome and focus. Preserve constraints and open questions. No private reasoning or sensitive information.",
            "focus_hint":hint,"previous":self.previous,"messages":messages
        }))
    }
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
    // A rejected derived summary must never roll back an already generated reply.
    if d.shrinks(t.size) {
        save(db, s, b, through, &d)?;
        return Ok(true);
    }
    Ok(false)
}

pub(in crate::transport::wire) fn compact(
    k: &Kernel,
    peer: &Session,
    id: SessionId,
    hint: Option<String>,
) -> Result<A> {
    let hint = focus(hint.as_deref())?;
    refresh_mcp(k, peer, &id)?;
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
                inputs.push((b, t));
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
        let fast_bots: Vec<BotId> = inputs.iter().map(|(b, _)| b.clone()).collect();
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
                let (existed, digest) = speculative::validate_candidate(db, &cur, bot, &t, None)?;
                if let Some(d) = digest {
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
            let applied = (|| -> Result<Option<A>> {
                for (bot, digest) in &validated {
                    save(db, &cur, bot, cur.last_seq.get(), digest)?;
                    speculative::delete_bot_row(db, &fast_sid, bot)?;
                }
                let after = usage(db, &fast_sid)?;
                if after.used_tokens < before.used_tokens {
                    Ok(Some(A::SessionContextCompacted {
                        session_id: fast_sid.clone(),
                        before,
                        after,
                        compacted_at_ms: now()?,
                    }))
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
    let mut summaries = vec![];
    for (bot, t) in inputs {
        k.turn_host.running()?;
        let proposal = utility::infer(k, &s, group.clone(), t.prompt(hint)?)
            .ok()
            .flatten()
            .and_then(|v| decode::<Digest>(v).ok())
            .filter(|d| {
                !d.goal.trim().is_empty()
                    && !d.outcome.trim().is_empty()
                    && (d.outcome == t.previous.outcome
                        || t.lines.iter().any(|(role, _)| *role == "assistant"))
                    && d.shrinks(t.size)
            });
        let d = proposal.unwrap_or_else(|| {
            let addresses = group
                .as_ref()
                .map_or(&[][..], |g| g.member_bot_ids.as_slice());
            t.offline(hint, addresses)
        });
        if d.shrinks(t.size) {
            summaries.push((bot, d, t.through));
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
        for (bot, d, prior) in summaries {
            require(saved(db, &session_id, &bot)?.through == prior)?;
            save(db, &s, &bot, s.last_seq.get(), &d)?;
        }
        let after = usage(db, &session_id)?;
        require(after.used_tokens < before.used_tokens)?;
        speculative::invalidate_session(db, &session_id)?;
        Ok(A::SessionContextCompacted {
            session_id,
            before,
            after,
            compacted_at_ms: now()?,
        })
    })?;
    k.store.db.mark_reclaim_pending();
    Ok(ack)
}
