use hex_daemon::{
    ids::{ActionId, BackendId},
    store::{Fence, Store, Target},
    upgrade::{self, Observer, RecoveryStatus as S, Window},
};
type Test = Result<(), Box<dyn std::error::Error>>;
fn start(db: &Store) -> hex_daemon::Result<Fence> {
    let b = db.bot(&[BackendId::fresh()])?;
    db.begin(db.session(Target::Direct(b), None)?, b)
}
#[test]
fn restart_completes_only_safe_work_once() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let f = start(&db)?;
    let safe = ActionId::fresh();
    db.queue_note(f, safe, "work saved")?;
    assert!(db.queue_note(f, safe, "duplicate").is_err());
    let pending = ActionId::fresh();
    // A pending approval blocks the entire turn, in either enqueue order.
    let blocked = start(&db)?;
    let waiting = ActionId::fresh();
    db.queue_note(blocked, waiting, "must not run")?;
    db.await_approval(blocked, pending)?;
    let g = start(&db)?;
    let cancelled = ActionId::fresh();
    db.queue_note(g, cancelled, "cancelled")?;
    db.cancel(g)?;
    let h = start(&db)?;
    let unknown = ActionId::fresh();
    db.intent(h, unknown)?;
    drop(db);
    {
        let db = Store::open(d.path())?;
        assert_eq!(db.recovery(f, safe)?, (S::Completed, 1));
        assert_eq!(db.recovery(blocked, pending)?, (S::Review, 0));
        assert_eq!(db.recovery(blocked, waiting)?, (S::Review, 0));
        assert!(
            !db.since(blocked.session, 0)?
                .iter()
                .any(|e| e.kind == "note")
        );
        assert_eq!(db.recovery(g, cancelled)?, (S::Cancelled, 0));
        assert_eq!(db.recovery(h, unknown)?, (S::Review, 0));
        assert_eq!(
            db.since(f.session, 0)?
                .iter()
                .filter(|e| e.body == "work saved")
                .count(),
            1
        );
        assert_eq!(db.since(h.session, 0)?.len(), 1);
        assert!(
            !db.since(g.session, 0)?
                .iter()
                .any(|e| e.body == "cancelled")
        );
        db.receipt(h, unknown, [7; 32])?;
        assert_eq!(db.recovery(h, unknown)?, (S::Completed, 0));
    }
    let db = Store::open(d.path())?;
    assert_eq!(db.recovery(h, unknown)?, (S::Completed, 0));
    assert_eq!(
        db.since(f.session, 0)?
            .iter()
            .filter(|e| e.body == "work saved")
            .count(),
        1
    );
    Ok(())
}

struct Die;
impl Observer for Die {
    fn reached(&self, window: Window) -> hex_daemon::Result<()> {
        if window == Window::Claimed {
            std::process::exit(73)
        }
        Ok(())
    }
}
#[test]
fn retry_budget_survives_process_death() -> Test {
    if let Some(path) = std::env::var_os("HX_TEST_RESUME_ROOT") {
        upgrade::open(std::path::Path::new(&path), &Die)?;
        return Err("expected claim".into());
    }
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let f = start(&db)?;
    let id = ActionId::fresh();
    db.queue_note(f, id, "blocked")?;
    drop(db);
    for _ in 0..3 {
        assert_eq!(
            std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "retry_budget_survives_process_death"])
                .env("HX_TEST_RESUME_ROOT", d.path())
                .status()?
                .code(),
            Some(73)
        );
    }
    for _ in 0..2 {
        let db = Store::open(d.path())?;
        assert_eq!(db.recovery(f, id)?, (S::Halted, 3));
        assert_eq!(
            db.since(f.session, 0)?
                .iter()
                .map(|e| e.kind.as_str())
                .collect::<Vec<_>>(),
            ["start", "note_queued"]
        );
    }
    Ok(())
}

#[test]
fn commands_with_same_action_across_turns_are_distinct() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let a = start(&db)?;
    let b = start(&db)?;
    let key = ActionId::fresh();
    db.intent(a, key)?;
    db.intent(b, key)?;
    db.receipt(a, key, [9; 32])?;
    drop(db);
    let db = Store::open(d.path())?;
    assert_eq!(db.since(b.session, 0)?.len(), 1);
    assert_eq!(db.recovery(a, key)?, (S::Completed, 0));
    assert_eq!(db.recovery(b, key)?, (S::Review, 0));
    db.receipt(b, key, [8; 32])?;
    Ok(())
}

use proptest::{prelude::*, test_runner::RngSeed};
proptest! {
 #![proptest_config(ProptestConfig{cases:24,rng_seed:RngSeed::Fixed(0x1500_2026_1214),failure_persistence:None,..Default::default()})]
 #[test]
 fn one_claim_across_racing_producers_and_repeated_boot(
 clients in 2..7usize, stops in prop::bool::ANY, unknown in prop::bool::ANY, boots in 1..4usize
 ){
 let d=tempfile::tempdir()?;
 let db=Store::open(d.path())?;
 let f=start(&db)?;
 let key=ActionId::fresh();
 let barrier=std::sync::Barrier::new(clients);
 let winners=std::thread::scope(|pool|{
 let tasks=(0..clients).map(|_|pool.spawn(||{
 barrier.wait();
 db.queue_note(f,key,"once").is_ok()
 })).collect::<Vec<_>>();
 tasks.into_iter().map(|t|t.join().unwrap_or(false) as usize).sum::<usize>()
 });
 prop_assert_eq!(winners,1);
 if unknown{db.intent(f,ActionId::fresh())?}
 if stops{db.cancel(f)?}
 drop(db);
 for _ in 0..boots{
 let db=Store::open(d.path())?;
 let count=db.since(f.session,0)?.iter().filter(|e|e.body=="once").count();
 prop_assert_eq!(count,usize::from(!stops&&!unknown));
 let expected=if stops{(S::Cancelled,0)}else if unknown{(S::Review,0)}else{(S::Completed,1)};
 prop_assert_eq!(db.recovery(f,key)?,expected);
 }
 }
}

#[test]
fn workspace_memory_scope_alone_does_not_authorize_restart() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let b = db.bot(&[BackendId::fresh()])?;
    let scope = hex_daemon::memory::WorkspaceScope::resolve(Some(d.path()))?;
    let s = db.session(Target::Direct(b), Some(scope))?;
    let f = db.begin(s, b)?;
    let key = ActionId::fresh();
    db.queue_note(f, key, "blocked")?;
    drop(db);
    let db = Store::open(d.path())?;
    assert_eq!(db.recovery(f, key)?, (S::Review, 0));
    assert_eq!(
        db.since(s, 0)?
            .iter()
            .map(|e| e.kind.as_str())
            .collect::<Vec<_>>(),
        ["start", "note_queued"]
    );
    Ok(())
}

#[test]
fn blocked_turn_never_dispatches_in_either_enqueue_order() -> Test {
    for approval_first in [true, false] {
        let d = tempfile::tempdir()?;
        let db = Store::open(d.path())?;
        let f = start(&db)?;
        let g = start(&db)?;
        let key = ActionId::fresh();
        let approval = ActionId::fresh();
        if approval_first {
            db.await_approval(f, approval)?;
        }
        db.queue_note(f, key, "blocked by approval")?;
        if !approval_first {
            db.await_approval(f, approval)?;
        }
        db.queue_note(g, key, "independent")?;
        drop(db);
        for _ in 0..2 {
            let db = Store::open(d.path())?;
            assert_eq!(db.recovery(f, key)?, (S::Review, 0));
            assert_eq!(db.recovery(f, approval)?, (S::Review, 0));
            assert_eq!(db.recovery(g, key)?, (S::Completed, 1));
            assert!(!db.since(f.session, 0)?.iter().any(|e| e.kind == "note"));
            assert_eq!(
                db.since(g.session, 0)?
                    .iter()
                    .filter(|e| e.body == "independent")
                    .count(),
                1
            );
        }
    }
    Ok(())
}

#[test]
fn restart_rederives_git_identity_before_claim_and_dispatch() -> Test {
    use hex_daemon::{
        auth::{AppKey, AuthGate},
        memory::WorkspaceScope,
    };
    use std::{fs, os::unix::fs::MetadataExt, process::Command};
    let Some(d) = std::env::var_os("HX_RESUME_FIXTURE") else {
        for mode in ["ok", "removed", "another", "revoked", "after_claim"] {
            let d = tempfile::tempdir()?;
            let cwd = d.path().join("fixture");
            fs::create_dir(&cwd)?;
            let child = Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "restart_rederives_git_identity_before_claim_and_dispatch",
                ])
                .env("HX_RESUME_FIXTURE", d.path())
                .env("HX_BINDING_FAULT", mode)
                .current_dir(&cwd)
                .status()?;
            assert!(child.success(), "{mode}");
        }
        return Ok(());
    };
    let root = std::path::Path::new(&d);
    let mode = std::env::var("HX_BINDING_FAULT")?;
    let cwd = std::env::current_dir()?.canonicalize()?;
    let ino = cwd.metadata()?.ino();
    let init = |p: &std::path::Path| -> Test {
        assert!(
            Command::new("/usr/bin/git")
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .args(["-c", "core.hooksPath=/dev/null", "init", "-q", "-b", "main"])
                .arg(p)
                .status()?
                .success()
        );
        Ok(())
    };
    init(&cwd)?;
    let db = Store::open(root)?;
    let gate = AuthGate::new([9; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([9; 32]).prove(c.bytes());
    let conn = gate.accept(c, &proof)?;
    db.worktrees(&gate, &conn).select(&cwd)?;
    let b = db.bot(&[BackendId::fresh()])?;
    let s = db.session(
        Target::Direct(b),
        Some(WorkspaceScope::resolve(Some(&cwd))?),
    )?;
    let file = root.join("main.sqlite");
    let conn = rusqlite::Connection::open(&file)?;
    conn.execute(
        "INSERT INTO workspace_native SELECT ?,generation,directory FROM workspace_paths",
        [s],
    )?;
    let f = db.begin(s, b)?;
    let key = ActionId::fresh();
    db.queue_note(f, key, "scoped")?;
    if mode == "revoked" {
        conn.execute_batch("PRAGMA foreign_keys=ON; DELETE FROM workspace_bindings;")?;
    }
    drop(conn);
    drop(db);
    if matches!(mode.as_str(), "removed" | "another") {
        fs::rename(".git", root.join("old"))?;
        if mode == "another" {
            let other = root.join("other");
            init(&other)?;
            fs::write(
                ".git",
                format!("gitdir: {}\n", other.join(".git").display()),
            )?;
        }
    }
    struct Move;
    impl Observer for Move {
        fn reached(&self, w: Window) -> hex_daemon::Result<()> {
            if w == Window::Claimed {
                fs::rename(".git", "before")?;
            }
            Ok(())
        }
    }
    let db = if mode == "after_claim" {
        upgrade::open(root, &Move)?
    } else {
        Store::open(root)?
    };
    assert_eq!(ino, cwd.metadata()?.ino());
    let expected = if mode == "ok" {
        (S::Completed, 1)
    } else {
        (S::Review, u8::from(mode == "after_claim"))
    };
    assert_eq!(db.recovery(f, key)?, expected);
    assert_eq!(
        db.since(s, 0)?.iter().filter(|e| e.kind == "note").count(),
        usize::from(mode == "ok")
    );
    Ok(())
}

#[test]
fn command_acceptance_is_atomic_and_replayable() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let f = start(&db)?;
    let conn = rusqlite::Connection::open(d.path().join("main.sqlite"))?;
    let tables = [
        "canonical_events",
        "command_heads",
        "command_receipts",
        "outbox_effects",
        "resume_checkpoints",
    ];
    let count = |table: &str| {
        conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        })
    };
    let key = ActionId::fresh();
    for table in tables {
        conn.execute_batch(&format!("CREATE TRIGGER injected BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT,'injected'); END;"))?;
        assert!(db.queue_note(f, key, "queued").is_err(), "{table}");
        assert!(db.append(f, "delta").is_err(), "{table}");
        conn.execute_batch("DROP TRIGGER injected")?;
        for t in tables {
            assert_eq!(
                count(t)?,
                i64::from(t == "canonical_events"),
                "{table} leaked {t}"
            );
        }
    }
    db.queue_note(f, key, "queued")?;
    assert!(db.queue_note(f, key, "queued").is_err());
    assert!(db.queue_note(f, key, "different").is_err());
    for t in tables {
        assert_eq!(count(t)?, 1 + i64::from(t == "canonical_events"), "{t}");
    }
    assert_eq!(db.since(f.session, 1)?[0].kind, "note_queued");
    drop(db);
    let db = Store::open(d.path())?;
    assert_eq!(db.recovery(f, key)?, (S::Completed, 1));
    assert_eq!(
        db.since(f.session, 0)?
            .iter()
            .filter(|e| e.kind == "note")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn accepted_delta_replays_receipt_and_rebuilds_local_index_after_failure() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let f = start(&db)?;
    let key = ActionId::fresh();
    let conn = rusqlite::Connection::open(d.path().join("main.sqlite"))?;
    conn.execute_batch("CREATE TRIGGER interrupt BEFORE INSERT ON message_index BEGIN SELECT RAISE(ABORT,'index'); END;")?;
    let seq = db.append_once(f, key, "hello")?;
    assert_eq!(db.append_once(f, key, "hello")?, seq);
    assert!(db.append_once(f, key, "changed").is_err());
    assert_eq!(db.recovery(f, key)?, (S::Queued, 0));
    assert_eq!(db.indexed_messages(f.session, 0)?, Vec::<i64>::new());
    drop(db);
    conn.execute_batch("DROP TRIGGER interrupt")?;
    drop(conn);
    for _ in 0..2 {
        let db = Store::open(d.path())?;
        assert_eq!(db.recovery(f, key)?, (S::Completed, 1));
        assert_eq!(db.append_once(f, key, "hello")?, seq);
        assert_eq!(db.indexed_messages(f.session, 0)?, vec![seq]);
        assert_eq!(db.since(f.session, 1)?.len(), 1);
    }
    Ok(())
}

#[test]
fn message_cursor_cannot_skip_a_pending_earlier_projection() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let f = start(&db)?;
    let conn = rusqlite::Connection::open(d.path().join("main.sqlite"))?;
    conn.execute_batch("CREATE TRIGGER hold BEFORE INSERT ON message_index WHEN NEW.seq=2 BEGIN SELECT RAISE(ABORT,'hold'); END;")?;
    let a = db.append(f, "first")?;
    let b = db.append(f, "second")?;
    assert_eq!((a, b), (2, 3));
    let mut observed = db.indexed_messages(f.session, 0)?;
    assert!(
        observed.is_empty(),
        "cursor advanced over pending sequence {observed:?}"
    );
    let cursor = observed.last().copied().unwrap_or(0);
    conn.execute_batch("DROP TRIGGER hold")?;
    drop(conn);
    drop(db);
    let db = Store::open(d.path())?;
    observed.extend(db.indexed_messages(f.session, cursor)?);
    assert_eq!(observed, vec![a, b]);
    assert!(db.indexed_messages(f.session, b)?.is_empty());
    Ok(())
}

#[test]
fn review_old_nonempty_outbox_alone_requires_trial_and_rollback() -> Test {
    struct Reject(std::cell::Cell<bool>);
    impl Observer for Reject {
        fn reached(&self, w: Window) -> hex_daemon::Result<()> {
            if w == Window::Prepared {
                self.0.set(true);
            }
            if w == Window::Validated {
                return Err(hex_daemon::Error::Denied);
            }
            Ok(())
        }
    }
    for reject in [true, false] {
        let d = tempfile::tempdir()?;
        let db = Store::open(d.path())?;
        let f = start(&db)?;
        db.append(f, "keep")?;
        drop(db);
        let path = d.path().join("main.sqlite");
        let c = rusqlite::Connection::open(&path)?;
        assert!(c.table_exists(None, "live_starts")?);
        c.execute_batch("ALTER TABLE outbox_effects RENAME TO newer;
        CREATE TABLE outbox_effects(command BLOB PRIMARY KEY REFERENCES command_receipts(command) NOT NULL,
            kind TEXT NOT NULL CHECK(kind IN ('index_message','append_note')));
        INSERT INTO outbox_effects SELECT * FROM newer; DROP TABLE newer;")?;
        let command: Vec<u8> =
            c.query_row("SELECT command FROM outbox_effects", [], |r| r.get(0))?;
        drop(c);
        if reject {
            let observer = Reject(std::cell::Cell::new(false));
            assert!(upgrade::open(d.path(), &observer).is_err());
            assert!(observer.0.get());
        } else {
            drop(Store::open(d.path())?);
        }
        assert!(std::fs::read_dir(d.path().join("snapshots"))?.count() >= 1);
        let c = rusqlite::Connection::open(path)?;
        assert_eq!(
            c.query_row(
                "SELECT instr(sql,'live_switch')>0 FROM sqlite_schema WHERE name='outbox_effects'",
                [],
                |r| r.get::<_, bool>(0)
            )?,
            !reject
        );
        assert_eq!(c.query_row("SELECT count(*) FROM outbox_effects JOIN command_receipts USING(command) WHERE command=? AND kind='index_message'",[command],|r|r.get::<_,i64>(0))?,1);
    }
    Ok(())
}
