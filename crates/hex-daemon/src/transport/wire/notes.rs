use super::*;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
record!(MemoryEntry, MemoryId, memory_id);

const KIND_TURN_MEMORY_AUDIT: &str = "TurnMemoryAudit";

/// Recorded mutation authored by a specific turn for CAS-guarded rollback (`P0-7`, `INV-ADE-23`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(in crate::transport::wire) struct TurnMemoryMutation {
    pub memory_id: MemoryId,
    pub source_turn_id: TurnId,
    pub previous_entry: Option<MemoryEntry>,
    pub written_version: SafeU64,
}

/// Reason a single memory mutation was preserved rather than rolled back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::transport::wire) enum MemoryRollbackConflictReason {
    PinnedByHuman,
    ModifiedByAnotherWriter,
    SourceTurnMismatch,
    AlreadyDeleted,
    MissingAuditEvidence,
}

impl MemoryRollbackConflictReason {
    pub(in crate::transport::wire) const fn as_str(&self) -> &'static str {
        match self {
            Self::PinnedByHuman => "pinned_by_human",
            Self::ModifiedByAnotherWriter => "modified_by_another_writer",
            Self::SourceTurnMismatch => "source_turn_mismatch",
            Self::AlreadyDeleted => "already_deleted",
            Self::MissingAuditEvidence => "missing_audit_evidence",
        }
    }
}

/// Conflict entry reported when a turn-authored memory cannot be safely undone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::transport::wire) struct MemoryRollbackConflict {
    pub memory_id: MemoryId,
    pub reason: MemoryRollbackConflictReason,
}

/// Deterministic summary of [`rollback_turn_memories`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::transport::wire) struct MemoryRollbackReport {
    pub deleted_ids: Vec<MemoryId>,
    pub restored_ids: Vec<MemoryId>,
    pub conflicts: Vec<MemoryRollbackConflict>,
    pub already_rolled_back: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct TurnMemoryAuditLog {
    session_id: SessionId,
    turn_id: TurnId,
    entries: Vec<TurnMemoryMutation>,
    rolled_back_at_ms: Option<SafeU64>,
    last_report: Option<MemoryRollbackReport>,
}

/// Input parameters for recording a turn-authored memory mutation (`P0-7`, `INV-ADE-23`).
#[derive(Clone, Debug)]
pub(in crate::transport::wire) struct TurnMemoryWrite {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub memory_id: Option<MemoryId>,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub content: String,
    pub provenance: Option<String>,
    pub confidence: f32,
}

fn audit_key(session_id: &SessionId, turn_id: &TurnId) -> String {
    format!("{}/{}", session_id.as_str(), turn_id.as_str())
}

fn load_audit_log(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Option<TurnMemoryAuditLog>> {
    db.query_row(
        "SELECT body FROM wire_records WHERE kind=?1 AND id=?2",
        params![KIND_TURN_MEMORY_AUDIT, audit_key(session_id, turn_id)],
        |r| r.get::<_, String>(0),
    )
    .optional()?
    .map(decode)
    .transpose()
}

fn save_audit_log(db: &Connection, log: &TurnMemoryAuditLog) -> Result<()> {
    db.execute(
        "INSERT INTO wire_records(kind, id, body) VALUES(?1, ?2, ?3)
         ON CONFLICT(kind, id) DO UPDATE SET body=excluded.body",
        params![
            KIND_TURN_MEMORY_AUDIT,
            audit_key(&log.session_id, &log.turn_id),
            json(log)?
        ],
    )?;
    Ok(())
}

fn next_monotonic_ts(prior: Option<SafeU64>) -> Result<SafeU64> {
    let cur = now()?;
    match prior {
        Some(prev) => Ok(cur.max(prev.checked_add(1).ok_or(Error::Invalid)?)),
        None => Ok(cur),
    }
}

/// Persists a turn-authored memory entry with `source_turn_id` and records its pre-value and
/// post-write CAS version inside the turn memory audit log in the same SQLite transaction.
pub(in crate::transport::wire) fn record_turn_memory(
    db: &Connection,
    write: TurnMemoryWrite,
) -> Result<MemoryEntry> {
    allowed(db, &write.scope)?;
    crate::memory::validate(&write.content)
        .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
    let previous = write
        .memory_id
        .as_ref()
        .map(|id| MemoryEntry::find(db, id))
        .transpose()?
        .flatten();
    if let Some(prev) = &previous {
        require(prev.scope == write.scope && !prev.pinned && prev.tombstoned_at_ms.is_none())?;
    }
    let ts = next_monotonic_ts(previous.as_ref().map(|m| m.updated_at_ms))?;
    let memory_id = write.memory_id.unwrap_or_else(|| MemoryId::new(fresh()));
    let entry = MemoryEntry {
        memory_id: memory_id.clone(),
        scope: write.scope,
        kind: write.kind,
        source: MemorySource::AutoDistilled,
        content: write.content,
        provenance: write.provenance,
        confidence: write.confidence,
        pinned: false,
        supersedes: None,
        tombstoned_at_ms: None,
        undo_deadline_ms: None,
        created_at_ms: previous.as_ref().map_or(ts, |m| m.created_at_ms),
        updated_at_ms: ts,
        source_turn_id: Some(write.turn_id.clone()),
    };
    entry.save(db)?;

    let mut log = load_audit_log(db, &write.session_id, &write.turn_id)?.unwrap_or_else(|| {
        TurnMemoryAuditLog {
            session_id: write.session_id.clone(),
            turn_id: write.turn_id.clone(),
            entries: Vec::new(),
            rolled_back_at_ms: None,
            last_report: None,
        }
    });
    if let Some(existing) = log.entries.iter_mut().find(|m| m.memory_id == memory_id) {
        // Retain the original pre-turn snapshot while advancing the expected post-write version.
        existing.written_version = ts;
    } else {
        log.entries.push(TurnMemoryMutation {
            memory_id,
            source_turn_id: write.turn_id,
            previous_entry: previous,
            written_version: ts,
        });
    }
    save_audit_log(db, &log)?;
    Ok(entry)
}

/// Atomically rolls back turn-authored memory mutations inside the caller's SQLite write
/// transaction (`P0-7`, `INV-ADE-23`, ready for B4 `RevertTurnCheckpoint` hookup).
///
/// - Newly created memories matching `(source_turn_id, written_version, !pinned)` are deleted.
/// - Updated memories matching CAS are restored to their prior value with an incremented version.
/// - Human-pinned or externally modified memories are preserved verbatim and reported as conflicts.
/// - Repeat invocations are strictly idempotent and perform 0 additional mutations.
pub(in crate::transport::wire) fn rollback_turn_memories(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<MemoryRollbackReport> {
    if let Some(mut log) = load_audit_log(db, session_id, turn_id)? {
        if log.rolled_back_at_ms.is_some() {
            return Ok(MemoryRollbackReport {
                deleted_ids: Vec::new(),
                restored_ids: Vec::new(),
                conflicts: log.last_report.map_or_else(Vec::new, |r| r.conflicts),
                already_rolled_back: true,
            });
        }
        let mut report = MemoryRollbackReport::default();
        for mutation in log.entries.iter().rev() {
            let Some(live) = MemoryEntry::find(db, &mutation.memory_id)? else {
                report.conflicts.push(MemoryRollbackConflict {
                    memory_id: mutation.memory_id.clone(),
                    reason: MemoryRollbackConflictReason::AlreadyDeleted,
                });
                continue;
            };
            if live.pinned {
                report.conflicts.push(MemoryRollbackConflict {
                    memory_id: mutation.memory_id.clone(),
                    reason: MemoryRollbackConflictReason::PinnedByHuman,
                });
                continue;
            }
            if live.source_turn_id.as_ref() != Some(turn_id) {
                report.conflicts.push(MemoryRollbackConflict {
                    memory_id: mutation.memory_id.clone(),
                    reason: MemoryRollbackConflictReason::SourceTurnMismatch,
                });
                continue;
            }
            if live.updated_at_ms != mutation.written_version {
                report.conflicts.push(MemoryRollbackConflict {
                    memory_id: mutation.memory_id.clone(),
                    reason: MemoryRollbackConflictReason::ModifiedByAnotherWriter,
                });
                continue;
            }
            match &mutation.previous_entry {
                None => {
                    MemoryEntry::remove(db, &mutation.memory_id)?;
                    report.deleted_ids.push(mutation.memory_id.clone());
                }
                Some(prev) => {
                    let mut restored = prev.clone();
                    restored.updated_at_ms = next_monotonic_ts(Some(live.updated_at_ms))?;
                    restored.save(db)?;
                    report.restored_ids.push(mutation.memory_id.clone());
                }
            }
        }
        let audited_ids: std::collections::HashSet<&MemoryId> =
            log.entries.iter().map(|m| &m.memory_id).collect();
        for entry in MemoryEntry::all(db)? {
            if entry.source_turn_id.as_ref() != Some(turn_id)
                || audited_ids.contains(&entry.memory_id)
            {
                continue;
            }
            let reason = if entry.pinned {
                MemoryRollbackConflictReason::PinnedByHuman
            } else {
                MemoryRollbackConflictReason::MissingAuditEvidence
            };
            report.conflicts.push(MemoryRollbackConflict {
                memory_id: entry.memory_id,
                reason,
            });
        }
        log.rolled_back_at_ms = Some(now()?);
        log.last_report = Some(report.clone());
        save_audit_log(db, &log)?;
        return Ok(report);
    }

    // Fail-closed (`INV-ADE-23`): when audit evidence (prior value / post-write CAS version) is
    // absent, NEVER delete any memory; preserve it verbatim and report a conflict.
    let mut report = MemoryRollbackReport::default();
    for entry in MemoryEntry::all(db)? {
        if entry.source_turn_id.as_ref() != Some(turn_id) {
            continue;
        }
        let reason = if entry.pinned {
            MemoryRollbackConflictReason::PinnedByHuman
        } else {
            MemoryRollbackConflictReason::MissingAuditEvidence
        };
        report.conflicts.push(MemoryRollbackConflict {
            memory_id: entry.memory_id,
            reason,
        });
    }
    if !report.conflicts.is_empty() {
        let log = TurnMemoryAuditLog {
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            entries: Vec::new(),
            rolled_back_at_ms: Some(now()?),
            last_report: Some(report.clone()),
        };
        save_audit_log(db, &log)?;
    }
    Ok(report)
}

/// Emits a durable session timeline notice exposing any memory rollback conflicts so callers
/// and UI clients always observe unresolved or preserved memory items (`INV-ADE-23`).
pub(in crate::transport::wire) fn emit_rollback_conflict_notice(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
    report: &MemoryRollbackReport,
) -> Result<()> {
    if report.conflicts.is_empty() || report.already_rolled_back {
        return Ok(());
    }
    let Some(mut session) = SessionSummary::find(db, session_id)? else {
        return Ok(());
    };
    let details = report
        .conflicts
        .iter()
        .map(|c| format!("{}({})", c.memory_id.as_str(), c.reason.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    let message = format!(
        "Memory rollback conflicts for turn {}: preserved [{}]",
        turn_id.as_str(),
        details
    );
    sessions::append(
        db,
        &mut session,
        TimelineEntryKind::SystemNotice {
            code: Some(ErrorCode::Conflict),
            message,
            severity: NoticeSeverity::Warning,
        },
    )?;
    Ok(())
}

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
    let entries = memories(db, scope, search, include_tombstoned)?;
    fit_frame_vec(entries, |entries| R::MemoryList { entries })
}

fn memories(
    db: &Connection,
    scope: Option<MemoryScope>,
    search: Option<String>,
    include_tombstoned: bool,
) -> Result<Vec<MemoryEntry>> {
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
            if crate::memory::validate(&m.content).is_err() {
                continue;
            }
            entries.push(m);
        }
    }
    entries.sort_by_key(|m| (!m.pinned, std::cmp::Reverse(m.updated_at_ms)));
    Ok(entries)
}
fn edit(db: &Connection, id: &MemoryId, undo: bool) -> Result<MemoryEntry> {
    let mut m = MemoryEntry::get(db, id)?;
    allowed(db, &m.scope)?;
    m.updated_at_ms = next_monotonic_ts(Some(m.updated_at_ms))?;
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
            let ts = next_monotonic_ts(old.as_ref().map(|m| m.updated_at_ms))?;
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
    let entries = memories(db, None, None, false)?;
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

#[cfg(test)]
mod ade_p0_tests {
    use super::*;

    type TestResult = std::result::Result<(), Box<dyn std::error::Error>>;

    fn setup_db() -> std::result::Result<Connection, Box<dyn std::error::Error>> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE wire_records(kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(kind, id));",
        )?;
        Ok(db)
    }

    #[test]
    fn rollback_turn_memories_covers_create_update_conflict_pin_and_idempotency() -> TestResult {
        let db = setup_db()?;
        let session_id = SessionId::new(fresh());
        let turn_id = TurnId::new(fresh());

        // Pre-existing memory that will be updated by this turn.
        let A::MemorySaved { entry: existing } = command(
            &db,
            C::UpsertMemory {
                memory_id: None,
                scope: MemoryScope::UserPreference,
                kind: MemoryKind::Convention,
                content: "original convention".into(),
                pinned: false,
            },
        )?
        else {
            return Err("expected MemorySaved".into());
        };
        let existing_id = existing.memory_id.clone();

        // 1. Created by turn -> must be deleted on rollback.
        let created = record_turn_memory(
            &db,
            TurnMemoryWrite {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                memory_id: None,
                scope: MemoryScope::UserPreference,
                kind: MemoryKind::Pitfall,
                content: "ephemeral pitfall from failed turn".into(),
                provenance: Some("turn-test".into()),
                confidence: 0.9,
            },
        )?;
        assert_eq!(created.source_turn_id.as_ref(), Some(&turn_id));

        // 2. Updated by turn -> must be restored with incremented version.
        let updated = record_turn_memory(
            &db,
            TurnMemoryWrite {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                memory_id: Some(existing_id.clone()),
                scope: MemoryScope::UserPreference,
                kind: MemoryKind::Convention,
                content: "overwritten convention".into(),
                provenance: None,
                confidence: 0.8,
            },
        )?;
        assert!(updated.updated_at_ms > existing.updated_at_ms);

        // 3. Created by turn, then modified by another writer (manual human edit) -> conflict, kept.
        let edited_by_other = record_turn_memory(
            &db,
            TurnMemoryWrite {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                memory_id: None,
                scope: MemoryScope::UserPreference,
                kind: MemoryKind::Recipe,
                content: "initial recipe".into(),
                provenance: None,
                confidence: 0.7,
            },
        )?;
        let _ = command(
            &db,
            C::UpsertMemory {
                memory_id: Some(edited_by_other.memory_id.clone()),
                scope: MemoryScope::UserPreference,
                kind: MemoryKind::Recipe,
                content: "human revised recipe".into(),
                pinned: false,
            },
        )?;

        // 4. Created by turn, then pinned by human -> conflict, kept.
        let pinned_entry = record_turn_memory(
            &db,
            TurnMemoryWrite {
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                memory_id: None,
                scope: MemoryScope::UserPreference,
                kind: MemoryKind::Preference,
                content: "keep this preference".into(),
                provenance: None,
                confidence: 0.95,
            },
        )?;
        let _ = command(
            &db,
            C::SetMemoryPinned {
                memory_id: pinned_entry.memory_id.clone(),
                pinned: true,
            },
        )?;

        // Execute atomic rollback.
        let report = rollback_turn_memories(&db, &session_id, &turn_id)?;
        assert!(!report.already_rolled_back);
        assert_eq!(report.deleted_ids, vec![created.memory_id.clone()]);
        assert_eq!(report.restored_ids, vec![existing_id.clone()]);
        assert_eq!(report.conflicts.len(), 2);
        assert!(report.conflicts.iter().any(|c| {
            c.memory_id == pinned_entry.memory_id
                && c.reason == MemoryRollbackConflictReason::PinnedByHuman
        }));
        assert!(report.conflicts.iter().any(|c| {
            c.memory_id == edited_by_other.memory_id
                && matches!(
                    c.reason,
                    MemoryRollbackConflictReason::SourceTurnMismatch
                        | MemoryRollbackConflictReason::ModifiedByAnotherWriter
                )
        }));

        // Verify persisted state.
        assert!(MemoryEntry::find(&db, &created.memory_id)?.is_none());
        let restored = MemoryEntry::get(&db, &existing_id)?;
        assert_eq!(restored.content, "original convention");
        assert!(restored.updated_at_ms > updated.updated_at_ms);
        assert_eq!(
            MemoryEntry::get(&db, &edited_by_other.memory_id)?.content,
            "human revised recipe"
        );
        let kept_pin = MemoryEntry::get(&db, &pinned_entry.memory_id)?;
        assert!(kept_pin.pinned);
        assert_eq!(kept_pin.content, "keep this preference");

        // 5. Repeat rollback is strictly idempotent (0 mutations, version unchanged).
        let version_after_first = restored.updated_at_ms;
        let repeat = rollback_turn_memories(&db, &session_id, &turn_id)?;
        assert!(repeat.already_rolled_back);
        assert!(repeat.deleted_ids.is_empty());
        assert!(repeat.restored_ids.is_empty());
        assert_eq!(repeat.conflicts.len(), 2);
        assert_eq!(
            MemoryEntry::get(&db, &existing_id)?.updated_at_ms,
            version_after_first
        );
        Ok(())
    }

    #[test]
    fn rollback_without_audit_evidence_never_deletes_and_reports_conflict() -> TestResult {
        let db = setup_db()?;
        let session_id = SessionId::new(fresh());
        let turn_id = TurnId::new(fresh());
        let ts = now()?;
        let unaudited = MemoryEntry {
            memory_id: MemoryId::new(fresh()),
            scope: MemoryScope::UserPreference,
            kind: MemoryKind::Convention,
            source: MemorySource::AutoDistilled,
            content: "unaudited turn memory must never be deleted".into(),
            provenance: None,
            confidence: 0.9,
            pinned: false,
            supersedes: None,
            tombstoned_at_ms: None,
            undo_deadline_ms: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            source_turn_id: Some(turn_id.clone()),
        };
        unaudited.save(&db)?;

        let report = rollback_turn_memories(&db, &session_id, &turn_id)?;
        assert!(report.deleted_ids.is_empty());
        assert!(report.restored_ids.is_empty());
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].memory_id, unaudited.memory_id);
        assert_eq!(
            report.conflicts[0].reason,
            MemoryRollbackConflictReason::MissingAuditEvidence
        );
        // Entry is preserved verbatim on disk!
        let preserved = MemoryEntry::get(&db, &unaudited.memory_id)?;
        assert_eq!(preserved.content, unaudited.content);
        Ok(())
    }
}
