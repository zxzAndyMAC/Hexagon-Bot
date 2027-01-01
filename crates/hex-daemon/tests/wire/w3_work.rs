use super::*;
use std::fs;

fn attach(c: &mut Peer, root: &Path) -> Test<(SessionId, WorkspaceScopeId)> {
    let id = c.direct()?;
    let workspace = c.bind(root)?;
    let scope = workspace.scope_id().ok_or("unbound")?.clone();
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    Ok((id, scope))
}

fn read(id: &SessionId, scope: &WorkspaceScopeId, path: &str) -> Q {
    Q::ReadWorkspaceFile {
        session_id: id.clone(),
        scope_id: scope.clone(),
        rel_path: path.into(),
        max_bytes: None,
    }
}

fn write(
    id: &SessionId,
    scope: &WorkspaceScopeId,
    path: &str,
    text: &str,
    expected: Option<Sha256Hex>,
) -> C {
    C::WriteWorkspaceFile {
        session_id: id.clone(),
        scope_id: scope.clone(),
        rel_path: path.into(),
        content_utf8: text.into(),
        expected_sha256: expected,
    }
}

#[test]
fn selected_text_file_has_live_authority_and_compare_and_swap() -> Test {
    let h = home()?;
    let root = project(&h)?;
    fs::write(root.join("note"), "before")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, scope) = attach(&mut c, &root)?;
    let other = c.direct()?;
    assert!(c.ask(read(&other, &scope, "note"))?.is_err());
    assert!(
        c.call(write(&other, &scope, "denied", "no", None))?
            .is_err()
    );
    assert!(!root.join("denied").exists());
    let R::WorkspaceFileContent { file } = c.query(read(&id, &scope, "note"))? else {
        return Err("file".into());
    };
    assert_eq!(file.content_utf8, "before");
    assert_eq!(file.sha256.as_str(), hex_core::sha256(b"before").to_hex());
    c.cmd(write(
        &id,
        &scope,
        "note",
        "after",
        Some(file.sha256.clone()),
    ))?;
    assert_eq!(
        c.call(write(&id, &scope, "note", "late", Some(file.sha256)))?,
        Err(ErrorCode::Conflict)
    );
    assert_eq!(fs::read_to_string(root.join("note"))?, "after");
    d.stop()
}

#[test]
fn reply_must_reference_this_ledger_and_survive_restart() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let mut p = d.client()?;
    p.sub("source", timeline(&id), None)?;
    c.chat(&id, "quoted words")?;
    p.turn("source", 1)?;
    let reference = ReplyReference {
        target_session_id: id.clone(),
        target_seq: 1.into(),
        author_display: "User".into(),
        excerpt: "quoted words".into(),
    };
    let reply = |target: &SessionId| {
        let mut cmd = send_text(target, "response");
        if let C::SendMessage { reply_to, .. } = &mut cmd {
            *reply_to = Some(reference.clone());
        }
        cmd
    };
    let other = c.direct()?;
    assert!(c.call(reply(&other))?.is_err());
    c.cmd(reply(&id))?;
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    assert!(
        matches!(&d.client()?.load(&id)?.entries[2].kind,TimelineEntryKind::UserMessage{reply_to:Some(r),..} if r==&reference)
    );
    d.stop()
}

#[test]
fn debug_partition_uses_selected_leaf() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let bot_id = c.bots()?.remove(0).bot_id;
    for (dir, label) in [
        ("work", "work"),
        ("other/work", "work 2"),
        ("private-marker", "Workspace"),
    ] {
        let path = h.path().join(dir);
        fs::create_dir_all(&path)?;
        let workspace = c.bind(&path)?;
        let A::SessionCreated { session } = c.cmd(C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: workspace.clone(),
            title: None,
            is_instant: false,
        })?
        else {
            return Err("session".into());
        };
        assert!(
            matches!(session.workspace,WorkspaceScope::Directory{display_name,..} if display_name==label)
        );
        assert!(
            c.logs()?
                .workspaces
                .iter()
                .any(|w| Some(&w.workspace_scope_id) == workspace.scope_id()
                    && w.display_name == label)
        );
    }
    assert_eq!(c.logs()?.workspaces.len(), 3);
    d.stop()
}

#[test]
fn compaction_reduces_context_without_losing_replay() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let mut p = d.client()?;
    p.sub("context", timeline(&id), None)?;
    c.chat(&id, &"some words ".repeat(200))?;
    p.turn("context", 1)?;
    let first = c.load(&id)?;
    let A::SessionContextCompacted { before, after, .. } = c.cmd(C::CompactSessionContext {
        session_id: id.clone(),
        focus_hint: None,
    })?
    else {
        return Err("compact".into());
    };
    assert_eq!(first.context_usage, Some(before));
    assert!(after.used_tokens < before.used_tokens);
    let next = c.load(&id)?;
    assert_eq!(next.context_usage, Some(after));
    assert_eq!(next.entries, first.entries);
    d.stop()
}

fn proposal(h: &TempDir, root: &Path) -> Test<(SessionId, WorkspaceScopeId, ProposedPlanCard)> {
    use serde_json::json;
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    let workspace = c.bind(root)?;
    let scope = workspace.scope_id().ok_or("scope")?.clone();
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    let mut p = d.client()?;
    p.sub("proposal", timeline(&id), None)?;
    let turns = c.chat(&id, "Propose an update")?;
    let (mut io, _) = live::accept_body(&server)?;
    live::headers(&mut io)?;
    live::delta(
        &mut io,
        json!({"content":"<proposed_plan>\n# Update notes\n1. Read note\n2. Correct line\n</proposed_plan>"}),
    )?;
    live::done(&mut io)?;
    assert!(matches!(
        p.turn("proposal", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let plan = c
        .load(&id)?
        .proposed_plans
        .pop()
        .ok_or("missing live plan")?;
    assert_eq!(plan.status, ProposedPlanStatus::Pending);
    assert_eq!(plan.turn_id.as_ref(), turns.first());
    assert_eq!(plan.steps.len(), 2);
    assert_eq!(plan.title, "Update notes");
    d.stop()?;
    Ok((id, scope, plan))
}

fn review(plan: &ProposedPlanCard, approved: bool) -> C {
    C::ReviewProposedPlan {
        session_id: plan.session_id.clone(),
        plan_id: plan.plan_id.clone(),
        approved,
        revision_note: (!approved).then(|| "Check line three".into()),
        transition_to_mode: None,
        host_approval_receipt_id: None,
    }
}

#[test]
fn only_pending_plan_in_originating_session_can_be_reviewed() -> Test {
    let h = home()?;
    let root = project(&h)?;
    let (id, _, plan) = proposal(&h, &root)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    c.bind(&root)?;
    let mut forged = plan.clone();
    forged.session_id = c.direct()?;
    assert!(c.call(review(&forged, true))?.is_err());
    c.cmd(review(&plan, false))?;
    assert_eq!(c.call(review(&plan, true))?, Err(ErrorCode::Conflict));
    let reviewed = c.load(&id)?.proposed_plans.pop().ok_or("missing review")?;
    assert_eq!(reviewed.status, ProposedPlanStatus::RevisionRequested);
    assert_eq!(reviewed.revision_note.as_deref(), Some("Check line three"));
    d.stop()
}

#[test]
fn ordinary_ide_save_is_never_an_agent_edit() -> Test {
    let h = home()?;
    let root = project(&h)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, scope) = attach(&mut c, &root)?;
    let mut p = d.client()?;
    p.sub("edit", timeline(&id), None)?;
    let turn = c.chat(&id, "read notes")?.remove(0);
    p.turn("edit", 1)?;
    c.cmd(write(&id, &scope, "note", "my edit", None))?;
    assert_eq!(
        c.call(write(&id, &scope, "note", "overwrite", None))?,
        Err(ErrorCode::Conflict)
    );
    let R::TurnDiff { diff } = c.query(Q::GetTurnDiff {
        session_id: id.clone(),
        turn_id: Some(turn.clone()),
    })?
    else {
        return Err("diff".into());
    };
    assert!(!diff.checkpoint_available && diff.files.is_empty());
    assert!(
        c.call(C::RevertTurnCheckpoint {
            session_id: id,
            turn_id: turn
        })?
        .is_err()
    );
    assert_eq!(fs::read_to_string(root.join("note"))?, "my edit");
    d.stop()
}

#[test]
fn authorized_turn_reverts_its_own_batch_only_after_full_preflight() -> Test {
    use hex_daemon::transport::HostServices;
    for drift in [true, false] {
        let (old, new, changed) = if drift {
            ("line\nold\n", "line\nnew\n", 2)
        } else {
            (
                "line\nold\nkept\nend old\n",
                "line\nnew\nkept\nend new\n",
                4,
            )
        };
        let h = home()?;
        let root = project(&h)?;
        for name in ["a", "b", "extra"] {
            fs::write(root.join(name), old)?;
        }
        let (id, scope, plan) = proposal(&h, &root)?;
        let turn = plan.turn_id.clone().ok_or("turn")?;
        let expected = plan.clone();
        let mut d = wave::Host::start(
            &h.path().join(".hexagon/v2/run"),
            HostServices::default().with_turn_edit(move |req| {
                if req.plan != expected || req.scope_id != scope {
                    return Err(hex_daemon::Error::Denied);
                }
                Ok(["a", "b"]
                    .into_iter()
                    .map(|path| {
                        req.approve(
                            path.into(),
                            hex_core::sha256(old.as_bytes()).to_hex(),
                            new.into(),
                            hex_core::sha256(new.as_bytes()).to_hex(),
                        )
                    })
                    .collect())
            }),
        )?;
        let mut c = d.client()?;
        let w = c.bind(&root)?;
        c.cmd(review(&plan, true))?;
        assert_eq!(fs::read_to_string(root.join("a"))?, new);
        assert_eq!(c.call(review(&plan, true))?, Err(ErrorCode::Conflict));
        let q = Q::GetTurnDiff {
            session_id: id.clone(),
            turn_id: Some(turn.clone()),
        };
        let R::TurnDiff { diff } = c.query(q.clone())? else {
            return Err("diff".into());
        };
        assert!(diff.checkpoint_available);
        assert_eq!(
            (
                diff.files.len(),
                diff.total_added_lines,
                diff.total_removed_lines
            ),
            (2, changed, changed)
        );
        assert_eq!(diff.files[0].hunks[0].lines[0].text, "old");
        fs::write(root.join("extra"), "independent")?;
        let undo = C::RevertTurnCheckpoint {
            session_id: id.clone(),
            turn_id: turn.clone(),
        };
        if drift {
            use std::os::unix::fs::MetadataExt;
            let held = fs::File::open(root.join("b"))?;
            held.try_lock()?;
            let original = fs::metadata(root.join("a"))?.ino();
            assert_eq!(c.call(undo.clone())?, Err(ErrorCode::Conflict));
            assert_eq!(fs::metadata(root.join("a"))?.ino(), original);
            drop(held);
            fs::write(root.join("b"), "later")?;
            assert_eq!(c.call(undo.clone())?, Err(ErrorCode::Conflict));
            assert_eq!(fs::read_to_string(root.join("a"))?, new);
            assert_eq!(fs::read_to_string(root.join("b"))?, "later");
        } else {
            let A::TurnCheckpointReverted { reverted_files, .. } = c.cmd(undo.clone())? else {
                return Err("revert".into());
            };
            assert_eq!(reverted_files, ["a", "b"]);
            assert!(
                diff.files[0].hunks[0]
                    .lines
                    .iter()
                    .any(|line| line.kind == DiffLineKind::Context && line.text == "kept")
            );
            assert_eq!(fs::read_to_string(root.join("a"))?, old);
            assert_eq!(fs::read_to_string(root.join("b"))?, old);
            assert!(c.call(undo.clone())?.is_err());
        }
        assert_eq!(fs::read_to_string(root.join("extra"))?, "independent");
        c.unbind(&w)?;
        c.bind(&root)?;
        assert!(c.call(undo)?.is_err());
        assert!(c.ask(q)?.is_err());
        d.stop()?;
    }
    Ok(())
}

#[test]
fn path_and_generation_are_checked_for_every_operation() -> Test {
    use proptest::{prelude::*, test_runner::*};
    let h = home()?;
    let root = project(&h)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, scope) = attach(&mut c, &root)?;
    let outside = h.path().join("outside");
    fs::write(&outside, "keep")?;
    fs::create_dir(root.join("src"))?;
    std::os::unix::fs::symlink(h.path(), root.join("link"))?;
    std::os::unix::fs::symlink(&outside, root.join("alias"))?;
    fs::hard_link(&outside, root.join("hard"))?;
    fs::write(root.join("src/note"), "ok")?;
    let list = |dir: &str| Q::ListWorkspaceFiles {
        session_id: id.clone(),
        scope_id: scope.clone(),
        rel_dir: Some(dir.into()),
        max_entries: Some(8),
    };
    let R::WorkspaceFiles { entries, .. } = c.query(list(""))? else {
        return Err("list".into());
    };
    assert_eq!(entries.len(), 1);
    assert!(entries[0].is_dir && entries[0].rel_path == "src");
    let R::WorkspaceFiles { entries, .. } = c.query(list("src"))? else {
        return Err("nested".into());
    };
    assert_eq!(entries[0].rel_path, "src/note");
    let mut runner = TestRunner::new(Config {
        cases: 16,
        rng_seed: RngSeed::Fixed(229),
        failure_persistence: None,
        ..Config::default()
    });
    let peer = std::cell::RefCell::new(c);
    runner.run(&(0..4usize, "[a-z]{1,6}"), |(n, suffix)| {
        let path = format!("{}{}{}", "src/".repeat(n), "../".repeat(n + 1), suffix);
        let mut c = peer.borrow_mut();
        prop_assert!(
            c.ask(read(&id, &scope, &path))
                .map_err(|_| TestCaseError::fail("read"))?
                .is_err()
        );
        prop_assert!(
            c.call(write(&id, &scope, &path, "x", None))
                .map_err(|_| TestCaseError::fail("write"))?
                .is_err()
        );
        Ok(())
    })?;
    let mut c = peer.into_inner();
    for path in [
        outside.to_str().ok_or("path")?,
        "link/outside",
        "alias",
        "hard",
        "../outside",
        "src/../src/note",
        "src//note",
        "C:\\outside",
        ".git/config",
    ] {
        assert!(c.ask(read(&id, &scope, path))?.is_err());
        assert!(
            c.call(write(
                &id,
                &scope,
                path,
                "bad",
                Some(hex_core::sha256(b"keep").to_hex().into())
            ))?
            .is_err()
        );
    }
    assert!(c.ask(list("link"))?.is_err());
    assert_eq!(fs::read_to_string(&outside)?, "keep");
    for payload in [vec![0], vec![0xff], vec![b'a'; 48 * 1024 + 1]] {
        fs::write(root.join("invalid"), &payload)?;
        assert!(c.ask(read(&id, &scope, "invalid"))?.is_err());
        assert!(
            c.call(write(
                &id,
                &scope,
                "invalid",
                "bad",
                Some(hex_core::sha256(&payload).to_hex().into())
            ))?
            .is_err()
        );
    }
    for payload in [
        "a\0b".into(),
        "x".repeat(48 * 1024 + 1),
        "sk-test-marker-0123456789".into(),
    ] {
        assert!(c.call(write(&id, &scope, "new", &payload, None))?.is_err());
        assert!(!root.join("new").exists());
    }
    let mut limited = read(&id, &scope, "src/note");
    if let Q::ReadWorkspaceFile { max_bytes, .. } = &mut limited {
        *max_bytes = Some(1);
    }
    assert!(c.ask(limited)?.is_err());
    fs::write(root.join("sensitive"), "sk-test-marker-0123456789")?;
    assert!(matches!(
        c.ask(read(&id, &scope, "sensitive"))?,
        Err(ErrorCode::SecretRedactionBlocked)
    ));
    let w = c.load(&id)?.summary.workspace;
    c.unbind(&w)?;
    c.bind(&root)?;
    assert!(c.ask(list(""))?.is_err());
    assert!(c.ask(read(&id, &scope, "src/note"))?.is_err());
    assert!(c.call(write(&id, &scope, "new", "late", None))?.is_err());
    d.stop()
}

#[test]
fn compacted_history_is_used_on_the_next_live_request() -> Test {
    use serde_json::json;
    let h = home()?;
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let list = vec![live::direct(&server)?];
    let d = live::boot(h.path(), json!(list))?;
    let mut c = d.client()?;
    let id = live::configure(&mut c, &list)?;
    let mut p = d.client()?;
    p.sub("live", timeline(&id), None)?;
    let mut n = 1;
    for i in 0..2 {
        c.chat(&id, "request")?;
        let (mut io, body) = live::accept_body(&server)?;
        if i == 1 {
            assert!(body.contains("Opening") && body.contains("Conclusion"));
            assert!(!body.contains("discarded-middle"));
        }
        live::headers(&mut io)?;
        live::delta(
            &mut io,
            json!({"content":format!("Opening {} discarded-middle {} Conclusion","word ".repeat(80),"term ".repeat(80))}),
        )?;
        live::done(&mut io)?;
        let events = p.turn("live", n)?;
        n += events.len() as u64;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        if i == 0 {
            c.cmd(C::CompactSessionContext {
                session_id: id.clone(),
                focus_hint: None,
            })?;
        }
    }
    assert!(serde_json::to_string(&c.load(&id)?)?.contains("discarded-middle"));
    d.stop()
}

#[test]
fn work_state_upgrade_protects_an_existing_v2_database() -> Test {
    use hex_daemon::store::Store;
    for broken in [false, true] {
        let h = home()?;
        let run = h.path().join("run");
        fs::create_dir(&run)?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&run, fs::Permissions::from_mode(0o700))?;
        drop(Store::open(&run)?);
        let path = h.path().join("db/main.sqlite");
        let db = rusqlite::Connection::open(&path)?;
        db.execute_batch("DROP TABLE w3_edits; DROP TABLE w3_plans; DROP TABLE w3_context;")?;
        if broken {
            db.execute_batch("CREATE TABLE w3_context(old_column TEXT)")?;
        }
        drop(db);
        let prior = fs::read(&path)?;
        let opened = Store::open(&run);
        if broken {
            assert!(opened.is_err());
            assert!(fs::read_to_string(run.join("upgrade-state.json"))?.contains("RolledBack"));
            assert!(fs::read(&path)? == prior);
        } else {
            drop(opened?);
            drop(Store::open(&run)?);
            let db = rusqlite::Connection::open(&path)?;
            for table in ["w3_context", "w3_plans", "w3_edits"] {
                assert!(db.table_exists(None, table)?);
            }
        }
        assert_eq!(fs::read_dir(h.path().join("snapshots"))?.count(), 1);
    }
    Ok(())
}

#[test]
fn excerpt_must_match_the_real_author_and_unicode_selection() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let mut p = d.client()?;
    p.sub("quote", timeline(&id), None)?;
    c.chat(&id, &"界".repeat(241))?;
    let next = 1 + p.turn("quote", 1)?.len() as u64;
    let quote = |seq: u32, author: &str, text: String| {
        let mut cmd = send_text(&id, "response");
        if let C::SendMessage { reply_to, .. } = &mut cmd {
            *reply_to = Some(ReplyReference {
                target_session_id: id.clone(),
                target_seq: seq.into(),
                author_display: author.into(),
                excerpt: text,
            });
        }
        cmd
    };
    for cmd in [
        quote(3, "User", "界".into()),
        quote(1, "Other", "界".into()),
        quote(1, "User", "界".repeat(241)),
        quote(1, "User", "absent".into()),
        quote(2, "User", "Offline".into()),
    ] {
        assert!(c.call(cmd)?.is_err());
    }
    let marker = "sk-test-marker-0123456789";
    assert_eq!(
        c.call(quote(1, "User", marker.into()))?,
        Err(ErrorCode::SecretRedactionBlocked)
    );
    assert_eq!(c.load(&id)?.entries.len(), 2);
    c.cmd(quote(1, "User", "界".repeat(240)))?;
    let loaded = c.load(&id)?;
    assert!(
        matches!(&loaded.entries[2].kind,TimelineEntryKind::UserMessage{reply_to:Some(r),..} if r.excerpt.chars().count()==240)
    );
    p.turn("quote", next)?;
    let author = c.bots()?.remove(0).display_name;
    c.cmd(quote(2, &author, "Offline".into()))?;
    assert!(
        matches!(&c.load(&id)?.entries[4].kind, TimelineEntryKind::UserMessage{reply_to:Some(r),..} if r.author_display==author && r.excerpt=="Offline")
    );
    for file in fs::read_dir(h.path().join(".hexagon/v2/db"))? {
        let file = file?.path();
        if file.is_file() {
            assert!(
                !fs::read(file)?
                    .windows(marker.len())
                    .any(|bytes| bytes == marker.as_bytes())
            );
        }
    }
    d.stop()
}

#[test]
fn two_peers_cannot_both_commit_against_one_digest() -> Test {
    let h = home()?;
    let root = project(&h)?;
    fs::write(root.join("shared"), "original")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut a = d.client()?;
    let mut b = d.client()?;
    let (id, scope) = attach(&mut a, &root)?;
    let update = |text| {
        write(
            &id,
            &scope,
            "shared",
            text,
            Some(hex_core::sha256(b"original").to_hex().into()),
        )
    };
    let (first, second) = (update("left"), update("right"));
    let barrier = std::sync::Barrier::new(2);
    let (x, y) = std::thread::scope(|scope| {
        let left = scope.spawn(|| {
            barrier.wait();
            a.call(first).ok()
        });
        barrier.wait();
        let right = b.call(second).ok();
        (left.join().ok().flatten(), right)
    });
    let winner = match (x, y) {
        (Some(Ok(A::WorkspaceFileWritten { .. })), Some(Err(ErrorCode::Conflict))) => "left",
        (Some(Err(ErrorCode::Conflict)), Some(Ok(A::WorkspaceFileWritten { .. }))) => "right",
        _ => return Err("expected one CAS winner".into()),
    };
    assert_eq!(fs::read_to_string(root.join("shared"))?, winner);
    let barrier = std::sync::Barrier::new(2);
    let (first, second) = (
        write(&id, &scope, "new", "left", None),
        write(&id, &scope, "new", "right", None),
    );
    let (x, y) = std::thread::scope(|threads| {
        let left = threads.spawn(|| {
            barrier.wait();
            a.call(first).ok()
        });
        barrier.wait();
        let right = b.call(second).ok();
        (left.join().ok().flatten(), right)
    });
    let created = match (x, y) {
        (Some(Ok(A::WorkspaceFileWritten { .. })), Some(Err(ErrorCode::Conflict))) => "left",
        (Some(Err(ErrorCode::Conflict)), Some(Ok(A::WorkspaceFileWritten { .. }))) => "right",
        _ => return Err("expected one atomic create".into()),
    };
    assert_eq!(fs::read_to_string(root.join("new"))?, created);
    d.stop()
}

#[test]
fn stale_host_decision_and_unverified_digest_never_create_a_checkpoint() -> Test {
    use hex_daemon::transport::HostServices;
    let h = home()?;
    let root = project(&h)?;
    fs::write(root.join("note"), "old")?;
    let (id, _, plan) = proposal(&h, &root)?;
    let stale = std::sync::Mutex::new(None);
    let mut d = wave::Host::start(
        &h.path().join(".hexagon/v2/run"),
        HostServices::default().with_turn_edit(move |req| {
            let mut slot = stale.lock().map_err(|_| hex_daemon::Error::Stopped)?;
            if let Some(old) = slot.take() {
                return Ok(vec![old]);
            }
            let edit = |post: &str| {
                req.approve(
                    "note".into(),
                    hex_core::sha256(b"old").to_hex(),
                    "approved".into(),
                    hex_core::sha256(post.as_bytes()).to_hex(),
                )
            };
            *slot = Some(edit("approved"));
            Ok(vec![edit("different")])
        }),
    )?;
    let mut c = d.client()?;
    c.bind(&root)?;
    for _ in 0..2 {
        assert!(c.call(review(&plan, true))?.is_err());
        assert_eq!(fs::read_to_string(root.join("note"))?, "old");
        assert_eq!(c.load(&id)?.proposed_plans, std::slice::from_ref(&plan));
    }
    let R::TurnDiff { diff } = c.query(Q::GetTurnDiff {
        session_id: id,
        turn_id: None,
    })?
    else {
        return Err("diff".into());
    };
    assert!(diff.files.is_empty() && !diff.checkpoint_available);
    d.stop()
}

fn rejection(c: &mut Peer, frame: serde_json::Value) -> Test<ErrorCode> {
    c.send(&frame)?;
    match c.read::<ServerFrame>()? {
        ServerFrame::Error {
            request_id: Some(id),
            error,
            ..
        } if id.as_str() == "raw" => Ok(error.code),
        _ => Err("invalid input must be rejected with its request id".into()),
    }
}

#[test]
fn only_typed_reply_identity_can_select_the_source() -> Test {
    use serde_json::json;
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let id = c.direct()?;
    let other = c.direct()?;
    let mut p = d.client()?;
    p.sub("typed", timeline(&id), None)?;
    c.chat(&id, "source")?;
    p.turn("typed", 1)?;
    let mut frame =
        json!({"type":"command","request_id":"raw","command":send_text(&id,"typed reply")});
    frame["command"]["reply_to"] =
        json!({"message_id":format!("{id}:1"),"author_display":"User","excerpt":"source"});
    for fields in [
        json!({}),
        json!({"target_session_id":id}),
        json!({"target_seq":1}),
    ] {
        let mut invalid = frame.clone();
        invalid["command"]["reply_to"]
            .as_object_mut()
            .ok_or("ref")?
            .extend(fields.as_object().ok_or("fields")?.clone());
        assert_eq!(rejection(&mut c, invalid)?, ErrorCode::InvalidFrame);
    }
    for (target, n) in [(&other, 1), (&id, 0), (&id, 3)] {
        let mut invalid = frame.clone();
        invalid["command"]["reply_to"]["target_session_id"] = json!(target);
        invalid["command"]["reply_to"]["target_seq"] = json!(n);
        assert_eq!(rejection(&mut c, invalid)?, ErrorCode::ValidationFailed);
    }
    assert_eq!(c.load(&id)?.entries.len(), 2);
    frame["command"]["reply_to"]["target_session_id"] = json!(id);
    frame["command"]["reply_to"]["target_seq"] = json!(1);
    frame["command"]["reply_to"]["message_id"] = json!(format!("{other}:123"));
    c.send(&frame)?;
    assert!(matches!(
        c.read::<ServerFrame>()?,
        ServerFrame::CommandAck {
            result: A::MessageAccepted { .. },
            ..
        }
    ));
    let replay = c.load(&id)?;
    assert!(
        matches!(&replay.entries[2].kind,TimelineEntryKind::UserMessage{reply_to:Some(r),..} if r.target_session_id==id && r.target_seq.get()==1)
    );
    assert!(!serde_json::to_string(&replay)?.contains("message_id"));
    d.stop()
}

#[test]
fn reselected_scope_cannot_lend_its_generation_to_a_stale_session() -> Test {
    use serde_json::json;
    let h = home()?;
    let root = project(&h)?;
    fs::write(root.join("note"), "original")?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (old, scope) = attach(&mut c, &root)?;
    let old_workspace = c.load(&old)?.summary.workspace;
    c.unbind(&old_workspace)?;
    let (current, reselected) = attach(&mut c, &root)?;
    assert_eq!(scope, reselected);
    let list = |id: &SessionId| Q::ListWorkspaceFiles {
        session_id: id.clone(),
        scope_id: scope.clone(),
        rel_dir: None,
        max_entries: None,
    };
    for (kind, operation) in [
        ("query", json!(list(&current))),
        ("query", json!(read(&current, &scope, "note"))),
        (
            "command",
            json!(write(&current, &scope, "blocked", "no", None)),
        ),
    ] {
        let mut frame = json!({"type":kind,"request_id":"raw"});
        frame[kind] = operation;
        frame[kind]
            .as_object_mut()
            .ok_or("rpc")?
            .remove("session_id");
        assert_eq!(rejection(&mut c, frame)?, ErrorCode::InvalidFrame);
    }
    assert!(matches!(c.ask(list(&old))?, Err(ErrorCode::Unauthorized)));
    assert!(matches!(
        c.ask(read(&old, &scope, "note"))?,
        Err(ErrorCode::Unauthorized)
    ));
    assert_eq!(
        c.call(write(&old, &scope, "blocked", "no", None))?,
        Err(ErrorCode::Unauthorized)
    );
    assert!(!root.join("blocked").exists());
    c.query(list(&current))?;
    let R::WorkspaceFileContent { file } = c.query(read(&current, &scope, "note"))? else {
        return Err("file".into());
    };
    c.cmd(write(
        &current,
        &scope,
        "note",
        "current",
        Some(file.sha256),
    ))?;
    assert_eq!(fs::read_to_string(root.join("note"))?, "current");
    d.stop()
}

#[test]
fn group_reply_uses_the_real_member_at_that_sequence() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let draft = c.draft(ComposeDraftKind::Group)?;
    let A::ComposeDraftConfirmed {
        created_bots,
        started_session: Some(session),
        ..
    } = c.cmd(C::ConfirmComposeDraft {
        request: ConfirmDraftRequest {
            draft_id: draft.draft_id.clone(),
            edited_draft: draft,
            start_session: true,
        },
    })?
    else {
        return Err("group".into());
    };
    let id = session.session_id;
    let [first, second] = created_bots.as_slice() else {
        return Err("members".into());
    };
    let mut p = d.client()?;
    p.sub("member", timeline(&id), None)?;
    let message = |reference| {
        let mut cmd = send_text(&id, "group question");
        if let C::SendMessage {
            mentions, reply_to, ..
        } = &mut cmd
        {
            mentions.push(second.bot_id.clone());
            *reply_to = reference;
        }
        cmd
    };
    c.cmd(message(None))?;
    p.turn("member", 1)?;
    let source = c.load(&id)?;
    let entry = &source.entries[1];
    let TimelineEntryKind::AssistantMessage { bot_id, text, .. } = &entry.kind else {
        return Err("assistant".into());
    };
    assert_eq!(*bot_id, second.bot_id);
    let mut reference = ReplyReference {
        target_session_id: id.clone(),
        target_seq: entry.seq,
        author_display: first.display_name.clone(),
        excerpt: text.chars().take(24).collect(),
    };
    assert_eq!(
        c.call(message(Some(reference.clone())))?,
        Err(ErrorCode::ValidationFailed)
    );
    reference.author_display = second.display_name.clone();
    c.cmd(message(Some(reference.clone())))?;
    assert!(
        matches!(&c.load(&id)?.entries[2].kind,TimelineEntryKind::UserMessage{reply_to:Some(r),..} if r==&reference)
    );
    d.stop()
}

fn interrupted_checkpoint(undo: bool, drift: bool) -> Test {
    interrupted_case(undo, drift, false)
}
#[test]
fn ide_save_after_unpublished_intent_is_never_attributed_to_agent() -> Test {
    for undo in [false, true] {
        interrupted_case(undo, false, true)?;
    }
    Ok(())
}
fn interrupted_case(undo: bool, drift: bool, interrupt_first: bool) -> Test {
    use hex_daemon::transport::HostServices;
    let h = home()?;
    let root = project(&h)?;
    let path = root.join("note");
    fs::write(&path, "before")?;
    let (id, scope, plan) = proposal(&h, &root)?;
    let turn = plan.turn_id.clone().ok_or("turn")?;
    let expected = plan.clone();
    let mut d = wave::Host::start(
        &h.path().join(".hexagon/v2/run"),
        HostServices::default().with_turn_edit(move |req| {
            if req.plan != expected || req.scope_id != scope {
                return Err(hex_daemon::Error::Denied);
            }
            Ok(vec![req.approve(
                "note".into(),
                hex_core::sha256(b"before").to_hex(),
                "after".into(),
                hex_core::sha256(b"after").to_hex(),
            )])
        }),
    )?;
    let mut c = d.client()?;
    c.bind(&root)?;
    let revert = C::RevertTurnCheckpoint {
        session_id: id.clone(),
        turn_id: turn.clone(),
    };
    let op = if undo {
        c.cmd(review(&plan, true))?;
        revert.clone()
    } else {
        review(&plan, true)
    };
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    db.execute_batch("CREATE TRIGGER fail_write BEFORE INSERT ON w3_edits BEGIN SELECT raise(ABORT,'intent fault'); END;
        CREATE TRIGGER fail_undo BEFORE UPDATE OF state ON w3_edits WHEN new.state='reverting' BEGIN SELECT raise(ABORT,'undo fault'); END;")?;
    assert!(c.call(op.clone())?.is_err());
    assert_eq!(
        fs::read_to_string(&path)?,
        if undo { "after" } else { "before" }
    );
    db.execute_batch("DROP TRIGGER fail_write; DROP TRIGGER fail_undo;")?;
    db.execute_batch(
        "CREATE TRIGGER fail_receipt BEFORE UPDATE OF state ON w3_edits
        WHEN new.state IN ('applied','reverted') BEGIN SELECT raise(ABORT,'receipt fault'); END;",
    )?;
    if interrupt_first {
        // Keep the intent and stop dispatch before the first publish by invalidating its batch count.
        let trigger = if undo { "UPDATE OF state" } else { "INSERT" };
        let state = if undo { "reverting" } else { "reserved" };
        db.execute_batch(&format!("CREATE TRIGGER hold AFTER {trigger} ON w3_edits WHEN new.state='{state}' BEGIN UPDATE w3_edits SET state='hold' WHERE action=new.action; END;"))?;
        assert_eq!(c.call(op.clone())?, Err(ErrorCode::Conflict));
        d.stop()?;
        let prior = if undo { "after" } else { "before" };
        assert_eq!(fs::read_to_string(&path)?, prior);
        db.execute_batch("DROP TRIGGER hold; DROP TRIGGER fail_receipt;")?;
        assert_eq!(
            db.execute("UPDATE w3_edits SET state=? WHERE state='hold'", [state])?,
            1
        );
        drop(db);
        let d = Daemon::launch(h.path(), false)?;
        let mut c = d.client()?;
        let (other, scope) = attach(&mut c, &root)?;
        c.cmd(write(
            &other,
            &scope,
            "note",
            "after",
            Some(hex_core::sha256(prior.as_bytes()).to_hex().into()),
        ))?;
        let q = Q::GetTurnDiff {
            session_id: id,
            turn_id: Some(turn),
        };
        assert_eq!(c.ask(q)?, Err(ErrorCode::Conflict));
        assert_eq!(c.call(revert)?, Err(ErrorCode::UnknownSideEffectInFlight));
        let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
        let n:u32=db.query_row("SELECT count(*) FROM effects e JOIN w3_edits w ON e.id=w.action WHERE e.status='Committed'",[],|r|r.get(0))?;
        assert_eq!(n, u32::from(undo));
        assert_eq!(
            db.query_row("SELECT state FROM w3_edits", [], |r| r.get::<_, String>(0))?,
            state
        );
        assert_eq!(fs::read_to_string(&path)?, "after");
        return d.stop();
    }
    let result = c.call(op.clone())?;
    let actual = if undo { "before" } else { "after" };
    assert_eq!(fs::read_to_string(&path)?, actual);
    db.execute_batch("DROP TRIGGER fail_receipt")?;
    if drift {
        db.execute_batch("DELETE FROM workspace_path_roots;")?;
    }
    drop(db);
    d.stop()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let q = Q::GetTurnDiff {
        session_id: id,
        turn_id: Some(turn),
    };
    assert_eq!(result, Err(ErrorCode::UnknownSideEffectInFlight));
    if drift {
        // Pre-upgrade legacy DB without workspace_path_roots stays fail-closed until re-bound;
        // enter drift checks immediately after re-bind before any reconciliation can run.
        assert_eq!(c.ask(q.clone())?, Err(ErrorCode::Unauthorized));
        c.bind(&root)?;
        use proptest::{prelude::*, test_runner::*};
        let mut runner = TestRunner::new(Config {
            cases: 8,
            rng_seed: RngSeed::Fixed(0x22907),
            failure_persistence: None,
            ..Config::default()
        });
        let peer = std::cell::RefCell::new(c);
        runner.run(&"manual-[a-z0-9]{1,24}", |text| {
            fs::write(&path, &text)?;
            let mut c = peer.borrow_mut();
            prop_assert!(matches!(
                c.ask(q.clone()).map_err(|_| TestCaseError::fail("diff"))?,
                Err(ErrorCode::Conflict)
            ));
            prop_assert!(
                c.call(revert.clone())
                    .map_err(|_| TestCaseError::fail("undo"))?
                    .is_err()
            );
            prop_assert_eq!(fs::read_to_string(&path)?, text);
            Ok(())
        })?;
        return d.stop();
    }
    // Persisted workspace_path_roots auto-rehydrates via 5-gate verification and safely reconciles.
    let recovered = c.ask(q)?;
    assert!(
        matches!(&recovered, Ok(R::TurnDiff{diff}) if diff.checkpoint_available != undo && diff.files.len() == usize::from(!undo)),
        "unreconciled checkpoint: {recovered:?}"
    );
    assert!(c.call(op)?.is_err());
    assert_eq!(fs::read_to_string(&path)?, actual);
    if !undo {
        c.cmd(revert)?;
    }
    assert_eq!(fs::read_to_string(&path)?, "before");
    d.stop()
}

#[test]
fn interrupted_checkpoint_write_reconciles_after_restart() -> Test {
    interrupted_checkpoint(false, false)
}

#[test]
fn interrupted_checkpoint_revert_reconciles_after_restart() -> Test {
    interrupted_checkpoint(true, false)
}

#[test]
fn interrupted_checkpoint_never_replays_over_drift() -> Test {
    for undo in [false, true] {
        interrupted_checkpoint(undo, true)?;
    }
    Ok(())
}

#[test]
fn legacy_duplicate_labels_and_session_hashes_are_safe_after_reopen() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let bot_id = c.bots()?.remove(0).bot_id;
    let mut cases = vec![];
    for (dir, label) in [
        ("work", "work"),
        ("other/work", "work 2"),
        ("hidden", "Workspace"),
        ("gone", "Workspace"),
    ] {
        let path = h.path().join(dir);
        fs::create_dir_all(&path)?;
        let workspace = c.bind(&path)?;
        let A::SessionCreated { session } = c.cmd(C::CreateSession {
            target: SessionTarget::DirectBot {
                bot_id: bot_id.clone(),
            },
            workspace: workspace.clone(),
            title: Some("Keep my title".into()),
            is_instant: false,
        })?
        else {
            return Err("create".into());
        };
        if dir == "gone" {
            c.unbind(&workspace)?;
            c.bind(&path)?;
        }
        cases.push((
            session.session_id,
            workspace.scope_id().ok_or("scope")?.clone(),
            dir,
            label,
        ));
    }
    d.stop()?;
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    for (id, scope, dir, _) in &cases {
        let legacy = &scope.as_str()[..12];
        let title = if *dir == "hidden" {
            legacy
        } else {
            "Keep my title"
        };
        assert_eq!(db.execute("UPDATE wire_records SET body=json_set(body,'$.workspace.display_name',?,'$.title',?) WHERE kind='SessionSummary' AND id=?",
             rusqlite::params![legacy,title,id.as_str()])?,1);
        let leaf = match *dir {
            "hidden" => None,
            "gone" => Some("gone"),
            _ => Some("work"),
        };
        assert_eq!(db.execute("UPDATE wire_records SET body=json_quote(?) WHERE kind='PickedLeaf' AND id=(SELECT generation FROM workspace_bindings WHERE scope=?)",
            rusqlite::params![leaf,scope.as_str()])?,1);
    }
    drop(db);
    for _ in 0..2 {
        let d = Daemon::launch(h.path(), true)?;
        let mut c = d.client()?;
        let R::SessionList { sessions } = c.query(Q::ListSessions {
            search: None,
            limit: None,
            include_archived: false,
        })?
        else {
            return Err("list".into());
        };
        let R::BoundWorkspaces { workspaces } = c.query(Q::ListBoundWorkspaces)? else {
            return Err("workspaces".into());
        };
        let logs = c.logs()?;
        for (id, scope, dir, label) in &cases {
            if *dir != "gone" {
                assert!(workspaces.iter().any(|w|matches!(w,WorkspaceScope::Directory{scope_id,display_name,..} if scope_id==scope && display_name==label)));
                assert!(
                    logs.workspaces
                        .iter()
                        .any(|w| w.workspace_scope_id == *scope && w.display_name == *label)
                );
            }
            let listed = sessions
                .iter()
                .find(|s| s.session_id == *id)
                .ok_or("listed")?;
            let loaded = c.load(id)?.summary;
            for summary in [listed, &loaded] {
                let WorkspaceScope::Directory { display_name, .. } = &summary.workspace else {
                    return Err("directory".into());
                };
                assert_eq!(display_name, label);
                assert_eq!(
                    summary.title,
                    if *dir == "hidden" {
                        *label
                    } else {
                        "Keep my title"
                    }
                );
            }
        }
        d.stop()?;
    }
    Ok(())
}

#[test]
fn unsafe_workspace_names_never_escape_full_or_incremental_replay() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, _) = attach(&mut c, &project(&h)?)?;
    let next = h.path().join("next");
    fs::create_dir(&next)?;
    let workspace = c.bind(&next)?;
    c.cmd(C::SwitchWorkspace {
        session_id: id.clone(),
        workspace,
    })?;
    d.stop()?;
    let marker = "../../legacy-private-path";
    let db = rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?;
    assert_eq!(
        db.execute(
            "UPDATE wire_records SET body=json_set(body,'$.workspace.display_name',?1)
        WHERE id=?2 AND kind='SessionSummary'",
            [marker, id.as_str()]
        )?,
        1
    );
    assert_eq!(
        db.execute(
            "UPDATE wire_timeline SET body=json_set(body,
        '$.kind.previous.display_name',?1,'$.kind.current.display_name',?1)
        WHERE session=?2 AND seq=2 AND json_extract(body,'$.kind.kind')='workspace_changed'",
            [marker, id.as_str()]
        )?,
        1
    );
    drop(db);
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    for q in [
        Q::ListSessions {
            search: None,
            limit: None,
            include_archived: false,
        },
        Q::LoadSession {
            session_id: id.clone(),
            since_seq: None,
            limit: None,
        },
        Q::LoadSession {
            session_id: id,
            since_seq: Some(1.into()),
            limit: Some(1),
        },
    ] {
        let result = c.query(q)?;
        assert!(!serde_json::to_string(&result)?.contains(marker));
        if let R::SessionLoaded { snapshot } = result {
            assert!(
                matches!(snapshot.entries.last().map(|e|&e.kind),Some(TimelineEntryKind::WorkspaceChanged{
                previous:WorkspaceScope::Directory{display_name:old,..},
                current:WorkspaceScope::Directory{display_name:new,..}}) if old=="Workspace" && new=="next")
            );
        }
    }
    d.stop()
}

#[test]
fn v414_ide_source_roundtrip() -> Test {
    use std::os::unix::fs::MetadataExt;
    let h = home()?;
    let root = project(&h)?;
    let d = Daemon::launch(h.path(), false)?;
    let mut c = d.client()?;
    let (id, scope) = attach(&mut c, &root)?;
    let text = format!(
        "QA413-manual-pause-1798701560167\n{}\nfetch('/api/fail?token=secret123')",
        hex_core::sha256(b"v414").to_hex()
    );
    c.cmd(write(&id, &scope, "pause.txt", &text, None))?;
    let R::WorkspaceFileContent { file } = c.query(read(&id, &scope, "pause.txt"))? else {
        return Err("file".into());
    };
    assert_eq!(file.content_utf8, text);
    assert_eq!(
        file.sha256.as_str(),
        hex_core::sha256(text.as_bytes()).to_hex()
    );
    let path = root.join("pause.txt");
    let old = fs::metadata(&path)?;
    assert_eq!(
        c.call(write(
            &id,
            &scope,
            "pause.txt",
            "sk-test-marker",
            Some(file.sha256)
        ))?,
        Err(ErrorCode::SecretRedactionBlocked)
    );
    let now = fs::metadata(&path)?;
    assert_eq!((old.dev(), old.ino()), (now.dev(), now.ino()));
    assert_eq!(fs::read_to_string(path)?, text);
    assert!(
        !fs::read_dir(root)?
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().starts_with(".hex-"))
    );
    d.stop()
}
