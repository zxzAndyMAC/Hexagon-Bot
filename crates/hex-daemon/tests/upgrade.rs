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
fn crashes_outside_trial_leave_an_openable_database() -> Test {
    let Some(root) = std::env::var_os("HX_TEST_MIGRATION_DIR") else {
        for phase in ["Published", "Committed"] {
            let d = tempfile::tempdir()?;
            legacy(d.path())?;
            crash(d.path(), phase)?;
            drop(Store::open(d.path())?);
            let state = fs::read_to_string(d.path().join("upgrade-state.json"))?;
            assert!(state.contains("Committed"));
            let db = Connection::open(d.path().join("main.sqlite"))?;
            assert_eq!(
                db.query_row("SELECT x FROM keep", [], |r| r.get::<_, i64>(0))?,
                42
            );
        }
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
        .args([
            "--exact",
            "crashes_outside_trial_leave_an_openable_database",
        ])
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

#[test]
fn failed_wire_health_gate_rolls_back_before_socket_publication() -> Test {
    use std::os::unix::fs::PermissionsExt;
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let tmp = tempfile::tempdir()?;
    let run = tmp.path().join("run");
    fs::create_dir(&run)?;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    legacy(&run)?;
    Connection::open(run.join("main.sqlite"))?
        .execute_batch("CREATE TABLE wire_epoch(broken TEXT)")?;
    let mut p = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&run)
        .env("HOME", tmp.path())
        .stdin(Stdio::piped())
        .spawn()?;
    p.stdin.take().ok_or("pipe")?.write_all(&[6; 32])?;
    assert!(!p.wait()?.success());
    assert!(!run.join("daemon.sock").exists());
    assert!(fs::read_to_string(run.join("upgrade-state.json"))?.contains("RolledBack"));
    assert_eq!(
        Connection::open(run.join("main.sqlite"))?
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn actual_daemon_consumes_safe_checkpoint_before_serving() -> Test {
    use hex_daemon::{
        auth::AppKey,
        ids::{ActionId, BackendId},
        store::Target,
        transport::{Client, Reply, Request},
    };
    use std::{
        io::Write,
        os::unix::fs::PermissionsExt,
        process::{Command, Stdio},
    };
    let d = tempfile::tempdir()?;
    let run = d.path().join("run");
    fs::create_dir(&run)?;
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
    let db = Store::open(&run)?;
    let bot = db.bot(&[BackendId::fresh()])?;
    let s = db.session(Target::Direct(bot), None)?;
    let f = db.begin(s, bot)?;
    let key = ActionId::fresh();
    db.queue_note(f, key, "recover locally")?;
    drop(db);
    let mut p = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&run)
        .env("HOME", d.path())
        .stdin(Stdio::piped())
        .spawn()?;
    let result = (|| -> Test {
        p.stdin.take().ok_or("pipe")?.write_all(&[4; 32])?;
        let start = std::time::Instant::now();
        let mut client = loop {
            if let Ok(c) = Client::connect(&run.join("daemon.sock"), &AppKey::new([4; 32])) {
                break c;
            }
            if p.try_wait()?.is_some() || start.elapsed().as_secs() > 5 {
                return Err("startup".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let Reply::Events(events) = client.request(&Request::Since(s, 0))? else {
            return Err("events".into());
        };
        let notes = events
            .iter()
            .filter(|e| e.body == "recover locally")
            .count();
        if !matches!(client.request(&Request::Shutdown)?, Reply::Ok) || notes != 1 {
            return Err("recovery".into());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = p.kill();
    }
    let exit = p.wait()?;
    result?;
    assert!(exit.success());
    Ok(())
}

#[test]
fn existing_empty_sqlite_header_is_v0_and_exact_disk_boundary_is_allowed() -> Test {
    struct Budget(u64);
    impl Observer for Budget {
        fn capacity(&self) -> u64 {
            self.0
        }
    }
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let file = root.join("main.sqlite");
    Connection::open(&file)?.execute_batch("PRAGMA user_version=0; VACUUM;")?;
    let bytes = file.metadata()?.len();
    assert!(bytes > 0);
    let need = (bytes * 5).div_ceil(2);
    assert!(matches!(
        upgrade::open(root, &Budget(need - 1)),
        Err(hex_daemon::Error::Exhausted)
    ));
    drop(upgrade::open(root, &Budget(need))?);
    assert_eq!(fs::read_dir(root.join("snapshots"))?.count(), 1);
    assert!(Connection::open(&file)?.table_exists(None, "sessions")?);
    Ok(())
}

#[test]
fn idle_launcher_state_and_modern_db_location_do_not_create_a_second_main() -> Test {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir()?;
    let run = d.path().join("run");
    let db = d.path().join("db");
    for p in [&db, &run] {
        fs::create_dir(p)?;
        fs::set_permissions(p, fs::Permissions::from_mode(0o700))?
    }
    legacy(&db)?;
    fs::write(
        run.join("upgrade-state.json"),
        r#"{"schema_version":1,"phase":"Idle"}"#,
    )?;
    drop(Store::open(&run)?);
    assert!(!run.join("main.sqlite").exists());
    assert!(db.join("main.sqlite").exists());
    assert!(d.path().join("snapshots").exists());
    Ok(())
}
