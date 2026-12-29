//! Daemon SQLite composer drafts (`session_drafts`) and triple-checked orphan blob GC.
use super::*;
use crate::assets::AssetStore;
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;

pub const MAX_COMBINED_DRAFT_TEXT_BYTES: usize = 48 * 1024;
pub const MAX_GC_BATCH: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    pub inspected: usize,
    pub unlinked_attachments: usize,
    pub unlinked_previews: usize,
    pub retained_in_use: usize,
}
pub fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_drafts (
            session_id TEXT PRIMARY KEY NOT NULL, text TEXT NOT NULL, stashed_text TEXT,
            attachments_json TEXT NOT NULL DEFAULT '[]', updated_at_ms INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS draft_blob_gc_candidates (
            attachment_id TEXT PRIMARY KEY NOT NULL, preview_hash TEXT, queued_at_ms INTEGER NOT NULL);",
    )?;
    Ok(())
}
pub(crate) fn migrate(db: &Connection) -> Result<()> {
    init(db)?;
    for (name, declaration) in [
        ("queued_messages_json", "TEXT NOT NULL DEFAULT '[]'"),
        ("revision", "INTEGER NOT NULL DEFAULT 1"),
        ("writer_window_id", "TEXT NOT NULL DEFAULT ''"),
    ] {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_drafts') WHERE name=?)",
            [name],
            |r| r.get::<_, bool>(0),
        )? {
            db.execute_batch(&format!(
                "ALTER TABLE session_drafts ADD COLUMN {name} {declaration}"
            ))?;
        }
    }
    db.prepare("SELECT session_id,attachments_json FROM session_drafts LIMIT 1")?;
    db.prepare("SELECT attachment_id,preview_hash FROM draft_blob_gc_candidates LIMIT 1")?;
    Ok(())
}
fn valid_sha(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
fn valid_text(s: &str, max: usize) -> bool {
    s.len() <= max
        && !s
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}
fn load_assets(db: &Connection, sid: &SessionId) -> Result<Vec<SessionDraftAttachment>> {
    let sql = "SELECT attachments_json FROM session_drafts WHERE session_id=?";
    db.query_row(sql, [sid.as_str()], |r| r.get(0))
        .optional()?
        .map_or_else(|| Ok(Vec::new()), decode)
}
fn queue_gc(db: &Connection, a: &SessionDraftAttachment, ts: i64) -> Result<()> {
    let ph = a.preview_hash.as_ref().map(|h| h.as_str());
    let sql = "INSERT OR IGNORE INTO draft_blob_gc_candidates VALUES(?1,?2,?3)";
    db.execute(sql, params![a.attachment_id, ph, ts])?;
    Ok(())
}
fn queue_orphan_fallback(k: &Kernel, items: &[SessionDraftAttachment]) {
    if items.is_empty() {
        return;
    }
    let Ok(ts) = now() else { return };
    let orphans = items.to_vec();
    let _ = k.store.db.write(move |db| {
        for item in &orphans {
            let _ = queue_gc(db, item, ts.get() as i64);
        }
        Ok(())
    });
}
pub(super) fn attachment_error(error: Error) -> Error {
    match error {
        Error::Denied | Error::Stale => Error::Public(
            ErrorCode::ValidationFailed,
            "Attachment unavailable. Please attach it again.",
        ),
        other => other,
    }
}

fn revision(
    db: &Connection,
    sid: &SessionId,
    base: Option<SafeU64>,
    caller: &str,
    saving_queue: bool,
) -> Result<(SafeU64, Option<A>)> {
    let Some(row) = db.query_row(
        "SELECT revision,text,stashed_text,writer_window_id,updated_at_ms,attachments_json,queued_messages_json FROM session_drafts WHERE session_id=?",
        [sid.as_str()], |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,String>(3)?,r.get::<_,i64>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?))
    ).optional()? else {
        return Ok((SafeU64::ZERO, None));
    };
    let queue: Vec<PersistedQueuedMessage> = decode(row.6)?;
    let retired = queue.is_empty()
        && row.1.is_empty()
        && row.2.is_none()
        && row.3.is_empty()
        && row.5 == "[]";
    let same_window = !caller.is_empty() && caller == row.3;
    let server_revision = safe(row.0 as u64)?;
    let has_queue = saving_queue || !queue.is_empty();
    let conflict = if (has_queue || !retired && !same_window)
        && base.map_or(has_queue, |r| r != server_revision)
    {
        Some(A::SessionDraftConflict {
            conflict: DraftConflict {
                session_id: sid.clone(),
                server_queued_messages: queue,
                server_revision,
                server_text: row.1,
                server_stashed_text: row.2,
                server_writer_window_id: row.3,
                server_updated_at_ms: safe(row.4 as u64)?,
            },
        })
    } else {
        None
    };
    Ok((server_revision, conflict))
}

pub(super) fn save(k: &Kernel, s: &Session, c: C) -> Result<A> {
    let C::SaveSessionDraft {
        session_id,
        text,
        attachment_tokens: tokens,
        retained_attachment_ids: retained,
        stashed_text,
        queued_messages,
        base_revision,
        window_id,
    } = c
    else {
        return Err(Error::Invalid);
    };
    let owner = k.media_owner(s)?;
    let stash = stashed_text.as_deref().unwrap_or("");
    let writer_window_id = window_id.unwrap_or_default();
    let red = k.store.p2.redactor()?;
    let saving_queue = !queued_messages.is_empty();
    valid(valid_draft_queue(&text, Some(stash), &queued_messages))?;
    for item in &queued_messages {
        for value in [item.text.as_str(), item.id.as_str()]
            .into_iter()
            .chain(item.mentions.iter().map(|m| m.as_str()))
        {
            red.inspect(value)
                .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
        }
    }
    let ok = writer_window_id.len() <= MAX_WINDOW_ID_BYTES
        && !writer_window_id.chars().any(char::is_control)
        && valid_text(&text, MAX_SESSION_DRAFT_TEXT_BYTES)
        && valid_text(stash, MAX_SESSION_DRAFT_STASHED_BYTES)
        && text.len() + stash.len() <= MAX_COMBINED_DRAFT_TEXT_BYTES
        && tokens.len() + retained.len() <= MAX_SESSION_DRAFT_ATTACHMENTS
        && retained.iter().all(|id| valid_sha(id))
        && retained.iter().collect::<HashSet<_>>().len() == retained.len()
        && tokens.iter().all(|t| (1..=128).contains(&t.as_str().len()))
        && tokens.iter().collect::<HashSet<_>>().len() == tokens.len();
    valid(ok)?;
    // Serialize the ownership check and single-use token delivery across windows.
    // The transaction rechecks the revision in case a send retired the draft.
    let _save = k.store.p2.draft_saves.lock().map_err(|_| Error::Stopped)?;
    // Anti-oracle guard BEFORE consuming any new attachment_tokens.
    let caller = writer_window_id.clone();
    let (sid_check, ret_check) = (session_id.clone(), retained.clone());
    if let Some(conflict) = k.store.db.call(move |db| {
        let _ = SessionSummary::get(db, &sid_check)?;
        if let (_, Some(c)) = revision(db, &sid_check, base_revision, &caller, saving_queue)? {
            return Ok(Some(c));
        }
        let cur = load_assets(db, &sid_check)?;
        let owned = ret_check
            .iter()
            .all(|id| cur.iter().any(|a| a.attachment_id == *id));
        owned.then_some(None).ok_or(Error::Denied)
    })? {
        return Ok(conflict);
    }
    // Non-destructive pre-check across ALL tokens before consuming any.
    for token in &tokens {
        let _ = k
            .assets
            .peek_attachment_kind(owner, &session_id, token)
            .map_err(attachment_error)?;
    }
    let mut added = Vec::with_capacity(tokens.len());
    for token in tokens {
        match k
            .assets
            .consume_for_delivery(owner, &session_id, &token)
            .map_err(attachment_error)
            .and_then(|(att, _)| AssetStore::into_draft_attachment(att))
        {
            Ok(draft_att) => added.push(draft_att),
            Err(err) => {
                queue_orphan_fallback(k, &added);
                return Err(err);
            }
        }
    }
    let draft_sid = session_id.clone();
    let fallback = added.clone();
    let ts = now()?;
    let saved = k.store.db.write(move |db| {
        let _ = SessionSummary::get(db, &session_id)?;
        let (current, conflict) = revision(db,&session_id,base_revision,&writer_window_id,saving_queue)?;
        if let Some(c)=conflict {return Ok(c);}
        let revision=current.checked_add(1).ok_or(Error::Exhausted)?;
        let prev = load_assets(db, &session_id)?;
        let mut kept = Vec::with_capacity(retained.len() + added.len());
        for id in &retained {
            kept.push(
                prev.iter()
                    .find(|a| a.attachment_id == *id)
                    .cloned()
                    .ok_or(Error::Denied)?,
            );
        }
        for a in added {
            if !kept.iter().any(|x| x.attachment_id == a.attachment_id) {
                kept.push(a);
            }
        }
        valid(kept.len() <= MAX_SESSION_DRAFT_ATTACHMENTS)?;
        for old in &prev {
            if !kept.iter().any(|x| x.attachment_id == old.attachment_id) {
                queue_gc(db, old, ts.get() as i64)?;
            }
        }
        let stashed = stashed_text.filter(|t| !t.is_empty());
        // Reserve space for reminted tickets, conflict fields and the UDS envelope.
        valid(json(&(&text,&stashed,&queued_messages,&kept))?.len()+kept.len()*(MAX_SESSION_DRAFT_TOKEN_BYTES+32)+1024<=MAX_FRAME)?;
        let cleared = !saving_queue && text.is_empty() && stashed.is_none() && kept.is_empty();
        // Keep the counter on clear so stale windows cannot recreate a deleted draft.
        db.execute("INSERT INTO session_drafts(session_id,text,stashed_text,attachments_json,updated_at_ms,revision,writer_window_id,queued_messages_json)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(session_id) DO UPDATE SET text=?2,stashed_text=?3,attachments_json=?4,updated_at_ms=?5,revision=?6,writer_window_id=?7,queued_messages_json=?8",
                params![session_id.as_str(), text, stashed, json(&kept)?, ts.get() as i64, revision.get() as i64,writer_window_id,json(&queued_messages)?])?;
        streams::emit(db, &StreamTopic::SessionTimeline{session_id:session_id.clone()}, |seq|StreamPayload::SessionDelta{delta:StreamDeltaEvent::SessionDraftUpdated{session_id:session_id.clone(),seq,revision,writer_window_id:writer_window_id.clone(),updated_at_ms:ts,cleared}})?;
        Ok(A::SessionDraftSaved {
            session_id, revision, writer_window_id,
            updated_at_ms: ts,
            attachment_count: kept.len() as u32,
            cleared,
        })
    });
    if matches!(saved, Ok(A::SessionDraftSaved { .. })) {
        context::speculative::preempt(&k.store, &draft_sid);
        k.changes.notify();
    } else {
        queue_orphan_fallback(k, &fallback);
    }
    saved
}
pub(super) fn get(k: &Kernel, s: &Session, session_id: SessionId) -> Result<R> {
    let owner = k.media_owner(s)?;
    let sid = session_id.clone();
    let row = k.store.db.call(move |db| {
        let sql = "SELECT text,stashed_text,attachments_json,updated_at_ms,revision,writer_window_id,queued_messages_json FROM session_drafts WHERE session_id=?";
        db.query_row(sql, [sid.as_str()], |r| Ok((r.get::<_,String>(0)?, r.get::<_,Option<String>>(1)?, r.get(2)?, r.get::<_,i64>(3)?,r.get::<_,i64>(4)?,r.get(5)?,r.get::<_,String>(6)?)))
            .optional()
            .map_err(Into::into)
    })?;
    let Some((text, stashed_text, att_json, ts, rev, writer_window_id, queue)) = row else {
        return Ok(R::SessionDraft { draft: None });
    };
    let queued_messages: Vec<PersistedQueuedMessage> = decode(queue)?;
    valid(valid_draft_queue(
        &text,
        stashed_text.as_deref(),
        &queued_messages,
    ))?;
    let mut attachments: Vec<SessionDraftAttachment> = decode(att_json)?;
    for a in &mut attachments {
        let ok = k
            .assets
            .probe_persisted_blob(&a.attachment_id, a.byte_len.get());
        a.missing = !ok;
        a.resend_token = ok
            .then(|| k.assets.mint_persisted_draft_ticket(owner, &session_id, a))
            .transpose()?;
    }
    Ok(R::SessionDraft {
        draft: Some(SessionDraft {
            session_id,
            text,
            stashed_text,
            attachments,
            queued_messages,
            updated_at_ms: safe(ts as u64)?,
            revision: safe(rev as u64)?,
            writer_window_id,
        }),
    })
}
pub(super) fn retire_draft(
    db: &Connection,
    sid: &SessionId,
    promoted: &[MessageAttachment],
    retire_queued_item_id: Option<&str>,
    now_ms: u64,
) -> Result<()> {
    let deleting = SessionSummary::find(db, sid)?.is_none();
    if !deleting && let Some(id) = retire_queued_item_id {
        valid(valid_queue_id(id))?;
        let raw = db
            .query_row(
                "SELECT queued_messages_json FROM session_drafts WHERE session_id=?",
                [sid.as_str()],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .ok_or(Error::Stale)?;
        let mut queue: Vec<PersistedQueuedMessage> = decode(raw)?;
        let pos = queue.iter().position(|q| q.id == id).ok_or(Error::Stale)?;
        queue.remove(pos);
        db.execute(
            "UPDATE session_drafts SET queued_messages_json=? WHERE session_id=?",
            params![json(&queue)?, sid.as_str()],
        )?;
    } else {
        for old in load_assets(db, sid)? {
            let kept = promoted.iter().any(|p| matches!(p, MessageAttachment::StagedAsset { attachment_id, .. } if *attachment_id == old.attachment_id));
            if !kept {
                queue_gc(db, &old, now_ms as i64)?;
            }
        }
        // Permanent deletion removes the session first and must leave no draft or log.
        if deleting {
            db.execute(
                "DELETE FROM session_drafts WHERE session_id=?",
                [sid.as_str()],
            )?;
            return Ok(());
        }
        db.execute(
            "UPDATE session_drafts SET text='',attachments_json='[]' WHERE session_id=?",
            [sid.as_str()],
        )?;
    }
    if let Some((rev,cleared,writer_window_id)) = db.query_row(
        "UPDATE session_drafts SET updated_at_ms=?1,revision=revision+1,
         writer_window_id=CASE WHEN ?3 AND (text<>'' OR coalesce(stashed_text,'')<>'' OR attachments_json<>'[]')
         THEN writer_window_id ELSE '' END WHERE session_id=?2
         RETURNING revision,text='' AND coalesce(stashed_text,'')='' AND attachments_json='[]' AND queued_messages_json='[]',writer_window_id",
        params![now_ms as i64, sid.as_str(),retire_queued_item_id.is_some()], |r|Ok((r.get::<_,i64>(0)?,r.get::<_,bool>(1)?,r.get::<_,String>(2)?))).optional()? {
        let revision = safe(rev as u64)?;
        let updated_at_ms = safe(now_ms)?;
        streams::emit(db, &StreamTopic::SessionTimeline{session_id:sid.clone()}, |seq|
            StreamPayload::SessionDelta{delta:StreamDeltaEvent::SessionDraftUpdated{
                session_id:sid.clone(),seq,revision,writer_window_id,updated_at_ms,cleared
            }})?;
    }
    Ok(())
}
fn referenced_in_db(db: &Connection, hash: &str) -> Result<bool> {
    let sql = "SELECT EXISTS(SELECT 1 FROM session_drafts WHERE instr(attachments_json,?1)>0)
                   OR EXISTS(SELECT 1 FROM wire_timeline WHERE instr(body,?1)>0)";
    Ok(db.query_row(sql, [hash], |r| r.get(0))?)
}
/// Triple-checked bounded (`<= 32`) orphan GC across `session_drafts`, `wire_timeline`, and `AssetStore`.
pub fn gc_orphan_blobs(db: &Connection, assets: &AssetStore) -> Result<GcReport> {
    let mut stmt = db.prepare(
        "SELECT attachment_id, preview_hash FROM draft_blob_gc_candidates ORDER BY queued_at_ms ASC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([MAX_GC_BATCH as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut report = GcReport::default();
    let del = "DELETE FROM draft_blob_gc_candidates WHERE attachment_id=?";
    for (att_id, prev_hash) in rows {
        report.inspected += 1;
        if !valid_sha(&att_id) || referenced_in_db(db, &att_id)? {
            report.retained_in_use += usize::from(valid_sha(&att_id));
            db.execute(del, [&att_id])?;
            continue;
        }
        let Some(unlinked) = assets.unlink_persisted_attachment_if_unused(&att_id)? else {
            report.retained_in_use += 1;
            continue;
        };
        report.unlinked_attachments += usize::from(unlinked);
        if let Some(ref ph) = prev_hash
            && valid_sha(ph)
            && !referenced_in_db(db, ph)?
            && matches!(assets.unlink_persisted_preview_if_unused(ph)?, Some(true))
        {
            report.unlinked_previews += 1;
        }
        db.execute(del, [&att_id])?;
    }
    Ok(report)
}

#[test]
fn v45_migrate_legacy_drafts_twice() -> Result<()> {
    let db = Connection::open_in_memory()?;
    init(&db)?;
    db.execute(
        "INSERT INTO session_drafts VALUES('old','body','stash','[]',42)",
        [],
    )?;
    migrate(&db)?;
    migrate(&db)?;
    assert!(db.query_row("SELECT text='body' AND stashed_text='stash' AND queued_messages_json='[]' AND revision=1 FROM session_drafts WHERE session_id='old'",[],|row| row.get::<_,bool>(0))?);
    Ok(())
}
