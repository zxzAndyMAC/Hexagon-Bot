use hex_daemon::store::Store;
use rusqlite::Connection;
use std::{fs, path::Path};
type Test = Result<(), Box<dyn std::error::Error>>;
// These independent boot fixtures do not test concurrent loader startup.
// Bound simultaneous cold execs of the large daemon binary on the build volume.
// Hold the permit before spawning so the original socket deadline is unchanged.
static DAEMON_EXEC: std::sync::Mutex<()> = std::sync::Mutex::new(());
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
    let _exec = DAEMON_EXEC.lock().map_err(|_| "exec")?;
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
        "UPDATE schema_meta SET protocol_version=2147483647,min_daemon_semver='0.0.0'",
        "UPDATE schema_meta SET protocol_version=1,app_format_epoch=2",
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
    let _exec = DAEMON_EXEC.lock().map_err(|_| "exec")?;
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
    let database = db.actor().db_path().to_owned();
    drop(db);
    let _exec = DAEMON_EXEC.lock().map_err(|_| "exec")?;
    // Validate the same executable before the timed authenticated startup. First
    // launch may still be in dyld while macOS checks a freshly linked binary.
    let before = hex_core::sha256(&fs::read(&database)?);
    let rejected = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&run)
        .env("HOME", d.path())
        .stdin(Stdio::null())
        .status()?;
    assert_eq!(rejected.code(), Some(1));
    assert!(!run.join("daemon.sock").exists());
    assert_eq!(hex_core::sha256(&fs::read(&database)?), before);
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
            if let Some(exit) = p.try_wait()? {
                return Err(format!("startup exited {exit} after {:?}", start.elapsed()).into());
            }
            if start.elapsed().as_secs() > 15 {
                return Err(format!(
                    "startup timeout, socket present={}",
                    run.join("daemon.sock").exists()
                )
                .into());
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
        let Reply::Committed(seq) = client.request(&Request::Delta(f, "native batch".into()))?
        else {
            return Err("batch".into());
        };
        let conn = Connection::open(d.path().join("db/main.sqlite"))?;
        assert_eq!(conn.query_row("SELECT count(*) FROM command_receipts r JOIN outbox_effects o USING(command)
            JOIN resume_checkpoints c USING(command) WHERE r.session=? AND r.seq=? AND o.kind='index_message' AND c.turn=?",
            rusqlite::params![s,seq,f.turn],|r|r.get::<_,i64>(0))?,1);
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

fn run_dir(d: &tempfile::TempDir) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    use std::os::unix::fs::DirBuilderExt;
    let p = d.path().join("run");
    fs::DirBuilder::new().mode(0o700).create(&p)?;
    Ok(p)
}
#[test]
fn new_install_and_legacy_choose_one_pair_and_one_lock() -> Test {
    use hex_daemon::telemetry_store::Telemetry;
    for old in [false, true] {
        let d = tempfile::tempdir()?;
        let run = run_dir(&d)?;
        let modern = d.path().join("db");
        if old {
            legacy(&run)?;
        }
        let (dir, other) = if old {
            (&run, &modern)
        } else {
            (&modern, &run)
        };
        let store = Store::open(&run)?;
        let writer = store.clone();
        drop(store);
        drop(Telemetry::open(&run)?);
        for name in ["main.sqlite", "telemetry.sqlite"] {
            assert!(dir.join(name).is_file(), "{name} old={old}");
            assert!(!other.join(name).exists());
        }
        assert!(matches!(Store::open(&run), Err(hex_daemon::Error::Denied)));
        if !old {
            assert!(Store::open(dir).is_err());
        }
        writer.bot(&[hex_daemon::ids::BackendId::fresh()])?;
        drop(writer);
        drop(Store::open(&run)?);
        if old {
            let snap = fs::read_dir(d.path().join("snapshots"))?
                .next()
                .ok_or("snapshot")??
                .path();
            assert!(!snap.join("telemetry.sqlite").exists());
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(other)?;
        }
        for name in [
            "main.sqlite",
            "telemetry.sqlite",
            "main.sqlite-wal",
            "telemetry.sqlite-shm",
        ] {
            fs::write(other.join(name), b"conflict")?;
            assert!(Store::open(&run).is_err(), "{name}");
            assert!(Telemetry::open(&run).is_err());
            assert_eq!(fs::read(other.join(name))?, b"conflict");
            fs::remove_file(other.join(name))?;
        }
    }
    Ok(())
}
#[test]
fn wal_group_budget_counts_every_byte() -> Test {
    struct Limit(u64);
    impl Observer for Limit {
        fn capacity(&self) -> u64 {
            self.0
        }
    }
    let d = tempfile::tempdir()?;
    let r = d.path();
    legacy(r)?;
    crash(r, "Wal")?;
    let mut bytes = 0u64;
    for n in ["main.sqlite", "main.sqlite-wal", "main.sqlite-shm"] {
        let size = r.join(n).metadata()?.len();
        assert!(size > 0);
        bytes += size;
    }
    let need = (bytes * 5).div_ceil(2);
    assert!(matches!(
        upgrade::open(r, &Limit(need - 1)),
        Err(hex_daemon::Error::Exhausted)
    ));
    drop(upgrade::open(r, &Limit(need))?);
    assert_eq!(
        Connection::open(r.join("main.sqlite"))?
            .query_row("SELECT x FROM keep", [], |r| r.get::<_, i64>(0))?,
        99
    );
    Ok(())
}
#[test]
fn standalone_health_failure_quarantines_before_daemon() -> Test {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let tmp = tempfile::tempdir()?;
    let run = run_dir(&tmp)?;
    legacy(&run)?;
    let file = run.join("main.sqlite");
    Connection::open(&file)?.execute_batch("CREATE TABLE wire_epoch(broken TEXT)")?;
    let bytes = fs::read(&file)?;
    assert!(Store::open(&run).is_err());
    assert_eq!(bytes, fs::read(&file)?);
    assert!(fs::read_to_string(run.join("upgrade-state.json"))?.contains("RolledBack"));
    let _exec = DAEMON_EXEC.lock().map_err(|_| "exec")?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&run)
        .env("HOME", tmp.path())
        .stdin(Stdio::piped())
        .spawn()?;
    child.stdin.take().ok_or("stdin")?.write_all(&[5; 32])?;
    assert!(!child.wait()?.success());
    assert!(!run.join("daemon.sock").exists());
    assert_eq!(bytes, fs::read(file)?);
    Ok(())
}
#[test]
fn trial_cannot_consume_wire_or_resume_work_and_recovery_is_reentrant() -> Test {
    use hex_daemon::{
        ids::{ActionId, BackendId},
        store::Target,
    };
    for window in ["Validated", "Committed", "WireRecovered"] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let store = Store::open(root)?;
        let b = store.bot(&[BackendId::fresh()])?;
        let s = store.session(Target::Direct(b), None)?;
        let f = store.begin(s, b)?;
        store.queue_note(f, ActionId::fresh(), "postcommit")?;
        drop(store);
        let file = root.join("main.sqlite");
        let db = Connection::open(&file)?;
        db.execute_batch(r#"PRAGMA user_version=1;
        CREATE TABLE IF NOT EXISTS wire_records(kind TEXT NOT NULL,id TEXT NOT NULL,body TEXT NOT NULL, PRIMARY KEY(kind,id));
        INSERT INTO wire_records VALUES('Draft','d','{"draft_id":"d","kind":"bot","status":"Generating"}'),
        ('SessionSummary','s','{"session_id":"s","host_id":{"kind":"local_host"},"title":"demo","target":{"kind":"direct_bot","bot_id":"b"},"workspace":{"kind":"unbound"},"last_seq":0,"is_running":true,"created_at_ms":0,"updated_at_ms":0}'),
        ('Active','t','{"turn_id":"t","session_id":"s","summary":{"turn_id":"t","bot_id":"b","attempt_epoch":0,"backend_id":"k","model_id":"m","state":"streaming","started_at_ms":0}}')"#)?;
        drop(db);
        crash(root, window)?;
        let phase = fs::read_to_string(root.join("upgrade-state.json"))?;
        assert!(phase.contains(if window == "Validated" {
            "TrialPrepared"
        } else {
            "Committed"
        }));
        let db = Connection::open(&file)?;
        let count = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0));
        assert_eq!(
            count("SELECT count(*) FROM resume_checkpoints WHERE state='queued' AND attempts=0")?,
            1
        );
        let pending = i64::from(window != "WireRecovered");
        assert_eq!(
            count("SELECT count(*) FROM wire_records WHERE kind='Active'")?,
            pending
        );
        assert_eq!(
            count(
                "SELECT count(*) FROM wire_records WHERE kind='Draft' AND body LIKE '%Generating%'"
            )?,
            pending
        );
        drop(db);
        if window == "Validated" {
            assert!(Store::open(root).is_err());
            assert!(fs::read_to_string(root.join("upgrade-state.json"))?.contains("RolledBack"));
            let db = Connection::open(&file)?;
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM resume_checkpoints WHERE state='queued' AND attempts=0",
                    [],
                    |r| r.get::<_, i64>(0)
                )?,
                1
            );
        } else {
            drop(Store::open(root)?);
            let store = Store::open(root)?;
            assert_eq!(
                store
                    .since(s, 0)?
                    .iter()
                    .filter(|e| e.body == "postcommit")
                    .count(),
                1
            );
            let db = Connection::open(&file)?;
            assert_eq!(
                db.query_row("SELECT count(*) FROM wire_log", [], |r| r.get::<_, i64>(0))?,
                2
            );
        }
    }
    Ok(())
}

#[test]
fn executable_wire_gate_rejects_epoch_trigger_before_commit() -> Test {
    let d = tempfile::tempdir()?;
    legacy(d.path())?;
    let file = d.path().join("main.sqlite");
    Connection::open(&file)?.execute_batch("CREATE TABLE wire_epoch(singleton INTEGER PRIMARY KEY,epoch INTEGER);
      CREATE TRIGGER fail_epoch BEFORE INSERT ON wire_epoch BEGIN SELECT RAISE(ABORT,'epoch rejected'); END;")?;
    let bytes = fs::read(&file)?;
    assert!(Store::open(d.path()).is_err());
    assert!(fs::read_to_string(d.path().join("upgrade-state.json"))?.contains("RolledBack"));
    assert_eq!(bytes, fs::read(file)?);
    Ok(())
}

#[test]
fn different_candidate_after_rollback_commits_before_recovery_and_missing_main_stays_closed() -> Test
{
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    drop(Store::open(root)?);
    let state = root.join("upgrade-state.json");
    let previous=br#"{"schema_version":1,"phase":"Idle","last_outcome":{"outcome":"RolledBack","failed_target_ver":"0.0.0","snapshot_dir":"v0-7","reason":"aborted"}}"#;
    fs::write(&state, previous)?;
    drop(Store::open(root)?);
    let current: serde_json::Value = serde_json::from_slice(&fs::read(&state)?)?;
    assert_eq!(current["phase"], "Committed");
    assert_eq!(
        current["active_ver"],
        option_env!("HEX_APP_VERSION").unwrap_or("4.15.0")
    );
    fs::write(&state, previous)?;
    fs::rename(root.join("main.sqlite"), root.join("preserved"))?;
    assert!(Store::open(root).is_err());
    assert!(!root.join("main.sqlite").exists());
    Ok(())
}

#[test]
fn last_writer_retains_lock_across_processes_and_run_aliases_cannot_fork_layout() -> Test {
    if let Some(run) = std::env::var_os("HX_TRY_LOCK") {
        match Store::open(Path::new(&run)) {
            Err(hex_daemon::Error::Denied) => std::process::exit(72),
            Ok(_) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
    }
    let tmp = tempfile::tempdir()?;
    let run = run_dir(&tmp)?;
    let db = Store::open(&run)?;
    let b = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let s = db.session(hex_daemon::store::Target::Direct(b), None)?;
    let writer = db.memory(s, b)?;
    drop(db);
    let attempt = || -> Result<_, Box<dyn std::error::Error>> {
        let _exec = DAEMON_EXEC.lock().map_err(|_| "exec")?;
        Ok(std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "last_writer_retains_lock_across_processes_and_run_aliases_cannot_fork_layout",
            ])
            .env("HX_TRY_LOCK", &run)
            .status()?
            .code())
    };
    assert_eq!(attempt()?, Some(72));
    drop(writer);
    assert_eq!(attempt()?, Some(0));
    let alias = tmp.path().join("other");
    fs::create_dir(&alias)?;
    std::os::unix::fs::symlink(&run, alias.join("run"))?;
    assert!(Store::open(&alias.join("run")).is_err());
    assert!(!alias.join("db").exists());
    Ok(())
}

#[test]
fn committed_v2_missing_tables_requires_protected_trial_and_healthy_telemetry() -> Test {
    for fault in ["disk", "wire", "meter", "ok"] {
        let d = tempfile::tempdir()?;
        let run = run_dir(&d)?;
        // Simulate d44506ad's v2 layout and header, including a committed launcher.
        legacy(&run)?;
        drop(Store::open(&run)?);
        let file = run.join("main.sqlite");
        let db = Connection::open(&file)?;
        db.execute_batch("DROP TABLE message_index; DROP TABLE outbox_effects; DROP TABLE command_receipts; DROP TABLE command_heads; DROP TABLE shared_checkouts;")?;
        if fault == "wire" {
            db.execute_batch("DROP TABLE wire_epoch; CREATE TABLE wire_epoch(broken TEXT)")?;
        }
        if fault == "meter" {
            Connection::open(run.join("telemetry.sqlite"))?
                .execute_batch("PRAGMA application_id=17")?;
        }
        drop(db);
        let original = fs::read(&file)?;
        let state = run.join("upgrade-state.json");
        let previous = fs::read(&state)?;
        let snapshots = d.path().join("snapshots");
        let count = fs::read_dir(&snapshots)?.count();
        match fault {
            "disk" => {
                assert!(matches!(
                    upgrade::open(&run, &Full),
                    Err(hex_daemon::Error::Exhausted)
                ));
                assert_eq!(fs::read(&state)?, previous);
                assert_eq!(fs::read_dir(&snapshots)?.count(), count);
            }
            "ok" => {
                drop(Store::open(&run)?);
                drop(upgrade::open(&run, &Full)?);
                assert_eq!(fs::read_dir(&snapshots)?.count(), count + 1);
                assert!(Connection::open(&file)?.table_exists(None, "command_receipts")?);
                continue;
            }
            _ => {
                assert!(Store::open(&run).is_err());
                assert!(
                    fs::read_to_string(&state)?.contains("RolledBack"),
                    "{fault}"
                );
                assert_eq!(fs::read_dir(&snapshots)?.count(), count + 1);
                assert!(Store::open(&run).is_err());
            }
        }
        assert!(fs::read(&file)? == original, "changed {fault}");
        assert!(!Connection::open(&file)?.table_exists(None, "command_receipts")?);
    }
    Ok(())
}

#[test]
fn protected_schema_repair_works_below_a_symlinked_temp_parent() -> Test {
    let d = tempfile::tempdir()?;
    let home = d.path().join("home");
    fs::create_dir(&home)?;
    let alias = d.path().join("alias");
    std::os::unix::fs::symlink(&home, &alias)?;
    let run = alias.join("run");
    fs::create_dir(&run)?;
    drop(Store::open(&run)?);
    let file = home.join("db/main.sqlite");
    Connection::open(&file)?.execute_batch(
        "DROP TABLE workspace_native; DROP TABLE workspace_paths;
            DROP TABLE workspace_sessions; DROP TABLE workspace_bindings;",
    )?;
    drop(Store::open(&run)?);
    let db = Connection::open(file)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM workspace_bindings", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    assert_eq!(fs::read_dir(home.join("snapshots"))?.count(), 1);
    Ok(())
}

#[test]
fn trial_snapshot_names_match_header_even_when_candidate_semver_is_unchanged() -> Test {
    for ver in ["v0", "v2"] {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let file = root.join("main.sqlite");
        if ver == "v0" {
            legacy(root)?
        } else {
            drop(Store::open(root)?);
            Connection::open(&file)?.execute_batch("DROP TABLE message_index")?;
        }
        let saved = fs::read(&file)?;
        crash(root, "Prepared")?;
        let state: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("upgrade-state.json"))?)?;
        assert_eq!(state["phase"], "TrialPrepared");
        assert_eq!(state["from_ver"], ver);
        let name = state["snapshot_dir"].as_str().ok_or("dir")?;
        assert!(name.starts_with(&format!("{ver}-")));
        assert!(fs::read(root.join("snapshots").join(name).join("main.sqlite"))? == saved);
        assert!(Store::open(root).is_err());
        assert!(fs::read(&file)? == saved);
        assert!(fs::read_to_string(root.join("upgrade-state.json"))?.contains("RolledBack"));
    }
    Ok(())
}

#[test]
fn wire_receipts_require_snapshot_and_restore_exact_pre_wire_store() -> Test {
    for fault in [false, true] {
        let d = tempfile::tempdir()?;
        let run = run_dir(&d)?;
        drop(Store::open(&run)?);
        let file = d.path().join("db/main.sqlite");
        let db = Connection::open(&file)?;
        db.execute_batch("DROP TABLE browser_dispatch; DROP TABLE recovery_resolutions; CREATE TABLE original(x); INSERT INTO original VALUES(77)")?;
        if fault {
            Connection::open(d.path().join("db/telemetry.sqlite"))?
                .execute_batch("PRAGMA application_id=17")?;
        }
        drop(db);
        let original = fs::read(&file)?;
        if fault {
            assert!(Store::open(&run).is_err());
            assert!(fs::read_to_string(run.join("upgrade-state.json"))?.contains("RolledBack"));
            assert!(fs::read(&file)? == original);
        } else {
            drop(Store::open(&run)?);
            drop(upgrade::open(&run, &Full)?);
        }
        assert_eq!(fs::read_dir(d.path().join("snapshots"))?.count(), 1);
        let db = Connection::open(&file)?;
        for table in ["browser_dispatch", "recovery_resolutions"] {
            assert_eq!(db.table_exists(None, table)?, !fault)
        }
        assert_eq!(
            db.query_row("SELECT x FROM original", [], |r| r.get::<_, i64>(0))?,
            77
        );
    }
    Ok(())
}

#[test]
fn missing_p2_table_requires_a_snapshot_before_repair() -> Test {
    for table in [
        "app_settings",
        "session_context_policy",
        "context_summaries",
        "session_handoffs",
        "tool_approvals",
        "turn_spend",
    ] {
        let d = tempfile::tempdir()?;
        let run = run_dir(&d)?;
        drop(Store::open(&run)?);
        let file = d.path().join("db/main.sqlite");
        Connection::open(&file)?.execute_batch(&format!("DROP TABLE {table}"))?;
        let original = fs::read(&file)?;
        assert!(
            matches!(
                upgrade::open(&run, &Full),
                Err(hex_daemon::Error::Exhausted)
            ),
            "{table}"
        );
        assert!(fs::read(&file)? == original);
        drop(Store::open(&run)?);
        assert!(Connection::open(&file)?.table_exists(None, table)?);
        drop(upgrade::open(&run, &Full)?);
    }
    Ok(())
}
