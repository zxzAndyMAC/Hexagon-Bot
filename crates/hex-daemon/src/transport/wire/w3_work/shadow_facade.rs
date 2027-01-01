//! Single rollback facade coordinating hidden Shadow Git Checkpoints with `w3_edits`.
//!
//! Upholds Unhobbling U6: `GetTurnDiff`, `RevertTurnCheckpoint`, and `RevertTurnHunk`
//! all flow through this unified facade rather than maintaining two competing ledgers.

use super::{
    files::{Root, sha},
    *,
};
use crate::scm::ShadowCheckpointStore;
use std::path::Path;

pub(super) struct HunkRevertRequest {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub rel_path: String,
    pub hunk_index: u32,
    pub expected_sha256: Sha256Hex,
}

fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn has_active_turn(db: &Connection, session_id: &SessionId) -> Result<bool> {
    let summary = SessionSummary::get(db, session_id)?;
    if summary.is_running {
        return Ok(true);
    }
    if let Ok(sid) = uuid::Uuid::parse_str(session_id.as_str()) {
        let running: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=? AND status='running')",
            [sid],
            |r| r.get(0),
        )?;
        return Ok(running);
    }
    Ok(false)
}

pub(super) fn turn_belongs_to_session(
    db: &Connection,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<bool> {
    Ok(db
        .prepare(
            "WITH owners(pos) AS (
            SELECT seq FROM wire_timeline WHERE session=?1
             AND json_extract(body,'$.kind.kind')='assistant_message'
             AND json_extract(body,'$.kind.turn_id')=?2
            UNION ALL
            SELECT json_extract(body,'$.seq') FROM wire_records WHERE kind='ToolReceipt'
             AND json_extract(body,'$.session_id')=?1 AND json_extract(body,'$.turn_id')=?2
             AND json_extract(body,'$.receipt.status')='committed')
         SELECT 1 FROM owners WHERE pos>(SELECT coalesce(max(seq),0) FROM wire_timeline
            WHERE session=?1 AND json_extract(body,'$.kind.kind')='workspace_changed')",
        )?
        .exists([session_id.as_str(), turn_id.as_str()])?)
}

pub(super) fn shadow_diff(
    v2_root: &Path,
    root: &Root,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<Option<TurnDiffSnapshot>> {
    let Some(shadow) = ShadowCheckpointStore::open_existing(v2_root, root.path())? else {
        return Ok(None);
    };
    if !shadow.has_turn(turn_id.as_str())? {
        return Ok(None);
    }
    let parsed = shadow.diff_turn(turn_id.as_str())?;
    let mut files = Vec::with_capacity(parsed.len());
    for mut item in parsed {
        item.entry.current_sha256 = root.live_sha256(&item.entry.relative_path);
        files.push(item.entry);
    }
    let snapshot = TurnDiffSnapshot {
        session_id: session_id.clone(),
        turn_id: Some(turn_id.clone()),
        checkpoint_available: !files.is_empty(),
        total_added_lines: files.iter().map(|f| f.added_lines).sum(),
        total_removed_lines: files.iter().map(|f| f.removed_lines).sum(),
        files,
        generated_at_ms: now()?,
    };
    valid(json(&snapshot)?.len() < MAX_FRAME - 1024)?;
    Ok(Some(snapshot))
}

pub(super) fn shadow_revert_checkpoint(
    v2_root: &Path,
    root: &Root,
    session_id: SessionId,
    turn_id: TurnId,
) -> Result<Option<A>> {
    let Some(shadow) = ShadowCheckpointStore::open_existing(v2_root, root.path())? else {
        return Ok(None);
    };
    if !shadow.has_turn(turn_id.as_str())? {
        return Ok(None);
    }
    let reverted_files = shadow.revert_turn_checkpoint(turn_id.as_str())?;
    Ok(Some(A::TurnCheckpointReverted {
        session_id,
        turn_id,
        reverted_files,
        reverted_at_ms: now()?,
    }))
}

pub(super) fn revert_hunk(k: &Kernel, s: &Session, req: HunkRevertRequest) -> Result<A> {
    let _guard = k
        .store
        .scm
        .admission
        .try_read()
        .map_err(|_| Error::Denied)?;
    valid(
        !req.rel_path.is_empty()
            && req.rel_path.len() <= MAX_DIFF_ANNOTATION_PATH_BYTES
            && valid_sha256_hex(req.expected_sha256.as_str()),
    )?;
    files::validate_rel_path(&req.rel_path)?;

    let sid = req.session_id.clone();
    let tid = req.turn_id.clone();
    let scope = k.store.db.call(move |db| {
        if has_active_turn(db, &sid)? {
            return Err(Error::Stale);
        }
        let summary = idle(db, &sid)?;
        let scope = summary.workspace.scope_id().cloned().ok_or(Error::Denied)?;
        if !turn_belongs_to_session(db, &sid, &tid)? {
            return Err(Error::Rpc(ErrorCode::NotFound));
        }
        Ok(scope)
    })?;

    let root = Root::load(k, s, req.session_id.clone(), scope)?;
    let v2_root = crate::upgrade::data_root(&k.store.root).to_path_buf();

    k.store.db.write(move |db| {
        root.check(db)?;
        if has_active_turn(db, &req.session_id)? {
            return Err(Error::Stale);
        }
        idle(db, &req.session_id)?;
        if !turn_belongs_to_session(db, &req.session_id, &req.turn_id)? {
            return Err(Error::Rpc(ErrorCode::NotFound));
        }

        let (mut locked, live_text) =
            root.lock_hunk_target(&req.rel_path, req.expected_sha256.as_str())?;

        if let Some(shadow) = ShadowCheckpointStore::open_existing(&v2_root, root.path())?
            && shadow.has_turn(req.turn_id.as_str())?
        {
            let parsed = shadow.diff_turn(req.turn_id.as_str())?;
            let file_diff = parsed
                .into_iter()
                .find(|item| item.entry.relative_path == req.rel_path)
                .ok_or(Error::Rpc(ErrorCode::NotFound))?;
            valid(!file_diff.entry.binary)?;
            let patch_hunk = file_diff
                .patch_hunks
                .get(req.hunk_index as usize)
                .ok_or(Error::Rpc(ErrorCode::NotFound))?;
            let reverted_text = hex_core::patch_engine::revert_single_hunk(&live_text, patch_hunk)
                .map_err(|_| Error::Stale)?;
            root.replace(&req.rel_path, &reverted_text, Some(&mut locked))?;
            let new_version = locked.version();
            drop(locked);
            shadow.update_turn_post_file(
                req.turn_id.as_str(),
                &req.rel_path,
                reverted_text.as_bytes(),
            )?;
            ledger::sync_w3_edit_row(
                db,
                &req.session_id,
                &req.turn_id,
                &req.rel_path,
                &reverted_text,
                new_version,
            )?;
            return Ok(A::TurnHunkReverted {
                session_id: req.session_id,
                turn_id: req.turn_id,
                rel_path: req.rel_path,
                hunk_index: req.hunk_index,
                new_sha256: Sha256Hex::new(sha(&reverted_text)),
                reverted_at_ms: now()?,
            });
        }

        ledger::revert_w3_edit_hunk(db, &root, req, &mut locked, &live_text)
    })
}
