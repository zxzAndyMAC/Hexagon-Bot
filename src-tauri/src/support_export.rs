//! One frozen preview per live project. Serializing and syncing a temporary
//! file can take time, so only the final publication holds the identity lock.
use super::{check_read_identity, with_control, CmdError, ProjectState};
use hexagon_core::trace::execution::support::{collect, SupportBundle, SupportPreview};
use std::{
    cell::RefCell,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

#[derive(Default)]
pub(super) struct Drafts(RefCell<Option<(String, Arc<SupportBundle>)>>);

#[tauri::command(async)]
pub(super) fn preview_support_bundle(
    state: ProjectState<'_>,
    root: i64,
    water: i64,
) -> Result<SupportPreview, CmdError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    with_control(&state, |c| -> Result<_, CmdError> {
        check_read_identity(c, state.identity.as_ref())?;
        let registry = c.capabilities.as_ref().and_then(|r| r.registry_counts());
        let bundle = collect(
            &c.db,
            hexagon_core::PROJECT_ID,
            &c.root,
            c.generation,
            root,
            water,
            registry,
        )
        .map_err(CmdError::internal)?;
        let ticket = NEXT.fetch_add(1, Ordering::Relaxed).to_string();
        let preview = bundle.preview(ticket.clone());
        c.support
            .0
            .replace(Some((ticket.clone(), Arc::new(bundle))));
        Ok(preview)
    })
}

#[tauri::command(async)]
pub(super) fn cancel_support_bundle(
    state: ProjectState<'_>,
    ticket: String,
) -> Result<bool, CmdError> {
    with_control(&state, |c| -> Result<_, CmdError> {
        check_read_identity(c, state.identity.as_ref())?;
        Ok(c.support
            .0
            .borrow_mut()
            .take_if(|(id, _)| *id == ticket)
            .is_some())
    })
}

#[tauri::command(async)]
pub(super) fn save_support_bundle(
    state: ProjectState<'_>,
    ticket: String,
    path: String,
) -> Result<(), CmdError> {
    save(&state, &ticket, Path::new(&path), || {})
}

fn save(
    state: &ProjectState<'_>,
    ticket: &str,
    dest: &Path,
    after_stage: impl FnOnce(),
) -> Result<(), CmdError> {
    let expired = || CmdError::internal("support preview expired");
    let bundle = with_control(state, |c| {
        check_read_identity(c, state.identity.as_ref())?;
        c.support
            .0
            .borrow()
            .as_ref()
            .filter(|(id, _)| id == ticket)
            .map(|(_, b)| b.clone())
            .ok_or_else(expired)
    })?;
    let staged = bundle.stage(dest).map_err(super::cmd_err)?;
    after_stage();
    // I11: a project switch or a cancelled preview during sync revokes this
    // publication. Failing closed costs a retry; stale success creates a file.
    with_control(state, |c| {
        check_read_identity(c, state.identity.as_ref())?;
        let mut slot = c.support.0.borrow_mut();
        if slot.as_ref().is_none_or(|(id, _)| id != ticket) {
            return Err(expired());
        }
        // A support bundle must never replace the user's recovery materials.
        staged
            .persist_noclobber(dest)
            .map_err(|e| super::cmd_err(e.error))?;
        slot.take();
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppState, ControlConn, PROJECT_ID};
    use hexagon_core::{db::Db, trace::EventKind};
    use serde_json::json;
    use std::{fs, sync::Mutex};

    #[test]
    fn support_export_cancel_switch_failure_and_save() {
        // The core dependency in shell tests uses the host log directory.
        // Run these native commands under a dedicated synthetic home.
        if std::env::var_os("HEXAGON_I11_SHELL_FIXTURE").is_none() {
            let home = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "support_export::tests::support_export_cancel_switch_failure_and_save",
                ])
                .env("HEXAGON_I11_SHELL_FIXTURE", "1")
                .env("HOME", home.path())
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let db = Db::open(path.join("state.db")).unwrap();
        db.conn()
            .execute(
                "INSERT INTO projects(id,dir,name,mode) VALUES('p1',?1,'synthetic','pack')",
                [path.to_str()],
            )
            .unwrap();
        db.conn()
            .execute(
                "INSERT INTO agents(id,project_id,role) VALUES('a','p1','QA')",
                [],
            )
            .unwrap();
        let root = db
            .append_event(
                PROJECT_ID,
                EventKind::TurnStarted,
                json!({"subagent":false,"activation_root_turn_id":null}),
                Some("a"),
                None,
            )
            .unwrap();
        let water = db
            .append_event(
                PROJECT_ID,
                EventKind::TurnFailed,
                json!({"turn_id":root,"outcome_code":"failed"}),
                Some("a"),
                None,
            )
            .unwrap();
        use hexagon_core::diag;
        diag::set_dir(dir.path());
        log::set_max_level(log::LevelFilter::Warn);
        let scope = diag::Scope::new(path.to_string_lossy(), 71);
        diag::note_scoped_with_reference(
            Some(&scope),
            Some(diag::DiagReference::Event(water)),
            diag::CLASS_REJECT,
            true,
            Some(PROJECT_ID),
            None,
            None,
            None,
            "permission",
            "denied",
            std::time::Instant::now(),
        );
        let log_path = dir.path().join("diagnostics.jsonl");
        let row = fs::read_to_string(&log_path).unwrap();
        let mut older: serde_json::Value = serde_json::from_str(&row).unwrap();
        older["host_instance"] = json!("another-host");
        older["code"] = json!("PRIVATE_previous_launch");
        fs::write(log_path, format!("{row}{older}\n")).unwrap();
        let connection = ControlConn {
            support: Default::default(),
            db,
            root: path.clone(),
            generation: 71,
            capabilities: None,
            permission: None,
            mcp: None,
        };
        let identity = connection.identity();
        let app = AppState {
            wb: Mutex::new(None),
            conn: Mutex::new(Some(connection)),
        };
        let bound = || ProjectState {
            state: &app,
            identity: Some(identity.clone()),
        };
        let preview = || preview_support_bundle(bound(), root, water).unwrap();
        let out_dir = dir.path().join("out");
        fs::create_dir(&out_dir).unwrap();
        let out = out_dir.join("selected.json");
        let ticket = preview().ticket;
        assert!(save(&bound(), &ticket, &out, || {
            assert!(cancel_support_bundle(bound(), ticket.clone()).unwrap());
        })
        .is_err());
        assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 0);
        let ticket = preview().ticket;
        assert!(save(&bound(), &ticket, &out, || {
            app.conn.lock().unwrap().as_mut().unwrap().generation += 1;
        })
        .is_err());
        assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 0);
        app.conn.lock().unwrap().as_mut().unwrap().generation = 71;
        let ticket = preview().ticket;
        let original = out_dir.join("original.json");
        fs::write(&original, b"SYNTHETIC_RECOVERY").unwrap();
        assert!(save(&bound(), &ticket, &original, || {}).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"SYNTHETIC_RECOVERY");
        assert!(save(&bound(), &ticket, &out_dir.join("missing/file.json"), || {}).is_err());
        assert_eq!(fs::read_dir(&out_dir).unwrap().count(), 1);
        save_support_bundle(bound(), ticket.clone(), out.to_string_lossy().into_owned()).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&fs::read(out).unwrap()).unwrap();
        assert_eq!(doc["status"], "failed");
        assert_eq!(doc["diagnostics"].as_array().unwrap().len(), 1);
        assert_eq!(doc["diagnostics"][0]["event"], water);
        assert!(doc["omissions"]
            .as_array()
            .unwrap()
            .contains(&json!("diagnostic_origin_unverified")));
        assert!(!doc.to_string().contains("PRIVATE_previous_launch"));
        assert_eq!(doc["scope"]["event_count"], 2);
        assert!(!cancel_support_bundle(bound(), ticket).unwrap());
    }
}
