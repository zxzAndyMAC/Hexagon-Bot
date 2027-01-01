//! Work state is projected from committed messages. Only a separate host decision can edit a file.
use super::*;
use hex_core::plan_anchor::{
    MAX_PLAN_ANCHOR_BYTES, PlanCard as CorePlanCard, PlanError as CorePlanError,
    PlanStep as CorePlanStep, PlanVersion as CorePlanVersion,
};
use rusqlite::{OptionalExtension, params};

const KIND_PLAN_ANCHOR: &str = "PlanAnchorState";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PlanAnchorState {
    card: ProposedPlanCard,
    revision: u64,
}

fn plan_scope_key(session_id: &SessionId, scope: Option<&WorkspaceScopeId>) -> String {
    format!(
        "{}/{}",
        session_id.as_str(),
        scope.map_or("unbound", WorkspaceScopeId::as_str)
    )
}

pub(super) fn plan_matches_scope(
    card: &ProposedPlanCard,
    row_generation: Option<&str>,
    current_scope: Option<&WorkspaceScopeId>,
    current_generation: Option<&str>,
) -> bool {
    match &card.workspace_scope_id {
        Some(plan_scope) => current_scope == Some(plan_scope),
        None => {
            current_scope.is_none()
                || (row_generation.is_some() && row_generation == current_generation)
        }
    }
}

pub(super) fn persist_approved_plan_state(
    db: &Connection,
    card: &ProposedPlanCard,
    revision: u64,
) -> Result<()> {
    let key = plan_scope_key(&card.session_id, card.workspace_scope_id.as_ref());
    let state = PlanAnchorState {
        card: card.clone(),
        revision,
    };
    db.execute(
        "INSERT INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)
         ON CONFLICT(kind, id) DO UPDATE SET body=excluded.body",
        params![KIND_PLAN_ANCHOR, key, json(&state)?],
    )?;
    Ok(())
}

fn load_approved_plan_state(
    db: &Connection,
    session_id: &SessionId,
    scope: Option<&WorkspaceScopeId>,
) -> Result<Option<PlanAnchorState>> {
    let key = plan_scope_key(session_id, scope);
    db.query_row(
        "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
        params![KIND_PLAN_ANCHOR, key],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(decode)
    .transpose()
}

pub(in crate::transport::wire) mod files;
mod import_batch;
mod ledger;
mod shadow_facade;
pub(in crate::transport) mod tree_ops;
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

pub(super) fn inspect(text: &str) -> Result<()> {
    hex_core::SecretRedactor::new()
        .inspect(text)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))
}

/// Collapses inline Markdown links `[label](dest)` -> `label` and strips
/// inline backticks and `**`/`__` bold markers so rendered user selections
/// match source messages without weakening forged-excerpt checks (`INV-D68-01`).
fn markdown_plain_text(input: &str) -> String {
    let mut collapsed = String::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let rest = &input[i..];
        if rest.starts_with('[')
            && let Some((label, consumed)) = parse_markdown_link(rest)
        {
            collapsed.push_str(label);
            i += consumed;
            continue;
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        collapsed.push(ch);
        i += ch.len_utf8();
    }
    let mut plain = String::with_capacity(collapsed.len());
    let mut j = 0;
    while j < collapsed.len() {
        let rest = &collapsed[j..];
        if rest.starts_with("**") {
            j += 2;
            continue;
        }
        if rest.starts_with("__") {
            let prev_alnum = collapsed[..j]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric());
            let next_alnum = collapsed[j + 2..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric());
            if !(prev_alnum && next_alnum) {
                j += 2;
                continue;
            }
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        if ch != '`' {
            plain.push(ch);
        }
        j += ch.len_utf8();
    }
    plain
}

fn parse_markdown_link(rest: &str) -> Option<(&str, usize)> {
    let after_open = rest.strip_prefix('[')?;
    let mut label_end = None;
    for (idx, ch) in after_open.char_indices() {
        if ch == '\n' || ch == '[' {
            return None;
        }
        if ch == ']' {
            label_end = Some(idx);
            break;
        }
    }
    let label_end = label_end?;
    let label = &after_open[..label_end];
    if label.is_empty() {
        return None;
    }
    let after_bracket = after_open.get(label_end + 1..)?;
    let after_paren = after_bracket.strip_prefix('(')?;
    let mut depth: u32 = 1;
    for (idx, ch) in after_paren.char_indices() {
        if ch == '\n' {
            return None;
        }
        if ch == '(' {
            depth = depth.saturating_add(1);
        } else if ch == ')' {
            depth -= 1;
            if depth == 0 {
                if idx == 0 {
                    return None;
                }
                let consumed = 1 + label_end + 1 + 1 + idx + 1;
                return Some((label, consumed));
            }
        }
    }
    None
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
    let source = sessions::history_entry(
        db,
        &s.session_id,
        db.query_row(
            "SELECT body FROM wire_timeline WHERE session=? AND seq=?",
            params![s.session_id.as_str(), seq as i64],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Invalid)?,
    )?;
    valid(source.session_id == s.session_id && source.seq == r.target_seq)?;
    let (author_ok, text) = match source.kind {
        TimelineEntryKind::UserMessage { text, .. } => (
            matches!(r.author_display.as_str(), "User" | "You" | "你"),
            text,
        ),
        TimelineEntryKind::AssistantMessage { bot_id, text, .. } => (
            r.author_display == Bot::get(db, &bot_id)?.display_name,
            text,
        ),
        _ => return Err(Error::Invalid),
    };
    inspect(&text)?;
    valid(
        author_ok && (text.contains(&r.excerpt) || markdown_plain_text(&text).contains(&r.excerpt)),
    )?;
    Ok(Some(r))
}

pub(super) fn plan_body(text: &str) -> Option<&str> {
    text.trim()
        .strip_prefix("<proposed_plan>")?
        .strip_suffix("</proposed_plan>")
}

pub(super) fn plan_title(line: &str) -> &str {
    line.trim_start_matches(|c: char| c == '#' || c.is_whitespace())
}

pub(super) fn plan_for_turn(db: &Connection, turn: &TurnId) -> Result<Option<ProposedPlanCard>> {
    db.query_row(
        "SELECT body FROM w3_plans WHERE turn=?",
        [turn.as_str()],
        |r| r.get(0),
    )
    .optional()?
    .map(decode)
    .transpose()
}

pub(in crate::transport::wire) fn observe(
    db: &Connection,
    s: &SessionSummary,
    entry: &TimelineEntry,
) -> Result<()> {
    let id = s.session_id.as_str();
    context::writable(db, &s.session_id)?;
    match &entry.kind {
        TimelineEntryKind::WorkspaceChanged { previous, current } => {
            // Preserve plans across same-repo worktree switches and cross-workspace round-trips
            // (`P0-6`, `INV-ADE-24`); isolation is enforced per `workspace_scope_id` on read.
            if previous.scope_id() != current.scope_id() {
                db.execute("DELETE FROM w3_edits WHERE session=?", [id])?;
                prune(db)?;
                db.execute("DELETE FROM w3_context WHERE session=?", [id])?;
                db.execute("DELETE FROM context_summaries WHERE session=?", [id])?;
                if db.table_exists(Some("temp"), "context_cache")? {
                    db.execute("DELETE FROM temp.context_cache WHERE session=?", [id])?;
                }
            }
            context::speculative::invalidate_session(db, &s.session_id)?;
        }
        TimelineEntryKind::UserMessage { text, .. } => inspect(text)?,
        TimelineEntryKind::AssistantMessage {
            turn_id,
            text,
            attempt_epoch,
            tool_receipts,
            ..
        } => {
            for receipt in tool_receipts {
                if receipt.status != ToolExecutionStatus::Committed {
                    continue;
                }
                if matches!(
                    receipt.tool_name.as_str(),
                    "plan_update_step" | "hex_plan_update_step"
                ) {
                    let target = receipt.affected_target.as_deref().ok_or(Error::Invalid)?;
                    if let Some((plan_and_step, cas_and_state)) = target.split_once('@') {
                        let (pid, sid) = plan_and_step.split_once(':').ok_or(Error::Invalid)?;
                        let (rev_str, state_str) =
                            cas_and_state.split_once(':').ok_or(Error::Invalid)?;
                        let expected_revision =
                            rev_str.parse::<u64>().map_err(|_| Error::Invalid)?;
                        let completed = match state_str {
                            "true" => true,
                            "false" => false,
                            _ => return Err(Error::Invalid),
                        };
                        let evidence = receipt.summary.trim();
                        valid(!evidence.is_empty())?;
                        update_plan_step(
                            db,
                            &s.session_id,
                            &ProposedPlanId::new(pid),
                            expected_revision,
                            sid,
                            completed,
                            evidence,
                        )?;
                    } else {
                        // B2 `plan_tools.rs` is the sole writer for committed `"plan:step"`
                        // receipts: read authoritative `w3_plans.epoch` + `body`, verify
                        // `(session_id, plan_id, step_id)` exists on the approved plan, sync
                        // anchor state from `w3_plans`, and invalidate stale speculative
                        // compactions without advancing step or epoch (`P0-6`, `INV-ADE-24`).
                        let (pid, sid) = target.split_once(':').ok_or(Error::Invalid)?;
                        valid(!pid.is_empty() && !sid.is_empty())?;
                        let Some((card, current_epoch)) = latest_approved_plan(db, s)? else {
                            return Err(Error::Denied);
                        };
                        if card.plan_id.as_str() != pid
                            || !card.steps.iter().any(|st| st.step_id == sid)
                        {
                            return Err(Error::Invalid);
                        }
                        persist_approved_plan_state(db, &card, current_epoch)?;
                        context::speculative::invalidate_session(db, &s.session_id)?;
                    }
                } else if receipt.tool_name == "turn_memory_write" {
                    let content = receipt.summary.trim();
                    valid(!content.is_empty())?;
                    let scope = s
                        .workspace
                        .scope_id()
                        .cloned()
                        .map_or(MemoryScope::UserPreference, |scope_id| {
                            MemoryScope::Workspace { scope_id }
                        });
                    notes::record_turn_memory(
                        db,
                        notes::TurnMemoryWrite {
                            session_id: s.session_id.clone(),
                            turn_id: turn_id.clone(),
                            memory_id: None,
                            scope,
                            kind: MemoryKind::Convention,
                            content: content.to_owned(),
                            provenance: Some(format!("turn:{}", turn_id.as_str())),
                            confidence: 1.0,
                        },
                    )?;
                }
            }
            let Some(body) = plan_body(text) else {
                return Ok(());
            };
            inspect(body)?;
            // A textual echo must not bypass a ticket or create a second plan.
            let explicit = tool_receipts.iter().any(|r| {
                r.tool_name == "propose_plan" && r.status == ToolExecutionStatus::Committed
            });
            if !explicit
                && (plan_for_turn(db, turn_id)?.is_some()
                    || turns::approval::has_plan_request(db, &s.session_id, turn_id)?)
            {
                return Ok(());
            }
            let mut lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
            let title = plan_title(lines.next().unwrap_or_default());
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
                        evidence_summary: None,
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
                workspace_scope_id: s.workspace.scope_id().cloned(),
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

#[cfg(test)]
pub(super) fn plans(db: &Connection, id: &SessionId) -> Result<Vec<ProposedPlanCard>> {
    plans_for_session(db, &SessionSummary::get(db, id)?)
}

pub(super) fn plans_for_session(
    db: &Connection,
    session: &SessionSummary,
) -> Result<Vec<ProposedPlanCard>> {
    let id = &session.session_id;
    let current_scope = session.workspace.scope_id().cloned();
    let current_gen = current_scope
        .as_ref()
        .and_then(|scope| workspace::generation(db, scope).ok());
    let mut stmt = db.prepare_cached(
        "SELECT generation, body FROM w3_plans WHERE session=? ORDER BY rowid DESC",
    )?;
    let mut plans = vec![];
    let mut bytes = 0;
    for row in stmt.query_map([id.as_str()], |r| {
        Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
    })? {
        let (row_gen, body) = row?;
        let card: ProposedPlanCard = decode(body.clone())?;
        if !plan_matches_scope(
            &card,
            row_gen.as_deref(),
            current_scope.as_ref(),
            current_gen.as_deref(),
        ) {
            continue;
        }
        bytes += body.len() + 1;
        if bytes > 12000 {
            break;
        }
        plans.push(card);
    }
    plans.reverse();
    // If a workspace was unbound and rebound, restore the persisted approved plan snapshot
    // for this exact `(session_id, workspace_scope_id)` so rebinding never loses the plan.
    if let Some(state) = load_approved_plan_state(db, id, current_scope.as_ref())?
        && !plans.iter().any(|p| p.plan_id == state.card.plan_id)
        && bytes + json(&state.card)?.len() < 12000
    {
        plans.push(state.card);
    }
    Ok(plans)
}

/// Returns the latest approved plan card and authoritative `w3_plans.epoch` bound to
/// `(session, current workspace)` (`P0-6`, `INV-ADE-24`).
pub(in crate::transport::wire) fn latest_approved_plan(
    db: &Connection,
    s: &SessionSummary,
) -> Result<Option<(ProposedPlanCard, u64)>> {
    let scope = s.workspace.scope_id();
    let current_gen = scope.and_then(|sc| workspace::generation(db, sc).ok());
    let mut stmt = db.prepare(
        "SELECT generation, epoch, body FROM w3_plans WHERE session=? ORDER BY rowid DESC",
    )?;
    for row in stmt.query_map([s.session_id.as_str()], |r| {
        Ok((
            r.get::<_, Option<String>>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (row_gen, epoch, body) = row?;
        let card: ProposedPlanCard = decode(body)?;
        if card.status == ProposedPlanStatus::Approved
            && plan_matches_scope(&card, row_gen.as_deref(), scope, current_gen.as_deref())
        {
            let rev = u64::try_from(epoch).unwrap_or(0);
            return Ok(Some((card, rev)));
        }
    }
    Ok(load_approved_plan_state(db, &s.session_id, scope)?
        .filter(|st| st.card.status == ProposedPlanStatus::Approved)
        .map(|st| (st.card, st.revision)))
}

/// Renders the latest approved plan for `(session, workspace)` via A2 `hex_core::plan_anchor`
/// (`<= 2 KiB`) for tail injection into `L1VersionedMemory` (`P0-6`, `INV-ADE-24`).
///
/// Fails explicitly with `ErrorCode::ContextOverflow` if `budget_bytes` is insufficient rather
/// than silently dropping the anchor.
pub(in crate::transport::wire) fn render_approved_plan_anchor(
    db: &Connection,
    s: &SessionSummary,
    budget_bytes: usize,
) -> Result<Option<(String, ProposedPlanId, u64)>> {
    let Some((card, rev)) = latest_approved_plan(db, s)? else {
        return Ok(None);
    };
    let scope_str = s
        .workspace
        .scope_id()
        .map_or("unbound", WorkspaceScopeId::as_str);
    let version = CorePlanVersion {
        scope_id: scope_str,
        session_id: s.session_id.as_str(),
        plan_id: card.plan_id.as_str(),
        revision: hex_core::Revision::new(rev.saturating_add(1)),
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
    let capped_budget = budget_bytes.min(MAX_PLAN_ANCHOR_BYTES);
    match core_card.anchor(version, capped_budget) {
        Ok(anchor) => Ok(Some((anchor.text().to_owned(), card.plan_id, rev))),
        Err(CorePlanError::InsufficientBudget) => Err(Error::Rpc(ErrorCode::ContextOverflow)),
        Err(_) => Err(Error::Invalid),
    }
}

/// CAS-guarded step progression helper (`plan_update_step`, `P0-6`, `INV-ADE-24`).
///
/// Duplicate transitions (`step.completed == completed`) return `Ok((card, rev, false))` without
/// advancing revision or mutating storage. On transition, persists `evidence_summary`, bumps
/// revision, and invalidates stale speculative compactions in the same transaction.
pub(in crate::transport::wire) fn update_plan_step(
    db: &Connection,
    session_id: &SessionId,
    plan_id: &ProposedPlanId,
    expected_revision: u64,
    step_id: &str,
    completed: bool,
    evidence_summary: &str,
) -> Result<(ProposedPlanCard, u64, bool)> {
    let session = SessionSummary::get(db, session_id)?;
    require(!session.archived)?;
    context::writable(db, session_id)?;
    let Some((mut card, current_rev)) = latest_approved_plan(db, &session)? else {
        return Err(Error::Denied);
    };
    if &card.plan_id != plan_id {
        return Err(Error::Denied);
    }
    if expected_revision != current_rev {
        return Err(Error::Stale);
    }
    let scope_str = session
        .workspace
        .scope_id()
        .map_or("unbound", WorkspaceScopeId::as_str);
    let version = CorePlanVersion {
        scope_id: scope_str,
        session_id: session.session_id.as_str(),
        plan_id: card.plan_id.as_str(),
        revision: hex_core::Revision::new(current_rev.saturating_add(1)),
    };
    let mut core_card = CorePlanCard {
        version,
        approved: card.status == ProposedPlanStatus::Approved,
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
    let changed = match core_card.update_step(version, step_id, completed, evidence_summary) {
        Ok(changed) => changed,
        Err(CorePlanError::Stale) => return Err(Error::Stale),
        Err(CorePlanError::Unapproved) => return Err(Error::Denied),
        Err(CorePlanError::Invalid | CorePlanError::InvalidEvidence) => {
            return Err(Error::Invalid);
        }
        Err(CorePlanError::InsufficientBudget) => {
            return Err(Error::Rpc(ErrorCode::ContextOverflow));
        }
    };
    if !changed {
        return Ok((card, current_rev, false));
    }
    let next_rev = current_rev.checked_add(1).ok_or(Error::Invalid)?;
    for st in &mut card.steps {
        if st.step_id == step_id {
            st.completed = completed;
            st.evidence_summary = Some(evidence_summary.to_owned());
            break;
        }
    }
    card.updated_at_ms = now()?;
    let encoded = json(&card)?;
    let updated = db.execute(
        "UPDATE w3_plans SET body=?1, epoch=?2 WHERE plan=?3 AND session=?4 AND epoch=?5",
        params![
            encoded,
            next_rev as i64,
            card.plan_id.as_str(),
            session_id.as_str(),
            current_rev as i64,
        ],
    )?;
    if updated != 1 {
        return Err(Error::Stale);
    }
    persist_approved_plan_state(db, &card, next_rev)?;
    context::speculative::invalidate_session(db, session_id)?;
    Ok((card, next_rev, true))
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

pub(super) use context::usage;

pub(super) fn idle(db: &Connection, id: &SessionId) -> Result<SessionSummary> {
    let s = SessionSummary::get(db, id)?;
    workspace::check(db, &s)?;
    if let Some(scope) = s.workspace.scope_id() {
        turns::admission::check_bind(db, scope)?;
    }
    require(!s.is_running && !s.archived)?;
    context::writable(db, id)?;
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
        Q::ResolveWorkspaceGitRemote { workspace_scope_id } => {
            github::resolve_workspace_git_remote(k, s, workspace_scope_id)
        }
        Q::FetchGitHubFailedCheckLogs { .. } => github::fetch_failed_check_logs(k, s, q),
        Q::InspectWorkspaceEntryForTrash { .. } => tree_ops::query(k, s, q),
        _ => Err(Error::Invalid),
    }
}
pub(super) fn command(k: &Kernel, s: &Session, c: C) -> Result<A> {
    k.gate.local_generation(s)?;
    let result = match c {
        C::CompactSessionContext {
            session_id,
            focus_hint,
        } => context::compact(k, s, session_id, focus_hint),
        C::ReviewProposedPlan {
            session_id,
            plan_id,
            approved,
            revision_note,
            transition_to_mode,
            host_approval_receipt_id,
        } => ledger::review(
            k,
            s,
            ledger::ReviewPlanInput {
                session_id,
                plan_id,
                approved,
                note: revision_note,
                transition_to_mode,
                host_approval_receipt_id,
            },
        ),
        C::RevertTurnCheckpoint {
            session_id,
            turn_id,
        } => ledger::revert(k, s, session_id, turn_id),
        C::RevertTurnHunk {
            session_id,
            turn_id,
            rel_path,
            hunk_index,
            expected_sha256,
        } => shadow_facade::revert_hunk(
            k,
            s,
            shadow_facade::HunkRevertRequest {
                session_id,
                turn_id,
                rel_path,
                hunk_index,
                expected_sha256,
            },
        ),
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
        C::CreateWorkspaceEntry { .. } | C::RenameWorkspaceEntry { .. } => {
            tree_ops::command(k, s, c)
        }
        _ => Err(Error::Invalid),
    }?;
    k.changes.notify();
    Ok(result)
}

#[cfg(test)]
mod ade_p0_plan_tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn setup_plan_db() -> std::result::Result<
        (Connection, SessionSummary, ProposedPlanCard),
        Box<dyn std::error::Error>,
    > {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE wire_records(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));
             CREATE TABLE workspace_bindings(scope TEXT PRIMARY KEY NOT NULL, generation TEXT UNIQUE NOT NULL);
             CREATE TABLE session_handoffs(command TEXT PRIMARY KEY, parent TEXT NOT NULL UNIQUE, digest TEXT NOT NULL, response TEXT NOT NULL);
             CREATE TABLE speculative_compactions(session_id TEXT NOT NULL, bot_id TEXT NOT NULL, source_through_seq INTEGER NOT NULL, workspace_generation INTEGER NOT NULL, masked_through_seq INTEGER NOT NULL, digest_json TEXT NOT NULL, summary_chars INTEGER NOT NULL, created_at_ms INTEGER NOT NULL, PRIMARY KEY(session_id, bot_id));",
        )?;
        init(&db)?;
        let scope_id = WorkspaceScopeId::new(format!("git-{}", "b".repeat(64)));
        let generation = fresh();
        db.execute(
            "INSERT INTO workspace_bindings VALUES(?,?)",
            params![scope_id.as_str(), &generation],
        )?;
        let ts = SafeU64::from_u32(1000);
        let session = SessionSummary {
            session_id: SessionId::new(fresh()),
            host_id: ExecutionHostId::local(),
            title: "plan".into(),
            target: SessionTarget::DirectBot {
                bot_id: BotId::new(fresh()),
            },
            workspace: WorkspaceScope::GitRepo {
                scope_id: scope_id.clone(),
                common_dir_hash: Sha256Hex::new("b".repeat(64)),
                display_name: "repo".into(),
                branch: Some("main".into()),
                dirty_count: 0,
            },
            last_seq: SafeU64::from_u32(1),
            is_running: false,
            active_cua_state: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            pinned: false,
            archived: false,
            is_instant: false,
            has_needs_you: false,
            permission_mode: SessionPermissionMode::ReadOnlyPlan,
            parent_session_id: None,
            forked_from_seq: None,
            avatar_hash: None,
        };
        session.save(&db)?;
        let plan = ProposedPlanCard {
            plan_id: ProposedPlanId::new(fresh()),
            session_id: session.session_id.clone(),
            turn_id: Some(TurnId::new(fresh())),
            title: "Ship ADE P0".into(),
            steps: vec![
                ProposedPlanStep {
                    step_id: "1".into(),
                    summary: "Implement remote parser".into(),
                    completed: false,
                    evidence_summary: None,
                },
                ProposedPlanStep {
                    step_id: "2".into(),
                    summary: "Verify integration tests".into(),
                    completed: false,
                    evidence_summary: None,
                },
            ],
            status: ProposedPlanStatus::Approved,
            revision_note: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            workspace_scope_id: Some(scope_id),
        };
        db.execute(
            "INSERT INTO w3_plans VALUES(?,?,?,?,?,?)",
            params![
                plan.plan_id.as_str(),
                session.session_id.as_str(),
                plan.turn_id.as_ref().ok_or("turn")?.as_str(),
                1i64,
                &generation,
                json(&plan)?
            ],
        )?;
        persist_approved_plan_state(&db, &plan, 1)?;
        Ok((db, session, plan))
    }

    #[test]
    fn plan_step_cas_updates_once_and_anchor_stays_within_2kib() -> TestResult {
        let (db, session, plan) = setup_plan_db()?;
        let (anchor_v1, pid, rev1) =
            render_approved_plan_anchor(&db, &session, MAX_PLAN_ANCHOR_BYTES)?
                .ok_or("missing anchor")?;
        assert_eq!(pid, plan.plan_id);
        assert_eq!(rev1, 1);
        assert!(anchor_v1.len() <= MAX_PLAN_ANCHOR_BYTES);
        assert!(anchor_v1.contains("Ship ADE P0"));
        assert!(anchor_v1.contains("0/2"));

        // Insufficient budget explicitly errors instead of dropping anchor (`INV-ADE-24`).
        assert!(matches!(
            render_approved_plan_anchor(&db, &session, 16),
            Err(Error::Rpc(ErrorCode::ContextOverflow))
        ));

        // Step 1 transitions once and advances revision to 2.
        let (updated, rev2, changed) = update_plan_step(
            &db,
            &session.session_id,
            &plan.plan_id,
            1,
            "1",
            true,
            "unit tests passed (exit 0)",
        )?;
        assert!(changed);
        assert_eq!(rev2, 2);
        assert!(updated.steps[0].completed);
        assert_eq!(
            updated.steps[0].evidence_summary.as_deref(),
            Some("unit tests passed (exit 0)")
        );

        // Stale CAS revision rejected.
        assert!(matches!(
            update_plan_step(&db, &session.session_id, &plan.plan_id, 1, "2", true, "ok"),
            Err(Error::Stale)
        ));

        // Duplicate transition on step 1 does NOT bump revision.
        let (_, rev_dup, changed_dup) = update_plan_step(
            &db,
            &session.session_id,
            &plan.plan_id,
            2,
            "1",
            true,
            "duplicate evidence",
        )?;
        assert!(!changed_dup);
        assert_eq!(rev_dup, 2);

        // Step can also transition back to `completed = false` with matching CAS version.
        let (reopened, rev3, changed_false) = update_plan_step(
            &db,
            &session.session_id,
            &plan.plan_id,
            2,
            "1",
            false,
            "reopened after regression",
        )?;
        assert!(changed_false);
        assert_eq!(rev3, 3);
        assert!(!reopened.steps[0].completed);

        // Transition back to true at revision 3 -> 4 so anchor reflects 1/2.
        let (_, rev4, _) = update_plan_step(
            &db,
            &session.session_id,
            &plan.plan_id,
            3,
            "1",
            true,
            "fixed regression",
        )?;
        assert_eq!(rev4, 4);

        let (anchor_v2, _, _) = render_approved_plan_anchor(&db, &session, MAX_PLAN_ANCHOR_BYTES)?
            .ok_or("missing anchor v2")?;
        assert!(anchor_v2.contains("1/2"));
        assert!(anchor_v2.contains("[x] 1 "));
        Ok(())
    }

    #[test]
    fn plan_review_binding_matches_desktop_digest_format() -> TestResult {
        let (_, session, plan) = setup_plan_db()?;
        let mode = Some(SessionPermissionMode::WorkspaceAuto);
        let note: Option<String> = None;
        let binding = ledger::review_plan_approval_binding(&session, &plan, true, &note, &mode)?;
        let expected_resource = receipts::digest(&(
            &session.session_id,
            &plan.plan_id,
            &session.target,
            &session.workspace,
            session.permission_mode,
            plan.updated_at_ms,
        ))?;
        let expected_decision = receipts::digest(&(
            "ReviewProposedPlan",
            &session.session_id,
            &plan.plan_id,
            true,
            &note,
            &mode,
        ))?;
        assert_eq!(binding.target, plan.plan_id.to_string());
        assert_eq!(binding.expected, plan.updated_at_ms.to_string());
        assert_eq!(binding.resource, expected_resource);
        assert_eq!(binding.decision, expected_decision);
        Ok(())
    }

    #[test]
    fn observe_unifies_b2_committed_receipt_and_cas_reopen_without_double_advance() -> TestResult {
        let (db, session, plan) = setup_plan_db()?;
        let seed_speculative = |db: &Connection| -> Result<()> {
            db.execute(
                "INSERT OR REPLACE INTO speculative_compactions(
                    session_id, bot_id, source_through_seq, workspace_generation,
                    masked_through_seq, digest_json, summary_chars, created_at_ms
                 ) VALUES(?1, 'bot-1', 1, 1, 0, '{}', 2, 100)",
                [session.session_id.as_str()],
            )?;
            Ok(())
        };
        let spec_count = |db: &Connection| -> Result<i64> {
            Ok(db.query_row(
                "SELECT count(*) FROM speculative_compactions WHERE session_id=?",
                [session.session_id.as_str()],
                |r| r.get(0),
            )?)
        };
        let mk_entry = |target: String, summary: &str| -> Result<TimelineEntry> {
            Ok(TimelineEntry {
                seq: SafeU64::from_u32(10),
                session_id: session.session_id.clone(),
                timestamp_ms: now()?,
                kind: TimelineEntryKind::AssistantMessage {
                    interrupted: false,
                    full_text_bytes: None,
                    full_text_sha256: None,
                    bot_id: BotId::new(fresh()),
                    turn_id: TurnId::new(fresh()),
                    attempt_epoch: SafeU64::from_u32(1),
                    backend_id: BackendId::new(fresh()),
                    model_id: "mock-plan".into(),
                    text: "Updated plan progress".into(),
                    reasoning_summary: None,
                    tool_receipts: vec![ToolReceiptSummary {
                        call_id: "c-plan".into(),
                        tool_name: "plan_update_step".into(),
                        tier: ToolExecutionTier::ReadChip,
                        status: ToolExecutionStatus::Committed,
                        summary: summary.into(),
                        digest: None,
                        affected_target: Some(target),
                        payload: None,
                    }],
                    routing_rationale: None,
                },
            })
        };

        // 1. Simulate B2 `plan_tools.rs` direct write (rev 1 -> 2, step 1 completed = true).
        let (_, rev2, changed) = update_plan_step(
            &db,
            &session.session_id,
            &plan.plan_id,
            1,
            "1",
            true,
            "b2 tool verified step 1",
        )?;
        assert!(changed);
        assert_eq!(rev2, 2);

        // 2. Observe B2 committed receipt `"plan:step"` (no `@`): MUST NOT fail with Invalid,
        // MUST NOT double-advance revision, and MUST invalidate stale speculative compaction.
        seed_speculative(&db)?;
        let b2_entry = mk_entry(format!("{}:1", plan.plan_id.as_str()), "b2 step 1 done")?;
        observe(&db, &session, &b2_entry)?;
        let (after_b2, rev_after_b2) =
            latest_approved_plan(&db, &session)?.ok_or("missing plan after b2")?;
        assert_eq!(rev_after_b2, 2);
        assert!(after_b2.steps[0].completed);
        assert_eq!(spec_count(&db)?, 0);

        // 3. Replaying the same `"plan:step"` receipt is strictly idempotent (0 advance).
        observe(&db, &session, &b2_entry)?;
        let (_, rev_replay) =
            latest_approved_plan(&db, &session)?.ok_or("missing plan after replay")?;
        assert_eq!(rev_replay, 2);

        // 4. Explicit CAS receipt `"plan:step@2:false"` re-opens step 1 (rev 2 -> 3) and invalidates.
        seed_speculative(&db)?;
        let reopen_entry = mk_entry(
            format!("{}:1@2:false", plan.plan_id.as_str()),
            "reopened step 1",
        )?;
        observe(&db, &session, &reopen_entry)?;
        let (reopened, rev3) =
            latest_approved_plan(&db, &session)?.ok_or("missing plan after reopen")?;
        assert_eq!(rev3, 3);
        assert!(!reopened.steps[0].completed);
        assert_eq!(spec_count(&db)?, 0);

        // 5. Replaying stale CAS `"plan:step@2:false"` fails with Error::Stale (0 advance).
        assert!(matches!(
            observe(&db, &session, &reopen_entry),
            Err(Error::Stale)
        ));
        let (_, rev_stale) =
            latest_approved_plan(&db, &session)?.ok_or("missing plan after stale")?;
        assert_eq!(rev_stale, 3);
        Ok(())
    }

    #[test]
    fn d68_reply_supports_user_aliases_rendered_markdown_and_rejects_forged() -> TestResult {
        let (db, mut session, _) = setup_plan_db()?;
        db.execute_batch(
            "CREATE TABLE wire_timeline(session TEXT NOT NULL, seq INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(session, seq));",
        )?;
        let bot_id = BotId::new(fresh());
        let ts = SafeU64::from_u32(1_000);
        let bot = Bot {
            bot_id: bot_id.clone(),
            display_name: "Architect".into(),
            color_token: "bot-0".into(),
            soul: Soul {
                markdown: String::new(),
                soul_rev: SafeU64::from_u32(1),
                estimated_tokens: 0,
                updated_at_ms: ts,
            },
            fallback_chain_id: FallbackChainId::new("default"),
            tool_permissions: ToolPermissionProfile::StandardWorkspace,
            default_workspace_id: None,
            capability_overrides: Vec::new(),
            estimated_mcp_context_tokens: 0,
            look_around: LookAroundConfig::default(),
            avatar: None,
            persona: None,
            created_at_ms: ts,
            updated_at_ms: ts,
        };
        bot.save(&db)?;

        let user_entry = TimelineEntry {
            seq: SafeU64::from_u32(1),
            session_id: session.session_id.clone(),
            timestamp_ms: ts,
            kind: TimelineEntryKind::UserMessage {
                steered_turn_id: None,
                text: "请看 **方案** `[implementation_plan.md](file:///tmp/demo/implementation_plan.md)`".into(),
                mentions: Vec::new(),
                attachments: Vec::new(),
                reply_to: None,
            },
        };
        let assistant_entry = TimelineEntry {
            seq: SafeU64::from_u32(2),
            session_id: session.session_id.clone(),
            timestamp_ms: ts,
            kind: TimelineEntryKind::AssistantMessage {
                interrupted: false,
                full_text_bytes: None,
                full_text_sha256: None,
                bot_id: bot_id.clone(),
                turn_id: TurnId::new(fresh()),
                attempt_epoch: SafeU64::from_u32(1),
                backend_id: BackendId::new("claude"),
                model_id: "claude-opus".into(),
                text: "实施方案：[implementation_plan.md](file:///tmp/demo/.gemini/implementation_plan.md) 包含 **核心步骤** 和 `cargo test` 以及 __收尾__。".into(),
                reasoning_summary: None,
                tool_receipts: Vec::new(),
                routing_rationale: None,
            },
        };
        db.execute(
            "INSERT INTO wire_timeline VALUES(?, ?, ?)",
            params![session.session_id.as_str(), 1i64, json(&user_entry)?],
        )?;
        db.execute(
            "INSERT INTO wire_timeline VALUES(?, ?, ?)",
            params![session.session_id.as_str(), 2i64, json(&assistant_entry)?],
        )?;
        session.last_seq = SafeU64::from_u32(2);

        // 1. UserMessage accepts "User" | "You" | "你" and rejects spoofed author.
        for author in ["User", "You", "你"] {
            let r = ReplyReference {
                target_session_id: session.session_id.clone(),
                target_seq: SafeU64::from_u32(1),
                author_display: author.into(),
                excerpt: "请看 方案".into(),
            };
            assert_eq!(reply(&db, &session, Some(r.clone()))?, Some(r));
        }
        let spoofed_author = ReplyReference {
            target_session_id: session.session_id.clone(),
            target_seq: SafeU64::from_u32(1),
            author_display: "Architect".into(),
            excerpt: "请看 方案".into(),
        };
        assert!(matches!(
            reply(&db, &session, Some(spoofed_author)),
            Err(Error::Invalid)
        ));

        // 2. AssistantMessage matches BOTH raw Markdown excerpt and rendered plain-text excerpt.
        let rendered = ReplyReference {
            target_session_id: session.session_id.clone(),
            target_seq: SafeU64::from_u32(2),
            author_display: "Architect".into(),
            excerpt: "实施方案：implementation_plan.md 包含 核心步骤 和 cargo test 以及 收尾。"
                .into(),
        };
        assert_eq!(
            reply(&db, &session, Some(rendered.clone()))?,
            Some(rendered)
        );

        let raw_md = ReplyReference {
            target_session_id: session.session_id.clone(),
            target_seq: SafeU64::from_u32(2),
            author_display: "Architect".into(),
            excerpt: "[implementation_plan.md](file:///tmp/demo/.gemini/implementation_plan.md)"
                .into(),
        };
        assert_eq!(reply(&db, &session, Some(raw_md.clone()))?, Some(raw_md));

        // 3. Forged excerpt still fails closed with Error::Invalid (ValidationFailed).
        let forged = ReplyReference {
            target_session_id: session.session_id.clone(),
            target_seq: SafeU64::from_u32(2),
            author_display: "Architect".into(),
            excerpt: "这段文字从未出现在消息中".into(),
        };
        assert!(matches!(
            reply(&db, &session, Some(forged)),
            Err(Error::Invalid)
        ));
        Ok(())
    }
}
