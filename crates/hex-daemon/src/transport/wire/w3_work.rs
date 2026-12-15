//! Work state is projected from committed messages. Only a separate host decision can edit a file.
use super::*;
use rusqlite::{OptionalExtension, params};

mod files;
mod ledger;
pub(super) use ledger::TurnEditHost;
pub(super) fn prune(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM wire_records WHERE kind='EditPublication' AND replace(id,'-','') NOT IN (SELECT lower(hex(action)) FROM w3_edits)",[])?;
    Ok(())
}
pub use ledger::{TurnEdit, TurnEditRequest};

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS w3_context(
        session TEXT PRIMARY KEY, through_seq INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS w3_plans(
        plan TEXT PRIMARY KEY, session TEXT NOT NULL, turn TEXT UNIQUE NOT NULL,
        epoch INTEGER NOT NULL, generation TEXT REFERENCES workspace_bindings(generation) ON DELETE CASCADE,
        body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS w3_plan_session ON w3_plans(session);")?;
    ledger::init(db)
}

fn inspect(text: &str) -> Result<()> {
    hex_core::SecretRedactor::new()
        .inspect(text)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))
}

pub(super) fn reply(
    db: &Connection,
    s: &SessionSummary,
    reference: Option<ReplyReference>,
) -> Result<Option<ReplyReference>> {
    let Some(r) = reference else { return Ok(None) };
    inspect(&r.author_display)?;
    inspect(&r.excerpt)?;
    valid(!r.excerpt.trim().is_empty() && r.excerpt.chars().count() <= MAX_REPLY_EXCERPT_CHARS)?;
    let seq = r.target_seq.get();
    valid(r.target_session_id == s.session_id && seq > 0 && seq <= s.last_seq.get())?;
    let source: TimelineEntry = decode(
        db.query_row(
            "SELECT body FROM wire_timeline WHERE session=? AND seq=?",
            params![s.session_id.as_str(), seq as i64],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Invalid)?,
    )?;
    valid(source.session_id == s.session_id && source.seq == r.target_seq)?;
    let (author, text) = match source.kind {
        TimelineEntryKind::UserMessage { text, .. } => ("User".to_owned(), text),
        TimelineEntryKind::AssistantMessage { bot_id, text, .. } => {
            (Bot::get(db, &bot_id)?.display_name, text)
        }
        _ => return Err(Error::Invalid),
    };
    inspect(&text)?;
    valid(r.author_display == author && text.contains(&r.excerpt))?;
    Ok(Some(r))
}

pub(super) fn observe(db: &Connection, s: &SessionSummary, entry: &TimelineEntry) -> Result<()> {
    let id = s.session_id.as_str();
    match &entry.kind {
        TimelineEntryKind::WorkspaceChanged { .. } => {
            db.execute("DELETE FROM w3_plans WHERE session=?", [id])?;
            db.execute("DELETE FROM w3_edits WHERE session=?", [id])?;
            prune(db)?;
            db.execute("DELETE FROM w3_context WHERE session=?", [id])?;
        }
        TimelineEntryKind::UserMessage { text, .. } => inspect(text)?,
        TimelineEntryKind::AssistantMessage {
            turn_id,
            text,
            attempt_epoch,
            ..
        } => {
            let Some(body) = text
                .trim()
                .strip_prefix("<proposed_plan>")
                .and_then(|t| t.strip_suffix("</proposed_plan>"))
            else {
                return Ok(());
            };
            inspect(body)?;
            let mut lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
            let title = lines
                .next()
                .unwrap_or_default()
                .trim_start_matches('#')
                .trim();
            let steps: Vec<_> = lines
                .enumerate()
                .map(|(i, line)| {
                    let n = (i + 1).to_string();
                    let summary = line
                        .strip_prefix(&format!("{n}. "))
                        .or_else(|| line.strip_prefix("- "))
                        .unwrap_or(line);
                    ProposedPlanStep {
                        step_id: n,
                        summary: summary.into(),
                        completed: false,
                    }
                })
                .collect();
            if title.is_empty()
                || steps.is_empty()
                || steps.iter().any(|step| step.summary.trim().is_empty())
            {
                return Ok(());
            }
            let plan = ProposedPlanCard {
                plan_id: fresh().into(),
                session_id: s.session_id.clone(),
                turn_id: Some(turn_id.clone()),
                title: title.into(),
                steps,
                status: ProposedPlanStatus::Pending,
                revision_note: None,
                created_at_ms: entry.timestamp_ms,
                updated_at_ms: entry.timestamp_ms,
            };
            let body = json(&plan)?;
            if body.len() > 8192 {
                return Ok(());
            }
            let generation = s
                .workspace
                .scope_id()
                .map(|scope| workspace::generation(db, scope))
                .transpose()?;
            db.execute(
                "INSERT INTO w3_plans VALUES(?,?,?,?,?,?)",
                params![
                    plan.plan_id.as_str(),
                    id,
                    turn_id.as_str(),
                    attempt_epoch.get() as i64,
                    generation,
                    body
                ],
            )?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn plans(db: &Connection, id: &SessionId) -> Result<Vec<ProposedPlanCard>> {
    let mut stmt = db.prepare("SELECT body FROM w3_plans WHERE session=? ORDER BY rowid DESC")?;
    let mut plans = vec![];
    let mut bytes = 0;
    for row in stmt.query_map([id.as_str()], |r| r.get::<_, String>(0))? {
        let body = row?;
        bytes += body.len() + 1;
        if bytes > 12000 {
            break;
        }
        plans.push(decode(body)?);
    }
    plans.reverse();
    Ok(plans)
}

pub(super) fn through(db: &Connection, id: &SessionId) -> Result<u64> {
    let seq = db
        .query_row(
            "SELECT through_seq FROM w3_context WHERE session=?",
            [id.as_str()],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0);
    seq.try_into().map_err(|_| Error::Invalid)
}

// Keep speaker, opening intent and final outcome. The canonical ledger remains intact.
pub(super) fn summary(text: &str) -> String {
    if text.chars().count() <= 96 {
        return text.into();
    }
    let end = text.char_indices().rev().nth(31).map_or(0, |(i, _)| i);
    format!(
        "{} … {}",
        text.chars().take(60).collect::<String>(),
        &text[end..]
    )
}

pub(super) fn usage(db: &Connection, id: &SessionId) -> Result<ContextUsage> {
    let watermark = through(db, id)?;
    let mut stmt =
        db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq DESC")?;
    let mut chars = 0u64;
    for row in stmt.query_map([id.as_str()], |r| r.get(0))? {
        let entry: TimelineEntry = decode(row?)?;
        let text = match entry.kind {
            TimelineEntryKind::UserMessage { text, .. } => format!("user {text}"),
            TimelineEntryKind::AssistantMessage { text, .. } => format!("assistant {text}"),
            TimelineEntryKind::WorkspaceChanged { .. } => break,
            _ => continue,
        };
        let text = if entry.seq.get() <= watermark {
            summary(&text)
        } else {
            text
        };
        chars += text.chars().count() as u64 + 1;
    }
    // Match the daemon's character estimate and the window advertised by Lane::start.
    Ok(ContextUsage {
        used_tokens: safe(chars.div_ceil(4))?,
        window_tokens: safe(128000)?,
        breakdown: None,
        auto_compact_threshold_pct: None,
        working_budget_tokens: None,
    })
}

fn idle(db: &Connection, id: &SessionId) -> Result<SessionSummary> {
    let s = SessionSummary::get(db, id)?;
    workspace::check(db, &s)?;
    if let Some(scope) = s.workspace.scope_id() {
        turns::admission::check_bind(db, scope)?;
    }
    require(!s.is_running)?;
    Ok(s)
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.local_generation(s)?;
    match q {
        Q::GetTurnDiff {
            session_id,
            turn_id,
        } => ledger::diff(k, s, session_id, turn_id),
        Q::ListWorkspaceFiles {
            session_id,
            scope_id,
            rel_dir,
            max_entries,
        } => files::Root::load(k, s, session_id, scope_id)?.list(k, rel_dir, max_entries),
        Q::ReadWorkspaceFile {
            session_id,
            scope_id,
            rel_path,
            max_bytes,
        } => files::Root::load(k, s, session_id, scope_id)?.read(k, rel_path, max_bytes),
        _ => Err(Error::Invalid),
    }
}
pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.local_generation(s)?;
    let result = match c {
        C::CompactSessionContext {
            session_id,
            focus_hint: _,
        } => k.store.db.write(move |db| {
            let session = idle(db, &session_id)?;
            let before = usage(db, &session_id)?;
            db.execute(
                "INSERT OR REPLACE INTO w3_context VALUES(?,?)",
                params![session_id.as_str(), session.last_seq.get() as i64],
            )?;
            let after = usage(db, &session_id)?;
            require(after.used_tokens < before.used_tokens)?;
            Ok(A::SessionContextCompacted {
                session_id,
                before,
                after,
                compacted_at_ms: now()?,
            })
        }),
        C::ReviewProposedPlan {
            session_id,
            plan_id,
            approved,
            revision_note,
        } => ledger::review(k, s, session_id, plan_id, approved, revision_note),
        C::RevertTurnCheckpoint {
            session_id,
            turn_id,
        } => ledger::revert(k, s, session_id, turn_id),
        C::WriteWorkspaceFile {
            session_id,
            scope_id,
            rel_path,
            content_utf8,
            expected_sha256,
        } => files::Root::load(k, s, session_id, scope_id)?.write(
            k,
            rel_path,
            content_utf8,
            expected_sha256,
        ),
        _ => Err(Error::Invalid),
    }?;
    k.changes.notify();
    Ok(result)
}
