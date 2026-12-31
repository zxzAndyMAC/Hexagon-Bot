#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::*;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn inv_v47_tail_01_09_inline_draft_and_interactive_ports() -> Test {
    let home = tempfile::tempdir()?;
    let run = home.path().join(".hexagon/v2/run");
    for path in [
        home.path().to_path_buf(),
        home.path().join(".hexagon"),
        home.path().join(".hexagon/v2"),
        run.clone(),
    ] {
        fs::create_dir_all(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let services = HostServices::default().with_home_dir(home.path().to_owned());
    let key = [42; 32];
    let handle = thread::spawn(move || serve_host(&run, key, services));
    let start = Instant::now();
    let mut one = loop {
        match Client::connect(&sock, &AppKey::new(key)) {
            Ok(c) => break c,
            Err(_) if start.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    };

    let id = || RequestId::new(uuid::Uuid::now_v7().to_string());
    let ServerFrame::QueryResult {
        result: QueryResponse::BotList { bots },
        ..
    } = one.ping(ClientFrame::Query {
        request_id: id(),
        query: QueryRequest::ListBots,
    })?
    else {
        return Err("bots".into());
    };
    let target = SessionTarget::DirectBot {
        bot_id: bots[0].bot_id.clone(),
    };
    let cmd = |command| ClientFrame::Command {
        request_id: id(),
        command,
    };
    let ServerFrame::CommandAck {
        result: CommandResponse::SessionCreated { session, .. },
        ..
    } = one.ping(cmd(CommandRequest::CreateSession {
        target: target.clone(),
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("session".into());
    };

    let sid = session.session_id;
    let text = "另开新会话";
    let saved = one.ping(cmd(CommandRequest::SaveSessionDraft {
        queued_messages: vec![],
        session_id: sid.clone(),
        text: text.into(),
        attachment_tokens: vec![],
        retained_attachment_ids: vec![],
        stashed_text: Some("later".into()),
        base_revision: None,
        window_id: Some("tail".into()),
    }))?;
    assert!(
        matches!(
            saved,
            ServerFrame::CommandAck {
                result: CommandResponse::SessionDraftSaved { .. },
                ..
            }
        ),
        "{saved:?}"
    );
    let sent = one.ping(cmd(CommandRequest::SendMessage {
        session_id: sid.clone(),
        text: text.into(),
        retire_queued_item_id: None,
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?;
    assert!(
        matches!(&sent,ServerFrame::CommandAck{result:CommandResponse::MessageAccepted{dispatched_turn_ids,..},..} if dispatched_turn_ids.is_empty()),
        "{sent:?}"
    );
    let db = rusqlite::Connection::open(home.path().join(".hexagon/v2/db/main.sqlite"))?;
    let row: (String, String, i64) = db.query_row(
        "SELECT text,stashed_text,revision FROM session_drafts WHERE session_id=?",
        [sid.as_str()],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    assert_eq!(row, ("".into(), "later".into(), 2));
    let ServerFrame::CommandAck {
        result: CommandResponse::SessionCreated { session: other, .. },
        ..
    } = one.ping(cmd(CommandRequest::CreateSession {
        target,
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("second session".into());
    };
    let port = std::net::TcpListener::bind("127.0.0.1:0")?
        .local_addr()?
        .port();
    let ServerFrame::CommandAck {
        result: CommandResponse::PtySessionStarted { pty },
        ..
    } = one.ping(cmd(CommandRequest::StartPtySession {
        session_id: Some(sid.clone()),
        workspace_scope_id: None,
        dimensions: PtyDimensions { cols: 80, rows: 24 },
        initial_label: Some("local".into()),
    }))?
    else {
        return Err("pty".into());
    };
    let write=one.ping(cmd(CommandRequest::WritePtyInput{
        pty_session_id:pty.pty_session_id.clone(),lane:PtyInputLane::Standard,
        data:format!("/usr/bin/python3 -c 'import socket,time; s=socket.socket(); s.bind((\"127.0.0.1\",{port})); s.listen(); time.sleep(15)'\n"),
    }))?;
    assert!(matches!(write, ServerFrame::CommandAck { .. }), "{write:?}");
    let ports = |c: &mut Client, session_id: SessionId| -> Test<Vec<ManagedPortSummary>> {
        let ServerFrame::QueryResult {
            result: QueryResponse::ManagedPortList { ports, .. },
            ..
        } = c.ping(ClientFrame::Query {
            request_id: id(),
            query: QueryRequest::ListManagedPorts { session_id },
        })?
        else {
            return Err("port list".into());
        };
        Ok(ports)
    };
    let start = Instant::now();
    loop {
        if ports(&mut one, sid.clone())?
            .iter()
            .any(|p| p.port == port && p.session_id == sid && p.proc_id.is_none())
        {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "interactive listener missing"
        );
        thread::sleep(Duration::from_millis(60));
    }
    assert!(ports(&mut one, other.session_id)?.is_empty());
    assert!(
        hex_daemon::pty::proc_host::ManagedProcHost::global()
            .owned_port_grant(&sid, port)
            .is_none()
    );
    assert!(matches!(
        one.ping(cmd(CommandRequest::TerminatePtySession {
            pty_session_id: pty.pty_session_id,
            force: true
        }))?,
        ServerFrame::CommandAck { .. }
    ));
    assert!(ports(&mut one, sid)?.is_empty());
    one.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "daemon exit")??;
    Ok(())
}

#[test]
fn inv_v47_tail_05_11_upgrade_and_warm_boot() -> Test {
    use hex_daemon::{
        memory::Domain,
        store::{Store, Target},
        upgrade,
    };
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let md = root.join("memory.md");
    let store = Store::open(root)?;
    let b = store.bot(&[hex_daemon::ids::BackendId::fresh()])?;
    let s = store.session(Target::Direct(b), None)?;
    store.memory(s, b)?.save(Domain::Soul, "unchanged", None)?;
    drop(store);
    let state = root.join("upgrade-state.json");
    let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&state)?)?;
    assert_eq!(old["phase"], "Committed");
    old["active_ver"] = "0.1.0".into();
    fs::write(&state, serde_json::to_vec(&old)?)?;
    let migrated = Store::open(root)?;
    assert_eq!(upgrade::status(&migrated)?.current_version, "4.12.0");
    drop(migrated);
    let current: serde_json::Value = serde_json::from_slice(&fs::read(&state)?)?;
    assert_eq!(current["active_ver"], "4.12.0");
    let before = fs::metadata(&md)?;
    let start = Instant::now();
    let _store = Store::open(root)?;
    let warm = start.elapsed();
    let _ = std::io::Write::write_fmt(
        &mut std::io::stderr(),
        format_args!("committed warm boot {warm:?}\n"),
    );
    assert!(warm < Duration::from_millis(50));
    let after = fs::metadata(&md)?;
    assert_eq!(
        (before.ino(), before.modified()?),
        (after.ino(), after.modified()?)
    );
    let version = std::process::Command::new(env!("CARGO_BIN_EXE_hex"))
        .arg("--version")
        .output()?;
    assert!(version.status.success());
    assert_eq!(String::from_utf8(version.stdout)?.trim(), "hex 4.12.0");
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../hex-desktop/tauri.conf.json"))?;
    assert_eq!(config["version"], "4.12.0");
    Ok(())
}

#[test]
fn inv_v47_tail_08_unicode_binary() {
    use hex_core::{cli_interop::*, sha256};
    let check = |path: &str| {
        let digest = sha256(b"fixture");
        validate_cli_manifest(
            &CliManifest {
                bin_path: path,
                bin_sha256: digest,
                new_args: &["start"],
                resume_args: &["resume", "{session_id}"],
                env_allowlist: &["LANG"],
                session_id_regex: "^[a-zA-Z0-9_-]+$",
                transcript_glob: "sessions/*.jsonl",
                supports_slash_escape: true,
            },
            &[(path, digest)],
        )
    };
    assert_eq!(check("/tmp/山泉/适配器"), Ok(()));
    for path in [
        "relative",
        "/x/../y",
        "/x//y",
        "/x/",
        "/x;id",
        "/x$y",
        "/x y",
        "/x\0",
        "/x\u{200b}",
        "/x\u{202e}",
        "/x\u{3164}",
        "/x／y",
        "/x＼y",
        "/x\u{e0001}",
    ] {
        assert_eq!(check(path), Err(CliManifestError::Binary), "{path:?}");
    }
}

#[test]
fn inv_v47_tail_10_branch_errors() -> Test {
    use hex_daemon::{
        Error,
        auth::{AppKey, AuthGate},
        store::Store,
    };
    use std::process::Command;
    let tmp = tempfile::tempdir()?;
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo)?;
    let git = |args: &[&str]| -> Test {
        assert!(
            Command::new("/usr/bin/git")
                .env_clear()
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .current_dir(&repo)
                .args([
                    "-c",
                    "user.name=fixture",
                    "-c",
                    "user.email=a@example.invalid",
                    "-c",
                    "core.hooksPath=/dev/null"
                ])
                .args(args)
                .status()?
                .success()
        );
        Ok(())
    };
    git(&["init", "-q", "-b", "main"])?;
    fs::write(repo.join("file"), "base")?;
    git(&["add", "file"])?;
    git(&["commit", "-qm", "base"])?;
    git(&["branch", "other"])?;
    fs::write(repo.join("file"), "new")?;
    git(&["commit", "-qam", "new"])?;
    let gate = AuthGate::new([32; 32]);
    let challenge = gate.challenge()?;
    let proof = AppKey::new([32; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &proof)?;
    let store = Store::open(tmp.path())?;
    let trees = store.worktrees(&gate, &session);
    let checkout = trees.select(&repo)?;

    assert!(matches!(
        trees.switch(&checkout, "qa46-not-present"),
        Err(Error::Rpc(ErrorCode::NotFound))
    ));
    git(&["worktree", "add", "-q", "../second", "other"])?;
    assert!(matches!(
        trees.switch(&checkout, "other"),
        Err(Error::Public(
            ErrorCode::Conflict,
            "Branch is already checked out in another worktree."
        ))
    ));
    Ok(())
}

#[test]
fn inv_v47_tail_07_offline_hire_pins_first_ready_without_inference() -> Test {
    let home = tempfile::tempdir()?;
    let bin = home.path().join(".local/bin");
    let codex = bin.join("codex");
    let launched = home.path().join("launch");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(home.path().join(".codex"))?;
    fs::write(
        &codex,
        format!(
            r#"#!/bin/sh
case "$1" in
--version) echo 'codex-cli 0.180.0';;
--help) echo app-server;;
login) echo 'Logged in using ChatGPT';;
*) echo launch >> '{}'; exit 1;;
esac
"#,
            launched.display()
        ),
    )?;
    fs::set_permissions(&codex, fs::Permissions::from_mode(0o700))?;
    fs::write(
        home.path().join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4","display_name":"GPT-5.4","visibility":"list","priority":1,"default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"medium"}]}]}"#,
    )?;
    let run = home.path().join(".hexagon/v2/run");
    for path in [
        home.path().to_path_buf(),
        home.path().join(".hexagon"),
        home.path().join(".hexagon/v2"),
        run.clone(),
    ] {
        fs::create_dir_all(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let services = HostServices::default().with_home_dir(home.path().to_owned());
    let key = [42; 32];
    let handle = thread::spawn(move || serve_host(&run, key, services));
    let start = Instant::now();
    let mut one = loop {
        match Client::connect(&sock, &AppKey::new(key)) {
            Ok(c) => break c,
            Err(_) if start.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    };

    let id = || RequestId::new(uuid::Uuid::now_v7().to_string());

    let query = |query| ClientFrame::Query {
        request_id: id(),
        query,
    };
    let cmd = |command| ClientFrame::Command {
        request_id: id(),
        command,
    };
    let deadline = Instant::now() + Duration::from_secs(12);
    let codex = loop {
        let ServerFrame::QueryResult {
            result: QueryResponse::BackendList { backends },
            ..
        } = one.ping(query(QueryRequest::ListBackends { kind_filter: None }))?
        else {
            return Err("backends".into());
        };
        if let Some(b) = backends.into_iter().find(|b| {
            b.display_name == "codex"
                && b.dispatch_readiness == Some(BackendDispatchReadiness::ReadyDirect)
                && b.available_models.iter().any(|m| m == "gpt-5.4")
        }) {
            break b;
        }
        assert!(Instant::now() < deadline, "synthetic Codex not ready");
        thread::sleep(Duration::from_millis(30));
    };
    let ServerFrame::CommandAck {
        result: CommandResponse::HiringSessionUpdated { session },
        ..
    } = one.ping(cmd(CommandRequest::StartHiringSession {
        role_intent: "我想招一位灯会导游".into(),
        workspace_scope_id: None,
        target_group_id: None,
        preferred_backend_id: None,
    }))?
    else {
        return Err("start hiring".into());
    };
    assert_eq!(
        session
            .current_candidate
            .as_ref()
            .ok_or("candidate")?
            .display_name,
        "灯会导游 1"
    );
    let offer = one.ping(cmd(CommandRequest::ExtendHiringOffer {
        hiring_id: session.hiring_id,
        command_id: CommandId::new(uuid::Uuid::now_v7().to_string()),
        display_name: None,
        work_soul_override: None,
        persona: None,
        target_group_id: None,
        fallback_chain_id: None,
        capability_overrides: vec![],
        import_interview_summary: false,
    }))?;
    let ServerFrame::CommandAck {
        result: CommandResponse::HiringOfferAccepted { bot, .. },
        ..
    } = offer
    else {
        return Err(format!("offer {offer:?}").into());
    };
    let ServerFrame::QueryResult {
        result: QueryResponse::FallbackChainList { chains },
        ..
    } = one.ping(query(QueryRequest::ListFallbackChains))?
    else {
        return Err("chains".into());
    };
    let chain = chains
        .into_iter()
        .find(|ch| ch.chain_id == bot.fallback_chain_id)
        .ok_or("private chain")?;
    assert!(!chain.shared);
    assert_eq!(chain.slots.len(), 1);
    assert_eq!(chain.slots[0].backend_id, codex.backend_id);
    assert_eq!(chain.slots[0].model_id, "gpt-5.4");
    assert!(!launched.exists());
    one.request(&Request::Shutdown)?;
    handle.join().map_err(|_| "daemon exit")??;
    Ok(())
}
