//! Wave 3.4A hot-upgrade RPC handlers and `ui_resume_state` persistence.

use std::sync::Arc;

use hex_protocol::{
    AppUpdateProgressEvent, ApprovalReceiptId, CommandResponse as A, MAX_UI_RESUME_OPEN_SESSIONS,
    MAX_UI_RESUME_STATE_BYTES, QueryResponse as R, Sha256Hex, UiResumeState, UpgradeStatusSnapshot,
};
use rusqlite::{Connection, OptionalExtension, params};

use super::*;

pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ui_resume_state(
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),
            body TEXT NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

pub(super) fn get_ui_resume_state(store: &Store) -> Result<R> {
    let body: Option<String> = store.db.call(|db| {
        Ok(db
            .query_row(
                "SELECT body FROM ui_resume_state WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .optional()?)
    })?;
    let state = match body {
        Some(raw) => decode(raw)?,
        None => UiResumeState::default(),
    };
    Ok(R::UiResumeState { state })
}

pub(super) fn save_ui_resume_state(store: &Store, mut state: UiResumeState) -> Result<A> {
    valid(state.open_session_ids.len() <= MAX_UI_RESUME_OPEN_SESSIONS)?;
    for id in &state.open_session_ids {
        valid(!id.as_str().is_empty() && id.as_str().len() <= 128)?;
        clean(id.as_str())?;
    }
    if let Some(ref id) = state.active_session_id {
        valid(!id.as_str().is_empty() && id.as_str().len() <= 128)?;
        clean(id.as_str())?;
    }
    if let Some(ref id) = state.split_session_id {
        valid(!id.as_str().is_empty() && id.as_str().len() <= 128)?;
        clean(id.as_str())?;
    }
    let updated_at_ms = now()?;
    state.updated_at_ms = updated_at_ms;
    let body = json(&state)?;
    valid(body.len() <= MAX_UI_RESUME_STATE_BYTES)?;
    store.db.write(move |db| {
        db.execute(
            "INSERT INTO ui_resume_state(singleton, body, updated_at_ms) VALUES(1, ?, ?)
             ON CONFLICT(singleton) DO UPDATE SET body=excluded.body, updated_at_ms=excluded.updated_at_ms",
            params![body, updated_at_ms.get() as i64],
        )?;
        Ok(())
    })?;
    Ok(A::UiResumeStateSaved { updated_at_ms })
}

impl Kernel {
    pub(super) fn app_update_status(&self) -> Result<UpgradeStatusSnapshot> {
        let overlay = self.app_update.overlay();
        let cur = self
            .host
            .app_update
            .as_ref()
            .and_then(|c| c.current_version_override.as_deref());
        crate::upgrade::status_with_runtime(&self.store, overlay.as_ref(), cur)
    }

    pub(super) fn app_update_progress(&self) -> Result<AppUpdateProgressEvent> {
        let ov = self.app_update.overlay();
        let (done, total) = match &ov {
            Some(crate::upgrade::fetch::RuntimeOverlay::Downloading {
                downloaded_bytes,
                total_bytes,
                ..
            }) => (*downloaded_bytes, *total_bytes),
            Some(crate::upgrade::fetch::RuntimeOverlay::StagedVerified { total_bytes, .. }) => {
                (*total_bytes, Some(*total_bytes))
            }
            _ => (0, None),
        };
        let status = self.app_update_status()?;
        Ok(AppUpdateProgressEvent {
            timestamp_ms: status.updated_at_ms,
            status,
            downloaded_bytes: safe(done)?,
            total_bytes: total.map(safe).transpose()?,
        })
    }

    pub(super) fn check_app_update(&self) -> Result<R> {
        let info = self
            .app_update
            .check_update(&self.store.root, self.host.app_update.as_ref())?;
        Ok(R::AppUpdateInfo { info })
    }

    pub(super) fn start_app_update_download(
        &self,
        target_version: String,
        expected_sha256: Sha256Hex,
    ) -> Result<A> {
        let changes = self.changes.clone();
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || changes.notify());
        let ver = self.app_update.start_download(
            self.store.root.clone(),
            target_version,
            expected_sha256,
            self.host.app_update.clone(),
            notify,
        )?;
        Ok(A::AppUpdateDownloadStarted {
            target_version: ver,
        })
    }

    pub(super) fn cancel_app_update(&self) -> Result<A> {
        let cur = self
            .host
            .app_update
            .as_ref()
            .and_then(|c| c.current_version_override.as_deref());
        let changes = self.changes.clone();
        let status = self
            .app_update
            .cancel_download(&self.store, cur, &move || changes.notify())?;
        Ok(A::AppUpdateCancelled { status })
    }

    pub(super) fn prepare_app_update_restart(
        &self,
        s: &Session,
        target_version: String,
        expected_sha256: Sha256Hex,
        host_approval_receipt_id: Option<ApprovalReceiptId>,
    ) -> Result<A> {
        let receipt = host_approval_receipt_id.ok_or(Error::Denied)?;
        self.approve_app_update_restart(s, &receipt, &target_version, &expected_sha256)?;
        verify_staged_bundle(
            &self.app_update,
            &self.store.root,
            &target_version,
            &expected_sha256,
        )?;
        self.pause_and_checkpoint_active_turns()?;
        // Flush WAL frames into main.sqlite before taking the atomic 3-file snapshot.
        self.store.db.write(|db| {
            let _ = db.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
            Ok(())
        })?;
        let snapshot_precheck =
            crate::upgrade::prepare_app_update_restart(&self.store, &target_version, u64::MAX)?;
        self.app_update.clear_overlay();
        self.changes.notify();
        Ok(A::AppUpdateRestartPrepared {
            target_version,
            binary_digest: expected_sha256,
            snapshot_precheck,
        })
    }

    fn pause_and_checkpoint_active_turns(&self) -> Result<()> {
        let active = self.store.db.call(|db| turns::active_all(db))?;
        if active.is_empty() {
            return Ok(());
        }
        let mut turn_ids = Vec::with_capacity(active.len());
        for (session_id, summary) in &active {
            self.turns.preempt_turn(session_id, &summary.turn_id);
            self.turns.signal_cancel(session_id, &summary.turn_id);
            turn_ids.push(summary.turn_id.clone());
        }
        let _ = self.turns.interrupt(turn_ids);
        let ts = now()?.get();
        let active_sids: Vec<String> = active
            .iter()
            .map(|(sid, _)| sid.as_str().to_owned())
            .collect();
        self.store.db.write(move |db| {
            for sid in active_sids {
                let _ = turns::outbox::cancel_session_jobs(db, &sid, ts);
            }
            // Record a resumable checkpoint row for every in-flight turn in the SQLite
            // turns/attempts ledger that does not already have one.
            let mut stmt = db.prepare(
                "SELECT t.id, a.id, s.workspace_scope_id
                 FROM turns t
                 JOIN attempts a ON a.turn_id=t.id AND a.attempt_epoch=t.attempt_epoch
                 JOIN sessions s ON s.id=t.session_id
                 WHERE t.status IN ('running','live') AND a.fenced=0",
            )?;
            let rows: Vec<(uuid::Uuid, uuid::Uuid, Option<String>)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (turn_id, attempt_id, scope) in rows {
                let cmd = uuid::Uuid::now_v7();
                db.execute(
                    "INSERT OR IGNORE INTO resume_checkpoints(command,action,turn,attempt,scope,operation,payload,state)
                     VALUES(?,?,?,?,?,'external','upgrade_restart_pause','review')",
                    params![cmd, cmd, turn_id, attempt_id, scope],
                )?;
            }
            Ok(())
        })?;
        Ok(())
    }
}

fn verify_staged_bundle(
    mgr: &crate::upgrade::fetch::AppUpdateManager,
    run_dir: &std::path::Path,
    ver: &str,
    sha: &Sha256Hex,
) -> Result<()> {
    if ver.is_empty() || ver.len() > 64 || ver.contains(['/', '\\', '\0']) || ver.contains("..") {
        return Err(Error::Invalid);
    }
    let ok = mgr.overlay().is_some_and(|o| {
        matches!(
            o,
            crate::upgrade::fetch::RuntimeOverlay::StagedVerified {
                target_version,
                binary_digest,
                ..
            } if target_version == ver && binary_digest == *sha
        )
    });
    if !ok {
        return Err(Error::Denied);
    }
    let meta = run_dir
        .join("upgrade-staging")
        .join(ver)
        .join(crate::upgrade::extract::ROOT_APP_DIR)
        .symlink_metadata()
        .map_err(|_| Error::Denied)?;
    (!meta.is_symlink() && meta.is_dir())
        .then_some(())
        .ok_or(Error::Denied)
}
