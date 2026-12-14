use hex_daemon::{
    auth::{AppKey, AuthGate, Session},
    scm::*,
    store::Store,
};
use std::{fs, path::Path, process::Command};
type Test = Result<(), Box<dyn std::error::Error>>;
fn host() -> hex_daemon::Result<(AuthGate, Session)> {
    let gate = AuthGate::new([23; 32]);
    let c = gate.challenge()?;
    let proof = AppKey::new([23; 32]).prove(c.bytes());
    let s = gate.accept(c, &proof)?;
    Ok((gate, s))
}
fn git(dir: &Path, args: &[&str]) -> Test {
    assert!(
        Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(dir)
            .args([
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=x@example.invalid",
                "-c",
                "core.hooksPath=/dev/null"
            ])
            .args(args)
            .status()?
            .success()
    );
    Ok(())
}
fn repo(dir: &Path) -> Test {
    fs::create_dir(dir)?;
    git(dir, &["init", "-q", "-b", "main"])?;
    git(dir, &["commit", "--allow-empty", "-qm", "base"])?;
    Ok(())
}
#[test]
fn shared_turn_fences_changes_and_managed_reclaim_releases_branch_before_reap() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let db = Store::open(&root)?;
    let (gate, s) = host()?;
    let git = db.worktrees(&gate, &s);
    let shared = git.select(&main)?;
    assert!(git.reclaim(&shared, Default::default()).is_err());
    let turn = git.turn(&shared)?;
    assert!(git.switch(&shared, "main").is_err());
    drop(turn);
    let path = root.join("trees/topic");
    git.create(&shared, &path, "topic")?;
    let tree = git.select(&path)?;
    assert_eq!(shared.spec().common_dir_id(), tree.spec().common_dir_id());
    assert_eq!(git.list(&shared)?.len(), 2);
    fs::write(path.join("dirty"), "save me")?;
    assert!(git.reclaim(&tree, Default::default()).is_err());
    fs::remove_file(path.join("dirty"))?;
    use hex_core::WorktreeLifecycle::*;
    assert_eq!(git.lifecycle(&tree)?, Active);
    let tomb = git.reclaim(&tree, Default::default())?;
    assert!(matches!(git.lifecycle(&tree)?, TombstonedInTrash { .. }));
    assert!(tomb.is_dir() && !path.exists());
    git.create(&shared, &path, "topic")?;
    assert_eq!(git.list(&shared)?.len(), 2);
    assert!(git.reclaim(&tree, Default::default()).is_err());
    drop(db);
    let db = Store::open(&root)?;
    assert_eq!(db.reap_worktrees(1)?, 1);
    assert!(matches!(
        db.worktrees(&gate, &s).lifecycle(&tree)?,
        Reaped { .. }
    ));
    assert!(path.is_dir() && !tomb.exists());
    Ok(())
}

struct Fault(bool);
impl RenameObserver for Fault {
    fn cross_volume(&self) -> bool {
        true
    }
    fn before_rename(&self) -> std::io::Result<()> {
        if self.0 {
            return Err(std::io::Error::from_raw_os_error(nix::libc::EXDEV));
        }
        Ok(())
    }
}
#[test]
fn rename_failure_releases_leases_and_reap_rejects_replacement() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let db = Store::open(&root).map_err(|e| format!("open {e:?}"))?;
    let (gate, s) = host()?;
    let git = db.worktrees(&gate, &s);
    let shared = git.select(&main).map_err(|e| format!("select {e:?}"))?;
    let path = root.join("trees/a");
    git.create(&shared, &path, "topic")
        .map_err(|e| format!("create {e:?}"))?;
    let c = git.select(&path).map_err(|e| format!("tree {e:?}"))?;
    let guard = git.turn(&c).map_err(|e| format!("turn {e:?}"))?;
    assert!(git.reclaim(&c, Default::default()).is_err());
    drop(guard);
    assert!(matches!(
        git.reclaim_observed(&c, Default::default(), &Fault(true)),
        Err(hex_daemon::Error::CrossVolumeRenameBlocked)
    ));
    assert_eq!(git.list(&c).map_err(|e| format!("list {e:?}"))?.len(), 2);
    let tomb = git
        .reclaim_observed(&c, Default::default(), &Fault(false))
        .map_err(|e| format!("rename {e:?}"))?;
    assert!(tomb.starts_with(root.join("trees/.hex-trash")));
    fs::rename(&tomb, root.join("saved"))?;
    fs::create_dir(&tomb)?;
    drop(db);
    assert_eq!(
        Store::open(&root)
            .map_err(|e| format!("reopen {e:?}"))?
            .reap_worktrees(1)
            .map_err(|e| format!("reap {e:?}"))?,
        0
    );
    assert!(tomb.exists());
    Ok(())
}
#[test]
fn concurrent_delete_blocks_contending_mutation() -> Test {
    struct Pause(std::sync::Barrier);
    impl RenameObserver for Pause {
        fn before_rename(&self) -> std::io::Result<()> {
            self.0.wait();
            self.0.wait();
            Ok(())
        }
    }
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let db = Store::open(&root)?;
    let (gate, s) = host()?;
    let git = db.worktrees(&gate, &s);
    let shared = git.select(&main)?;
    let path = root.join("trees/a");
    git.create(&shared, &path, "a")?;
    let c = git.select(&path)?;
    let pause = Pause(std::sync::Barrier::new(2));
    std::thread::scope(|scope| -> Test {
        let child = scope.spawn(|| git.reclaim_observed(&c, Default::default(), &pause));
        pause.0.wait();
        let result = git.switch(&shared, "main");
        pause.0.wait();
        assert!(result.is_err());
        child.join().map_err(|_| "thread")??;
        Ok(())
    })?;
    git.switch(&shared, "main")?;
    Ok(())
}

#[test]
fn hook_approval_is_single_use_and_rechecks_inventory() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let db = Store::open(&root)?;
    let (gate, s) = host()?;
    let scm = db.worktrees(&gate, &s);
    let c = scm.select(&main)?;
    let plan = || scm.hooks(&c, Action::Push("origin".into()), true);
    let none = plan()?;
    scm.execute(&c, none, |cmd| {
        assert!(cmd.config.contains(&"core.hooksPath=/dev/null".to_owned()));
        assert_eq!(
            cmd.mandatory_config,
            [
                "core.fsmonitor=false",
                "gc.auto=0",
                "maintenance.auto=false",
                "protocol.ext.allow=never",
                "credential.helper="
            ]
        );
        Ok(())
    })?;
    let file = main.join(".git/hooks/pre-push");
    fs::write(&file, "fixture")?;
    let pending = plan()?;
    assert!(pending.pending().is_some());
    let deny = |_: Invocation| -> hex_daemon::Result<()> { Err(hex_daemon::Error::Invalid) };
    assert!(matches!(
        scm.execute(&c, pending, deny),
        Err(hex_daemon::Error::Denied)
    ));
    let approved = gate.approve_hooks(&s, plan()?)?;
    fs::write(&file, "changed")?;
    assert!(matches!(
        scm.execute(&c, approved, deny),
        Err(hex_daemon::Error::Denied)
    ));
    let approved = gate.approve_hooks(&s, plan()?)?;
    fs::rename(&file, main.join("old"))?;
    fs::write(&file, "changed")?;
    assert!(matches!(
        scm.execute(&c, approved, deny),
        Err(hex_daemon::Error::Denied)
    ));
    let approved = gate.approve_hooks(&s, plan()?)?;
    scm.execute(&c, approved, |cmd| {
        assert!(cmd.config.is_empty());
        assert_eq!(
            cmd.mandatory_config,
            [
                "core.fsmonitor=false",
                "gc.auto=0",
                "maintenance.auto=false",
                "protocol.ext.allow=never",
                "credential.helper="
            ]
        );
        Ok(())
    })?;
    git(&main, &["config", "core.hooksPath", "custom"])?;
    fs::create_dir(main.join("custom"))?;
    let approved = gate.approve_hooks(&s, plan()?)?;
    fs::write(main.join("custom/post-checkout"), "new")?;
    assert!(matches!(
        scm.execute(&c, approved, deny),
        Err(hex_daemon::Error::Denied)
    ));
    fs::write(main.join("setup"), "setup")?;
    git(&main, &["config", "hook.audit.command", "./setup"])?;
    git(&main, &["config", "hook.audit.event", "pre-push"])?;
    let setup = Action::Setup("setup".into());
    let pending = scm.hooks(&c, setup.clone(), true)?;
    assert!(pending.pending().ok_or("missing")?.hooks().len() >= 4);
    let disabled = scm.hooks(&c, setup, false)?;
    scm.execute(&c, disabled, |cmd| {
        assert!(cmd.config.contains(&"core.hooksPath=/dev/null".to_owned()));
        assert_eq!(
            cmd.mandatory_config,
            [
                "core.fsmonitor=false",
                "gc.auto=0",
                "maintenance.auto=false",
                "protocol.ext.allow=never",
                "credential.helper="
            ]
        );
        assert!(cmd.setup.is_none());
        Ok(())
    })?;
    let revoked = gate.approve_hooks(&s, plan()?)?;
    gate.rotate(&s)?;
    assert!(matches!(
        scm.execute(&c, revoked, deny),
        Err(hex_daemon::Error::Denied)
    ));
    Ok(())
}

use proptest::{prelude::*, test_runner::RngSeed};
proptest! {
 #![proptest_config(ProptestConfig{cases:10,rng_seed:RngSeed::Fixed(0x1515_2026_1214),failure_persistence:None,..Default::default()})]
 #[test]
 fn any_live_gate_prevents_tombstone_and_rotating_session_invalidates_directory(
 bit in 0..5usize, count in 1..=u32::MAX
 ){
 use hex_core::scm_worktree::{ReclaimPrecheck,GitMutationKind::*};
 let d=tempfile::tempdir()?;
 let root=d.path().canonicalize()?;
 let main=root.join("repo");
 repo(&main).map_err(|_|TestCaseError::fail("repo"))?;
 let db=Store::open(&root)?;
 let (gate,s)=host()?;
 let git=db.worktrees(&gate,&s);
 let shared=git.select(&main)?;
 let guard=git.turn(&shared)?;
 for op in [CheckoutBranch,Rebase,Reset,Rollback]{
 prop_assert!(git.check_mutation(&shared,op).is_err());
 }
 drop(guard);
 let path=root.join("trees/topic");
 git.create(&shared,&path,"topic")?;
 let c=git.select(&path)?;
 let mut live=ReclaimPrecheck::default();
 match bit{
 0=>live.active_turns=count,
 1=>live.pending_write_effects=count,
 2=>live.lock_holding_subprocesses=count,
 3=>live.unsaved_approvals=count,
 _=>live.is_symlink_target=true,
 }
 prop_assert!(git.reclaim(&c,live).is_err());
 gate.rotate(&s)?;
 prop_assert!(git.list(&c).is_err());
 prop_assert!(path.exists());
 }
}

#[test]
fn crash_between_git_renames_restores_original_and_releases_lease() -> Test {
    struct Die;
    impl RenameObserver for Die {
        fn moved(&self) {
            std::process::exit(72)
        }
    }
    if let Some(dir) = std::env::var_os("HX_TEST_GIT_ROOT") {
        let root = Path::new(&dir);
        let db = Store::open(root)?;
        let (gate, s) = host()?;
        let scm = db.worktrees(&gate, &s);
        let c = scm.select(&root.join("trees/topic"))?;
        scm.reclaim_observed(&c, Default::default(), &Die)?;
        return Err("no crash".into());
    }
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let db = Store::open(&root)?;
    let (gate, s) = host()?;
    let scm = db.worktrees(&gate, &s);
    let shared = scm.select(&main)?;
    let path = root.join("trees/topic");
    scm.create(&shared, &path, "topic")?;
    drop(db);
    let code = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "crash_between_git_renames_restores_original_and_releases_lease",
        ])
        .env("HX_TEST_GIT_ROOT", &root)
        .status()?
        .code();
    assert_eq!(code, Some(72));
    assert!(!path.exists());
    let db = Store::open(&root)?;
    assert!(path.is_dir());
    let scm = db.worktrees(&gate, &s);
    let c = scm.select(&path)?;
    assert_eq!(scm.list(&c)?.len(), 2);
    let tomb = scm.reclaim(&c, Default::default())?;
    assert!(tomb.exists());
    Ok(())
}

#[test]
fn approval_cannot_follow_retargeted_remote_or_setup_replacement() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let db = Store::open(&root)?;
    let (gate, s) = host()?;
    let scm = db.worktrees(&gate, &s);
    let c = scm.select(&main)?;
    let setup = main.join("setup");
    fs::write(&setup, "fixture")?;
    let hook = main.join(".git/hooks/reference-transaction");
    fs::write(&hook, "fixture")?;
    let push = Action::Push("origin".into());
    let plan = gate.approve_hooks(&s, scm.hooks(&c, push.clone(), true)?)?;
    git(&main, &["config", "remote.origin.url", "fixture-only"])?;
    let called = std::cell::Cell::new(false);
    let dispatch = |_: Invocation| {
        called.set(true);
        Ok(())
    };
    assert!(scm.execute(&c, plan, dispatch).is_err());
    let action = Action::Setup("setup".into());
    let plan = gate.approve_hooks(&s, scm.hooks(&c, action.clone(), true)?)?;
    fs::write(&setup, "changed")?;
    assert!(scm.execute(&c, plan, dispatch).is_err());
    assert!(!called.get());
    let plan = gate.approve_hooks(&s, scm.hooks(&c, action, true)?)?;
    scm.execute(&c, plan, |cmd| {
        assert_eq!(cmd.setup, Some(b"changed".to_vec()));
        Ok(())
    })?;
    fs::remove_file(&hook)?;
    std::os::unix::fs::symlink(&setup, hook)?;
    assert!(scm.hooks(&c, push, true).is_err());
    Ok(())
}

#[test]
fn switched_branch_moved_head_and_external_checkout_are_preserved() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    git(&main, &["branch", "other"])?;
    let db = Store::open(&root)?;
    let (gate, s) = host()?;
    let scm = db.worktrees(&gate, &s);
    let shared = scm.select(&main)?;
    scm.switch(&shared, "other")?;
    assert_eq!(scm.select(&main)?.spec().branch_name(), "other");
    let unmanaged = root.join("foreign");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--",
            unmanaged.to_str().ok_or("path")?,
            "main",
        ],
    )?;
    let linked = scm.select(&unmanaged)?;
    assert!(scm.reclaim(&linked, Default::default()).is_err());
    let path = root.join("trees/a");
    scm.create(&shared, &path, "topic")?;
    let managed = scm.select(&path)?;
    git(&path, &["commit", "--allow-empty", "-qm", "new work"])?;
    assert!(scm.reclaim(&managed, Default::default()).is_err());
    assert!(path.is_dir() && unmanaged.is_dir());
    Ok(())
}

#[test]
fn reopened_shared_checkout_cannot_split_identity_or_active_lease() -> Test {
    use hex_core::scm_worktree::GitMutationKind::*;
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let repo_path = root.join("repo");
    repo(&repo_path)?;
    let (gate, s) = host()?;
    let db = Store::open(&root)?;
    let old = db.worktrees(&gate, &s).select(&repo_path)?;
    drop(db);
    let db = Store::open(&root)?;
    let git = db.worktrees(&gate, &s);
    let current = git.select(&repo_path)?;
    for (a, b) in [(&old, &current), (&current, &old)] {
        let active = git.turn(a)?;
        assert!(git.switch(b, "main").is_err());
        for kind in [CheckoutBranch, Rebase, Rollback, Reset] {
            assert!(git.check_mutation(b, kind).is_err());
        }
        drop(active);
        git.switch(b, "main")?;
    }
    assert_eq!(old.spec().worktree_id(), current.spec().worktree_id());
    Ok(())
}

#[test]
fn managed_active_and_real_session_turn_fence_each_checkout() -> Test {
    use hex_core::scm_worktree::GitMutationKind::*;
    use hex_daemon::{ids::BackendId, memory::WorkspaceScope, store::Target};
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let (gate, s) = host()?;
    let db = Store::open(&root)?;
    let git = db.worktrees(&gate, &s);
    let shared = git.select(&main)?;
    let tree = root.join("managed/topic");
    git.create(&shared, &tree, "topic")?;
    for (dir, name) in [(&tree, "topic"), (&main, "main")] {
        let one = git.select(dir)?;
        let two = git.select(dir)?;
        let a = git.turn(&one)?;
        let check = || -> Test {
            assert!(git.switch(&two, name).is_err());
            for kind in [CheckoutBranch, Rebase, Rollback, Reset] {
                assert!(git.check_mutation(&two, kind).is_err());
            }
            Ok(())
        };
        check()?;
        drop(a);
        git.switch(&two, name)?;
        let bot = db.bot(&[BackendId::fresh()])?;
        let session = db.session(
            Target::Direct(bot),
            Some(WorkspaceScope::resolve(Some(dir))?),
        )?;
        let f = db.begin(session, bot)?;
        check()?;
        db.cancel(f)?;
        for kind in [CheckoutBranch, Rebase, Rollback, Reset] {
            git.check_mutation(&two, kind)?;
        }
        git.switch(&two, name)?;
    }
    Ok(())
}
#[test]
fn unsafe_cross_volume_stage_preserves_registration_and_both_leases() -> Test {
    use std::os::unix::fs::DirBuilderExt;
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let (gate, s) = host()?;
    let db = Store::open(&root)?;
    let git = db.worktrees(&gate, &s);
    let shared = git.select(&main)?;
    let tree = root.join("managed/topic");
    git.create(&shared, &tree, "topic")?;
    let c = git.select(&tree)?;
    let stage = root.join("managed/.hex-trash");
    fs::DirBuilder::new().mode(0o700).create(&stage)?;
    fs::write(stage.join(".git"), "unsafe")?;
    assert!(matches!(
        git.reclaim_observed(&c, Default::default(), &Fault(false)),
        Err(hex_daemon::Error::CrossVolumeRenameBlocked)
    ));
    assert_eq!(git.lifecycle(&c)?, hex_core::WorktreeLifecycle::Active);
    assert!(tree.join(".git").is_file());
    assert!(git.list(&shared)?.contains(&tree));
    git.switch(&c, "topic")?;
    git.switch(&shared, "main")?;
    drop(git.turn(&c)?);
    fs::remove_file(stage.join(".git"))?;
    assert!(
        git.reclaim_observed(&c, Default::default(), &Fault(false))?
            .is_dir()
    );
    Ok(())
}

fn rollback_fixture(fault: &dyn RenameObserver, occupied: bool) -> Test {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    fs::write(main.join("saved"), b"committed contents")?;
    git(&main, &["add", "saved"])?;
    git(&main, &["commit", "-qm", "fixture"])?;
    let (gate, s) = host()?;
    let db = Store::open(&root)?;
    let ctl = db.worktrees(&gate, &s);
    let shared = ctl.select(&main)?;
    let tree = root.join("managed/topic");
    ctl.create(&shared, &tree, "topic")?;
    let c = ctl.select(&tree)?;
    let meta = fs::read_to_string(tree.join(".git"))?;
    let admin = Path::new(meta.trim().strip_prefix("gitdir: ").ok_or("gitdir")?);
    let original = (tree.metadata()?.ino(), admin.metadata()?.ino());
    let stage = root.join("managed/.hex-trash");
    let dest = stage.join(c.spec().worktree_id().to_string());
    if occupied {
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&dest)?;
        fs::write(dest.join("protect"), b"prior occupant")?;
    }
    let result = ctl.reclaim_observed(&c, Default::default(), fault);
    assert!(
        matches!(result, Err(hex_daemon::Error::CrossVolumeRenameBlocked)),
        "{result:?}"
    );
    if occupied {
        assert_eq!(fs::read(dest.join("protect"))?, b"prior occupant");
        fs::rename(&dest, root.join("preserved"))?;
        std::os::unix::fs::symlink("absent", &dest)?;
        assert!(matches!(
            ctl.reclaim_observed(&c, Default::default(), fault),
            Err(hex_daemon::Error::CrossVolumeRenameBlocked)
        ));
        assert!(dest.symlink_metadata()?.is_symlink());
        fs::remove_file(dest)?;
    }
    assert_eq!(original, (tree.metadata()?.ino(), admin.metadata()?.ino()));
    assert_eq!(fs::read(tree.join("saved"))?, b"committed contents");
    assert_eq!(fs::read_to_string(tree.join(".git"))?, meta);
    assert_eq!(
        fs::read_to_string(admin.join("HEAD"))?.trim(),
        "ref: refs/heads/topic"
    );
    assert!(ctl.list(&shared)?.contains(&tree));
    assert_eq!(ctl.lifecycle(&c)?, hex_core::WorktreeLifecycle::Active);
    let q = rusqlite::Connection::open(root.join("main.sqlite"))?;
    assert_eq!(
        q.query_row(
            "SELECT (SELECT count(*) FROM worktree_trash)+(SELECT count(*) FROM worktree_history)",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    drop(q);
    ctl.switch(&shared, "main")?;
    ctl.switch(&c, "topic")?;
    drop(ctl.turn(&c)?);
    let tomb = ctl.reclaim_observed(&c, Default::default(), &Fault(false))?;
    assert_eq!(fs::read(tomb.join("saved"))?, b"committed contents");
    Ok(())
}
#[test]
fn occupied_fallback_target_is_preserved() -> Test {
    rollback_fixture(&Fault(false), true)
}

struct AdminFailure(Option<std::path::PathBuf>);
impl RenameObserver for AdminFailure {
    fn cross_volume(&self) -> bool {
        true
    }
    fn before_admin_rename(&self) -> std::io::Result<()> {
        if let Some(path) = &self.0 {
            fs::create_dir(path)?;
            fs::write(path.join("occupant"), b"mine")?;
        }
        Err(std::io::Error::from_raw_os_error(nix::libc::EXDEV))
    }
}
#[test]
fn metadata_exdev_can_only_report_blocked_after_proven_rollback() -> Test {
    rollback_fixture(&AdminFailure(None), false)
}
#[test]
fn occupied_original_after_metadata_exdev_stays_pending_and_never_reaped() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let main = root.join("repo");
    repo(&main)?;
    let (gate, s) = host()?;
    let db = Store::open(&root)?;
    let ctl = db.worktrees(&gate, &s);
    let shared = ctl.select(&main)?;
    let tree = root.join("managed/topic");
    ctl.create(&shared, &tree, "topic")?;
    let c = ctl.select(&tree)?;
    let dest = root
        .join("managed/.hex-trash")
        .join(c.spec().worktree_id().to_string());
    let meta = fs::read(tree.join(".git"))?;
    assert!(matches!(
        ctl.reclaim_observed(&c, Default::default(), &AdminFailure(Some(tree.clone()))),
        Err(hex_daemon::Error::OutcomeUnknown)
    ));
    drop(db);
    let db = Store::open(&root)?;
    assert_eq!(db.reap_worktrees(1)?, 0);
    assert_eq!(fs::read(dest.join(".git"))?, meta);
    assert_eq!(fs::read(tree.join("occupant"))?, b"mine");
    assert_eq!(
        db.worktrees(&gate, &s).lifecycle(&c)?,
        hex_core::WorktreeLifecycle::Quiescing
    );
    Ok(())
}

#[test]
fn inert_included_git_policy_is_applied_before_planning() -> Test {
    let d = tempfile::tempdir()?;
    let root = d.path().canonicalize()?;
    let path = root.join("repo");
    repo(&path)?;
    let db = Store::open(&root)?;
    let (gate, s) = host()?;
    let trees = db.worktrees(&gate, &s);
    let checkout = trees.select(&path)?;
    let include = root.join("fixture.config");
    git(
        &path,
        &["config", "include.path", include.to_str().ok_or("path")?],
    )?;
    fs::write(&include, "[remote \"a.b\"]\n url = fixture\n")?;
    trees.hooks(&checkout, Action::Push("local".into()), true)?;
    for (section, key, value) in [
        ("Core", "sshCommand", "inert"),
        ("core", "askPass", "inert"),
        ("core", "fsmonitor", "false"),
        ("core", "pager", "inert"),
        ("credential", "helper", ""),
        ("credential \"scope\"", "username", "fixture"),
        ("remote \"a.b\"", "receivepack", "inert"),
        ("remote \"a\"", "uploadpack", "inert"),
        ("protocol \"EXT\"", "allow", "never"),
        ("filter \"a\"", "clean", "inert"),
        ("submodule \"a.b\"", "update", "none"),
        ("diff", "external", "inert"),
        ("alias", "foo", "inert"),
        ("remote \"a\"", "url", "ext::"),
        ("url \"ext::\"", "insteadOf", "fixture"),
        ("url \"fixture\"", "insteadOf", "ext::"),
    ] {
        fs::write(&include, format!("[{section}]\n {key} = {value}\n"))?;
        assert!(
            matches!(
                trees.hooks(&checkout, Action::Push("local".into()), true),
                Err(hex_daemon::Error::Denied)
            ),
            "{section}.{key}"
        );
    }
    Ok(())
}
