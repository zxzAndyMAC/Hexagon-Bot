//! End-to-end integration tests for Demo v3.8 `V38-DAEMON-TREE-OPS`:
//! - Directory tree CRUD (`CreateWorkspaceEntry`, `RenameWorkspaceEntry`)
//! - Native Trash inspect & one-time 30s `TrashProof` (`INV-V38-TREE-01`)
//! - Two-stage streaming external drop import (`INV-V38-DROP-01`, `INV-V38-DROP-02`)

use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    ClientFrame, CommandRequest as C, CommandResponse as A, CommitDroppedImportDecision,
    DropConflictResolution, ErrorCode, QueryRequest as Q, QueryResponse as R, ServerFrame,
    SessionId, SessionSummary, SessionTarget, WorkspaceEntryKind, WorkspaceScopeId,
};
use rusqlite::Connection;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: [u8; 32] = [38; 32];

fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let p = parent.join(name);
    fs::create_dir_all(&p)?;
    fs::set_permissions(&p, fs::Permissions::from_mode(0o700))?;
    Ok(p)
}

struct Fixture {
    _tmp: TempDir,
    home: PathBuf,
    repo: PathBuf,
    other_repo: PathBuf,
    external: PathBuf,
    sock: PathBuf,
    handle: Option<JoinHandle<hex_daemon::Result<()>>>,
}

impl Fixture {
    fn start() -> Test<Self> {
        let tmp = tempfile::Builder::new()
            .prefix("hx-v38-tree-")
            .tempdir_in("/private/tmp")?;
        let base = tmp.path().canonicalize()?;
        let home = private_dir(&base, "home")?;
        for rel in [".hexagon", ".hexagon/v2", ".hexagon/v2/run"] {
            private_dir(&home, rel)?;
        }
        let repo = private_dir(&home, "repo")?;
        let other_repo = private_dir(&home, "other_repo")?;
        let external = private_dir(&base, "external")?;
        let git_status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()?;
        assert!(git_status.success(), "git init failed");
        fs::write(repo.join(".env"), "SECRET=topsecret\n")?;
        fs::write(repo.join("README.md"), "hello v38\n")?;
        fs::write(other_repo.join("other.txt"), "other\n")?;

        let services = HostServices::default().with_home_dir(home.clone());
        let run = home.join(".hexagon/v2/run");
        let sock = run.join("daemon.sock");
        let handle = thread::spawn(move || serve_host(&run, KEY, services));
        Ok(Self {
            _tmp: tmp,
            home,
            repo,
            other_repo,
            external,
            sock,
            handle: Some(handle),
        })
    }

    fn client(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match Client::connect(&self.sock, &AppKey::new(KEY)) {
                Ok(c) => return Ok(c),
                Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn db_path(&self) -> PathBuf {
        self.home.join(".hexagon/v2/db/main.sqlite")
    }

    fn set_session_running(&self, session_id: &SessionId, running: bool) -> Test {
        let conn = Connection::open(self.db_path())?;
        let raw: String = conn.query_row(
            "SELECT body FROM wire_records WHERE kind='SessionSummary' AND id=?1",
            [session_id.as_str()],
            |r| r.get(0),
        )?;
        let mut summary: SessionSummary = serde_json::from_str(&raw)?;
        summary.is_running = running;
        let updated = serde_json::to_string(&summary)?;
        conn.execute(
            "UPDATE wire_records SET body=?1 WHERE kind='SessionSummary' AND id=?2",
            rusqlite::params![updated, session_id.as_str()],
        )?;
        Ok(())
    }

    fn bind_and_create_session(
        &self,
        c: &mut Client,
        dir: &Path,
    ) -> Test<(SessionId, WorkspaceScopeId)> {
        let R::BotList { bots } = query(c, Q::ListBots)? else {
            return Err("ListBots failed".into());
        };
        let bot = bots.into_iter().next().ok_or("missing default bot")?;
        let A::WorkspaceBound { scope } = command(
            c,
            C::BindWorkspacePath {
                raw_path: dir.to_string_lossy().into_owned(),
            },
        )?
        else {
            return Err("BindWorkspacePath failed".into());
        };
        let scope_id = scope.scope_id().cloned().ok_or("unbound scope")?;
        let A::SessionCreated { session } = command(
            c,
            C::CreateSession {
                title: Some("v38-tree".into()),
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: scope,
                is_instant: false,
            },
        )?
        else {
            return Err("CreateSession failed".into());
        };
        Ok((session.session_id, scope_id))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            if let Ok(mut c) = self.client() {
                let _ = c.request(&Request::Shutdown);
            }
            let _ = h.join();
        }
    }
}

fn send_cmd(c: &mut Client, cmd: C) -> Test<ServerFrame> {
    Ok(c.ping(ClientFrame::Command {
        request_id: fresh_id().into(),
        command: cmd,
    })?)
}

fn send_query(c: &mut Client, q: Q) -> Test<ServerFrame> {
    Ok(c.ping(ClientFrame::Query {
        request_id: fresh_id().into(),
        query: q,
    })?)
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    let dbg = format!("{cmd:?}");
    match send_cmd(c, cmd)? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command error ({dbg}): {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    match send_query(c, q)? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query error: {frame:?}").into()),
    }
}

fn expect_err_code(frame: ServerFrame) -> Test<ErrorCode> {
    match frame {
        ServerFrame::Error { error, .. } => Ok(error.code),
        other => Err(format!("expected Error frame, got {other:?}").into()),
    }
}

#[test]
fn tree_crud_create_rename_security_and_active_turn_lock() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_and_create_session(&mut c, &fx.repo)?;

    // 1. Create dir & nested file succeed
    let ack = command(
        &mut c,
        C::CreateWorkspaceEntry {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "src".into(),
            kind: WorkspaceEntryKind::Directory,
        },
    )?;
    assert_eq!(
        ack,
        A::WorkspaceEntryCreated {
            scope_id: scope_id.clone(),
            rel_path: "src".into(),
            kind: WorkspaceEntryKind::Directory,
        }
    );
    command(
        &mut c,
        C::CreateWorkspaceEntry {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "src/alpha.txt".into(),
            kind: WorkspaceEntryKind::File,
        },
    )?;
    assert!(fx.repo.join("src/alpha.txt").is_file());

    // 2. Overwrite existing file, dir, and dangling symlink all return Conflict
    symlink(fx.external.join("missing"), fx.repo.join("dangling_link"))?;
    for (path, kind) in [
        ("src/alpha.txt", WorkspaceEntryKind::File),
        ("src", WorkspaceEntryKind::Directory),
        ("src", WorkspaceEntryKind::File),
        ("dangling_link", WorkspaceEntryKind::File),
        ("dangling_link", WorkspaceEntryKind::Directory),
    ] {
        let code = expect_err_code(send_cmd(
            &mut c,
            C::CreateWorkspaceEntry {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: path.into(),
                kind,
            },
        )?)?;
        assert_eq!(code, ErrorCode::Conflict, "path={path}");
    }

    // 3. Forbidden paths (.git, .GIT, .env, traversal, symlink parent dir) fail closed
    symlink(&fx.external, fx.repo.join("link_dir"))?;
    for bad in [
        ".git/pwn",
        ".GIT/pwn",
        ".env",
        "../escape.txt",
        "link_dir/new.txt",
    ] {
        let code = expect_err_code(send_cmd(
            &mut c,
            C::CreateWorkspaceEntry {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: bad.into(),
                kind: WorkspaceEntryKind::File,
            },
        )?)?;
        assert!(
            matches!(code, ErrorCode::Unauthorized | ErrorCode::ValidationFailed),
            "bad={bad} got {code:?}"
        );
    }
    assert!(!fx.external.join("new.txt").exists());

    // 4. Rename: normal rename, same-dir case-only rename, and cross-dir move
    fs::write(fx.repo.join("src/alpha.txt"), "payload-1")?;
    command(
        &mut c,
        C::RenameWorkspaceEntry {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            from_rel_path: "src/alpha.txt".into(),
            to_rel_path: "src/Alpha.txt".into(),
        },
    )?;
    assert_eq!(
        fs::read_to_string(fx.repo.join("src/Alpha.txt"))?,
        "payload-1"
    );

    command(
        &mut c,
        C::CreateWorkspaceEntry {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "dest".into(),
            kind: WorkspaceEntryKind::Directory,
        },
    )?;
    command(
        &mut c,
        C::RenameWorkspaceEntry {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            from_rel_path: "src/Alpha.txt".into(),
            to_rel_path: "dest/moved.txt".into(),
        },
    )?;
    assert!(!fx.repo.join("src/Alpha.txt").exists());
    assert_eq!(
        fs::read_to_string(fx.repo.join("dest/moved.txt"))?,
        "payload-1"
    );

    // 5. Rename refusals: overwrite existing, .git, root, ancestor into descendant, symlink parent
    let overwrite_code = expect_err_code(send_cmd(
        &mut c,
        C::RenameWorkspaceEntry {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            from_rel_path: "dest/moved.txt".into(),
            to_rel_path: "README.md".into(),
        },
    )?)?;
    assert_eq!(overwrite_code, ErrorCode::Conflict);

    for (from, to) in [
        (".git", "git_moved"),
        (".GIT", "git_moved"),
        ("", "x"),
        (".", "x"),
        ("dest", "dest/sub"),
        ("dest/moved.txt", "link_dir/escape.txt"),
        ("dest/moved.txt", ".env.local"),
    ] {
        let code = expect_err_code(send_cmd(
            &mut c,
            C::RenameWorkspaceEntry {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                from_rel_path: from.into(),
                to_rel_path: to.into(),
            },
        )?)?;
        assert!(
            matches!(
                code,
                ErrorCode::Unauthorized | ErrorCode::ValidationFailed | ErrorCode::Conflict
            ),
            "rename {from}->{to} got {code:?}"
        );
    }

    // 6. Active turn lock on workspace blocks Create & Rename
    fx.set_session_running(&sid, true)?;
    assert_eq!(
        expect_err_code(send_cmd(
            &mut c,
            C::CreateWorkspaceEntry {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: "blocked.txt".into(),
                kind: WorkspaceEntryKind::File,
            },
        )?)?,
        ErrorCode::Conflict
    );
    assert_eq!(
        expect_err_code(send_cmd(
            &mut c,
            C::RenameWorkspaceEntry {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                from_rel_path: "dest/moved.txt".into(),
                to_rel_path: "dest/blocked.txt".into(),
            },
        )?)?,
        ErrorCode::Conflict
    );
    fx.set_session_running(&sid, false)?;
    Ok(())
}

#[test]
fn trash_inspect_and_prepare_proof_invariants() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_and_create_session(&mut c, &fx.repo)?;

    // Setup: file, symlink to external dir with files, small dir, and >1,000 item dir
    let ext_dir = private_dir(&fx.external, "ext_target")?;
    for i in 0..5 {
        fs::write(ext_dir.join(format!("e{i}.txt")), "ext")?;
    }
    symlink(&ext_dir, fx.repo.join("sym_to_ext"))?;
    let small_dir = fx.repo.join("small");
    fs::create_dir_all(small_dir.join("sub"))?;
    fs::write(small_dir.join("a.txt"), "a")?;
    fs::write(small_dir.join("sub/b.txt"), "b")?;
    symlink(&ext_dir, small_dir.join("inner_sym"))?;

    let big_dir = fx.repo.join("big");
    fs::create_dir_all(&big_dir)?;
    for i in 0..1_050 {
        fs::write(big_dir.join(format!("f{i:04}.txt")), "x")?;
    }

    // Inspect regular file
    let R::WorkspaceEntryTrashInfo { info, .. } = query(
        &mut c,
        Q::InspectWorkspaceEntryForTrash {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "README.md".into(),
        },
    )?
    else {
        return Err("expected WorkspaceEntryTrashInfo".into());
    };
    assert!(!info.is_dir && !info.is_symlink && info.descendant_count == 0 && !info.count_capped);

    // Inspect symlink -> NEVER follow!
    let R::WorkspaceEntryTrashInfo { info, .. } = query(
        &mut c,
        Q::InspectWorkspaceEntryForTrash {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "sym_to_ext".into(),
        },
    )?
    else {
        return Err("expected WorkspaceEntryTrashInfo".into());
    };
    assert!(!info.is_dir && info.is_symlink && info.descendant_count == 0 && !info.count_capped);

    // Inspect small dir (sub + a.txt + b.txt + inner_sym = 4; inner_sym NOT followed!)
    let R::WorkspaceEntryTrashInfo { info, .. } = query(
        &mut c,
        Q::InspectWorkspaceEntryForTrash {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "small".into(),
        },
    )?
    else {
        return Err("expected WorkspaceEntryTrashInfo".into());
    };
    assert!(info.is_dir && !info.is_symlink && info.descendant_count == 4 && !info.count_capped);

    // Inspect >1,000 item dir -> capped at 1,000
    let R::WorkspaceEntryTrashInfo { info, .. } = query(
        &mut c,
        Q::InspectWorkspaceEntryForTrash {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: "big".into(),
        },
    )?
    else {
        return Err("expected WorkspaceEntryTrashInfo".into());
    };
    assert!(info.is_dir && !info.is_symlink && info.descendant_count == 1_000 && info.count_capped);

    // PrepareWorkspaceTrash: forbidden targets fail closed
    for forbidden in ["", ".", ".git", ".git/HEAD", ".env"] {
        let reply = c.request(&Request::PrepareWorkspaceTrash {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            rel_path: forbidden.into(),
        })?;
        assert!(matches!(reply, Reply::Rejected), "forbidden={forbidden}");
    }

    // PrepareWorkspaceTrash: regular file, dir, and symlink return exact lstat identities
    let repo_meta = fs::symlink_metadata(&fx.repo)?;
    let readme_meta = fs::symlink_metadata(fx.repo.join("README.md"))?;
    let Reply::WorkspaceTrashPrepared(p_file) = c.request(&Request::PrepareWorkspaceTrash {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "README.md".into(),
    })?
    else {
        return Err("expected WorkspaceTrashPrepared for README.md".into());
    };
    assert_eq!(
        p_file.canonical_path,
        fx.repo.join("README.md").to_string_lossy()
    );
    assert_eq!(p_file.dev.get(), readme_meta.dev());
    assert_eq!(p_file.ino.get(), readme_meta.ino());
    assert_eq!(p_file.parent_dev.get(), repo_meta.dev());
    assert_eq!(p_file.parent_ino.get(), repo_meta.ino());
    assert!(!p_file.is_dir && !p_file.is_symlink);

    let sym_meta = fs::symlink_metadata(fx.repo.join("sym_to_ext"))?;
    let ext_meta = fs::symlink_metadata(&ext_dir)?;
    let Reply::WorkspaceTrashPrepared(p_sym) = c.request(&Request::PrepareWorkspaceTrash {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "sym_to_ext".into(),
    })?
    else {
        return Err("expected WorkspaceTrashPrepared for sym_to_ext".into());
    };
    assert_eq!(
        p_sym.canonical_path,
        fx.repo.join("sym_to_ext").to_string_lossy()
    );
    assert_eq!(p_sym.dev.get(), sym_meta.dev());
    assert_eq!(p_sym.ino.get(), sym_meta.ino());
    assert_ne!(p_sym.ino.get(), ext_meta.ino());
    assert!(!p_sym.is_dir && p_sym.is_symlink);

    let dir_meta = fs::symlink_metadata(fx.repo.join("small"))?;
    let Reply::WorkspaceTrashPrepared(p_dir) = c.request(&Request::PrepareWorkspaceTrash {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "small".into(),
    })?
    else {
        return Err("expected WorkspaceTrashPrepared for small".into());
    };
    assert_eq!(p_dir.dev.get(), dir_meta.dev());
    assert_eq!(p_dir.ino.get(), dir_meta.ino());
    assert!(p_dir.is_dir && !p_dir.is_symlink);

    // Active turn lock blocks PrepareWorkspaceTrash
    fx.set_session_running(&sid, true)?;
    let blocked = c.request(&Request::PrepareWorkspaceTrash {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "README.md".into(),
    })?;
    assert!(matches!(blocked, Reply::Conflict(msg) if msg.contains("busy")));
    fx.set_session_running(&sid, false)?;
    Ok(())
}

#[test]
fn drop_import_zero_conflict_filtering_budgets_cycle_and_large_streaming() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_and_create_session(&mut c, &fx.repo)?;

    // 1. Zero-conflict nested dir + large (>256 KiB, 5 x 64 KiB chunks) + symlink/.env/.git/.hexignore filtering
    let drop_dir = private_dir(&fx.external, "bundle")?;
    fs::create_dir_all(drop_dir.join("sub"))?;
    fs::create_dir_all(drop_dir.join(".git"))?;
    fs::write(drop_dir.join(".git/config"), "evil")?;
    fs::write(drop_dir.join(".env"), "SECRET=1")?;
    fs::write(drop_dir.join(".hexignore"), "*.secret\n")?;
    symlink(fx.repo.join("README.md"), drop_dir.join("sym_file"))?;
    fs::write(drop_dir.join("sub/hello.txt"), "nested-ok")?;
    let large_payload: Vec<u8> = (0..(320 * 1024)).map(|i| ((i * 31) % 251) as u8).collect();
    let expected_large_sha = hex_core::sha256(&large_payload).to_hex();
    fs::write(drop_dir.join("large.bin"), &large_payload)?;

    let Reply::DroppedImportStaged(staged) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![drop_dir.clone()],
    })?
    else {
        return Err("expected DroppedImportStaged".into());
    };
    assert!(staged.auto_committed);
    assert_eq!(staged.imported_count, 2);
    assert_eq!(staged.skipped_symlink_count, 1);
    assert_eq!(staged.skipped_protected_count, 3); // .git, .env, .hexignore
    assert!(staged.conflicts.is_empty());
    assert_eq!(
        fs::read_to_string(fx.repo.join("bundle/sub/hello.txt"))?,
        "nested-ok"
    );
    let copied_large = fs::read(fx.repo.join("bundle/large.bin"))?;
    assert_eq!(hex_core::sha256(&copied_large).to_hex(), expected_large_sha);
    assert!(!fx.repo.join("bundle/.git").exists());
    assert!(!fx.repo.join("bundle/.env").exists());
    assert!(!fx.repo.join("bundle/.hexignore").exists());
    assert!(!fx.repo.join("bundle/sym_file").exists());

    // 2. Ancestor inode cycle detection (dragging workspace root into its own subdir)
    fs::create_dir_all(fx.repo.join("inner"))?;
    let cycle_reply = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "inner".into(),
        source_paths: vec![fx.repo.clone()],
    })?;
    assert!(matches!(cycle_reply, Reply::Rejected));

    // 3. Budget caps: top_level_items > 128 and max_depth > 16
    let many_dir = private_dir(&fx.external, "many")?;
    let mut top_sources = Vec::new();
    for i in 0..129 {
        let p = many_dir.join(format!("m{i}.txt"));
        fs::write(&p, "x")?;
        top_sources.push(p);
    }
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            target_rel_dir: "".into(),
            source_paths: top_sources,
        })?,
        Reply::Rejected
    ));

    let deep_root = private_dir(&fx.external, "deep")?;
    let mut cur = deep_root.clone();
    for d in 0..17 {
        cur = cur.join(format!("d{d}"));
        fs::create_dir_all(&cur)?;
    }
    fs::write(cur.join("leaf.txt"), "too-deep")?;
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            target_rel_dir: "".into(),
            source_paths: vec![deep_root],
        })?,
        Reply::Rejected
    ));

    let too_many_files = private_dir(&fx.external, "too_many_files")?;
    for i in 0..501 {
        fs::write(too_many_files.join(format!("n{i:04}.txt")), "x")?;
    }
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            target_rel_dir: "".into(),
            source_paths: vec![too_many_files],
        })?,
        Reply::Rejected
    ));
    Ok(())
}

#[test]
fn drop_import_conflicts_keep_both_skip_overwrite_cas_and_security() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_and_create_session(&mut c, &fx.repo)?;
    let (other_sid, other_scope) = fx.bind_and_create_session(&mut c, &fx.other_repo)?;

    // Prepare existing files in workspace
    fs::write(fx.repo.join("note.txt"), "orig-note")?;
    fs::write(fx.repo.join("Note (1).txt"), "existing-copy-1")?;
    fs::write(fx.repo.join("skip_me.txt"), "orig-skip")?;
    fs::write(fx.repo.join("ow_ok.txt"), "orig-ow-ok")?;
    fs::write(fx.repo.join("ow_cas.txt"), "orig-ow-cas")?;

    // Prepare external source files
    let src_dir = private_dir(&fx.external, "conflicts")?;
    let s_note = src_dir.join("note.txt");
    let s_skip = src_dir.join("skip_me.txt");
    let s_ow_ok = src_dir.join("ow_ok.txt");
    let s_ow_cas = src_dir.join("ow_cas.txt");
    fs::write(&s_note, "new-note")?;
    fs::write(&s_skip, "new-skip")?;
    fs::write(&s_ow_ok, "new-ow-ok")?;
    fs::write(&s_ow_cas, "new-ow-cas")?;

    // Stage 1: conflicts returned, zero absolute host path leaked
    let Reply::DroppedImportStaged(staged) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![
            s_note.clone(),
            s_skip.clone(),
            s_ow_ok.clone(),
            s_ow_cas.clone(),
        ],
    })?
    else {
        return Err("expected staged conflicts".into());
    };
    assert!(!staged.auto_committed);
    assert_eq!(staged.conflicts.len(), 4);
    let staged_json = serde_json::to_string(&staged)?;
    assert!(!staged_json.contains(&fx.external.to_string_lossy().to_string()));

    // Cross-session and cross-scope commit attempts fail closed without consuming batch
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: staged.batch_id.clone(),
            session_id: other_sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Skip),
            overrides: vec![],
        })?,
        Reply::Rejected
    ));
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: staged.batch_id.clone(),
            session_id: sid.clone(),
            scope_id: other_scope.clone(),
            default_action: Some(DropConflictResolution::Skip),
            overrides: vec![],
        })?,
        Reply::Rejected
    ));

    // Mutate `ow_cas.txt` between Stage 1 and Stage 2 -> CAS must abort overwrite!
    fs::write(fx.repo.join("ow_cas.txt"), "concurrent-ai-edit")?;

    let Reply::DroppedImportCommitted(committed) = c.request(&Request::CommitDroppedImport {
        batch_id: staged.batch_id.clone(),
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        default_action: Some(DropConflictResolution::Overwrite),
        overrides: vec![
            CommitDroppedImportDecision {
                rel_path: "note.txt".into(),
                resolution: DropConflictResolution::KeepBoth,
                expected_sha256: None,
            },
            CommitDroppedImportDecision {
                rel_path: "skip_me.txt".into(),
                resolution: DropConflictResolution::Skip,
                expected_sha256: None,
            },
        ],
    })?
    else {
        return Err("expected DroppedImportCommitted".into());
    };
    assert_eq!(committed.imported_count, 2); // note (2).txt + ow_ok.txt
    assert_eq!(
        committed.conflict_aborted_paths,
        vec!["ow_cas.txt".to_string()]
    );
    // KeepBoth skipped existing case-insensitive "Note (1).txt" -> created "note (2).txt"
    assert_eq!(fs::read_to_string(fx.repo.join("note.txt"))?, "orig-note");
    assert_eq!(
        fs::read_to_string(fx.repo.join("note (2).txt"))?,
        "new-note"
    );
    assert_eq!(
        fs::read_to_string(fx.repo.join("skip_me.txt"))?,
        "orig-skip"
    );
    assert_eq!(fs::read_to_string(fx.repo.join("ow_ok.txt"))?, "new-ow-ok");
    // CAS mismatch preserved concurrent edit untouched
    assert_eq!(
        fs::read_to_string(fx.repo.join("ow_cas.txt"))?,
        "concurrent-ai-edit"
    );

    // Replay commit of consumed batch_id fails closed
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: staged.batch_id.clone(),
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::KeepBoth),
            overrides: vec![],
        })?,
        Reply::Rejected
    ));

    // Source tampering between Stage 1 and Stage 2 (symlink swap AND inode swap) fails closed
    let tamper_src = src_dir.join("tamper.txt");
    fs::write(&tamper_src, "original-source")?;
    fs::write(fx.repo.join("tamper.txt"), "existing-dest")?;
    let Reply::DroppedImportStaged(t_stage) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![tamper_src.clone()],
    })?
    else {
        return Err("expected staged tamper conflict".into());
    };
    fs::remove_file(&tamper_src)?;
    symlink(fx.repo.join(".env"), &tamper_src)?;
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: t_stage.batch_id,
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Overwrite),
            overrides: vec![],
        })?,
        Reply::Rejected
    ));
    assert_eq!(
        fs::read_to_string(fx.repo.join("tamper.txt"))?,
        "existing-dest"
    );

    // Inode swap (unlink & create fresh regular file at same path) also fails closed
    let swap_src = src_dir.join("swap.txt");
    fs::write(&swap_src, "before-swap")?;
    fs::write(fx.repo.join("swap.txt"), "dest-before-swap")?;
    let Reply::DroppedImportStaged(s_stage) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![swap_src.clone()],
    })?
    else {
        return Err("expected staged swap conflict".into());
    };
    fs::remove_file(&swap_src)?;
    fs::write(&swap_src, "evil-new-inode")?;
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: s_stage.batch_id,
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Overwrite),
            overrides: vec![],
        })?,
        Reply::Rejected
    ));
    assert_eq!(
        fs::read_to_string(fx.repo.join("swap.txt"))?,
        "dest-before-swap"
    );

    // Active turn lock blocks both StageDroppedImport and CommitDroppedImport
    let active_src = src_dir.join("active_turn.txt");
    fs::write(&active_src, "blocked-during-turn")?;
    fx.set_session_running(&sid, true)?;
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            target_rel_dir: "".into(),
            source_paths: vec![active_src.clone()],
        })?,
        Reply::Conflict(msg) if msg.contains("busy")
    ));
    fx.set_session_running(&sid, false)?;
    Ok(())
}

#[test]
fn drop_import_red_team_fifo_cross_type_inflation_and_case_collision() -> Test {
    use nix::{sys::stat::Mode, unistd::mkfifo};
    use std::io::Write;

    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_and_create_session(&mut c, &fx.repo)?;
    let ext = private_dir(&fx.external, "redteam")?;

    // 1. Top-level & nested FIFO named pipes are skipped without blocking
    let top_fifo = ext.join("top.fifo");
    mkfifo(&top_fifo, Mode::from_bits_truncate(0o600))?;
    let fifo_dir = private_dir(&ext, "fifo_dir")?;
    mkfifo(
        &fifo_dir.join("nested.fifo"),
        Mode::from_bits_truncate(0o600),
    )?;
    fs::write(fifo_dir.join("good.txt"), "safe-payload")?;
    let Reply::DroppedImportStaged(fifo_res) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![top_fifo, fifo_dir],
    })?
    else {
        return Err("expected DroppedImportStaged for FIFO filter".into());
    };
    assert!(fifo_res.auto_committed);
    assert_eq!(fifo_res.imported_count, 1);
    assert_eq!(fifo_res.skipped_protected_count, 2);
    assert_eq!(
        fs::read_to_string(fx.repo.join("fifo_dir/good.txt"))?,
        "safe-payload"
    );
    assert!(!fx.repo.join("top.fifo").exists());
    assert!(!fx.repo.join("fifo_dir/nested.fifo").exists());

    // 2. Stage 1 -> Stage 2 swap of regular source file to FIFO fails closed without blocking
    let swap_fifo = ext.join("swap_fifo.txt");
    fs::write(&swap_fifo, "before-fifo")?;
    fs::write(fx.repo.join("swap_fifo.txt"), "dest-safe")?;
    let Reply::DroppedImportStaged(sf_stage) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![swap_fifo.clone()],
    })?
    else {
        return Err("expected conflict stage for swap_fifo".into());
    };
    fs::remove_file(&swap_fifo)?;
    mkfifo(&swap_fifo, Mode::from_bits_truncate(0o600))?;
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: sf_stage.batch_id,
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Overwrite),
            overrides: vec![],
        })?,
        Reply::Rejected
    ));
    assert_eq!(
        fs::read_to_string(fx.repo.join("swap_fifo.txt"))?,
        "dest-safe"
    );

    // 3a. Cross-type collision: existing dir `cross_dir/` vs dropped regular file `cross_dir`
    fs::create_dir(fx.repo.join("cross_dir"))?;
    fs::write(fx.repo.join("cross_dir/keep.txt"), "dir-intact")?;
    let ext_file = ext.join("cross_dir");
    fs::write(&ext_file, "file-trying-to-replace-dir")?;
    let Reply::DroppedImportStaged(cd_stage) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![ext_file],
    })?
    else {
        return Err("expected conflict stage for cross_dir".into());
    };
    assert!(!cd_stage.auto_committed);
    assert_eq!(cd_stage.conflicts.len(), 1);
    assert!(cd_stage.conflicts[0].is_dir);
    let Reply::DroppedImportCommitted(cd_commit) = c.request(&Request::CommitDroppedImport {
        batch_id: cd_stage.batch_id,
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        default_action: Some(DropConflictResolution::Overwrite),
        overrides: vec![],
    })?
    else {
        return Err("expected DroppedImportCommitted for cross_dir".into());
    };
    assert_eq!(cd_commit.imported_count, 0);
    assert_eq!(cd_commit.conflict_aborted_paths, vec!["cross_dir"]);
    assert_eq!(
        fs::read_to_string(fx.repo.join("cross_dir/keep.txt"))?,
        "dir-intact"
    );

    // 3b. Cross-type collision: existing file `cross_file` vs dropped dir `cross_file/inner.txt`
    fs::write(fx.repo.join("cross_file"), "file-intact")?;
    let ext_dir = private_dir(&ext, "cross_file")?;
    fs::write(ext_dir.join("inner.txt"), "should-not-overwrite")?;
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            target_rel_dir: "".into(),
            source_paths: vec![ext_dir],
        })?,
        Reply::Rejected
    ));
    assert_eq!(
        fs::read_to_string(fx.repo.join("cross_file"))?,
        "file-intact"
    );

    // 4. Stage 1 -> Stage 2 same-inode source size inflation fails closed & cleans temp file
    let grow_src = ext.join("grow.txt");
    fs::write(&grow_src, "small")?;
    fs::write(fx.repo.join("grow.txt"), "dest-before-grow")?;
    let Reply::DroppedImportStaged(grow_stage) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![grow_src.clone()],
    })?
    else {
        return Err("expected conflict stage for grow.txt".into());
    };
    fs::OpenOptions::new()
        .append(true)
        .open(&grow_src)?
        .write_all(b"_inflated_past_stage1_size")?;
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: grow_stage.batch_id,
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Overwrite),
            overrides: vec![],
        })?,
        Reply::Rejected
    ));
    assert_eq!(
        fs::read_to_string(fx.repo.join("grow.txt"))?,
        "dest-before-grow"
    );
    let leaked_tmp = fs::read_dir(&fx.repo)?
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with(".hex-import-"));
    assert!(!leaked_tmp, "temp import file leaked after size inflation");

    // 5. Case-insensitive collision dedup in same drop batch fails closed
    let d_a = private_dir(&ext, "case_a")?;
    let d_b = private_dir(&ext, "case_b")?;
    let f_upper = d_a.join("CaseDup.txt");
    let f_lower = d_b.join("casedup.txt");
    fs::write(&f_upper, "upper")?;
    fs::write(&f_lower, "lower")?;
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: sid,
            scope_id,
            target_rel_dir: "".into(),
            source_paths: vec![f_upper, f_lower],
        })?,
        Reply::Rejected
    ));
    Ok(())
}

#[test]
fn r2_architect_blockers_hexignore_overrides_lock_and_desktop_filters() -> Test {
    let fx = Fixture::start()?;
    let mut c = fx.client()?;
    let (sid, scope_id) = fx.bind_and_create_session(&mut c, &fx.repo)?;
    let ext = private_dir(&fx.external, "r2_blockers")?;

    // BLOCKER #1: .hexignore (root/nested/case) & .hex-import-* blocked on all 4 tree_ops entrypoints
    fs::create_dir_all(fx.repo.join("sub"))?;
    fs::write(fx.repo.join(".hexignore"), "*.secret\n")?;
    fs::write(fx.repo.join(".hex-import-live"), "in-flight")?;
    fs::write(fx.repo.join("normal.txt"), "normal")?;

    for bad in [
        ".hexignore",
        ".HEXIGNORE",
        "sub/.hexignore",
        ".hex-import-new",
        "sub/.HEX-IMPORT-1",
    ] {
        for kind in [WorkspaceEntryKind::File, WorkspaceEntryKind::Directory] {
            let err = expect_err_code(send_cmd(
                &mut c,
                C::CreateWorkspaceEntry {
                    session_id: sid.clone(),
                    scope_id: scope_id.clone(),
                    rel_path: bad.into(),
                    kind,
                },
            )?)?;
            assert!(
                matches!(err, ErrorCode::Unauthorized | ErrorCode::ValidationFailed),
                "CreateWorkspaceEntry must reject protected path {bad}: got {err:?}"
            );
        }
    }
    for (from, to) in [
        (".hexignore", "renamed_ignore.txt"),
        ("normal.txt", ".hexignore"),
        ("normal.txt", "sub/.hexignore"),
        (".hex-import-live", "stolen.txt"),
        ("normal.txt", ".hex-import-target"),
        ("normal.txt", "sub/.HEX-IMPORT-target"),
    ] {
        let err = expect_err_code(send_cmd(
            &mut c,
            C::RenameWorkspaceEntry {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                from_rel_path: from.into(),
                to_rel_path: to.into(),
            },
        )?)?;
        assert!(
            matches!(err, ErrorCode::Unauthorized | ErrorCode::ValidationFailed),
            "RenameWorkspaceEntry must reject {from} -> {to}: got {err:?}"
        );
    }
    for bad in [".hexignore", ".hex-import-live"] {
        let err = expect_err_code(send_query(
            &mut c,
            Q::InspectWorkspaceEntryForTrash {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: bad.into(),
            },
        )?)?;
        assert_eq!(err, ErrorCode::Unauthorized);
        assert!(matches!(
            c.request(&Request::PrepareWorkspaceTrash {
                session_id: sid.clone(),
                scope_id: scope_id.clone(),
                rel_path: bad.into(),
            })?,
            Reply::Rejected
        ));
    }

    // BLOCKER #2: CommitDroppedImport rejects duplicate, unknown, non-conflict, and >500 overrides
    // without consuming the staged batch.
    fs::write(fx.repo.join("c_item.txt"), "existing-c")?;
    let ov_dir = private_dir(&ext, "ov_batch")?;
    let s_conflict = ov_dir.join("c_item.txt");
    let s_plain_dir = private_dir(&ov_dir, "plain_dir")?;
    fs::write(&s_conflict, "incoming-c")?;
    fs::write(s_plain_dir.join("plain.txt"), "incoming-plain")?;
    let Reply::DroppedImportStaged(ov_staged) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![s_conflict, s_plain_dir],
    })?
    else {
        return Err("expected staged batch for override validation".into());
    };
    assert!(!ov_staged.auto_committed);
    assert_eq!(ov_staged.conflicts.len(), 1);

    // 2a. Duplicate rel_path override -> Rejected, batch preserved
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: ov_staged.batch_id.clone(),
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: None,
            overrides: vec![
                CommitDroppedImportDecision {
                    rel_path: "c_item.txt".into(),
                    resolution: DropConflictResolution::KeepBoth,
                    expected_sha256: None,
                },
                CommitDroppedImportDecision {
                    rel_path: "c_item.txt".into(),
                    resolution: DropConflictResolution::Skip,
                    expected_sha256: None,
                },
            ],
        })?,
        Reply::Rejected
    ));
    // 2b. Unknown rel_path override -> Rejected, batch preserved
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: ov_staged.batch_id.clone(),
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Skip),
            overrides: vec![CommitDroppedImportDecision {
                rel_path: "ghost.txt".into(),
                resolution: DropConflictResolution::Skip,
                expected_sha256: None,
            }],
        })?,
        Reply::Rejected
    ));
    // 2c. Non-conflict staged rel_path override -> Rejected, batch preserved
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: ov_staged.batch_id.clone(),
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Skip),
            overrides: vec![CommitDroppedImportDecision {
                rel_path: "plain_dir/plain.txt".into(),
                resolution: DropConflictResolution::Skip,
                expected_sha256: None,
            }],
        })?,
        Reply::Rejected
    ));
    // 2d. Over-limit overrides (> 500) -> Rejected, batch preserved
    let too_many: Vec<_> = (0..501)
        .map(|i| CommitDroppedImportDecision {
            rel_path: format!("f_{i}.txt"),
            resolution: DropConflictResolution::Skip,
            expected_sha256: None,
        })
        .collect();
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: ov_staged.batch_id.clone(),
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: None,
            overrides: too_many,
        })?,
        Reply::Rejected
    ));
    // 2e. Valid commit on the STILL-INTACT batch_id succeeds
    let Reply::DroppedImportCommitted(ov_ok) = c.request(&Request::CommitDroppedImport {
        batch_id: ov_staged.batch_id,
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        default_action: None,
        overrides: vec![CommitDroppedImportDecision {
            rel_path: "c_item.txt".into(),
            resolution: DropConflictResolution::KeepBoth,
            expected_sha256: None,
        }],
    })?
    else {
        return Err("expected preserved batch to commit cleanly".into());
    };
    assert_eq!(ov_ok.imported_count, 2);
    assert_eq!(
        fs::read_to_string(fx.repo.join("c_item (1).txt"))?,
        "incoming-c"
    );
    assert_eq!(
        fs::read_to_string(fx.repo.join("plain_dir/plain.txt"))?,
        "incoming-plain"
    );

    // BLOCKER #3: Active Turn during StageDroppedImport / CommitDroppedImport leaves zero empty parent dirs
    fs::write(fx.repo.join("turn_conflict.txt"), "orig-turn")?;
    let turn_dir = private_dir(&ext, "turn_batch")?;
    let s_tc = turn_dir.join("turn_conflict.txt");
    let s_nested = private_dir(&turn_dir, "turn_nested/deep")?;
    fs::write(&s_tc, "new-turn")?;
    fs::write(s_nested.join("file.txt"), "nested-turn-payload")?;
    let Reply::DroppedImportStaged(turn_staged) = c.request(&Request::StageDroppedImport {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        target_rel_dir: "".into(),
        source_paths: vec![s_tc, turn_dir.join("turn_nested")],
    })?
    else {
        return Err("expected staged batch for active-turn dir check".into());
    };
    assert!(!fx.repo.join("turn_nested").exists());

    fx.set_session_running(&sid, true)?;
    assert!(matches!(
        c.request(&Request::CommitDroppedImport {
            batch_id: turn_staged.batch_id.clone(),
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            default_action: Some(DropConflictResolution::Overwrite),
            overrides: vec![],
        })?,
        Reply::Conflict(msg) if msg.contains("busy")
    ));
    assert!(
        !fx.repo.join("turn_nested").exists(),
        "active turn must not create empty parent dirs during CommitDroppedImport"
    );
    let stage_nested_src = private_dir(&ext, "turn_stage_dir/deep")?;
    fs::write(stage_nested_src.join("a.txt"), "blocked")?;
    assert!(matches!(
        c.request(&Request::StageDroppedImport {
            session_id: sid.clone(),
            scope_id: scope_id.clone(),
            target_rel_dir: "".into(),
            source_paths: vec![ext.join("turn_stage_dir")],
        })?,
        Reply::Conflict(msg) if msg.contains("busy")
    ));
    assert!(
        !fx.repo.join("turn_stage_dir").exists(),
        "active turn must not create empty parent dirs during StageDroppedImport"
    );
    fx.set_session_running(&sid, false)?;

    // Preserved batch commits cleanly once turn finishes
    let Reply::DroppedImportCommitted(turn_ok) = c.request(&Request::CommitDroppedImport {
        batch_id: turn_staged.batch_id,
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        default_action: Some(DropConflictResolution::Overwrite),
        overrides: vec![],
    })?
    else {
        return Err("expected batch to commit after turn ends".into());
    };
    assert_eq!(turn_ok.imported_count, 2);
    assert_eq!(
        fs::read_to_string(fx.repo.join("turn_nested/deep/file.txt"))?,
        "nested-turn-payload"
    );

    // HARDENING #4: .env*, .DS_Store, Thumbs.db filtered consistently with hex-desktop::files::safe()
    let desk_dir = private_dir(&ext, "desktop_filters")?;
    fs::write(desk_dir.join(".envrc"), "export SECRET=1\n")?;
    fs::write(desk_dir.join(".env.local"), "API_KEY=1\n")?;
    fs::write(desk_dir.join(".DS_Store"), "finder-junk")?;
    fs::write(desk_dir.join("Thumbs.db"), "win-junk")?;
    fs::write(desk_dir.join("ok.txt"), "clean-file")?;
    let Reply::DroppedImportStaged(df_res) = c.request(&Request::StageDroppedImport {
        session_id: sid,
        scope_id,
        target_rel_dir: "".into(),
        source_paths: vec![desk_dir],
    })?
    else {
        return Err("expected DroppedImportStaged for desktop filter hardening".into());
    };
    assert!(df_res.auto_committed);
    assert_eq!(df_res.imported_count, 1);
    assert_eq!(df_res.skipped_protected_count, 4);
    assert_eq!(
        fs::read_to_string(fx.repo.join("desktop_filters/ok.txt"))?,
        "clean-file"
    );
    for skipped in [".envrc", ".env.local", ".DS_Store", "Thumbs.db"] {
        assert!(!fx.repo.join("desktop_filters").join(skipped).exists());
    }
    Ok(())
}
