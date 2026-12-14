use super::*;
use hex_daemon::{
    auth::AppKey,
    ids::BackendId,
    platform::{Agent, Mode},
    store::Fence,
    transport::{Client, Reply, Request},
};
use std::fs;

fn export(c: &mut Peer, workspace_scope_id: Option<WorkspaceScopeId>) -> Test<String> {
    let A::DebugBundleExported { archive_path, .. } =
        c.cmd(C::ExportDebugBundle { workspace_scope_id })?
    else {
        return Err("export".into());
    };
    Ok(fs::read_to_string(archive_path)?)
}

fn dispatch(d: &Daemon) -> Test<Fence> {
    let mut c = Client::connect(&d.1, &AppKey::new([42; 32]))?;
    let id = BackendId::fresh();
    let Reply::Candidates(_, pins) = c.request(&Request::Inspect(Agent::Agy, id, false))? else {
        return Err("agent".into());
    };
    assert!(matches!(c.request(&Request::Bind(id, pins[0]))?, Reply::Ok));
    let Reply::Started(f) = c.request(&Request::Workspace { backends: vec![id] })? else {
        return Err("open".into());
    };
    assert!(matches!(
        c.request(&Request::Start(f, Mode::Restricted))?,
        Reply::Rejected
    ));
    assert!(matches!(
        c.request(&Request::Start(f, Mode::LocalUser))?,
        Reply::Ok
    ));
    assert!(matches!(c.request(&Request::Cancel(f))?, Reply::Stopped(_)));
    Ok(f)
}
fn absent(data: &str, f: Fence) {
    for id in [
        f.session.to_string(),
        f.turn.to_string(),
        f.backend.to_string(),
        f.bot.to_string(),
    ] {
        assert!(!data.contains(&id), "leaked private dispatch");
    }
}
fn both(data: &str, f: Fence) -> Test {
    let lines = data
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let events = lines
        .iter()
        .filter(|line| line["session_id"] == f.session.to_string())
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 2, "expected dispatch success and failure");
    assert_eq!(events[0]["failure"], "denied");
    assert!(events[1]["failure"].is_null());
    for row in events {
        assert_eq!(row["component"], "dispatch");
        assert_eq!(row["turn_id"], f.turn.to_string());
        assert_eq!(row["bot_id"], f.bot.to_string());
        assert_eq!(row["backend_id"], f.backend.to_string());
        assert_eq!(row["attempt_epoch"], f.epoch);
    }
    Ok(())
}
#[test]
fn native_dispatch_is_partitioned_for_both_outcomes_and_archived_on_revoke() -> Test {
    let h = home()?;
    let home = h.path();
    let a = home.join("a");
    let b = home.join("b");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    common::compile_agent(home, "agy")?;
    let launch = |p: &Path| Daemon::in_directory(home, p, true, false, None);
    let d = launch(&b)?;
    let mut c = d.client()?;
    let wb = c.bind(&b)?;
    let bid = wb.scope_id().cloned().ok_or("B")?;
    let fb = dispatch(&d)?;
    d.stop()?;
    let d = launch(&a)?;
    let mut c = d.client()?;
    let wa = c.bind(&a)?;
    let aid = wa.scope_id().cloned().ok_or("A")?;
    let fa = dispatch(&d)?;
    let base = home.join(".hexagon/v2/logs");
    let file = |id: &WorkspaceScopeId| {
        base.join("workspaces")
            .join(id.as_str())
            .join("current.jsonl")
    };
    let ea = export(&mut c, Some(aid.clone()))?;
    both(&ea, fa)?;
    absent(&ea, fb);
    both(&export(&mut c, Some(bid.clone()))?, fb)?;
    let bdata = fs::read(file(&bid))?;
    c.cmd(C::ClearDebugLogs {
        workspace_scope_id: Some(aid.clone()),
    })?;
    assert!(!file(&aid).exists());
    assert_eq!(bdata, fs::read(file(&bid))?);
    let old = dispatch(&d)?;
    let mut private = Client::connect(&d.1, &AppKey::new([42; 32]))?;
    let Reply::Started(unbound) = private.request(&Request::Open {
        backends: vec![BackendId::fresh()],
    })?
    else {
        return Err("unbound".into());
    };
    assert!(matches!(
        private.request(&Request::Start(unbound, Mode::LocalUser))?,
        Reply::Rejected
    ));
    let archived = fs::read(file(&aid))?;
    d.client()?.unbind(&wa)?;
    assert!(matches!(
        private.request(&Request::Start(old, Mode::LocalUser))?,
        Reply::Rejected
    ));
    let verify = |c: &mut Peer| -> Test {
        for req in [
            C::ClearDebugLogs {
                workspace_scope_id: Some(aid.clone()),
            },
            C::ExportDebugBundle {
                workspace_scope_id: Some(aid.clone()),
            },
        ] {
            assert_eq!(c.call(req)?, Err(ErrorCode::Unauthorized));
        }
        let data = export(c, None)?;
        both(&data, fb)?;
        absent(&data, fa);
        absent(&data, old);
        absent(&data, unbound);
        let global = fs::read_to_string(base.join("global/current.jsonl"))?;
        for f in [fa, fb, old] {
            absent(&global, f);
        }
        Ok(())
    };
    verify(&mut c)?;
    d.stop()?;
    // Model an older binary which also wrote these known, now revoked
    // identifiers beside unrelated global data. Never infer a grant on boot.
    let global = base.join("global/current.jsonl");
    fs::OpenOptions::new()
        .append(true)
        .open(&global)?
        .write_all(&archived)?;
    let d = launch(&b)?;
    let mut c = d.client()?;
    c.query(Q::ListBots)?;
    verify(&mut c)?;
    c.cmd(C::ClearDebugLogs {
        workspace_scope_id: None,
    })?;
    assert_eq!(archived, fs::read(file(&aid))?);
    let mut kept = 0;
    for entry in fs::read_dir(base.join("global"))? {
        kept += usize::from(fs::read(entry?.path())?.ends_with(&archived));
    }
    assert_eq!(kept, 1);
    assert!(!file(&bid).exists());
    let live = dispatch(&d)?;
    both(&export(&mut c, Some(bid))?, live)?;
    d.stop()
}

#[test]
fn legacy_global_dispatch_never_becomes_global_authority() -> Test {
    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let scope = c.bind(&project(&h)?)?;
    c.unbind(&scope)?;
    d.stop()?;
    let dir = h.path().join(".hexagon/v2/logs/global");
    let current = dir.join("current.jsonl");
    let mut old: serde_json::Value = serde_json::from_str(
        fs::read_to_string(&current)?
            .lines()
            .next()
            .ok_or("global")?,
    )?;
    let unknown = uuid::Uuid::now_v7().to_string();
    old["component"] = "dispatch".into();
    old["session_id"] = unknown.clone().into();
    old["attempt_epoch"] = 1.into();
    let payload = format!("{old}\n");
    fs::OpenOptions::new()
        .append(true)
        .open(&current)?
        .write_all(payload.as_bytes())?;
    let part = dir.join(format!("part-{}.jsonl", uuid::Uuid::now_v7()));
    fs::copy(&current, &part)?;
    for _ in 0..2 {
        let d = Daemon::launch(h.path(), true)?;
        let mut c = d.client()?;
        c.query(Q::ListBots)?;
        let data = export(&mut c, None)?;
        assert!(!data.contains(&unknown), "old global dispatch leaked");
        assert!(data.contains("query"));
        c.cmd(C::ClearDebugLogs {
            workspace_scope_id: None,
        })?;
        d.stop()?;
        let mut kept = 0;
        for e in fs::read_dir(&dir)? {
            let s = fs::read_to_string(e?.path())?;
            kept += s.matches(&payload).count();
        }
        assert_eq!(kept, 2, "all old dispatch history retained");
    }
    Ok(())
}

#[test]
fn exact_receipt_after_revoke_is_reconciliation_only() -> Test {
    use hex_daemon::ids::{ActionId, AttemptId, BotId, SessionId, TurnId};
    let h = home()?;
    let key = AppKey::new([42; 32]);
    let open = Request::Workspace {
        backends: vec![BackendId::fresh()],
    };
    let d = Daemon::in_directory(h.path(), &project(&h)?, false, false, None)?;
    let mut host = d.client()?;
    let w = host.bind(&project(&h)?)?;
    let mut c = Client::connect(&d.1, &key)?;
    let Reply::Started(old) = c.request(&open)? else {
        return Err("old".into());
    };
    let k = ActionId::fresh();
    assert!(matches!(c.request(&Request::Intent(old, k))?, Reply::Ok));
    host.unbind(&w)?;
    d.stop()?;

    let d = Daemon::in_directory(h.path(), &project(&h)?, false, false, None)?;
    let mut host = d.client()?;
    let mut c = Client::connect(&d.1, &key)?;
    let receipt = |f| Request::Receipt(f, k, [9; 32]);
    for f in [
        Fence {
            session: SessionId::fresh(),
            ..old
        },
        Fence {
            bot: BotId::fresh(),
            ..old
        },
        Fence {
            attempt: AttemptId::fresh(),
            ..old
        },
        Fence {
            turn: TurnId::fresh(),
            ..old
        },
        Fence {
            backend: BackendId::fresh(),
            ..old
        },
        Fence {
            epoch: old.epoch + 1,
            ..old
        },
    ] {
        assert!(matches!(c.request(&receipt(f))?, Reply::Rejected));
    }
    assert!(matches!(
        c.request(&Request::Receipt(old, ActionId::fresh(), [9; 32]))?,
        Reply::Rejected
    ));
    assert!(
        matches!(c.request(&receipt(old))?, Reply::Ok),
        "exact registered receipt after restart"
    );
    assert!(matches!(c.request(&receipt(old))?, Reply::Ok));
    assert!(matches!(
        c.request(&Request::Receipt(old, k, [8; 32]))?,
        Reply::Rejected
    ));
    let denied = |c: &mut Client| -> Test {
        for request in [
            Request::Begin(old.session, old.bot),
            Request::Intent(old, ActionId::fresh()),
            Request::Start(old, Mode::LocalUser),
            Request::Search(old, None),
            Request::Remember(
                old,
                hex_daemon::memory::Domain::Workspace,
                "late".into(),
                None,
            ),
        ] {
            assert!(matches!(c.request(&request)?, Reply::Rejected));
        }
        Ok(())
    };
    denied(&mut c)?;
    assert!(matches!(c.request(&open)?, Reply::Rejected));
    assert_eq!(
        host.call(C::ExportDebugBundle {
            workspace_scope_id: w.scope_id().cloned()
        })?,
        Err(ErrorCode::Unauthorized)
    );
    d.stop()?;

    let d = Daemon::in_directory(h.path(), &project(&h)?, false, false, None)?;
    let mut host = d.client()?;
    assert_eq!(host.bind(&project(&h)?)?, w);
    let mut c = Client::connect(&d.1, &key)?;
    denied(&mut c)?;
    let Reply::Started(next) = c.request(&open)? else {
        return Err("new".into());
    };
    assert!(matches!(c.request(&receipt(next))?, Reply::Rejected));
    assert!(matches!(c.request(&Request::Intent(next, k))?, Reply::Ok));
    assert!(matches!(c.request(&receipt(old))?, Reply::Ok));
    assert!(matches!(
        c.request(&Request::Receipt(old, k, [8; 32]))?,
        Reply::Rejected
    ));
    assert!(matches!(
        c.request(&Request::Intent(next, ActionId::fresh()))?,
        Reply::Rejected
    ));
    assert!(matches!(
        c.request(&Request::Receipt(next, k, [8; 32]))?,
        Reply::Ok
    ));
    assert!(matches!(
        c.request(&Request::Intent(next, ActionId::fresh()))?,
        Reply::Ok
    ));
    d.stop()
}

#[test]
fn seven_legacy_segments_preserve_history_and_business_until_offline_relocation() -> Test {
    use std::os::unix::fs::DirBuilderExt;

    let h = home()?;
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let scope = c.bind(&project(&h)?)?;
    d.stop()?;

    // Only synthetic files inside this test's private HOME, with no live
    // writer. Seven tiny segments exhaust file count, not the byte limit.
    let global = h.path().join(".hexagon/v2/logs/global");
    let current = global.join("current.jsonl");
    let mut row: serde_json::Value = serde_json::from_str(
        fs::read_to_string(&current)?
            .lines()
            .next()
            .ok_or("template")?,
    )?;
    row["component"] = "dispatch".into();
    let mut originals = Vec::new();
    for i in 0..7 {
        row["session_id"] = uuid::Uuid::now_v7().to_string().into();
        let bytes = format!("{row}\n").into_bytes();
        fs::write(&current, &bytes)?;
        if i != 6 {
            fs::copy(
                &current,
                global.join(format!("part-{}.jsonl", uuid::Uuid::now_v7())),
            )?;
        }
        originals.push(bytes);
    }
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    let mut observer = d.client()?;
    let verify = |c: &mut Peer| -> Test {
        let status = c.logs()?;
        assert!(status.enabled);
        assert_eq!(status.max_bytes.get(), 50_000_000);
        assert_eq!(status.total_bytes.get(), 0);
        assert!(export(c, None)?.is_empty());
        assert!(export(c, scope.scope_id().cloned())?.is_empty());
        assert!(!current.exists());
        Ok(())
    };
    verify(&mut c)?;
    c.unbind(&scope)?;
    assert_eq!(c.bind(&project(&h)?)?, scope);
    let A::DebugLogsCleared { freed_bytes } = c.cmd(C::ClearDebugLogs {
        workspace_scope_id: None,
    })?
    else {
        return Err("clear".into());
    };
    assert_eq!(freed_bytes.get(), 0);
    let id = c.direct()?;
    c.cmd(C::BindWorkspace {
        session_id: id.clone(),
        workspace: scope.clone(),
    })?;
    observer.sub("active", timeline(&id), None)?;
    c.chat(&id, "continue working")?;
    assert!(matches!(
        observer.turn("active", 1)?.last(),
        Some(StreamDeltaEvent::TurnCompleted { .. })
    ));
    let snapshot = c.load(&id)?;
    let [binding, messages @ ..] = snapshot.entries.as_slice() else {
        return Err("empty session".into());
    };
    assert!(
        matches!(&binding.kind,TimelineEntryKind::WorkspaceChanged{current,..} if *current==scope)
    );
    assert_eq!(messages.len(), 2);
    assert!(
        matches!(&messages[0].kind, TimelineEntryKind::UserMessage{text,..} if text=="continue working")
    );
    assert!(
        matches!(&messages[1].kind, TimelineEntryKind::AssistantMessage{text,..} if !text.is_empty())
    );
    verify(&mut c)?;
    d.stop()?;

    // Simulate explicitly authorized offline preservation, never deletion.
    let preserved = h.path().join("offline-preservation");
    fs::DirBuilder::new().mode(0o700).create(&preserved)?;
    let mut moved = Vec::new();
    for entry in fs::read_dir(&global)? {
        let entry = entry?;
        let name = entry.file_name();
        assert!(name.to_str().is_some_and(|s| s.starts_with("legacy-")));
        let bytes = fs::read(entry.path())?;
        let i = originals
            .iter()
            .position(|expected| *expected == bytes)
            .ok_or("modified history")?;
        originals.swap_remove(i);
        let dest = preserved.join(name);
        fs::rename(entry.path(), &dest)?;
        moved.push((dest, bytes));
    }
    assert!(originals.is_empty());
    assert_eq!(moved.len(), 7);
    let d = Daemon::launch(h.path(), true)?;
    let mut c = d.client()?;
    assert_eq!(c.load(&id)?.entries, snapshot.entries);
    c.query(Q::ListBots)?;
    assert!(c.logs()?.global_bytes.get() > 0);
    let active = export(&mut c, None)?;
    assert!(active.contains("query"));
    assert!(!active.contains("dispatch"));
    d.stop()?;
    for (file, bytes) in moved {
        assert_eq!(fs::read(file)?, bytes);
    }
    Ok(())
}
