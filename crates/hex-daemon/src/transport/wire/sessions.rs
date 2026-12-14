use super::*;
use rusqlite::params;
pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS wire_timeline(session TEXT NOT NULL,seq INTEGER NOT NULL,body TEXT NOT NULL,
         PRIMARY KEY(session,seq));")?;
    Ok(())
}
// Hash equality is a namespace check only. This type intentionally provides
// neither a path nor a way to acquire an OS execution capability.
pub(in crate::transport) fn scope_id(id: &WorkspaceScopeId) -> Result<()> {
    let Some(("git" | "dir", h)) = id.as_str().split_once('-') else {
        return Err(Error::Invalid);
    };
    valid(
        h.len() == 64
            && h.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
    )
}
fn check(w: &WorkspaceScope) -> Result<()> {
    let (prefix, id, hash, name) = match w {
        WorkspaceScope::Unbound => return Ok(()),
        WorkspaceScope::GitRepo {
            scope_id,
            common_dir_hash,
            display_name,
            branch,
            ..
        } => {
            if let Some(b) = branch {
                valid(b.len() <= 256)?;
            }
            ("git", scope_id, common_dir_hash, display_name)
        }
        WorkspaceScope::Directory {
            scope_id,
            dir_hash,
            display_name,
        } => ("dir", scope_id, dir_hash, display_name),
    };
    scope_id(id)?;
    valid(id.as_str() == format!("{prefix}-{hash}") && name.len() <= 256)
}
pub(super) fn create(
    db: &Connection,
    target: SessionTarget,
    workspace: WorkspaceScope,
    title: Option<String>,
) -> Result<SessionSummary> {
    check(&workspace)?;
    let name = match &target {
        SessionTarget::DirectBot { bot_id } => Bot::get(db, bot_id)?.display_name,
        SessionTarget::GroupChat { group_id } => Group::get(db, group_id)?.display_name,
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
    };
    session.save(db)?;
    Ok(session)
}
pub(super) fn append(
    db: &Connection,
    s: &mut SessionSummary,
    kind: TimelineEntryKind,
) -> Result<SafeU64> {
    let seq = s.last_seq.checked_add(1).ok_or(Error::Invalid)?;
    let timestamp_ms = now()?;
    let entry = TimelineEntry {
        seq,
        session_id: s.session_id.clone(),
        timestamp_ms,
        kind,
    };
    let body = json(&entry)?;
    valid(body.len() <= 32768)?;
    db.execute(
        "INSERT INTO wire_timeline VALUES(?,?,?)",
        params![s.session_id.as_str(), seq.get() as i64, body],
    )?;
    s.last_seq = seq;
    s.updated_at_ms = timestamp_ms;
    s.save(db)?;
    Ok(seq)
}
fn change(
    db: &Connection,
    session_id: SessionId,
    workspace: WorkspaceScope,
    bind: bool,
) -> Result<A> {
    let mut s = SessionSummary::get(db, &session_id)?;
    require(!s.is_running && s.workspace.is_unbound() == bind)?;
    check(&workspace)?;
    let previous = std::mem::replace(&mut s.workspace, workspace.clone());
    let seq = append(
        db,
        &mut s,
        TimelineEntryKind::WorkspaceChanged {
            previous,
            current: workspace.clone(),
        },
    )?;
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
        } => Ok(A::SessionCreated {
            session: create(db, target, workspace, title)?,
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
pub(super) fn query(db: &Connection, q: Q) -> Result<R> {
    match q {
        Q::ListSessions { search, limit } => {
            let mut sessions = SessionSummary::all(db)?;
            sessions.retain(|s| matches_search(&s.title, &search));
            sessions.reverse();
            sessions.sort_by_key(|s| std::cmp::Reverse(s.updated_at_ms));
            sessions.truncate(limit.unwrap_or(50) as usize);
            Ok(R::SessionList { sessions })
        }
        Q::LoadSession {
            session_id,
            since_seq,
            limit,
        } => {
            let summary = SessionSummary::get(db, &session_id)?;
            let from_seq = since_seq.unwrap_or(SafeU64::ZERO);
            let head_seq = summary.last_seq;
            valid(from_seq <= head_seq && limit != Some(0))?;
            let mut stmt = db.prepare(
                "SELECT body FROM wire_timeline WHERE session=? AND seq>? ORDER BY seq LIMIT ?",
            )?;
            let mut entries = vec![];
            let mut bytes = 0;
            for row in stmt.query_map(
                params![
                    session_id.as_str(),
                    from_seq.get() as i64,
                    limit.unwrap_or(100)
                ],
                |r| r.get::<_, String>(0),
            )? {
                let body = row?;
                bytes += body.len() + 1;
                if bytes > 45000 {
                    break;
                }
                entries.push(decode(body)?);
            }
            let truncated = from_seq.get() + (entries.len() as u64) < head_seq.get();
            Ok(R::SessionLoaded {
                snapshot: Box::new(CanonicalSessionSnapshot {
                    summary,
                    from_seq,
                    head_seq,
                    truncated,
                    entries,
                    active_turns: turns::active(db, &session_id)?,
                    active_cua: None,
                }),
            })
        }
        _ => catalog::query(db, q),
    }
}
