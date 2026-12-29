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

// Remove whole scalars from the end, accounting for compact JSON escapes.
fn shorten(value: &mut String, excess: usize, keep: usize) -> usize {
    let mut removed = 0;
    let mut cut = value.len();
    for (i, c) in value.char_indices().rev() {
        if i < keep || removed >= excess + TRUNCATED.len() {
            break;
        }
        removed += match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
            c if c < ' ' => 6,
            _ => c.len_utf8(),
        };
        cut = i;
    }
    if removed <= TRUNCATED.len() {
        return excess;
    }
    value.truncate(cut);
    value.push_str(TRUNCATED);
    excess.saturating_sub(removed - TRUNCATED.len())
}

fn encode_entry(entry: &mut TimelineEntry) -> Result<String> {
    let body = json(entry)?;
    if body.len() <= ENTRY_LIMIT {
        return Ok(body);
    }
    let TimelineEntryKind::AssistantMessage {
        text,
        reasoning_summary,
        ..
    } = &mut entry.kind
    else {
        return Err(Error::Invalid);
    };
    // Keep the answer in preference to the fold, but retain its public opening.
    // Identity, routing and receipts are never truncation candidates.
    let mut excess = body.len() - ENTRY_LIMIT;
    if let Some(fold) = reasoning_summary {
        excess = shorten(&mut fold.summary_text, excess, 256);
        if w3_work::inspect(&fold.summary_text).is_err() {
            *reasoning_summary = None;
        }
    }
    if excess > 0 {
        shorten(text, excess, 1);
        w3_work::inspect(text)?;
    }
    let body = json(entry)?;
    valid(body.len() <= ENTRY_LIMIT)?;
    Ok(body)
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
    let body = encode_entry(&mut entry)?;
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
    let mut sessions = SessionSummary::all(db)?;
    sessions.retain(|s| include_archived || !s.archived);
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
            let mut snapshot = CanonicalSessionSnapshot {
                summary,
                from_seq,
                head_seq,
                truncated: false,
                entries: Vec::new(),
                active_turns: turns::active(db, &session_id)?,
                active_cua: None,
                context_usage: Some(w3_work::usage(db, &session_id)?),
                proposed_plans: w3_work::plans(db, &session_id)?,
            };
            let mut envelope_bytes = json(&snapshot)?.len() + 256;
            let mut entry_budget = (MAX_FRAME - 2048)
                .saturating_sub(envelope_bytes)
                .min(45_000);
            let row_limit = limit.unwrap_or(100);
            let mut stmt = db.prepare(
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
