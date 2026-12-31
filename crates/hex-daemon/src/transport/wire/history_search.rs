//! Single-writer cross-session FTS5 full-text search (zero SQLite triggers, strict whitelist,
//! CJK 1-2 char normalization, UTF-16 safe highlighting, and <= 45 KiB frame budget).
use super::*;
use hex_core::{
    SanitizedFtsQuery, SecretRedactor, build_highlight_snippet, normalize_for_fts_index,
    sanitize_fts5_query,
};
use rusqlite::{OptionalExtension, params};
use std::{collections::HashMap, time::Instant};

// Reindex genuine prompts with attachments previously mistaken for wizard replies.
const SCHEMA_VERSION: i64 = 4;
const MAX_SEARCH_PAGE_BYTES: usize = 45 * 1024;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_history_docs (
            doc_id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            seq INTEGER NOT NULL,
            doc_kind TEXT NOT NULL CHECK(doc_kind IN ('title','user_message','assistant_message')),
            bot_id TEXT,
            workspace_scope_id TEXT,
            created_at_ms INTEGER NOT NULL,
            content TEXT NOT NULL,
            UNIQUE(session_id, seq, doc_kind)
        );
        CREATE INDEX IF NOT EXISTS idx_history_docs_session
            ON session_history_docs(session_id);
        CREATE INDEX IF NOT EXISTS idx_history_docs_scope_time
            ON session_history_docs(workspace_scope_id, created_at_ms DESC)
            WHERE workspace_scope_id IS NOT NULL;
        CREATE VIRTUAL TABLE IF NOT EXISTS session_history_fts USING fts5(
            indexed_text,
            tokenize='unicode61 remove_diacritics 2'
        );
        CREATE TABLE IF NOT EXISTS history_search_meta (
            singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
            schema_version INTEGER NOT NULL
        );",
    )?;
    db.prepare(
        "SELECT doc_id,session_id,seq,doc_kind,bot_id,workspace_scope_id,created_at_ms,content
         FROM session_history_docs",
    )?;
    db.prepare("SELECT rowid,indexed_text FROM session_history_fts")?;
    db.prepare("SELECT schema_version FROM history_search_meta WHERE singleton=1")?;
    let current_ver: Option<i64> = db
        .query_row(
            "SELECT schema_version FROM history_search_meta WHERE singleton=1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if current_ver.unwrap_or(0) < SCHEMA_VERSION {
        backfill(db)?;
    }
    Ok(())
}

fn backfill(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM session_history_fts", [])?;
    db.execute("DELETE FROM session_history_docs", [])?;
    let sessions = SessionSummary::all(db)?;
    let mut stmt = db.prepare("SELECT body FROM wire_timeline WHERE session=? ORDER BY seq ASC")?;
    for session in &sessions {
        upsert_title(db, session)?;
        let rows = stmt.query_map([session.session_id.as_str()], |r| r.get::<_, String>(0))?;
        for row in rows {
            let entry = match sessions::history_entry(db, &session.session_id, row?) {
                // A legacy answer rejected by the current guard is never searchable.
                Err(Error::Rpc(ErrorCode::SecretRedactionBlocked)) => continue,
                result => result?,
            };
            index_entry(db, session, &entry)?;
        }
    }
    db.execute(
        "INSERT OR REPLACE INTO history_search_meta(singleton, schema_version) VALUES(1, ?)",
        [SCHEMA_VERSION],
    )?;
    Ok(())
}

fn remove_doc(db: &Connection, session_id: &SessionId, seq: u64, doc_kind: &str) -> Result<()> {
    let existing: Option<i64> = db
        .query_row(
            "SELECT doc_id FROM session_history_docs
             WHERE session_id=? AND seq=? AND doc_kind=?",
            params![session_id.as_str(), seq as i64, doc_kind],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(doc_id) = existing {
        db.execute("DELETE FROM session_history_fts WHERE rowid=?", [doc_id])?;
        db.execute("DELETE FROM session_history_docs WHERE doc_id=?", [doc_id])?;
    }
    Ok(())
}

struct DocRecord<'a> {
    session_id: &'a SessionId,
    seq: u64,
    doc_kind: &'static str,
    bot_id: Option<&'a BotId>,
    workspace_scope_id: Option<&'a WorkspaceScopeId>,
    created_at_ms: u64,
    content: &'a str,
}

fn upsert_doc_inner(db: &Connection, doc: DocRecord<'_>) -> Result<()> {
    remove_doc(db, doc.session_id, doc.seq, doc.doc_kind)?;
    if doc.content.trim().is_empty() || SecretRedactor::new().inspect(doc.content).is_err() {
        return Ok(());
    }
    let indexed = normalize_for_fts_index(doc.content);
    if indexed.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO session_history_docs(
            session_id, seq, doc_kind, bot_id, workspace_scope_id, created_at_ms, content
         ) VALUES(?,?,?,?,?,?,?)",
        params![
            doc.session_id.as_str(),
            doc.seq as i64,
            doc.doc_kind,
            doc.bot_id.map(|b| b.as_str()),
            doc.workspace_scope_id.map(|w| w.as_str()),
            doc.created_at_ms as i64,
            doc.content,
        ],
    )?;
    let doc_id = db.last_insert_rowid();
    db.execute(
        "INSERT INTO session_history_fts(rowid, indexed_text) VALUES(?, ?)",
        params![doc_id, indexed],
    )?;
    Ok(())
}

pub(super) fn upsert_title(db: &Connection, s: &SessionSummary) -> Result<()> {
    upsert_doc_inner(
        db,
        DocRecord {
            session_id: &s.session_id,
            seq: 0,
            doc_kind: "title",
            bot_id: None,
            workspace_scope_id: s.workspace.scope_id(),
            created_at_ms: s.updated_at_ms.get(),
            content: &s.title,
        },
    )
}

pub(super) fn index_entry(
    db: &Connection,
    s: &SessionSummary,
    entry: &TimelineEntry,
) -> Result<()> {
    valid(entry.session_id == s.session_id)?;
    match &entry.kind {
        TimelineEntryKind::UserMessage {
            text, attachments, ..
        } if context::speculative::is_synthetic_wizard_continuation(
            text,
            !attachments.is_empty(),
        ) =>
        {
            remove_doc(db, &s.session_id, entry.seq.get(), "user_message")
        }
        TimelineEntryKind::UserMessage { text, .. } => upsert_doc_inner(
            db,
            DocRecord {
                session_id: &s.session_id,
                seq: entry.seq.get(),
                doc_kind: "user_message",
                bot_id: None,
                workspace_scope_id: s.workspace.scope_id(),
                created_at_ms: entry.timestamp_ms.get(),
                content: text,
            },
        ),
        TimelineEntryKind::AssistantMessage { bot_id, text, .. } => upsert_doc_inner(
            db,
            DocRecord {
                session_id: &s.session_id,
                seq: entry.seq.get(),
                doc_kind: "assistant_message",
                bot_id: Some(bot_id),
                workspace_scope_id: s.workspace.scope_id(),
                created_at_ms: entry.timestamp_ms.get(),
                content: text,
            },
        ),
        _ => Ok(()),
    }
}

pub(super) fn update_workspace_scope(
    db: &Connection,
    session_id: &SessionId,
    scope_id: Option<&WorkspaceScopeId>,
) -> Result<()> {
    db.execute(
        "UPDATE session_history_docs SET workspace_scope_id=? WHERE session_id=?",
        params![scope_id.map(|w| w.as_str()), session_id.as_str()],
    )?;
    Ok(())
}

pub(super) fn delete_session(db: &Connection, session_id: &SessionId) -> Result<()> {
    db.execute(
        "DELETE FROM session_history_fts
         WHERE rowid IN (SELECT doc_id FROM session_history_docs WHERE session_id=?)",
        [session_id.as_str()],
    )?;
    db.execute(
        "DELETE FROM session_history_docs WHERE session_id=?",
        [session_id.as_str()],
    )?;
    Ok(())
}

fn parse_doc_kind(raw: &str) -> Result<HistorySearchDocKind> {
    match raw {
        "title" => Ok(HistorySearchDocKind::Title),
        "user_message" => Ok(HistorySearchDocKind::UserMessage),
        "assistant_message" => Ok(HistorySearchDocKind::AssistantMessage),
        _ => Err(Error::Invalid),
    }
}

pub(super) fn query(k: &Kernel, s: &Session, q: Q) -> Result<R> {
    k.gate.application(s)?;
    let Q::SearchHistory {
        query,
        session_id,
        workspace_scope_id,
        include_archived,
        limit,
        offset,
    } = q
    else {
        return Err(Error::Invalid);
    };
    let started = Instant::now();
    let sanitized = sanitize_fts5_query(&query).map_err(|_| Error::Invalid)?;
    let SanitizedFtsQuery::Match { fts_match_expr, .. } = sanitized else {
        return Ok(R::HistorySearchResults {
            hits: Vec::new(),
            total_hits: SafeU64::ZERO,
            has_more: false,
            elapsed_ms: safe(started.elapsed().as_millis() as u64)?,
        });
    };
    let max_items = limit
        .unwrap_or(DEFAULT_HISTORY_SEARCH_LIMIT)
        .clamp(1, MAX_HISTORY_SEARCH_LIMIT) as usize;
    let offset = offset.unwrap_or(0);
    valid(offset <= MAX_HISTORY_SEARCH_OFFSET)?;
    k.store.db.call(move |db| {
        let sid = session_id.as_ref().map(|v| v.as_str());
        let wsid = workspace_scope_id.as_ref().map(|v| v.as_str());
        let inc = i64::from(include_archived);
        let total_hits: i64 = db.query_row(
            "SELECT count(*)
             FROM session_history_fts f
             JOIN session_history_docs d ON d.doc_id = f.rowid
             JOIN wire_records s ON s.kind = 'SessionSummary' AND s.id = d.session_id
             WHERE session_history_fts MATCH ?1
               AND (?2 IS NULL OR d.session_id = ?2)
               AND (?3 IS NULL OR d.workspace_scope_id = ?3)
               AND (?4 = 1 OR coalesce(json_extract(s.body, '$.archived'), 0) = 0)",
            params![&fts_match_expr, sid, wsid, inc],
            |r| r.get(0),
        )?;
        let fetch_limit = (max_items + 1) as i64;
        let mut stmt = db.prepare(
            "SELECT d.session_id, d.seq, d.doc_kind, d.bot_id, d.workspace_scope_id,
                    d.created_at_ms, d.content, s.body
             FROM session_history_fts f
             JOIN session_history_docs d ON d.doc_id = f.rowid
             JOIN wire_records s ON s.kind = 'SessionSummary' AND s.id = d.session_id
             WHERE session_history_fts MATCH ?1
               AND (?2 IS NULL OR d.session_id = ?2)
               AND (?3 IS NULL OR d.workspace_scope_id = ?3)
               AND (?4 = 1 OR coalesce(json_extract(s.body, '$.archived'), 0) = 0)
             ORDER BY bm25(session_history_fts) ASC, d.created_at_ms DESC, d.doc_id DESC
             LIMIT ?5 OFFSET ?6",
        )?;
        let mut rows = stmt.query(params![
            &fts_match_expr,
            sid,
            wsid,
            inc,
            fetch_limit,
            i64::from(offset),
        ])?;
        let mut sessions_cache: HashMap<SessionId, SessionSummary> = HashMap::new();
        let mut hits = Vec::new();
        let mut used_bytes = 0usize;
        let mut has_more = false;
        while let Some(row) = rows.next()? {
            let hit_sid = SessionId::new(row.get::<_, String>(0)?);
            let seq = safe(u64::try_from(row.get::<_, i64>(1)?).map_err(|_| Error::Invalid)?)?;
            let doc_kind = parse_doc_kind(&row.get::<_, String>(2)?)?;
            let bot_id = row.get::<_, Option<String>>(3)?.map(BotId::new);
            let ws = row.get::<_, Option<String>>(4)?.map(WorkspaceScopeId::new);
            let ts = safe(u64::try_from(row.get::<_, i64>(5)?).map_err(|_| Error::Invalid)?)?;
            let content: String = row.get(6)?;
            let summary_raw: String = row.get(7)?;
            let summary = match sessions_cache.get(&hit_sid) {
                Some(cached) => cached,
                None => {
                    let mut decoded: SessionSummary = decode(summary_raw)?;
                    sessions::project_labels(db, std::slice::from_mut(&mut decoded))?;
                    sessions_cache.entry(hit_sid.clone()).or_insert(decoded)
                }
            };
            let (snippet, ranges) =
                build_highlight_snippet(&content, &query, MAX_HISTORY_SEARCH_SNIPPET_CHARS);
            let highlight_ranges = ranges
                .into_iter()
                .map(|r| TextHighlightRange {
                    start_utf16: r.start_utf16,
                    end_utf16: r.end_utf16,
                })
                .collect();
            let hit = HistorySearchHit {
                session_id: hit_sid,
                session_title: summary.title.clone(),
                target: summary.target.clone(),
                workspace_scope_id: ws,
                doc_kind,
                seq,
                bot_id,
                snippet,
                highlight_ranges,
                timestamp_ms: ts,
            };
            let item_bytes = json(&hit)?.len() + 1;
            if hits.len() >= max_items
                || used_bytes.saturating_add(item_bytes) > MAX_SEARCH_PAGE_BYTES
            {
                has_more = true;
                break;
            }
            used_bytes += item_bytes;
            hits.push(hit);
        }
        Ok(R::HistorySearchResults {
            hits,
            total_hits: safe(u64::try_from(total_hits).map_err(|_| Error::Invalid)?)?,
            has_more,
            elapsed_ms: safe(started.elapsed().as_millis() as u64)?,
        })
    })
}
