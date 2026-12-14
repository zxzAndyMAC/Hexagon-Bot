use hex_daemon::memory::*;
use std::process::Command;
type Test = Result<(), Box<dyn std::error::Error>>;
#[test]
fn real_worktree_shares_git_scope_and_plain_directory_does_not() -> Test {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let git = |args: &[&str]| {
        Command::new("/usr/bin/git")
            .env_clear()
            .env("HOME", root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(root)
            .args(args)
            .output()
    };
    assert!(git(&["init", "main"])?.status.success());
    assert!(
        git(&[
            "-C",
            "main",
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=f@example.test",
            "commit",
            "--allow-empty",
            "-m",
            "fixture"
        ])?
        .status
        .success()
    );
    assert!(
        git(&["-C", "main", "worktree", "add", "../other"])?
            .status
            .success()
    );
    let main = WorkspaceScope::resolve(Some(&root.join("main")))?;
    assert!(matches!(main, WorkspaceScope::GitRepo(_)));
    assert_eq!(main, WorkspaceScope::resolve(Some(&root.join("other")))?);
    assert!(matches!(
        WorkspaceScope::resolve(Some(root))?,
        WorkspaceScope::Directory(_)
    ));
    assert_eq!(WorkspaceScope::resolve(None)?, WorkspaceScope::Unbound);
    Ok(())
}

use hex_daemon::store::{Store, Target};
fn bind(db: &Store, path: &std::path::Path) -> Test {
    use hex_daemon::auth::{AppKey, AuthGate};
    let gate = AuthGate::new([11; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([11; 32]).prove(challenge.bytes());
    let s = gate.accept(challenge, &proof)?;
    db.bind_directory(&gate, &s, path)?;
    Ok(())
}
#[test]
fn secrets_never_reach_markdown_or_search_and_workspace_is_isolated() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    bind(&db, dir.path())?;
    let bot = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let local = db.session(
        Target::Direct(bot),
        Some(WorkspaceScope::resolve(Some(dir.path()))?),
    )?;
    let unbound = db.session(Target::Direct(bot), None)?;
    let view = db.memory(local, bot)?;
    let other = db.memory(unbound, bot)?;
    for text in [
        "token = synthetic",
        "sk-testfixture",
        "Bearer fake",
        "-----BEGIN PRIVATE KEY-----",
        "N3s1Dg6cH0yZQ5/LpXv8A+fe",
        "https://example.invalid",
    ] {
        assert!(view.save(Domain::Workspace, text, None).is_err());
    }
    assert!(other.save(Domain::Workspace, "private", None).is_err());
    view.save(Domain::Workspace, "prefer local builds", None)?;
    assert_eq!(view.search(Some("builds"))?.len(), 1);
    assert!(other.search(None)?.is_empty());
    let md = std::fs::read_to_string(dir.path().join("memory.md"))?;
    assert!(md.contains("prefer local builds"));
    assert!(!md.contains("synthetic"));
    assert_eq!(view.search(None)?.len(), 1);
    Ok(())
}

#[test]
fn supersession_is_scoped_and_tombstones_hide_everywhere_until_undo() -> Test {
    use Domain::*;
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    bind(&db, dir.path())?;
    let bot = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let session = db.session(
        Target::Group(db.group(&[bot])?),
        Some(WorkspaceScope::resolve(Some(dir.path()))?),
    )?;
    let m = db.memory(session, bot)?;
    let first = m.save(Workspace, "obsolete", None)?;
    assert!(m.save(Soul, "wrong", Some(first)).is_err());
    let id = m.save(Workspace, "workspace", Some(first))?;
    for (domain, value) in [
        (UserPreference, "user"),
        (GroupConvention, "group"),
        (BotExperience, "bot"),
        (Instruction, "instruction"),
        (Soul, "soul"),
    ] {
        m.save(domain, value, None)?;
    }
    assert_eq!(
        m.search(None)?
            .into_iter()
            .map(|e| e.body)
            .collect::<Vec<_>>(),
        ["instruction", "soul", "workspace", "group", "bot", "user"]
    );
    m.delete(Workspace, id)?;
    assert!(m.search(Some("workspace"))?.is_empty());
    assert!(m.search(Some("obsolete"))?.is_empty());
    assert!(!std::fs::read_to_string(dir.path().join("memory.md"))?.contains("workspace"));
    drop(m);
    drop(db);
    let db = Store::open(dir.path())?;
    let m = db.memory(session, bot)?;
    assert_eq!(m.search(None)?.len(), 5);
    m.undo(Workspace, id)?;
    assert_eq!(m.search(Some("workspace"))?.len(), 1);
    assert!(can_undo(1, 5000));
    assert!(!can_undo(1, 5001));
    assert!(!can_undo(1, 0));
    Ok(())
}

#[test]
fn punctuation_cannot_split_a_high_entropy_credential_into_public_words() {
    assert!(validate("keep A9!k7$g2@Zt5%Q1h").is_err());
    assert!(validate("prefer local builds").is_ok());
}

#[test]
fn startup_refuses_poisoned_legacy_memory_before_publishing() -> Test {
    let dir = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    let bot = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let session = db.session(Target::Direct(bot), None)?;
    let id = db
        .memory(session, bot)?
        .save(Domain::Soul, "trusted history", None)?;
    drop(db);
    // An older importer left unsanitized data on disk.
    rusqlite::Connection::open(dir.path().join("main.sqlite"))?.execute(
        "UPDATE memories SET body='token = synthetic' WHERE id=?",
        [id],
    )?;
    let result = Store::open(dir.path());
    assert!(!std::fs::read_to_string(dir.path().join("memory.md"))?.contains("synthetic"));
    assert!(result.is_err());
    Ok(())
}

#[test]
fn projections_revalidate_undo_and_replacement_and_skip_clean_rewrites() -> Test {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir()?;
    let md = dir.path().join("memory.md");
    let db = Store::open(dir.path())?;
    let b = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let s = db.session(Target::Direct(b), None)?;
    let m = db.memory(s, b)?;
    let id = m.save(Domain::Soul, "safe", None)?;
    m.delete(Domain::Soul, id)?;
    let legacy = rusqlite::Connection::open(dir.path().join("main.sqlite"))?;
    legacy.execute(
        "UPDATE memories SET body='password: synthetic' WHERE id=?",
        [id],
    )?;
    assert!(m.undo(Domain::Soul, id).is_err());
    assert!(m.search(Some("synthetic"))?.is_empty());
    let other = m.save(Domain::Soul, "old", None)?;
    legacy.execute(
        "UPDATE memories SET body='token: synthetic' WHERE id=?",
        [other],
    )?;
    assert!(m.search(None).is_err());
    assert!(
        m.save(Domain::Soul, "secret = synthetic", Some(other))
            .is_err()
    );
    assert!(m.save(Domain::Soul, "unrelated", None).is_err());
    m.save(Domain::Soul, "clean", Some(other))?;
    assert_eq!(m.search(None)?.len(), 1);
    assert!(!std::fs::read_to_string(&md)?.contains("synthetic"));
    let file = std::fs::File::open(&md)?;
    drop(m);
    drop(db);
    drop(legacy);
    drop(Store::open(dir.path())?);
    assert_eq!(file.metadata()?.ino(), md.metadata()?.ino());
    Ok(())
}

#[test]
fn bound_workspaces_remain_private_across_reopen_until_explicit_global_write() -> Test {
    let dir = tempfile::tempdir()?;
    let left = tempfile::tempdir()?;
    let right = tempfile::tempdir()?;
    let db = Store::open(dir.path())?;
    bind(&db, left.path())?;
    bind(&db, right.path())?;
    let bot = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let a = db.session(
        Target::Direct(bot),
        Some(WorkspaceScope::resolve(Some(left.path()))?),
    )?;
    let b = db.session(
        Target::Direct(bot),
        Some(WorkspaceScope::resolve(Some(right.path()))?),
    )?;
    let id = db
        .memory(a, bot)?
        .save(Domain::Workspace, "orchard", None)?;
    db.memory(b, bot)?.save(Domain::Workspace, "coast", None)?;
    assert!(
        db.memory(a, bot)?
            .save(Domain::UserPreference, "orchard", Some(id))
            .is_err()
    );
    drop(db);
    let db = Store::open(dir.path())?;
    for (mine, local, hidden) in [(a, "orchard", "coast"), (b, "coast", "orchard")] {
        let view = db.memory(mine, bot)?;
        assert_eq!(view.search(None)?.len(), 1);
        assert_eq!(view.search(Some(local))?[0].body, local);
        assert!(view.search(Some(hidden))?.is_empty());
    }
    db.memory(a, bot)?
        .save(Domain::UserPreference, "metric units", None)?;
    drop(db);
    let db = Store::open(dir.path())?;
    for mine in [a, b] {
        let view = db.memory(mine, bot)?;
        assert_eq!(view.search(None)?.len(), 2);
        assert_eq!(view.search(Some("metric"))?[0].body, "metric units");
    }
    Ok(())
}
#[test]
fn scope_alone_cannot_mint_memory_authority() -> Test {
    let d = tempfile::tempdir()?;
    let db = Store::open(d.path())?;
    let b = db.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let s = db.session(
        Target::Direct(b),
        Some(WorkspaceScope::resolve(Some(d.path()))?),
    )?;
    let memory = db.memory(s, b)?;
    assert!(
        memory
            .save(Domain::Workspace, "must be denied", None)
            .is_err()
    );
    memory.save(Domain::UserPreference, "allowed", None)?;
    assert_eq!(memory.search(None)?.len(), 1);
    Ok(())
}
