use super::*;
use rusqlite::params;
pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS wire_timeline(session TEXT NOT NULL,seq INTEGER NOT NULL,body TEXT NOT NULL,
         PRIMARY KEY(session,seq));")?;
    Ok(())
}
pub(super) fn create(
    db: &Connection,
    target: SessionTarget,
    workspace: WorkspaceScope,
    title: Option<String>,
) -> Result<SessionSummary> {
    create_session(db, target, workspace, title, false)
}
fn create_session(
    db: &Connection,
    target: SessionTarget,
    workspace: WorkspaceScope,
    title: Option<String>,
    is_instant: bool,
) -> Result<SessionSummary> {
    let (name, avatar) = match &target {
        SessionTarget::DirectBot { bot_id } => {
            let bot = Bot::get(db, bot_id)?;
            (bot.display_name, bot.avatar)
        }
        SessionTarget::GroupChat { group_id } => {
            let group = Group::get(db, group_id)?;
            (group.display_name, group.avatar)
        }
    };
    let title = title.unwrap_or(name);
    valid(title.len() <= 256)?;
    let ts = now()?;
    let session = SessionSummary {
        session_id: SessionId::new(fresh()),
        host_id: ExecutionHostId::local(),
        title,
        target,
        workspace,
        last_seq: SafeU64::ZERO,
        is_running: false,
        active_cua_state: None,
        created_at_ms: ts,
        updated_at_ms: ts,
        pinned: false,
        archived: false,
        is_instant,
        has_needs_you: false,
        permission_mode: SessionPermissionMode::default(),
        parent_session_id: None,
        forked_from_seq: None,
        avatar_hash: avatar.map(|a| a.hash),
    };
    workspace::attach(db, &session)?;
    session.save(db)?;
    history_search::upsert_title(db, &session)?;
    Ok(session)
}
const ENTRY_LIMIT: usize = 32 * 1024;
const TRUNCATED: &str = "… [truncated]";

fn escaped_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
        c if c < ' ' => 6,
        _ => c.len_utf8(),
    }
}

// Remove whole scalars from the end, accounting for compact JSON escapes.
fn shorten(value: &mut String, excess: usize, keep: usize) -> usize {
    let mut removed = 0;
    let mut cut = value.len();
    for (i, c) in value.char_indices().rev() {
        if i < keep || removed >= excess + TRUNCATED.len() {
            break;
        }
        removed += escaped_len(c);
        cut = i;
    }
    if removed <= TRUNCATED.len() {
        return excess;
    }
    value.truncate(cut);
    value.push_str(TRUNCATED);
    excess.saturating_sub(removed - TRUNCATED.len())
}

fn check_answer(text: &str) -> Result<()> {
    valid(
        text.len() as u64 <= MAX_ASSISTANT_FULL_TEXT_BYTES
            && !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
    )?;
    w3_work::inspect(text)
}

fn text_key(session: &SessionId, seq: SafeU64) -> String {
    format!("{session}/{}", seq.get())
}

pub(super) fn encode_entry(db: &Connection, entry: &mut TimelineEntry) -> Result<String> {
    if let TimelineEntryKind::AssistantMessage {
        text,
        full_text_bytes,
        full_text_sha256,
        ..
    } = &entry.kind
    {
        valid(full_text_bytes.is_none() && full_text_sha256.is_none())?;
        check_answer(text)?;
    }
    let body = json(entry)?;
    if body.len() <= ENTRY_LIMIT {
        return Ok(body);
    }
    let TimelineEntryKind::AssistantMessage {
        reasoning_summary, ..
    } = &mut entry.kind
    else {
        return Err(Error::Invalid);
    };
    if let Some(fold) = reasoning_summary {
        shorten(&mut fold.summary_text, body.len() - ENTRY_LIMIT, 256);
        if w3_work::inspect(&fold.summary_text).is_err() {
            *reasoning_summary = None;
        }
        let body = json(entry)?;
        if body.len() <= ENTRY_LIMIT {
            return Ok(body);
        }
    }
    let TimelineEntryKind::AssistantMessage {
        text,
        full_text_bytes,
        full_text_sha256,
        ..
    } = &mut entry.kind
    else {
        return Err(Error::Invalid);
    };
    let full = std::mem::take(text);
    *full_text_bytes = Some(safe(full.len() as u64)?);
    *full_text_sha256 = Some(hex_core::sha256(full.as_bytes()).to_hex().into());
    let mut remaining = ENTRY_LIMIT
        .checked_sub(json(entry)?.len())
        .ok_or(Error::Invalid)?;
    let TimelineEntryKind::AssistantMessage { text, .. } = &mut entry.kind else {
        return Err(Error::Invalid);
    };
    for c in full.chars() {
        let Some(left) = remaining.checked_sub(escaped_len(c)) else {
            break;
        };
        text.push(c);
        remaining = left;
    }
    valid(!text.is_empty() && text.len() < full.len())?;
    check_answer(text)?;
    let body = json(entry)?;
    valid(body.len() <= ENTRY_LIMIT)?;
    db.execute(
        "INSERT INTO wire_records(kind,id,body) VALUES('AssistantFullText',?,?)",
        params![text_key(&entry.session_id, entry.seq), json(&full)?],
    )?;
    Ok(body)
}

pub(super) fn resolve_assistant_text(db: &Connection, entry: &mut TimelineEntry) -> Result<()> {
    let TimelineEntryKind::AssistantMessage {
        text,
        full_text_bytes,
        full_text_sha256,
        ..
    } = &mut entry.kind
    else {
        return Ok(());
    };
    check_answer(text)?;
    let (size, hash) = match (*full_text_bytes, full_text_sha256.as_ref()) {
        (None, None) => return Ok(()),
        (Some(size), Some(hash)) => (size.get(), hash),
        _ => return Err(Error::Invalid),
    };
    valid(!text.is_empty() && (text.len() as u64) < size && size <= MAX_ASSISTANT_FULL_TEXT_BYTES)?;
    use rusqlite::OptionalExtension;
    let raw = db
        .query_row(
            "SELECT body FROM wire_records WHERE kind='AssistantFullText' AND id=?",
            [text_key(&entry.session_id, entry.seq)],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .ok_or(Error::Invalid)?;
    let full: String = decode(raw)?;
    valid(
        full.len() as u64 == size
            && full.starts_with(text.as_str())
            && hex_core::sha256(full.as_bytes()).to_hex() == hash.as_str(),
    )?;
    check_answer(&full)?;
    *text = full;
    Ok(())
}

pub(super) fn copy_full_text(
    db: &Connection,
    source: &TimelineEntry,
    to: &SessionId,
) -> Result<()> {
    if let TimelineEntryKind::AssistantMessage {
        full_text_bytes: Some(_),
        ..
    } = &source.kind
    {
        let mut verified = source.clone();
        resolve_assistant_text(db, &mut verified)?;
        valid(
            db.execute(
                "INSERT INTO wire_records(kind,id,body) SELECT kind,?,body FROM wire_records
             WHERE kind='AssistantFullText' AND id=?",
                params![
                    text_key(to, source.seq),
                    text_key(&source.session_id, source.seq)
                ],
            )? == 1,
        )?;
    }
    Ok(())
}

// Internal consumers use complete text. Never put this expanded entry in a wire snapshot.
pub(super) fn history_entry(
    db: &Connection,
    sid: &SessionId,
    raw: String,
) -> Result<TimelineEntry> {
    let mut entry: TimelineEntry = decode(raw)?;
    valid(entry.session_id == *sid)?;
    resolve_assistant_text(db, &mut entry)?;
    project_legacy_wizard(&mut entry);
    Ok(entry)
}

fn project_legacy_wizard(entry: &mut TimelineEntry) {
    if let TimelineEntryKind::UserMessage {
        text, attachments, ..
    } = &entry.kind
        && context::speculative::is_synthetic_wizard_continuation(text, !attachments.is_empty())
    {
        entry.kind = TimelineEntryKind::SystemNotice {
            code: None,
            severity: NoticeSeverity::Info,
            message: "Ask wizard answered".into(),
        };
    }
}

const CHUNK_WORD_BACKTRACK_CAP: usize = 256;

// Prefer an ASCII word boundary within <= 256 B so continuous CJK/tables advance
// near `cap` while preserving cross-chunk ASCII token boundaries (e.g. `ta|sk-list`).
fn chunk_end(text: &str, start: usize, cap: usize) -> usize {
    let limit = text.floor_char_boundary(start.saturating_add(cap).min(text.len()));
    let word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
    let bytes = text.as_bytes();
    if bytes.get(limit).copied().is_some_and(word)
        && limit > start
        && bytes.get(limit - 1).copied().is_some_and(word)
    {
        let floor = start.max(limit.saturating_sub(CHUNK_WORD_BACKTRACK_CAP));
        if let Some(pos) = (floor..limit).rev().find(|&i| !word(bytes[i])) {
            let candidate = pos + 1;
            if candidate > start && text.is_char_boundary(candidate) {
                return candidate;
            }
        }
    }
    limit
}

pub(super) fn text_chunk(
    db: &Connection,
    session_id: SessionId,
    seq: SafeU64,
    offset: SafeU64,
    max_bytes: SafeU64,
) -> Result<R> {
    use rusqlite::OptionalExtension;
    valid(
        seq.get() > 0
            && seq <= SessionSummary::get(db, &session_id)?.last_seq
            && (4..=MAX_TIMELINE_TEXT_CHUNK_BYTES).contains(&max_bytes.get())
            && offset.get() <= MAX_ASSISTANT_FULL_TEXT_BYTES,
    )?;
    let raw = db
        .query_row(
            "SELECT body FROM wire_timeline WHERE session=? AND seq=?",
            params![session_id.as_str(), seq.get() as i64],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .ok_or(Error::Invalid)?;
    let entry = history_entry(db, &session_id, raw)?;
    valid(entry.seq == seq)?;
    let TimelineEntryKind::AssistantMessage {
        text,
        full_text_bytes: Some(total_bytes),
        full_text_sha256: Some(content_sha256),
        ..
    } = entry.kind
    else {
        return Err(Error::Invalid);
    };
    let start = offset.get() as usize;
    valid(text.is_char_boundary(start))?;
    let end = chunk_end(&text, start, max_bytes.get() as usize);
    let done = end == text.len();
    valid(done || end > start)?;
    let response = R::TimelineEntryTextChunk {
        session_id,
        seq,
        content_sha256,
        total_bytes,
        offset,
        text_chunk: text[start..end].to_owned(),
        next_offset: if done { None } else { Some(safe(end as u64)?) },
        done,
    };
    valid(json(&response)?.len() <= records::FRAME_PAYLOAD_BUDGET)?;
    Ok(response)
}

// The stream and timeline stay immutable. Only the committed approval card
// can gain a public summary on a subsequent snapshot read.
#[derive(serde::Serialize, serde::Deserialize)]
struct ApprovalFold {
    session_id: SessionId,
    seq: SafeU64,
    turn_id: TurnId,
    attempt_epoch: SafeU64,
    bot_id: BotId,
    fold: ReasoningFold,
}

impl ApprovalFold {
    fn project(self, entry: &mut TimelineEntry) -> bool {
        if self.session_id == entry.session_id
            && self.seq == entry.seq
            && let TimelineEntryKind::AssistantMessage {
                bot_id,
                turn_id,
                attempt_epoch,
                reasoning_summary,
                tool_receipts,
                ..
            } = &mut entry.kind
            && *bot_id == self.bot_id
            && *turn_id == self.turn_id
            && *attempt_epoch == self.attempt_epoch
            && !tool_receipts.is_empty()
            && reasoning_summary.is_none()
        {
            *reasoning_summary = Some(self.fold);
            return true;
        }
        false
    }
}

pub(super) fn complete_approval(
    db: &Connection,
    session: &SessionId,
    seq: SafeU64,
    turn: &TurnSummary,
    fold: &ReasoningFold,
) -> Result<()> {
    let mut entry: TimelineEntry = decode(db.query_row(
        "SELECT body FROM wire_timeline WHERE session=? AND seq=?",
        params![session.as_str(), seq.get() as i64],
        |r| r.get(0),
    )?)?;
    let projection = |fold| ApprovalFold {
        session_id: session.clone(),
        seq,
        turn_id: turn.turn_id.clone(),
        attempt_epoch: turn.attempt_epoch,
        bot_id: turn.bot_id.clone(),
        fold,
    };
    if !projection(fold.clone()).project(&mut entry) {
        return Ok(());
    }
    let excess = json(&entry)?.len().saturating_sub(ENTRY_LIMIT);
    let TimelineEntryKind::AssistantMessage {
        reasoning_summary: Some(fold),
        ..
    } = &mut entry.kind
    else {
        return Err(Error::Invalid);
    };
    // Display metadata may not displace a receipt or roll back verified usage.
    if (excess > 0 && shorten(&mut fold.summary_text, excess, 1) > 0)
        || fold.summary_text.trim().is_empty()
        || w3_work::inspect(&fold.summary_text).is_err()
    {
        return Ok(());
    }
    let body = json(&projection(fold.clone()))?;
    if excess > 0 && json(&entry)?.len() > ENTRY_LIMIT {
        return Ok(());
    }
    db.execute(
        "INSERT INTO wire_records(kind,id,body) VALUES('ApprovalFold',?,?)",
        params![format!("{session}/{}", seq.get()), body],
    )?;
    Ok(())
}

pub(super) fn copy_approval_fold(
    db: &Connection,
    from: &SessionId,
    to: &SessionId,
    seq: SafeU64,
) -> Result<()> {
    use rusqlite::OptionalExtension;
    let raw: Option<String> = db
        .query_row(
            "SELECT body FROM wire_records WHERE kind='ApprovalFold' AND id=?",
            [format!("{from}/{}", seq.get())],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(raw) = raw {
        let mut fold: ApprovalFold = decode(raw)?;
        fold.session_id = to.clone();
        db.execute(
            "INSERT INTO wire_records(kind,id,body) VALUES('ApprovalFold',?,?)",
            params![format!("{to}/{}", seq.get()), json(&fold)?],
        )?;
    }
    Ok(())
}

pub(super) fn append(
    db: &Connection,
    s: &mut SessionSummary,
    kind: TimelineEntryKind,
) -> Result<SafeU64> {
    let seq = s.last_seq.checked_add(1).ok_or(Error::Invalid)?;
    let timestamp_ms = now()?;
    let mut entry = TimelineEntry {
        seq,
        session_id: s.session_id.clone(),
        timestamp_ms,
        kind,
    };
    let body = encode_entry(db, &mut entry)?;
    resolve_assistant_text(db, &mut entry)?;
    w3_work::observe(db, s, &entry)?;
    db.execute(
        "INSERT INTO wire_timeline VALUES(?,?,?)",
        params![s.session_id.as_str(), seq.get() as i64, body],
    )?;
    settings::avatars::index_previews(db, &entry)?;
    history_search::index_entry(db, s, &entry)?;
    s.last_seq = seq;
    s.updated_at_ms = timestamp_ms;
    s.save(db)?;
    Ok(seq)
}
pub(super) fn clear_permissions(db: &Connection, session: &mut SessionSummary) -> Result<()> {
    turns::clear_permissions(db, Some(&session.session_id))?;
    // Clearing pending approvals may have updated the stored summary.
    session.has_needs_you = SessionSummary::get(db, &session.session_id)?.has_needs_you;
    Ok(())
}

fn change(
    db: &Connection,
    session_id: SessionId,
    workspace: WorkspaceScope,
    bind: bool,
) -> Result<A> {
    let mut s = SessionSummary::get(db, &session_id)?;
    require(!s.is_running && s.workspace.is_unbound() == bind)?;
    context::writable(db, &session_id)?;
    turns::clear_permissions(db, Some(&session_id))?;
    if s.workspace.scope_id() != workspace.scope_id() {
        w3_bots::hide_questions(db, &s)?;
    }
    let previous = std::mem::replace(&mut s.workspace, workspace.clone());
    workspace::attach(db, &s)?;
    history_search::update_workspace_scope(db, &s.session_id, s.workspace.scope_id())?;
    let seq = append(
        db,
        &mut s,
        TimelineEntryKind::WorkspaceChanged {
            previous,
            current: workspace.clone(),
        },
    )?;
    // Question visibility depends on both the new binding generation and the saved summary.
    w3_bots::refresh_pending(db, &session_id)?;
    Ok(A::WorkspaceUpdated {
        session_id,
        workspace,
        seq,
    })
}
pub(super) fn command(db: &Connection, c: C) -> Result<A> {
    match c {
        C::CreateSession {
            target,
            workspace,
            title,
            is_instant,
        } => Ok(A::SessionCreated {
            session: create_session(db, target, workspace, title, is_instant)?,
        }),
        C::BindWorkspace {
            session_id,
            workspace,
        } => {
            valid(!workspace.is_unbound())?;
            change(db, session_id, workspace, true)
        }
        C::SwitchWorkspace {
            session_id,
            workspace,
        } => {
            valid(!workspace.is_unbound())?;
            change(db, session_id, workspace, false)
        }
        C::DetachWorkspace { session_id } => change(db, session_id, WorkspaceScope::Unbound, false),
        _ => catalog::command(db, c),
    }
}
pub(super) fn matches_search(s: &str, q: &Option<String>) -> bool {
    q.as_ref()
        .is_none_or(|q| s.to_lowercase().contains(&q.to_lowercase()))
}
pub(super) fn project_labels(db: &Connection, sessions: &mut [SessionSummary]) -> Result<()> {
    let labels = workspace::labels(db)?;
    for s in sessions {
        if s.is_running {
            let active = turns::active(db, &s.session_id)?;
            if active.is_empty()
                || active
                    .iter()
                    .all(|t| t.state == TurnState::PausedUnknownSideEffect)
            {
                s.is_running = false;
            }
        }
        let (scope, name) = match &mut s.workspace {
            WorkspaceScope::Unbound => continue,
            WorkspaceScope::Directory {
                scope_id,
                display_name,
                ..
            }
            | WorkspaceScope::GitRepo {
                scope_id,
                display_name,
                ..
            } => (scope_id, display_name),
        };
        // A re-bound scope never authenticates an older session's cached label.
        *name = match workspace::check_session(db, s.session_id.as_str(), scope) {
            Ok(()) => labels.get(scope.as_str()).ok_or(Error::Denied)?.clone(),
            Err(Error::Denied) => "Workspace".into(),
            Err(e) => return Err(e),
        };
        if scope.as_str().get(..12) == Some(s.title.as_str()) || scope.as_str() == s.title {
            s.title.clone_from(name);
        }
    }
    Ok(())
}
fn project_history(scope: &mut WorkspaceScope, active: Option<&WorkspaceScope>) {
    let label = active
        .filter(|w| w.scope_id() == scope.scope_id())
        .and_then(|w| match w {
            WorkspaceScope::Unbound => None,
            WorkspaceScope::Directory { display_name, .. }
            | WorkspaceScope::GitRepo { display_name, .. } => Some(display_name.as_str()),
        });
    let display_name = match scope {
        WorkspaceScope::Unbound => return,
        WorkspaceScope::Directory { display_name, .. }
        | WorkspaceScope::GitRepo { display_name, .. } => display_name,
    };
    if !workspace::safe_leaf(display_name) {
        *display_name = label.unwrap_or("Workspace").into();
    }
}
pub(super) fn list(
    db: &Connection,
    search: Option<String>,
    limit: Option<u32>,
    include_archived: bool,
    runs: &[CuaRunSnapshot],
) -> Result<R> {
    let mut stmt = db.prepare(
        "SELECT body FROM wire_records WHERE kind=?1
        AND (?2 OR NOT coalesce(json_extract(body,'$.archived'),0)) ORDER BY rowid",
    )?;
    let mut sessions = stmt
        .query_map(params![SessionSummary::NAME, include_archived], |r| {
            r.get(0)
        })?
        .map(|row| decode(row?))
        .collect::<Result<Vec<SessionSummary>>>()?;
    project_labels(db, &mut sessions)?;
    sessions.retain(|s| matches_search(&s.title, &search));
    sessions.reverse();
    sessions.sort_by_key(|s| std::cmp::Reverse((s.pinned, s.updated_at_ms)));
    sessions.truncate(limit.unwrap_or(50) as usize);
    for s in &mut sessions {
        s.active_cua_state = runs
            .iter()
            .find(|r| r.session_id == s.session_id)
            .map(|r| r.state);
    }
    fit_frame_vec(sessions, |sessions| R::SessionList { sessions })
}

pub(super) fn query(db: &Connection, q: Q) -> Result<R> {
    match q {
        Q::ListSessions {
            search,
            limit,
            include_archived,
        } => list(db, search, limit, include_archived, &[]),
        Q::LoadSession {
            session_id,
            since_seq,
            limit,
        } => {
            let mut summary = SessionSummary::get(db, &session_id)?;
            project_labels(db, std::slice::from_mut(&mut summary))?;
            let from_seq = since_seq.unwrap_or(SafeU64::ZERO);
            let head_seq = summary.last_seq;
            valid(from_seq <= head_seq)?;
            let proposed_plans = w3_work::plans_for_session(db, &summary)?;
            let mut snapshot = CanonicalSessionSnapshot {
                summary,
                from_seq,
                head_seq,
                truncated: false,
                entries: Vec::new(),
                active_turns: turns::active(db, &session_id)?,
                active_cua: None,
                context_usage: Some(w3_work::usage(db, &session_id)?),
                proposed_plans,
            };
            if from_seq == head_seq {
                return Ok(R::SessionLoaded {
                    snapshot: Box::new(snapshot),
                });
            }
            let mut envelope_bytes = json(&snapshot)?.len() + 256;
            let mut entry_budget = (MAX_FRAME - 2048)
                .saturating_sub(envelope_bytes)
                .min(45_000);
            let row_limit = limit.unwrap_or(100);
            let mut stmt = db.prepare_cached(
                "SELECT t.body,r.body FROM wire_timeline t LEFT JOIN wire_records r
                 ON r.kind='ApprovalFold' AND r.id=t.session || '/' || t.seq
                 WHERE t.session=? AND t.seq>? ORDER BY t.seq LIMIT ?",
            )?;
            let mut bytes = 1usize; // Opening bracket, then one delimiter per entry.
            let mut hit_budget = false;
            for row in stmt.query_map(
                params![session_id.as_str(), from_seq.get() as i64, row_limit],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )? {
                let (body, fold) = row?;
                let mut entry: TimelineEntry = decode(body)?;
                if let TimelineEntryKind::AssistantMessage { text, .. } = &entry.kind {
                    check_answer(text)?;
                }
                project_legacy_wizard(&mut entry);
                if let Some(fold) = fold {
                    decode::<ApprovalFold>(fold)?.project(&mut entry);
                }
                if let TimelineEntryKind::WorkspaceChanged { previous, current } = &mut entry.kind {
                    project_history(previous, None);
                    project_history(current, Some(&snapshot.summary.workspace));
                }
                if let TimelineEntryKind::ContextEpochDivider {
                    rotation_id,
                    undo_state,
                    ..
                } = &mut entry.kind
                {
                    *undo_state = context::epochs_query::project_divider_undo_state(
                        db,
                        &session_id,
                        rotation_id,
                    )?;
                }
                let len = json(&entry)?.len();
                valid(len <= ENTRY_LIMIT)?;
                let next_bytes = bytes + len + 1;
                if next_bytes > entry_budget {
                    if snapshot.entries.is_empty() {
                        if envelope_bytes + len + 2 > FRAME_PAYLOAD_BUDGET {
                            let plans = std::mem::take(&mut snapshot.proposed_plans);
                            envelope_bytes = json(&snapshot)?.len() + 256;
                            if since_seq.is_none() {
                                // Prefer a complete first entry. Fit plans once the CUA projection is known.
                                snapshot.proposed_plans = plans;
                            } else {
                                entry_budget = (MAX_FRAME - 2048)
                                    .saturating_sub(envelope_bytes)
                                    .min(45_000);
                            }
                        }
                        if envelope_bytes + len + 2 <= FRAME_PAYLOAD_BUDGET {
                            bytes = next_bytes;
                            snapshot.entries.push(entry);
                            continue;
                        }
                    }
                    hit_budget = true;
                    break;
                }
                bytes = next_bytes;
                snapshot.entries.push(entry);
            }
            let last_seq = snapshot.entries.last().map_or(from_seq, |e| e.seq);
            let exhausted = !hit_budget && (snapshot.entries.len() as u64) < u64::from(row_limit);
            snapshot.truncated = !exhausted && last_seq.get() < head_seq.get();
            Ok(R::SessionLoaded {
                snapshot: Box::new(snapshot),
            })
        }
        _ => catalog::query(db, q),
    }
}

pub(super) fn persist(db: &Connection, s: &mut SessionSummary) -> Result<()> {
    s.updated_at_ms = now()?.max(s.updated_at_ms.checked_add(1).ok_or(Error::Invalid)?);
    s.save(db)
}

pub(super) fn rename_group(db: &Connection, id: &GroupId, title: &str) -> Result<()> {
    for mut session in SessionSummary::all(db)? {
        if matches!(&session.target,SessionTarget::GroupChat{group_id} if group_id==id) {
            session.title = title.to_owned();
            persist(db, &mut session)?;
            history_search::upsert_title(db, &session)?;
        }
    }
    Ok(())
}

#[test]
fn inv_v411_sec8_full_answer_boundary_and_corruption_guards() -> Result<()> {
    let home = tempfile::tempdir()?;
    let store = Store::open(home.path())?;
    store.db.write(|db| {
        let bot = Bot::all(db)?.into_iter().next().ok_or(Error::Invalid)?;
        let mut s = create(db, SessionTarget::DirectBot { bot_id: bot.bot_id.clone() },
            WorkspaceScope::Unbound, None)?;
        let at_head = |session: &SessionSummary| -> Result<()> {
            let R::SessionLoaded {snapshot} = query(db, Q::LoadSession {
                session_id: session.session_id.clone(), since_seq: Some(session.last_seq), limit: None,
            })? else {return Err(Error::Invalid)};
            assert!(snapshot.entries.is_empty() && !snapshot.truncated);
            assert_eq!(snapshot.from_seq, session.last_seq);
            assert_eq!(snapshot.head_seq, session.last_seq);
            assert!(snapshot.context_usage.is_some());
            Ok(())
        };
        at_head(&s)?;
        let answer = |text: String| TimelineEntryKind::AssistantMessage {
            interrupted: false,
            bot_id: bot.bot_id.clone(), turn_id: TurnId::new(fresh()), backend_id: BackendId::new(fresh()),
            attempt_epoch: 1.into(), model_id: "mock".into(), text, reasoning_summary: None,
            tool_receipts: vec![], routing_rationale: None, full_text_bytes: None, full_text_sha256: None,
        };
        let short = append(db, &mut s, answer("short".into()))?;
        let sid = s.session_id.clone();
        let exists = |seq| db.prepare("SELECT 1 FROM wire_records WHERE kind='AssistantFullText' AND id=?")?
            .exists([text_key(&sid, seq)]);
        assert!(!exists(short)?);
        at_head(&s)?;
        // Pre-fix databases may contain answers that only passed the source-code guard.
        let set_short = |text: &str| db.execute(
            "UPDATE wire_timeline SET body=json_set(body,'$.kind.text',?) WHERE session=? AND seq=?",
            params![text,sid.as_str(),short.get() as i64]);
        assert_eq!(set_short("password=fixturecredential")?,1);
        let loaded = query(db, Q::LoadSession{session_id:sid.clone(),since_seq:None,limit:Some(1)});
        assert!(matches!(loaded, Err(Error::Rpc(ErrorCode::SecretRedactionBlocked))), "{:?}",loaded.err());
        assert_eq!(set_short("short")?,1);
        let plain = format!("{}task-manager {}", "a ".repeat(12287), "b ".repeat(8000));
        let long_word = format!("{}task-manager {}", "x".repeat(24574), "b ".repeat(8000));
        for (body,expected_cut) in [(plain,24574),(long_word,24576)] {
            let seq=append(db,&mut s,answer(body.clone()))?;
            let mut read_back=String::new();
            let mut at=SafeU64::ZERO;
            loop {
                let response=text_chunk(db,sid.clone(),seq,at,24576.into())?;
                assert!(json(&response)?.len()<=records::FRAME_PAYLOAD_BUDGET);
                let R::TimelineEntryTextChunk {offset, text_chunk, next_offset, done, ..} = response else {return Err(Error::Invalid)};
                assert_eq!(offset,at);
                if read_back.is_empty() {assert_eq!(text_chunk.len(),expected_cut);}
                assert!(!text_chunk.is_empty() && text_chunk.len()<=24576);
                read_back.push_str(&text_chunk);
                if done {assert_eq!(next_offset,None);break}
                at=next_offset.ok_or(Error::Invalid)?;
                assert_eq!(at.get(),read_back.len() as u64);
            }
            assert_eq!(read_back,body);
        }
        let mut text = "🙂".to_owned();
        text.push_str(&"\t\n".repeat(131064));
        text.push_str("tailkeyword!");
        assert_eq!(text.len(), 262144);
        let seq = append(db, &mut s, answer(text.clone()))?;
        assert!(exists(seq)?);
        let read = |at, cap| text_chunk(db, sid.clone(), seq, SafeU64::from_u32(at), SafeU64::from_u32(cap));
        for (offset, max) in [(0,0),(0,1),(0,2),(0,3),(0,24577),(1,4),(262145,4)] {
            assert!(matches!(read(offset, max), Err(Error::Invalid)));
        }
        let mut full = String::new();
        let mut seed = 0x0411_0008_u32;
        loop {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let cap = if full.is_empty() { 4 } else { 4 + seed % 24573 };
            let r = read(full.len() as u32, cap)?;
            assert!(json(&r)?.len() <= MAX_FRAME - 1024);
            let R::TimelineEntryTextChunk { offset, total_bytes, text_chunk, next_offset, done, .. } = r
                else { return Err(Error::Invalid) };
            assert_eq!(offset.get(), full.len() as u64);
            assert_eq!(total_bytes.get(), text.len() as u64);
            assert!(!text_chunk.is_empty() && text_chunk.len() <= cap as usize);
            full += &text_chunk;
            if done {
                assert_eq!(next_offset, None);
                break;
            }
            assert_eq!(next_offset, Some(safe(full.len() as u64)?));
        }
        assert_eq!(full, text);
        assert!(matches!(read(262143, 4)?, R::TimelineEntryTextChunk { done: true, text_chunk, .. } if text_chunk == "!"));
        assert!(matches!(read(262144, 4)?, R::TimelineEntryTextChunk { done: true, next_offset: None, .. }));
        assert!(w3_work::reply(db, &s, Some(ReplyReference {
            target_session_id: sid.clone(), target_seq: seq, author_display: bot.display_name,
            excerpt: "tailkeyword".into(),
        }))?.is_some());
        text.pop();
        text.push('?');
        db.execute("UPDATE wire_records SET body=? WHERE kind='AssistantFullText' AND id=?",
            params![json(&text)?, text_key(&sid, seq)])?;
        assert!(matches!(read(0, 4), Err(Error::Invalid)));
        Ok(())
    })
}

#[test]
fn sec8_chunk_progress_at_word_and_scalar_boundaries() {
    let mut seed = 0x4120_0403u32;
    let mut text = "🙂".repeat(7);
    for _ in 0..350 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        text.push_str(["a", "文", "🙂", "\n", "sk-manager", "__", "-", "!"][(seed >> 29) as usize]);
    }
    for cap in 4..=64 {
        let mut start = 0;
        while start < text.len() {
            let end = chunk_end(&text, start, cap);
            assert!(end > start && end - start <= cap && text.is_char_boundary(end));
            start = end;
        }
    }
    for tail in ["x", "aa", "文"] {
        let text = format!("🙂{tail}");
        assert_eq!(chunk_end(&text, 0, 4), 4);
        assert_eq!(chunk_end(&text, 4, 4), text.len());
    }
}

#[test]
fn inv_v412_sec4_08_cjk_markdown_tables_advance_near_cap_and_preserve_ascii_words() {
    // 64 KiB+ continuous CJK + markdown table rows
    let row = "| 光学折射率介质说明 | 连续中文段落无空格表格内容测试数据验证 | 1.5168 |\n";
    let text = row.repeat(700);
    assert!(text.len() > 65_536);
    let cap = 24_576usize;
    let mut start = 0;
    let mut chunks = 0usize;
    while start < text.len() {
        let end = chunk_end(&text, start, cap);
        let step = end - start;
        assert!(end > start && step <= cap && text.is_char_boundary(end));
        if end < text.len() {
            assert!(
                step >= cap - CHUNK_WORD_BACKTRACK_CAP,
                "CJK chunk step {step} fell below cap-256 ({})",
                cap - CHUNK_WORD_BACKTRACK_CAP
            );
        }
        start = end;
        chunks += 1;
    }
    assert!(chunks < 16, "expected <16 chunks, got {chunks}");

    // Preserve ASCII word boundary across `ta|sk-list`
    let ascii = format!("{} task-list tail", "a".repeat(20));
    let cut = chunk_end(&ascii, 0, 23); // lands inside `ta|sk-list`
    assert_eq!(&ascii[..cut], format!("{} ", "a".repeat(20)));
    assert!(ascii[cut..].starts_with("task-list"));
}

#[test]
fn inv_v418_sec7a_exclude_archived_before_decoding() -> Result<()> {
    let home = tempfile::tempdir()?;
    Store::open(home.path())?.db.call(|db| {
        db.execute(
            "INSERT INTO wire_records(kind,id,body) VALUES(?,?,?)",
            [SessionSummary::NAME, &fresh(), r#"{"archived":true}"#],
        )?;
        assert!(
            matches!(list(db,None,None,false,&[])?,R::SessionList{sessions} if sessions.is_empty())
        );
        assert!(list(db, None, None, true, &[]).is_err());
        Ok(())
    })
}
