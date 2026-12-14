use hex_daemon::store::Store;
use rusqlite::Connection;
use std::{fs, path::Path};
type Test = Result<(), Box<dyn std::error::Error>>;
fn legacy(root: &Path) -> Test {
    let db = Connection::open(root.join("main.sqlite"))?;
    db.execute_batch(include_str!("../src/store/main.sql"))?;
    db.pragma_update(None, "application_id", i32::from_be_bytes(*b"HXDB"))?;
    db.execute_batch("PRAGMA user_version=1; CREATE TABLE keep(x); INSERT INTO keep VALUES(42)")?;
    Ok(())
}
#[test]
fn old_store_requires_durable_snapshot_before_open() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path();
    legacy(root)?;
    let store = Store::open(root)?;
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("upgrade-state.json"))?)?;
    assert_eq!(state["phase"], "Committed");
    assert!(Store::open(root).is_err());
    drop(store);
    drop(Store::open(root)?);
    assert_eq!(fs::read_dir(root.join("snapshots"))?.count(), 1);
    assert_eq!(
        Connection::open(root.join("main.sqlite"))?
            .query_row("SELECT x FROM keep", [], |r| r.get::<_, i64>(0))?,
        42
    );
    Ok(())
}

use hex_daemon::upgrade::{self, Observer, Window};
struct Crash(String);
impl Observer for Crash {
    fn reached(&self, w: Window) -> hex_daemon::Result<()> {
        if format!("{w:?}") == self.0 {
            std::process::exit(71)
        }
        Ok(())
    }
}
#[test]
fn fixture_process() -> Test {
    let Some(root) = std::env::var_os("HX_TEST_MIGRATION_DIR") else {
        return Ok(());
    };
    let root = Path::new(&root);
    let phase = std::env::var("HX_TEST_WINDOW")?;
    if phase == "Wal" {
        let db = Connection::open(root.join("main.sqlite"))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; UPDATE keep SET x=99",
        )?;
        std::process::exit(71)
    }
    upgrade::open(root, &Crash(phase))?;
    Ok(())
}
fn crash(root: &Path, phase: &str) -> Test {
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", "fixture_process"])
        .env("HX_TEST_MIGRATION_DIR", root)
        .env("HX_TEST_WINDOW", phase)
        .status()?;
    assert_eq!(status.code(), Some(71));
    Ok(())
}
#[test]
fn interrupted_restore_preserves_committed_wal_and_quarantines_candidate() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    legacy(root)?;
    crash(root, "Wal")?;
    crash(root, "Migrated")?;
    fs::write(root.join("main.sqlite-wal"), b"poison")?;
    crash(root, "Restoring")?;
    assert!(Store::open(root).is_err());
    assert!(Store::open(root).is_err());
    let state = fs::read_to_string(root.join("upgrade-state.json"))?;
    assert!(state.contains("RolledBack"));
    let db = Connection::open(root.join("main.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT x FROM keep", [], |r| r.get::<_, i64>(0))?,
        99
    );
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}
#[test]
fn corrupted_manifest_or_data_cannot_replace_live_group() -> Test {
    for name in ["manifest.json", "main.sqlite"] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        legacy(root)?;
        crash(root, "Prepared")?;
        let snap = fs::read_dir(root.join("snapshots"))?
            .next()
            .ok_or("missing")??
            .path();
        fs::write(snap.join(name), "broken")?;
        let original = fs::read(root.join("main.sqlite"))?;
        assert!(Store::open(root).is_err());
        assert_eq!(original, fs::read(root.join("main.sqlite"))?);
    }
    Ok(())
}
struct Full;
impl Observer for Full {
    fn capacity(&self) -> u64 {
        1
    }
}
#[test]
fn refuses_low_space_and_future_headers_without_mutating_main() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    legacy(root)?;
    let file = root.join("main.sqlite");
    for sql in [
        "PRAGMA user_version=0",
        "PRAGMA user_version=123",
        "PRAGMA user_version=1; CREATE TABLE schema_meta(protocol_version,min_daemon_semver,app_format_epoch); INSERT INTO schema_meta VALUES(1,'100.0.0',1)",
    ] {
        Connection::open(&file)?.execute_batch(sql)?;
        let original = fs::read(&file)?;
        if sql.ends_with("=0") {
            assert!(matches!(
                upgrade::open(root, &Full),
                Err(hex_daemon::Error::Exhausted)
            ))
        } else {
            assert!(Store::open(root).is_err())
        }
        assert_eq!(original, fs::read(&file)?);
    }
    Ok(())
}
#[test]
fn fresh_database_has_version_header_and_does_not_snapshot() -> Test {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    drop(Store::open(root)?);
    assert!(!root.join("snapshots").exists());
    let db = Connection::open(root.join("main.sqlite"))?;
    assert_eq!(
        db.query_row("SELECT protocol_version FROM schema_meta", [], |r| r
            .get::<_, u32>(0))?,
        hex_protocol::PROTOCOL_VERSION
    );
    Ok(())
}
