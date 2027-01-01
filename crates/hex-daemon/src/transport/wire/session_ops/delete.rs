//! Permanent session deletion with fail-closed active-turn guard and strict preservation of
//! immutable spend (`turn_spend`) and canonical ledgers (`canonical_events`, `sessions`).
use super::*;
use rusqlite::params;

pub(super) fn delete_session(k: &Kernel, session_id: SessionId) -> Result<A> {
    let sid = session_id.clone();
    let ack = k.store.db.write(move |db| {
        let summary = SessionSummary::get(db, &sid)?;
        let active = turns::active(db, &sid)?;
        require(!summary.is_running && active.is_empty())?;
        let pending_edit: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM w3_edits WHERE session=? AND state IN ('reserved','reverting'))",
            [sid.as_str()],
            |r| r.get(0),
        )?;
        require(!pending_edit)?;

        let id_str = sid.as_str();
        let timeline_topic = json(&StreamTopic::SessionTimeline {
            session_id: sid.clone(),
        })?;
        let selection_topic = json(&StreamTopic::ModelSelection {
            session_id: sid.clone(),
        })?;

        // Clean wire records, timeline, stream log, work state, and search index.
        // NEVER touch `turn_spend`, `guardian_reviews`, `app_audit_events`,
        // `hex-telemetry`, `canonical_events`, or `sessions`.
        db.execute(
            "DELETE FROM wire_records WHERE kind='SessionSummary' AND id=?",
            [id_str],
        )?;
        db.execute(
            "DELETE FROM wire_records WHERE kind IN ('AssistantFullText','ApprovalFold','GroupDelivery','Choice','ToolReceipt')
             AND substr(id, 1, length(?1) + 1) = ?1 || '/'",
            [id_str],
        )?;
        db.execute(
            "DELETE FROM wire_records WHERE kind='RoutingWave' AND id=?",
            [id_str],
        )?;
        db.execute(
            "DELETE FROM wire_records WHERE kind='PreviewLocation'
             AND json_extract(body,'$.session')=?",
            [id_str],
        )?;
        db.execute(
            "DELETE FROM wire_records WHERE kind='needs_you_entries'
             AND json_extract(body,'$.entry.detail.session_id')=?
             AND json_extract(body,'$.answer') IS NULL",
            [id_str],
        )?;
        db.execute("DELETE FROM tool_approvals WHERE session=?", [id_str])?;
        db.execute("DELETE FROM wire_timeline WHERE session=?", [id_str])?;
        db.execute(
            "DELETE FROM wire_log WHERE topic IN (?, ?)",
            params![timeline_topic, selection_topic],
        )?;
        db.execute("DELETE FROM session_context_policy WHERE session=?", [id_str])?;
        db.execute("DELETE FROM context_summaries WHERE session=?", [id_str])?;
        db.execute("DELETE FROM w3_context WHERE session=?", [id_str])?;
        db.execute("DELETE FROM w3_plans WHERE session=?", [id_str])?;
        db.execute("DELETE FROM w3_edits WHERE session=?", [id_str])?;
        w3_work::prune(db)?;
        db.execute("DELETE FROM workspace_sessions WHERE id=?", [id_str])?;
        db.execute("DELETE FROM session_handoffs WHERE parent=?", [id_str])?;
        db.execute(
            "DELETE FROM session_forks WHERE source_session_id=?",
            [id_str],
        )?;
        db.execute("DELETE FROM session_turn_retries WHERE session_id=?", [id_str])?;
        let ts = now()?.get();
        drafts::retire_draft(db, &sid, &[], None, ts)?;
        context::speculative::invalidate_session(db, &sid)?;
        turns::outbox::cancel_session_jobs(db, id_str, ts).map_err(|_| Error::Invalid)?;
        if db.table_exists(Some("temp"), "context_media")? {
            db.execute("DELETE FROM temp.context_media WHERE session=?", [id_str])?;
        }
        if db.table_exists(Some("temp"), "context_mcp")? {
            db.execute("DELETE FROM temp.context_mcp WHERE session=?", [id_str])?;
        }
        if db.table_exists(Some("temp"), "context_instructions")? {
            db.execute(
                "DELETE FROM temp.context_instructions WHERE session=?",
                [id_str],
            )?;
        }
        if db.table_exists(Some("temp"), "context_cache")? {
            db.execute("DELETE FROM temp.context_cache WHERE session=?", [id_str])?;
        }
        if db.table_exists(Some("temp"), "wire_log_cum")? {
            db.execute(
                "DELETE FROM temp.wire_log_cum WHERE topic IN (?, ?)",
                params![timeline_topic, selection_topic],
            )?;
        }
        history_search::delete_session(db, &sid)?;
        group_tasks::unlink_session(db, &sid)?;

        Ok(A::SessionDeleted { session_id: sid })
    })?;
    if let Ok(key) = json(&StreamTopic::SessionTimeline {
        session_id: session_id.clone(),
    }) {
        k.changes.byte_index().remove(&key);
    }
    k.store.db.mark_reclaim_pending();
    k.changes.notify();
    Ok(ack)
}
