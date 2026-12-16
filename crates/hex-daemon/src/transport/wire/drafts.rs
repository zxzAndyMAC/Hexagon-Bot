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
pub(super) fn save(k: &Kernel, s: &Session, c: C) -> Result<A> {
    let C::SaveSessionDraft {
        session_id,
        text,
        attachment_tokens: tokens,
        retained_attachment_ids: retained,
        stashed_text,
    } = c
    else {
        return Err(Error::Invalid);
    };
    let owner = k.media_owner(s)?;
    let stash = stashed_text.as_deref().unwrap_or("");
    let ok = valid_text(&text, MAX_SESSION_DRAFT_TEXT_BYTES)
        && valid_text(stash, MAX_SESSION_DRAFT_STASHED_BYTES)
        && text.len() + stash.len() <= MAX_COMBINED_DRAFT_TEXT_BYTES
        && tokens.len() + retained.len() <= MAX_SESSION_DRAFT_ATTACHMENTS
        && retained.iter().all(|id| valid_sha(id))
        && retained.iter().collect::<HashSet<_>>().len() == retained.len()
        && tokens.iter().all(|t| (1..=128).contains(&t.as_str().len()))
        && tokens.iter().collect::<HashSet<_>>().len() == tokens.len();
    valid(ok)?;
    // Anti-oracle guard BEFORE consuming any new attachment_tokens.
    let (sid_check, ret_check) = (session_id.clone(), retained.clone());
    k.store.db.call(move |db| {
        let _ = SessionSummary::get(db, &sid_check)?;
        let cur = load_assets(db, &sid_check)?;
        let owned = ret_check
            .iter()
            .all(|id| cur.iter().any(|a| a.attachment_id == *id));
        owned.then_some(()).ok_or(Error::Denied)
    })?;
    // Non-destructive pre-check across ALL tokens before consuming any.
    for token in &tokens {
        let _ = k.assets.peek_attachment_kind(owner, &session_id, token)?;
    }
    let mut added = Vec::with_capacity(tokens.len());
    for token in tokens {
        match k
            .assets
            .consume_for_delivery(owner, &session_id, &token)
            .and_then(|(att, _)| AssetStore::into_draft_attachment(att))
        {
            Ok(draft_att) => added.push(draft_att),
            Err(err) => {
                queue_orphan_fallback(k, &added);
                return Err(err);
            }
        }
    }
    let fallback = added.clone();
    let ts = now()?;
    let saved = k.store.db.write(move |db| {
        let _ = SessionSummary::get(db, &session_id)?;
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
        let cleared = text.is_empty() && stashed.is_none() && kept.is_empty();
        if cleared {
            db.execute(
                "DELETE FROM session_drafts WHERE session_id=?",
                [session_id.as_str()],
            )?;
        } else {
            let (sid, att_json) = (session_id.as_str(), json(&kept)?);
            db.execute(
                "INSERT OR REPLACE INTO session_drafts(session_id,text,stashed_text,attachments_json,updated_at_ms)
                 VALUES(?1,?2,?3,?4,?5)",
                params![sid, text, stashed, att_json, ts.get() as i64],
            )?;
        }
        Ok(A::SessionDraftSaved {
            session_id,
            updated_at_ms: ts,
            attachment_count: kept.len() as u32,
            cleared,
        })
    });
    if saved.is_err() {
        queue_orphan_fallback(k, &fallback);
    }
    saved
}
pub(super) fn get(k: &Kernel, s: &Session, session_id: SessionId) -> Result<R> {
    let owner = k.media_owner(s)?;
    let sid = session_id.clone();
    let row: Option<(String, Option<String>, String, i64)> = k.store.db.call(move |db| {
        let sql = "SELECT text,stashed_text,attachments_json,updated_at_ms FROM session_drafts WHERE session_id=?";
        db.query_row(sql, [sid.as_str()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()
            .map_err(Into::into)
    })?;
    let Some((text, stashed_text, att_json, ts)) = row else {
        return Ok(R::SessionDraft { draft: None });
    };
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
            updated_at_ms: safe(ts.max(0) as u64)?,
        }),
    })
}
pub(super) fn retire_draft(
    db: &Connection,
    sid: &SessionId,
    promoted: &[MessageAttachment],
    now_ms: u64,
) -> Result<()> {
    for old in load_assets(db, sid)? {
        let kept = promoted.iter().any(|p| matches!(p, MessageAttachment::StagedAsset { attachment_id, .. } if *attachment_id == old.attachment_id));
        if !kept {
            queue_gc(db, &old, now_ms as i64)?;
        }
    }
    db.execute(
        "DELETE FROM session_drafts WHERE session_id=?",
        [sid.as_str()],
    )?;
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
