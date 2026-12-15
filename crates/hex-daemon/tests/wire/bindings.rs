use super::*;

impl Peer {
    pub(super) fn bind(&mut self, path: &Path) -> Test<WorkspaceScope> {
        let A::WorkspaceBound { scope } = self.cmd(C::BindWorkspacePath {
            raw_path: path.to_str().ok_or("path")?.into(),
        })?
        else {
            return Err("binding".into());
        };
        Ok(scope)
    }
    fn bindings(&mut self) -> Test<Vec<WorkspaceScope>> {
        let R::BoundWorkspaces { workspaces } = self.query(Q::ListBoundWorkspaces)? else {
            return Err("list".into());
        };
        Ok(workspaces)
    }
}
#[test]
fn canonical_binding_is_redacted_idempotent_and_durable() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let path = h.path().join("private-marker");
    std::fs::create_dir(&path)?;
    let alias = h.path().join("alias");
    std::os::unix::fs::symlink(&path, &alias)?;
    let w = c.bind(&path)?;
    assert_eq!(c.bind(&alias)?, w);
    assert_eq!(w.scope_id(), resolved(&path)?.scope_id());
    assert!(!serde_json::to_string(&w)?.contains("private-marker"));
    assert_eq!(d.client()?.bindings()?, std::slice::from_ref(&w));
    drop(d);
    let d = Daemon::launch(h.path(), false)?;
    assert_eq!(d.client()?.bindings()?, [w]);
    d.stop()
}

#[test]
fn reject_ambiguous_git_discovery_and_invalid_selections() -> Test {
    let h = home()?;
    let broken = h.path().join("broken");
    std::fs::create_dir_all(broken.join(".git"))?;
    let file = h.path().join("plain");
    std::fs::write(&file, "")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    for raw in [
        ".",
        "",
        "relative",
        "/bad\0name",
        file.to_str().ok_or("file")?,
        broken.to_str().ok_or("broken")?,
        h.path().join("missing").to_str().ok_or("missing")?,
    ] {
        assert_eq!(
            c.call(C::BindWorkspacePath {
                raw_path: raw.into()
            })?,
            Err(ErrorCode::ValidationFailed)
        );
    }
    std::fs::remove_dir(broken.join(".git"))?;
    std::fs::write(broken.join(".git"), "gitdir: ../missing\n")?;
    assert!(c.bind(&broken).is_err());
    assert!(c.bindings()?.is_empty());
    d.stop()
}

impl Peer {
    pub(super) fn unbind(&mut self, w: &WorkspaceScope) -> Test {
        let workspace_scope_id = w.scope_id().ok_or("scope")?.clone();
        assert_eq!(
            self.cmd(C::UnbindWorkspace {
                workspace_scope_id: workspace_scope_id.clone()
            })?,
            A::WorkspaceUnbound { workspace_scope_id }
        );
        Ok(())
    }
}

#[test]
fn only_host_bindings_authorize_cross_connection_memory_and_live_sessions() -> Test {
    let h = home()?;
    let (logical, _) = repo(h.path())?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut host = d.client()?;
    let id = c.direct()?;
    let attach = |workspace| C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    };
    assert_eq!(
        c.call(attach(logical.clone()))?,
        Err(ErrorCode::Unauthorized)
    );
    let sub = h.path().join("repo/src");
    std::fs::create_dir(&sub)?;
    let a = host.bind(&sub)?;
    assert_eq!(a.scope_id(), logical.scope_id());
    assert_eq!(c.call(attach(logical))?, Err(ErrorCode::Unauthorized));
    let mem = partition(&a)?;
    c.cmd(note(mem.clone(), None, "rule one"))?;
    let b = host.bind(&h.path().join("tree"))?;
    assert_eq!(host.bindings()?, std::slice::from_ref(&a));
    assert_eq!(c.memories(partition(&b)?, false)?.len(), 1);
    c.cmd(attach(b))?;
    c.chat(&id, "/demo 429")?;
    host.unbind(&a)?;
    host.unbind(&a)?;
    assert!(c.load(&id)?.active_turns.is_empty());
    assert_eq!(
        c.call(send_text(&id, "more"))?,
        Err(ErrorCode::Unauthorized)
    );
    assert_eq!(
        c.call(note(mem.clone(), None, "rule two"))?,
        Err(ErrorCode::UnboundWorkspaceMemoryDenied)
    );
    assert!(c.memories(mem.clone(), false).is_err());
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    assert!(c.bindings()?.is_empty());
    let rebound = c.bind(&sub)?;
    assert_eq!(rebound, a);
    assert_eq!(
        c.call(send_text(&id, "late"))?,
        Err(ErrorCode::Unauthorized)
    );
    c.cmd(C::SwitchWorkspace {
        session_id: id.clone(),
        workspace: rebound,
    })?;
    assert_eq!(c.memories(mem, false)?.len(), 1);
    c.chat(&id, "new")?;
    d.stop()
}

#[test]
fn diagnostics_exclude_revoked_partitions_even_without_filter() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut host = d.client()?;
    let mut c = d.client()?;
    let mut make = |name: &str| -> Test<_> {
        let dir = h.path().join(name);
        std::fs::create_dir(&dir)?;
        let w = host.bind(&dir)?;
        let sid = w.scope_id().ok_or("scope")?.clone();
        let root = h
            .path()
            .join(".hexagon/v2/logs/workspaces")
            .join(sid.as_str());
        assert!(root.is_dir());
        let bot_id = c.bots()?.remove(0).bot_id;
        let A::SessionCreated { session } = c.cmd(C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: w.clone(),
            title: None,
            is_instant: false,
        })?
        else {
            return Err("session".into());
        };
        Ok((w, sid, root.join("current.jsonl"), session.session_id))
    };
    let (a, aid, af, session) = make("hidden-a")?;
    let (_, bid, bf, _) = make("visible-b")?;
    c.cmd(C::SetDebugLogging { enabled: false })?;
    let before = c.logs()?;
    let b = std::fs::read(&bf)?;
    c.cmd(C::ClearDebugLogs {
        workspace_scope_id: Some(aid.clone()),
    })?;
    assert!(!af.exists());
    assert_eq!(std::fs::read(&bf)?, b);
    assert_eq!(c.logs()?.global_bytes, before.global_bytes);
    c.cmd(C::SetDebugLogging { enabled: true })?;
    c.chat(&session, "trace")?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while !af.exists() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    host.unbind(&a)?;
    let archived = std::fs::read(&af)?;
    let status = c.logs()?;
    assert_eq!(status.workspaces.len(), 1);
    assert_eq!(status.workspaces[0].workspace_scope_id, bid);
    for cmd in [
        C::ClearDebugLogs {
            workspace_scope_id: Some(aid.clone()),
        },
        C::ExportDebugBundle {
            workspace_scope_id: Some(aid),
        },
    ] {
        assert_eq!(c.call(cmd)?, Err(ErrorCode::Unauthorized));
    }
    let A::DebugBundleExported { archive_path, .. } = c.cmd(C::ExportDebugBundle {
        workspace_scope_id: None,
    })?
    else {
        return Err("export".into());
    };
    assert!(!std::fs::read_to_string(archive_path)?.contains(session.as_str()));
    c.cmd(C::ClearDebugLogs {
        workspace_scope_id: None,
    })?;
    assert!(!bf.exists());
    assert_eq!(std::fs::read(&af)?, archived);
    d.stop()
}

#[test]
fn private_execution_needs_exact_selection_and_never_revives_old_fence() -> Test {
    use hex_daemon::{
        auth::AppKey,
        ids::BackendId,
        platform::{Agent, Mode},
        transport::{Client, Reply, Request},
    };
    let h = home()?;
    repo(h.path())?;
    let main = h.path().join("repo");
    common::compile_agent(h.path(), "agy")?;
    let d = Daemon::in_directory(h.path(), &main, false, false, None)?;
    let mut host = d.client()?;
    let mut c = Client::connect(&d.1, &AppKey::new([42; 32]))?;
    let backend = BackendId::fresh();
    let open = Request::Workspace {
        backends: vec![backend],
    };
    assert!(matches!(c.request(&open)?, Reply::Rejected));
    let tree = host.bind(&h.path().join("tree"))?;
    assert!(matches!(c.request(&open)?, Reply::Rejected));
    assert_eq!(host.bind(&main)?, tree);
    let Reply::Started(f) = c.request(&open)? else {
        return Err("open".into());
    };
    let Reply::Candidates(_, pins) = c.request(&Request::Inspect(Agent::Agy, backend, false))?
    else {
        return Err("agent".into());
    };
    assert!(matches!(
        c.request(&Request::Bind(backend, pins[0]))?,
        Reply::Ok
    ));
    assert!(matches!(
        c.request(&Request::Start(f, Mode::LocalUser))?,
        Reply::Ok
    ));
    assert!(matches!(c.request(&Request::Running(f))?, Reply::Ok));
    host.unbind(&tree)?;
    assert!(matches!(c.request(&Request::Running(f))?, Reply::Rejected));
    assert!(
        matches!(c.request(&Request::Since(f.session,0))?,Reply::Events(rows) if rows.last().is_some_and(|event| event.kind=="cancel"))
    );
    assert!(matches!(c.request(&Request::Cancel(f))?, Reply::Rejected));
    assert!(matches!(c.request(&open)?, Reply::Rejected));
    host.bind(&main)?;
    assert!(matches!(
        c.request(&Request::Delta(f, "late".into()))?,
        Reply::BatchRejected
    ));
    assert!(matches!(
        c.request(&Request::Remember(
            f,
            hex_daemon::memory::Domain::Workspace,
            "late".into(),
            None
        ))?,
        Reply::Rejected
    ));
    assert!(matches!(
        c.request(&Request::Start(f, Mode::LocalUser))?,
        Reply::Rejected
    ));
    assert!(matches!(c.request(&open)?, Reply::Started(_)));
    d.stop()
}

// Faults are inputs only. Observe the effects through two real clients, the
// surviving WAL and the exported filesystem, never by reading internal rows.
#[test]
fn v1_upgrade_and_rollback_do_not_turn_history_into_authority() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let mut legacy = c.load(&id)?.summary;
    legacy.workspace = resolved(&project(&h)?)?;
    d.stop()?;
    let file = h.path().join(".hexagon/v2/db/main.sqlite");
    {
        let db = rusqlite::Connection::open(&file)?;
        // Model the pre-migration W1W tables and a client-authored session.
        db.execute_batch(
            "DROP TABLE workspace_native; DROP TABLE workspace_paths;
            DROP TABLE workspace_sessions; DROP TABLE workspace_bindings;",
        )?;
        db.execute(
            "UPDATE wire_records SET body=? WHERE kind='SessionSummary' AND id=?",
            [serde_json::to_string(&legacy)?, id.to_string()],
        )?;
    }
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    // The legacy row remains untrusted. Only its on-wire label is projected.
    let mut expected = legacy.clone();
    match &mut expected.workspace {
        WorkspaceScope::Directory { display_name, .. }
        | WorkspaceScope::GitRepo { display_name, .. } => {
            assert_eq!(display_name, "../../definitely-not-authority");
            *display_name = "Workspace".into();
        }
        WorkspaceScope::Unbound => return Err("missing legacy workspace".into()),
    }
    let replay = c.load(&id)?;
    assert!(!serde_json::to_string(&replay)?.contains("../../definitely-not-authority"));
    assert_eq!(replay.summary, expected);
    assert!(c.bindings()?.is_empty());
    let mem = partition(&legacy.workspace)?;
    assert_eq!(
        c.call(note(mem.clone(), None, "rule legacy"))?,
        Err(ErrorCode::UnboundWorkspaceMemoryDenied)
    );
    assert_eq!(
        c.call(send_text(&id, "legacy"))?,
        Err(ErrorCode::Unauthorized)
    );
    {
        let db = rusqlite::Connection::open(&file)?;
        db.execute_batch("CREATE TRIGGER fail_path BEFORE INSERT ON workspace_paths BEGIN SELECT raise(ABORT,'fixture'); END;")?;
        assert!(c.bind(&project(&h)?).is_err());
        assert!(d.client()?.bindings()?.is_empty());
        assert_eq!(
            c.call(note(mem.clone(), None, "rule rolled back"))?,
            Err(ErrorCode::UnboundWorkspaceMemoryDenied)
        );
        db.execute_batch("DROP TRIGGER fail_path;")?;
    }
    let w = c.bind(&project(&h)?)?;
    assert_eq!(
        c.call(send_text(&id, "still stale"))?,
        Err(ErrorCode::Unauthorized)
    );
    {
        let db = rusqlite::Connection::open(&file)?;
        db.execute_batch("CREATE TRIGGER fail_delete AFTER DELETE ON workspace_bindings BEGIN SELECT raise(ABORT,'fixture'); END;")?;
        assert!(
            c.call(C::UnbindWorkspace {
                workspace_scope_id: w.scope_id().ok_or("scope")?.clone()
            })?
            .is_err()
        );
        assert_eq!(d.client()?.bindings()?, std::slice::from_ref(&w));
        db.execute_batch("DROP TRIGGER fail_delete;")?;
    }
    let fresh_session = c.direct()?;
    c.cmd(C::BindWorkspace {
        session_id: fresh_session.clone(),
        workspace: w.clone(),
    })?;
    assert!(
        matches!(c.load(&fresh_session)?.summary.workspace,WorkspaceScope::Directory{display_name,..} if display_name=="work")
    );
    c.cmd(note(mem, None, "rule valid"))?;
    c.unbind(&w)?;
    drop(d);
    let d = Daemon::launch(h.path(), false)?;
    assert!(d.client()?.bindings()?.is_empty());
    d.stop()
}

#[test]
fn binding_state_across_two_peers_matches_last_committed_selection() -> Test {
    use proptest::{prelude::*, test_runner::*};
    let mut runner = TestRunner::new(Config {
        cases: 16,
        rng_seed: RngSeed::Fixed(0xD04D20),
        ..Config::default()
    });
    let run = |steps: Vec<(bool, u8)>| -> Test {
        let h = home()?;
        let d = Daemon::launch(h.path(), false)?;
        let mut peers = [d.client()?, d.client()?];
        let scope = peers[0].bind(&project(&h)?)?;
        let key = scope.scope_id().ok_or("scope")?.clone();
        let mut live = true;
        let mut count = 0;
        for (who, op) in steps {
            let c = &mut peers[usize::from(who)];
            match op {
                0 => {
                    c.bind(&project(&h)?)?;
                    live = true;
                }
                1 => {
                    c.unbind(&scope)?;
                    live = false;
                }
                2 => {
                    let ok = c
                        .call(note(partition(&scope)?, None, "rule property"))?
                        .is_ok();
                    if ok != live {
                        return Err("write".into());
                    }
                    count += usize::from(live);
                }
                3 => {
                    let ok = c
                        .call(C::ClearDebugLogs {
                            workspace_scope_id: Some(key.clone()),
                        })?
                        .is_ok();
                    if ok != live {
                        return Err("clear".into());
                    }
                }
                _ => {
                    let R::MemoryList { entries } = c.query(Q::QueryMemories {
                        scope: None,
                        search: None,
                        include_tombstoned: false,
                    })?
                    else {
                        return Err("query".into());
                    };
                    if entries.len() != if live { count } else { 0 } {
                        return Err("visibility".into());
                    }
                }
            }
            if peers[usize::from(!who)].bindings()?.len() != usize::from(live) {
                return Err("list".into());
            }
        }
        d.stop()
    };
    runner.run(
        &prop::collection::vec((any::<bool>(), 0..5u8), 4..16),
        |steps| run(steps).map_err(|e| TestCaseError::fail(e.to_string())),
    )?;
    Ok(())
}

#[test]
fn git_environment_and_damaged_nested_metadata_cannot_redirect_identity() -> Test {
    let h = home()?;
    repo(h.path())?;
    let root = h.path().join(".hexagon/v2/run");
    std::fs::create_dir_all(root.parent().ok_or("root")?)?;
    let main = h.path().join("repo");
    let nested = main.join("nested");
    std::fs::create_dir_all(nested.join(".git"))?;
    let child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
        .arg(&root)
        .current_dir(h.path())
        .env_clear()
        .env("HOME", h.path())
        .env("GIT_DIR", main.join(".git"))
        .env("GIT_WORK_TREE", &main)
        .env("GIT_COMMON_DIR", main.join(".git"))
        .env("GIT_CONFIG_COUNT", "9")
        .stdin(Stdio::piped())
        .spawn()?;
    let mut daemon = Daemon(child, root.join("daemon.sock"));
    daemon.0.stdin.take().ok_or("stdin")?.write_all(&[42; 32])?;
    let mut c = daemon.client()?;
    assert!(matches!(
        c.bind(&project(&h)?)?,
        WorkspaceScope::Directory { .. }
    ));
    assert!(c.bind(&nested).is_err());
    std::fs::remove_dir(nested.join(".git"))?;
    let git = c.bind(&nested)?;
    let common = main.join(".git").canonicalize()?;
    let expected = hex_core::sha256(common.as_os_str().as_encoded_bytes()).to_hex();
    assert_eq!(
        git.scope_id().ok_or("git")?.as_str(),
        format!("git-{expected}")
    );
    daemon.stop()
}

#[test]
fn malformed_scope_prefix_cannot_stop_the_single_writer() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let workspace_scope_id = format!("invalid字字-{}", "a".repeat(64)).into();
    assert_eq!(
        c.call(C::UnbindWorkspace { workspace_scope_id })?,
        Err(ErrorCode::ValidationFailed)
    );
    assert!(c.bindings()?.is_empty());
    d.stop()
}

#[test]
fn archived_segments_reserve_disk_budget_without_becoming_visible_or_deletable() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let root = h.path().join(".hexagon/v2/logs/workspaces");
    let mut archives = vec![];
    for i in 0..7 {
        let path = h.path().join(i.to_string());
        std::fs::create_dir(&path)?;
        let workspace = c.bind(&path)?;
        c.cmd(C::SetDebugLogging { enabled: true })?;
        c.cmd(C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: workspace.clone(),
            title: None,
            is_instant: false,
        })?;
        c.cmd(C::SetDebugLogging { enabled: false })?;
        let log = root
            .join(workspace.scope_id().ok_or("scope")?.as_str())
            .join("current.jsonl");
        archives.push((log.clone(), std::fs::read(log)?));
        c.unbind(&workspace)?;
    }
    c.cmd(C::SetDebugLogging { enabled: true })?;
    c.epoch()?;
    assert!(c.logs()?.workspaces.is_empty());
    assert_eq!(c.logs()?.total_bytes.get(), 0);
    c.cmd(C::ClearDebugLogs {
        workspace_scope_id: None,
    })?;
    for (path, content) in archives {
        assert_eq!(std::fs::read(path)?, content);
    }
    d.stop()
}

#[test]
fn binding_never_strands_the_unpaged_list_beyond_the_frame_limit() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let mut count = 0;
    for i in 0..340 {
        let dir = h.path().join(format!("dir-{i}"));
        std::fs::create_dir(&dir)?;
        match c.call(C::BindWorkspacePath {
            raw_path: dir.to_str().ok_or("path")?.into(),
        })? {
            Ok(A::WorkspaceBound { .. }) => count += 1,
            Err(ErrorCode::QuotaExhausted) => break,
            _ => return Err("unexpected binding result".into()),
        }
    }
    assert_eq!(c.bindings()?.len(), count);
    assert!(count > 0 && count < 340);
    d.stop()
}
