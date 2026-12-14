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
    db.await_approval(f, pending)?;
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
        assert_eq!(db.recovery(f, pending)?, (S::Review, 0));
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
        assert_eq!(db.since(f.session, 0)?.len(), 1);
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
    assert_eq!(db.since(s, 0)?.len(), 1);
    Ok(())
}
