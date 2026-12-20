use super::*;
record!(MemoryEntry, MemoryId, memory_id);

// The RPC is a host-wide editor. There is no session ID in QueryMemories.
// Require a current binding and use the exact lane separately for recall.
pub(super) fn allowed(db: &Connection, scope: &MemoryScope) -> Result<()> {
    match scope {
        MemoryScope::Workspace { scope_id } => {
            workspace::current(db, scope_id).map_err(|e| match e {
                Error::Denied => Error::Rpc(ErrorCode::UnboundWorkspaceMemoryDenied),
                other => other,
            })?;
        }
        MemoryScope::GroupConvention { group_id } => {
            Group::get(db, group_id)?;
        }
        MemoryScope::BotExperience { bot_id } => {
            Bot::get(db, bot_id)?;
        }
        MemoryScope::UserPreference => {}
    }
    Ok(())
}
fn visible(entry: &MemoryEntry, include: bool, ts: SafeU64) -> bool {
    entry.tombstoned_at_ms.is_none() || include && entry.undo_deadline_ms.is_some_and(|d| d > ts)
}
pub(super) fn query(db: &Connection, q: Q) -> Result<R> {
    let Q::QueryMemories {
        scope,
        search,
        include_tombstoned,
    } = q
    else {
        return sessions::query(db, q);
    };
    if let Some(scope) = &scope {
        allowed(db, scope)?;
    }
    let ts = now()?;
    let mut entries = vec![];
    for m in MemoryEntry::all(db)? {
        if scope.as_ref().is_none_or(|s| s == &m.scope)
            && visible(&m, include_tombstoned, ts)
            && sessions::matches_search(&m.content, &search)
            && allowed(db, &m.scope).is_ok()
        {
            crate::memory::validate(&m.content)
                .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
            entries.push(m);
        }
    }
    entries.sort_by_key(|m| (!m.pinned, std::cmp::Reverse(m.updated_at_ms)));
    Ok(R::MemoryList { entries })
}
fn edit(db: &Connection, id: &MemoryId, undo: bool) -> Result<MemoryEntry> {
    let mut m = MemoryEntry::get(db, id)?;
    allowed(db, &m.scope)?;
    m.updated_at_ms = now()?;
    require(
        undo == m.tombstoned_at_ms.is_some()
            && visible(&m, undo, m.updated_at_ms)
            && m.tombstoned_at_ms.is_none_or(|at| at <= m.updated_at_ms),
    )?;
    Ok(m)
}
fn save(db: &Connection, entry: MemoryEntry) -> Result<A> {
    crate::memory::validate(&entry.content)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    entry.save(db)?;
    Ok(A::MemorySaved { entry })
}
pub(super) fn command(db: &Connection, c: C) -> Result<A> {
    match c {
        C::UpsertMemory {
            memory_id,
            scope,
            kind,
            content,
            pinned,
        } => {
            allowed(db, &scope)?;
            let old = memory_id
                .as_ref()
                .map(|id| edit(db, id, false))
                .transpose()?;
            require(old.as_ref().is_none_or(|m| m.scope == scope))?;
            let ts = now()?;
            save(
                db,
                MemoryEntry {
                    memory_id: memory_id.unwrap_or_else(|| MemoryId::new(fresh())),
                    scope,
                    kind,
                    source: MemorySource::Manual,
                    content,
                    provenance: None,
                    confidence: 1.,
                    pinned,
                    supersedes: None,
                    tombstoned_at_ms: None,
                    undo_deadline_ms: None,
                    created_at_ms: old.map_or(ts, |m| m.created_at_ms),
                    updated_at_ms: ts,
                    source_turn_id: None,
                },
            )
        }
        C::SetMemoryPinned { memory_id, pinned } => {
            let mut m = edit(db, &memory_id, false)?;
            m.pinned = pinned;
            save(db, m)
        }
        C::DeleteMemory { memory_id } => {
            let mut m = edit(db, &memory_id, false)?;
            let ts = m.updated_at_ms;
            m.tombstoned_at_ms = Some(ts);
            m.undo_deadline_ms = Some(
                ts.checked_add(MEMORY_UNDO_WINDOW_MS)
                    .ok_or(Error::Invalid)?,
            );
            save(db, m)?;
            Ok(A::MemoryDeleted {
                result: DeleteMemoryResult {
                    memory_id,
                    tombstoned_at_ms: ts,
                    undo_window_ms: safe(MEMORY_UNDO_WINDOW_MS)?,
                },
            })
        }
        C::UndoDeleteMemory { memory_id } => {
            let mut entry = edit(db, &memory_id, true)?;
            entry.tombstoned_at_ms = None;
            entry.undo_deadline_ms = None;
            save(db, entry.clone())?;
            Ok(A::MemoryRestored { entry })
        }
        _ => sessions::command(db, c),
    }
}

// QueryMemories already orders pinned entries first, then the newest. Keep that
// representative and tombstone only exact duplicates within its original lane.
pub(super) fn dedupe(
    db: &Connection,
    workspace: Option<WorkspaceScopeId>,
    bot: Option<BotId>,
    dry_run: bool,
) -> Result<A> {
    let mut scopes = Vec::new();
    if let Some(scope_id) = workspace {
        scopes.push(MemoryScope::Workspace { scope_id });
    }
    if let Some(bot_id) = bot {
        scopes.push(MemoryScope::BotExperience { bot_id });
    }
    for scope in &scopes {
        allowed(db, scope)?;
    }
    let R::MemoryList { entries } = query(
        db,
        Q::QueryMemories {
            scope: None,
            search: None,
            include_tombstoned: false,
        },
    )?
    else {
        return Err(Error::Invalid);
    };
    let mut seen = std::collections::HashSet::new();
    let mut removed_count = 0u32;
    for entry in entries {
        if !scopes.is_empty() && !scopes.contains(&entry.scope) {
            continue;
        }
        if !seen.insert((entry.scope, entry.kind, entry.content)) {
            if !dry_run {
                command(
                    db,
                    C::DeleteMemory {
                        memory_id: entry.memory_id,
                    },
                )?;
            }
            removed_count = removed_count.checked_add(1).ok_or(Error::Exhausted)?;
        }
    }
    Ok(A::MemoriesDeduped {
        removed_count,
        merged_count: 0,
        dry_run,
    })
}
