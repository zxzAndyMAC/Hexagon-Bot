//! Offline D58 contract fixtures.
use hex_daemon::{
    ids::BackendId,
    platform::{
        self, Agent, probe,
        probe_cache::{self, Key},
    },
};
use rusqlite::Connection;
use std::{ffi::OsStr, fs, os::unix::fs::PermissionsExt};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn catalog(
    agent: Agent,
    input: &str,
    setup: impl FnOnce(&std::path::Path) -> Test,
) -> Test<probe::ProbeReport> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    setup(&home)?;
    let file = bin.join(agent.binary());
    fs::write(
        &file,
        format!(
            "#!/bin/sh\ncase $1 in --version) echo 1.2.3;; models) printf '%s' '{input}';; login) echo Logged;; auth) echo '{{\"loggedIn\":true}}';; esac\n"
        ),
    )?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
    let installation =
        platform::inspect(agent, &home, OsStr::new(""), BackendId::fresh(), 1, None)?.selected()?;
    let report = probe::probe_agent(&installation, &home);
    let key = Key::verified(&installation)?;
    let path = home.join("db");
    let db = Connection::open(&path)?;
    probe_cache::ensure_schema(&db)?;
    assert!(key.publish(&db, probe_cache::reserve(&db, agent)?, &report)?);
    drop(db);
    let db = Connection::open(path)?;
    let cached = key.load(&db)?.ok_or("cache miss")?;
    assert_eq!(cached.available_models, report.available_models);
    db.execute(
        "UPDATE probe_cache SET report=json_remove(report,'$[4]')",
        [],
    )?;
    assert_eq!(cached.model_catalog, report.model_catalog);
    assert!(key.load(&db)?.is_none());
    Ok(cached)
}
#[test]
fn both_formats_keep_tail() -> Test {
    for sep in ["\t", " "] {
        for count in [21, 128, 129] {
            let input = (1..=count)
                .map(|i| format!("m{i}{sep}Name {i}\n"))
                .collect::<String>();
            let report = catalog(Agent::Agy, &input, |_| Ok(()))?;
            assert_eq!(report.available_models.len(), count.min(128));
            assert_eq!(
                report.available_models.last(),
                Some(&format!("m{}", count.min(128)))
            );
        }
    }
    Ok(())
}

#[test]
fn agy_catalog() -> Test {
    let mut input = String::new();
    for (family, levels) in [
        ("gemini-4-neon", "high xhigh medium low"),
        ("gemini-4-carbon", "medium high low"),
        ("gemini-helium", "high xhigh medium low"),
        ("gemini-4-hydrogen", "high xhigh medium low"),
        ("gemini-pro-orchestrator-neon", ""),
        ("gemini-pro-orchestrator", ""),
        ("claude-opus-5-5", "low medium high"),
        ("claude-sonnet-5-5", "low medium high"),
    ] {
        if levels.is_empty() {
            input.push_str(&format!("{family}\tOrchestrator\n"));
        }
        for lvl in levels.split_whitespace() {
            input.push_str(&format!("{family}-{lvl}\tName ({lvl})\n"));
        }
    }
    assert_eq!(input.lines().count(), 23);
    let report = catalog(Agent::Agy, &input, |_| Ok(()))?;
    for line in input.lines() {
        let wire = line.split_once('\t').ok_or("invalid")?.0;
        let m = report
            .model_catalog
            .iter()
            .find(|m| m.resolve(wire, None).is_some())
            .ok_or("missing wire")?;
        let level = wire
            .rsplit_once('-')
            .and_then(|(_, l)| hex_core::EffortLevel::parse_wire(l));
        assert_eq!(m.resolve(&m.id, level).as_deref(), Some(wire));
        assert_eq!(m.resolve(wire, Some(hex_core::EffortLevel::Max)), None);
    }
    assert_eq!(
        report.model_catalog[1]
            .resolve("gemini-4-carbon", None)
            .as_deref(),
        Some("gemini-4-carbon-medium")
    );
    let models = report.available_models;
    assert_eq!(models.len(), 8);
    assert_eq!(models[7], "claude-sonnet-5-5");
    Ok(())
}

#[test]
fn codex_models() -> Test {
    let report = catalog(Agent::Codex, "", |home| {
        fs::create_dir(home.join(".codex"))?;
        fs::write(
            home.join(".codex/models_cache.json"),
            r#"{"models":[{"slug":"hidden","visibility":"hide"},{"slug":"b","supported_reasoning_levels":[]},{"slug":"a","priority":1,"default_reasoning_level":"max","supported_reasoning_levels":[{"effort":"ultra"},{"effort":"max"},{"effort":"persistent"},{"effort":"low"}]}]}"#,
        )?;
        Ok(())
    })?;
    assert_eq!(report.available_models, ["a", "b"]);
    assert_eq!(
        report.model_catalog[0].effort_spec,
        EffortSpec::Levels {
            values: vec!["low".into(), "max".into()],
            default_value: Some("max".into())
        }
    );
    assert_eq!(report.model_catalog[1].effort_spec, EffortSpec::Unsupported);
    Ok(())
}
#[test]
fn claude_models() -> Test {
    let report = catalog(Agent::Claude, "", |_| Ok(()))?;
    for m in &report.model_catalog {
        assert_eq!(
            m.effort_spec,
            EffortSpec::Levels {
                values: ["low", "medium", "high", "xhigh", "max"]
                    .map(String::from)
                    .to_vec(),
                default_value: Some("medium".into())
            }
        );
    }
    assert_eq!(
        report.available_models,
        ["default", "sonnet", "opus", "haiku"]
    );
    Ok(())
}
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::{
    self as protocol, AppSettingsPatch, BackendDispatchReadiness::*, ClientFrame,
    CommandRequest as C, CommandResponse as A, EffortSpec, ErrorCode, MidTurnSwitchPolicy,
    NativeExecutionMode::*, QueryRequest as Q, QueryResponse as R, ServerFrame,
    SessionPermissionMode, SessionTarget, SoulPolishMode, ToolPermissionProfile, WorkspaceScope,
};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;
const KEY: [u8; 32] = [73; 32];
fn fresh_id() -> String {
    Uuid::now_v7().to_string()
}

fn cmd_frame(command: C) -> ClientFrame {
    ClientFrame::Command {
        request_id: fresh_id().into(),
        command,
    }
}

fn query_frame(query: Q) -> ClientFrame {
    ClientFrame::Query {
        request_id: fresh_id().into(),
        query,
    }
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command rejected: {frame:?}").into()),
    }
}

fn command_error(c: &mut Client, cmd: C) -> Test<ErrorCode> {
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::Error { error, .. } => Ok(error.code),
        frame => Err(format!("expected error, got: {frame:?}").into()),
    }
}

fn query(c: &mut Client, q: Q) -> Test<R> {
    match c.ping(query_frame(q))? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        frame => Err(format!("query rejected: {frame:?}").into()),
    }
}

fn backend(c: &mut Client, a: Agent) -> Test<protocol::AgentBackendStatus> {
    let R::BackendList { backends } = query(c, Q::ListBackends { kind_filter: None })? else {
        return Err("backend list".into());
    };
    backends
        .into_iter()
        .find(|b| b.display_name == a.binary())
        .ok_or_else(|| "missing driver".into())
}

fn wait_ready(c: &mut Client, agent: Agent) -> Test<protocol::AgentBackendStatus> {
    let start = Instant::now();
    loop {
        let b = backend(c, agent)?;
        if b.orthogonal.auth == protocol::AuthState::Authenticated && b.capabilities.streaming {
            return Ok(b);
        }
        if start.elapsed() > Duration::from_secs(10) {
            return Err(format!("backend not ready: {b:?}").into());
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn codex_fallback() -> Test {
    for kind in ["missing", "symlink", "large", "broken", "empty", "fifo"] {
        let report = catalog(Agent::Codex, "", |home| {
            fs::create_dir(home.join(".codex"))?;
            let path = home.join(".codex/models_cache.json");
            match kind {
                "symlink" => {
                    let other = home.join("elsewhere");
                    fs::write(&other, r#"{"models":[{"slug":"forbidden"}]}"#)?;
                    std::os::unix::fs::symlink(other, path)?;
                }
                "large" => fs::File::create(path)?.set_len(2097153)?,
                "broken" => fs::write(path, "{")?,
                "empty" => fs::write(path, r#"{"models":[]}"#)?,
                "fifo" => nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRUSR)?,
                _ => {}
            }
            Ok(())
        })?;
        assert_eq!(report.available_models, ["default"]);
        assert_eq!(report.model_catalog[0].effort_spec, EffortSpec::Unknown);
    }
    Ok(())
}
fn update_mode_without_receipt(c: &mut Client, requested: protocol::NativeExecutionMode) -> Test {
    let patch = AppSettingsPatch {
        native_execution_mode: Some(requested),
        ..Default::default()
    };
    let A::AppSettingsUpdated { settings } = command(
        c,
        C::UpdateAppSettings {
            patch,
            host_approval_receipt_id: None,
        },
    )?
    else {
        return Err("update".into());
    };
    assert_eq!(settings.native_execution_mode, Tier2LocalLoginDirect);
    Ok(())
}
#[test]
fn claude_needs_login_preserves_catalog_and_rejects_dispatch() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    for name in [
        ".local",
        ".local/bin",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        let path = home.join(name);
        fs::create_dir(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let claude_bin = home.join(".local/bin/claude");
    fs::write(
        &claude_bin,
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 2.1.346; exit 0;;\nauth) echo '{\"loggedIn\":false}'; exit 0;;\n*) printf '%s\\n' \"$*\" > \"$HOME/claude_executed\"; exit 99;;\nesac\n",
    )?;
    fs::set_permissions(&claude_bin, fs::Permissions::from_mode(0o700))?;
    let services = HostServices::default().with_home_dir(home.clone());
    let run = home.join(".hexagon/v2/run");
    let sock = run.join("daemon.sock");
    let daemon = thread::spawn(move || serve_host(&run, KEY, services));
    let start = Instant::now();
    let mut client = loop {
        match Client::connect(&sock, &AppKey::new(KEY)) {
            Ok(c) => break c,
            Err(_) if start.elapsed() < Duration::from_secs(8) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    };
    let result = (|| -> Test {
        let expected_ids = ["default", "sonnet", "opus", "haiku"];
        let expected_effort = EffortSpec::Levels {
            values: ["low", "medium", "high", "xhigh", "max"]
                .map(String::from)
                .to_vec(),
            default_value: Some("medium".into()),
        };
        let wait_start = Instant::now();
        let claude = loop {
            let b = backend(&mut client, Agent::Claude)?;
            if b.orthogonal.auth == protocol::AuthState::SignedOut {
                break b;
            }
            if wait_start.elapsed() > Duration::from_secs(10) {
                return Err(format!("claude not signed out: {b:?}").into());
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            claude.ui_status.primary,
            protocol::BackendUiPrimaryState::Unauthenticated
        );
        assert_eq!(claude.dispatch_readiness, Some(NeedsLogin));
        assert!(!claude.capabilities.streaming);
        assert_eq!(claude.available_models, expected_ids);
        assert_eq!(claude.model_descriptors.len(), 4);
        for (desc, expected_id) in claude.model_descriptors.iter().zip(expected_ids) {
            assert_eq!(desc.id, expected_id);
            assert_eq!(desc.display_name, None);
            assert_eq!(desc.effort_spec, expected_effort);
        }

        // D59 defaults directly to Tier2LocalLoginDirect and normalizes legacy patches without
        // receipts, while keeping unauthenticated claude fail-closed with 4/4 model catalog intact.
        let R::AppSettings { settings } = query(&mut client, Q::GetAppSettings)? else {
            return Err("settings".into());
        };
        assert_eq!(settings.native_execution_mode, Tier2LocalLoginDirect);
        update_mode_without_receipt(&mut client, Tier1ZeroNetRelay)?;
        let claude_direct = backend(&mut client, Agent::Claude)?;
        assert_eq!(
            claude_direct.ui_status.primary,
            protocol::BackendUiPrimaryState::Unauthenticated
        );
        assert_eq!(claude_direct.dispatch_readiness, Some(NeedsLogin));
        assert!(!claude_direct.capabilities.streaming);
        assert_eq!(claude_direct.model_descriptors, claude.model_descriptors);

        let R::BotList { bots } = query(&mut client, Q::ListBots)? else {
            return Err("bots".into());
        };
        let bot_id = bots[0].bot_id.clone();
        let chain_id = bots[0].fallback_chain_id.clone();

        // No active route exists for unauthenticated claude: effort-pinned chain upsert is denied.
        let rejected_effort_upsert = client.ping(cmd_frame(C::UpsertFallbackChain {
            chain_id: Some(chain_id.clone()),
            name: "Unauth Claude Effort".into(),
            shared: true,
            slots: vec![protocol::FallbackSlot {
                backend_id: claude.backend_id.clone(),
                model_id: "sonnet".into(),
                effort: Some("high".into()),
                permission_profile: None,
                health: protocol::FallbackSlotHealth::Ready,
            }],
        }))?;
        assert!(matches!(rejected_effort_upsert, ServerFrame::Error { .. }));

        let A::SessionCreated { session } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("session".into());
        };

        // Direct override targeting unauthenticated claude + sonnet must be strictly rejected.
        let override_reply = client.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: session.session_id.clone(),
            text: "hello claude".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: Some(claude.backend_id.clone()),
            override_model_id: Some("sonnet".into()),
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        }))?;
        assert!(matches!(override_reply, ServerFrame::Error { .. }));

        // Even if claude is placed on the bot's fallback chain, agent options mark it unselectable
        // and SendMessage is strictly rejected without dispatching or spawning claude.
        command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: Some(chain_id),
                name: "Unauth Claude".into(),
                shared: true,
                slots: vec![protocol::FallbackSlot {
                    backend_id: claude.backend_id.clone(),
                    model_id: "sonnet".into(),
                    effort: None,
                    permission_profile: None,
                    health: protocol::FallbackSlotHealth::Ready,
                }],
            },
        )?;
        let R::AgentOptions { options } = query(
            &mut client,
            Q::ListAgentOptions {
                session_id: Some(session.session_id.clone()),
                bot_id,
            },
        )?
        else {
            return Err("agent options".into());
        };
        assert_eq!(options.options.len(), 1);
        assert!(!options.options[0].selectable);
        assert_eq!(options.options[0].models.len(), 1);
        assert_eq!(options.options[0].models[0].id, "sonnet");
        assert_eq!(options.options[0].models[0].effort_spec, expected_effort);

        let chain_reply = client.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: session.session_id.clone(),
            text: "hello claude via chain".into(),
            attachments: vec![],
            mentions: vec![],
            override_backend_id: None,
            override_model_id: None,
            reply_to: None,
            attachment_tokens: vec![],
            reply_target: None,
            diff_annotations: vec![],
        }))?;
        assert!(matches!(chain_reply, ServerFrame::Error { .. }));

        let R::SessionLoaded { snapshot } = query(
            &mut client,
            Q::LoadSession {
                session_id: session.session_id,
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("snapshot".into());
        };
        assert!(!snapshot.summary.is_running);
        assert!(snapshot.active_turns.is_empty());
        assert!(
            !snapshot
                .entries
                .iter()
                .any(|e| matches!(e.kind, protocol::TimelineEntryKind::AssistantMessage { .. }))
        );
        assert!(!home.join("claude_executed").exists());
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}
#[test]
fn direct_chat() -> Test {
    run_chat(false)
}
#[test]
fn configured_chat() -> Test {
    run_chat(true)
}
fn run_chat(configured: bool) -> Test {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    for name in [
        ".local",
        ".local/bin",
        ".gemini",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        let path = home.join(name);
        fs::create_dir(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    let file = home.join(".local/bin/agy");
    fs::write(&file, PEER)?;
    fs::set_permissions(file, fs::Permissions::from_mode(0o700))?;
    let gemini = home.join(".local/bin/gemini");
    fs::write(&gemini, "#!/bin/sh\necho 0.38.1\n")?;
    fs::set_permissions(gemini, fs::Permissions::from_mode(0o700))?;
    fs::write(
        home.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#,
    )?;
    let services = HostServices::default().with_home_dir(home.clone());
    let run = home.join(".hexagon/v2/run");
    let sock = run.join("daemon.sock");
    let daemon = thread::spawn(move || serve_host(&run, KEY, services));
    let start = Instant::now();
    let mut client = loop {
        match Client::connect(&sock, &AppKey::new(KEY)) {
            Ok(c) => break c,
            Err(_) if start.elapsed() < Duration::from_secs(8) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    };
    let result = chat(&mut client, &home, configured);
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}
fn chat(c: &mut Client, home: &Path, configured: bool) -> Test {
    let b = wait_ready(c, Agent::Agy)?;
    let R::AppSettings { settings } = query(c, Q::GetAppSettings)? else {
        return Err("settings".into());
    };
    assert_eq!(settings.native_execution_mode, Tier2LocalLoginDirect);
    assert_eq!(b.dispatch_readiness, Some(ReadyDirect));

    let R::BotList { bots } = query(c, Q::ListBots)? else {
        return Err("bots".into());
    };
    let bot_id = bots[0].bot_id.clone();
    if configured {
        fs::write(home.join("low"), "")?;
        command(
            c,
            C::UpsertFallbackChain {
                chain_id: Some(bots[0].fallback_chain_id.clone()),
                name: "Live".into(),
                shared: true,
                slots: vec![protocol::FallbackSlot {
                    backend_id: b.backend_id.clone(),
                    model_id: "neon".into(),
                    effort: Some("low".into()),
                    permission_profile: None,
                    health: protocol::FallbackSlotHealth::Ready,
                }],
            },
        )?;
    }
    let A::SessionCreated { session } = command(
        c,
        C::CreateSession {
            target: SessionTarget::DirectBot { bot_id },
            workspace: WorkspaceScope::Unbound,
            title: None,
            is_instant: true,
        },
    )?
    else {
        return Err("session".into());
    };
    let send = C::SendMessage {
        retire_queued_item_id: None,
        session_id: session.session_id.clone(),
        text: "hi".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: Some(b.backend_id),
        override_model_id: Some("neon".into()),
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    };
    let check = |c: &mut Client| -> Test {
        let start = Instant::now();
        loop {
            let R::SessionLoaded { snapshot } = query(
                c,
                Q::LoadSession {
                    session_id: session.session_id.clone(),
                    since_seq: None,
                    limit: None,
                },
            )?
            else {
                return Err("snapshot".into());
            };
            if !snapshot.summary.is_running {
                assert!(snapshot.entries.iter().any(|e| matches!(
                    &e.kind,
                    protocol::TimelineEntryKind::AssistantMessage { text, .. } if text == "done"
                )));
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(6) {
                return Err(format!(
                    "timeout completed={} states={:?}",
                    home.join("completed").exists(),
                    snapshot
                        .active_turns
                        .iter()
                        .map(|t| t.state)
                        .collect::<Vec<_>>()
                )
                .into());
            }
            thread::sleep(Duration::from_millis(10));
        }
    };
    let start = Instant::now();
    loop {
        let g = backend(c, Agent::Gemini)?;
        if g.orthogonal.auth == protocol::AuthState::SignedOut {
            assert_eq!(g.dispatch_readiness, Some(NeedsLogin));
            break;
        }
        if start.elapsed() > Duration::from_secs(6) {
            return Err("personal OAuth should require login".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    fs::write(home.join("complete"), "")?;
    command(c, send.clone())?;
    check(c)?;
    let old = fs::read_to_string(home.join("completed"))?;
    assert!(!Path::new(old.trim()).exists());
    fs::remove_file(home.join("complete"))?;
    if !configured {
        let mut plain = send.clone();
        if let C::SendMessage {
            override_backend_id,
            override_model_id,
            ..
        } = &mut plain
        {
            *override_backend_id = None;
            *override_model_id = None;
        }
        let A::MessageAccepted {
            dispatched_turn_ids,
            ..
        } = command(c, plain)?
        else {
            return Err("demo".into());
        };
        assert_eq!(dispatched_turn_ids.len(), 1);
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: session.session_id.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("snapshot".into());
        };
        assert!(
            snapshot
                .active_turns
                .iter()
                .any(|t| t.model_id.starts_with("demo-"))
        );
        check(c)?;
    }
    let A::MessageAccepted {
        dispatched_turn_ids,
        ..
    } = command(c, send)?
    else {
        return Err("send".into());
    };
    let turn_id = dispatched_turn_ids
        .into_iter()
        .next()
        .ok_or("missing turn_id")?;
    let file = home.join("observed");
    let start = Instant::now();
    while !file.exists() && start.elapsed() < Duration::from_secs(8) {
        thread::sleep(Duration::from_millis(10));
    }
    let data = fs::read_to_string(file)?;
    let mut lines = data.lines();
    let dir = Path::new(lines.next().ok_or("cwd")?);
    assert!(dir.to_string_lossy().starts_with("/private/tmp/hx-chat-"));
    assert_eq!(dir.metadata()?.permissions().mode() & 0o777, 0o700);
    let pid = nix::unistd::Pid::from_raw(lines.next().ok_or("pid")?.parse()?);
    // Legacy mode patch is a no-op and must not cancel the in-flight turn.
    update_mode_without_receipt(c, Tier1ZeroNetRelay)?;
    assert!(dir.exists());
    let start = Instant::now();
    command(
        c,
        C::CancelTurn {
            session_id: session.session_id.clone(),
            turn_id,
        },
    )?;
    while dir.exists() && start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(2));
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(!dir.exists());
    assert_eq!(
        nix::sys::signal::killpg(pid, None),
        Err(nix::errno::Errno::ESRCH)
    );
    assert_eq!(
        backend(c, Agent::Agy)?.dispatch_readiness,
        Some(ReadyDirect)
    );
    Ok(())
}
const PEER: &str = r#"#!/bin/bash
case "$1" in
--version) echo 1.6.1; exit 0;;
models) printf 'neon-high\tNeon (High)\nneon-low\tNeon (Low)\n'; exit 0;;
esac
recv(){ IFS= read -r line || exit 91; case "$line" in *"$1"*) ;; *) exit 92;; esac; }
test "$PATH" = "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin" || exit 90
test "$LANG" = en_US.UTF-8 && test "$NO_COLOR" = 1 || exit 90
case "$TMPDIR" in /private/tmp/hx-n-*) ;; *) exit 89;; esac
recv initialize
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
recv session/new
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"offline","models":{},"modes":{"currentModeId":"default","availableModes":["plan"]}}}'
if test -e "$HOME/low"; then recv neon-low; else recv neon-high; fi
echo '{"jsonrpc":"2.0","id":4,"result":{}}'
recv session/prompt
echo '{"jsonrpc":"2.0","id":"edit","method":"session/request_permission","params":{"sessionId":"offline","toolCall":{"kind":"edit","toolCallId":"change","rawInput":{"path":"a","content":"bad"}},"options":[{"kind":"allow_once","optionId":"once"}]}}'
recv cancelled
test ! -e a || exit 94
if test -e "$HOME/complete"; then
echo "$PWD" > "$HOME/completed"
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"offline","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
read -r line
exit 0
fi
printf '%s\n%s\n' "$PWD" "$$" > "$HOME/observed"
read -r line
"#;

const ECHO_MODEL_PEER: &str = r#"#!/bin/bash
case "$1" in
--version) echo 1.6.1; exit 0;;
models)
printf 'neon-high\tNeon (High)\nneon-low\tNeon (Low)\ngemini-pro-orchestrator-neon-high\tOrchestrator Neon (High)\ngemini-pro-orchestrator-neon-low\tOrchestrator Neon (Low)\n'
exit 0;;
esac
read -r _init || exit 91
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
read -r _new || exit 91
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"echo-sess","models":{},"modes":{"currentModeId":"default","availableModes":["plan"]}}}'
read -r model_line || exit 91
selected=$(printf '%s' "$model_line" | sed -n 's/.*"modelId":"\([^"]*\)".*/\1/p')
echo '{"jsonrpc":"2.0","id":4,"result":{}}'
read -r _prompt || exit 91
printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"echo-sess","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ran:%s"}}}}\n' "$selected"
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
read -r _eof
exit 0
"#;

fn setup_home_dirs(home: &Path) -> Test {
    for name in [
        ".local",
        ".local/bin",
        ".hexagon",
        ".hexagon/v2",
        ".hexagon/v2/run",
    ] {
        let path = home.join(name);
        fs::create_dir(&path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn spawn_daemon(home: &Path) -> Test<(Client, thread::JoinHandle<hex_daemon::Result<()>>)> {
    let services = HostServices::default().with_home_dir(home.to_path_buf());
    let run = home.join(".hexagon/v2/run");
    let sock = run.join("daemon.sock");
    let daemon = thread::spawn(move || serve_host(&run, KEY, services));
    let start = Instant::now();
    let client = loop {
        match Client::connect(&sock, &AppKey::new(KEY)) {
            Ok(c) => break c,
            Err(_) if start.elapsed() < Duration::from_secs(8) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    };
    Ok((client, daemon))
}

fn wait_for_assistant_count(
    c: &mut Client,
    session_id: &protocol::SessionId,
    expected_count: usize,
) -> Test<Vec<(protocol::BackendId, String, String)>> {
    let start = Instant::now();
    loop {
        let R::SessionLoaded { snapshot } = query(
            c,
            Q::LoadSession {
                session_id: session_id.clone(),
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("snapshot".into());
        };
        if !snapshot.summary.is_running {
            let messages: Vec<_> = snapshot
                .entries
                .into_iter()
                .filter_map(|e| match e.kind {
                    protocol::TimelineEntryKind::AssistantMessage {
                        backend_id,
                        model_id,
                        text,
                        ..
                    } => Some((backend_id, model_id, text)),
                    _ => None,
                })
                .collect();
            if messages.len() >= expected_count {
                return Ok(messages);
            }
            return Err(format!(
                "turn settled with {} assistant messages (expected {expected_count}): {messages:?}",
                messages.len()
            )
            .into());
        }
        if start.elapsed() > Duration::from_secs(8) {
            return Err("turn timeout".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn d59_bug1_structured_field_validation_matrix() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    setup_home_dirs(&home)?;
    fs::create_dir(home.join(".codex"))?;
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[
            {"slug":"gpt-5.4-codex-mini","priority":1,"default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"}]},
            {"slug":"gpt-6.2-astra","priority":2,"default_reasoning_level":"high","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"}]}
        ]}"#,
    )?;
    let codex_bin = home.join(".local/bin/codex");
    fs::write(
        &codex_bin,
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 1.2.3;;\nlogin) echo Logged in;;\n--help) echo 'app-server';;\nesac\n",
    )?;
    fs::set_permissions(&codex_bin, fs::Permissions::from_mode(0o700))?;
    let agy_bin = home.join(".local/bin/agy");
    fs::write(&agy_bin, ECHO_MODEL_PEER)?;
    fs::set_permissions(&agy_bin, fs::Permissions::from_mode(0o700))?;

    let (mut client, daemon) = spawn_daemon(&home)?;
    let result = (|| -> Test {
        let codex = wait_ready(&mut client, Agent::Codex)?;
        let agy = wait_ready(&mut client, Agent::Agy)?;

        // High-entropy real model slugs + standard_workspace permission_profile MUST pass.
        let A::FallbackChainSaved { chain } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "D59 Model Matrix".into(),
                shared: false,
                slots: vec![
                    protocol::FallbackSlot {
                        backend_id: codex.backend_id.clone(),
                        model_id: "gpt-5.4-codex-mini".into(),
                        effort: Some("high".into()),
                        permission_profile: Some("standard_workspace".into()),
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: codex.backend_id.clone(),
                        model_id: "gpt-6.2-astra".into(),
                        effort: Some("medium".into()),
                        permission_profile: Some("standard_workspace".into()),
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: agy.backend_id.clone(),
                        model_id: "gemini-pro-orchestrator-neon".into(),
                        effort: Some("high".into()),
                        permission_profile: Some("standard_workspace".into()),
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: agy.backend_id.clone(),
                        model_id: "claude-sonnet-4-5-20250929".into(),
                        effort: None,
                        permission_profile: Some("standard_workspace".into()),
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                ],
            },
        )?
        else {
            return Err("chain save failed".into());
        };

        // Bot soul with benign OAuth/token/=/URL prose MUST pass UpsertBot, UpdateBotSoul, PolishBotSoul.
        let benign_soul = "Explain OAuth token refresh flows.\nUse format key=value and cite https://docs.example.com/oauth-guide.";
        let A::BotSaved { bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "OAuth Docs Helper".into(),
                color_token: "accent_blue-1".into(),
                soul_markdown: benign_soul.into(),
                fallback_chain_id: chain.chain_id.clone(),
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("bot save failed".into());
        };
        let A::BotSoulUpdated { soul, .. } = command(
            &mut client,
            C::UpdateBotSoul {
                bot_id: bot.bot_id.clone(),
                expected_soul_rev: bot.soul.soul_rev,
                markdown: format!("{benign_soul}\nCheck token=abc in docs."),
            },
        )?
        else {
            return Err("soul update failed".into());
        };
        assert_eq!(soul.soul_rev.get(), bot.soul.soul_rev.get() + 1);
        let A::BotSoulPolished { result: polished } = command(
            &mut client,
            C::PolishBotSoul {
                bot_id: bot.bot_id.clone(),
                mode: SoulPolishMode::Clarify,
            },
        )?
        else {
            return Err("polish failed".into());
        };
        assert!(
            polished
                .proposed_markdown
                .contains("https://docs.example.com")
        );

        // SelectTurnModel with high-entropy slug + effort MUST pass.
        let A::SessionCreated { session } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("session failed".into());
        };
        let A::TurnModelSelected { resolution, .. } = command(
            &mut client,
            C::SelectTurnModel {
                session_id: session.session_id,
                bot_id: bot.bot_id.clone(),
                backend_id: codex.backend_id.clone(),
                model_id: "gpt-5.4-codex-mini".into(),
                effort: Some("high".into()),
                expected_rev: chain.updated_at_ms,
                policy: MidTurnSwitchPolicy::NextTurnOnly,
            },
        )?
        else {
            return Err("select turn model failed".into());
        };
        assert_eq!(resolution.next_turn_model_id, "gpt-5.4-codex-mini");
        assert_eq!(resolution.next_turn_effort.as_deref(), Some("high"));

        // Real secrets MUST still fail with exact ErrorCode::SecretRedactionBlocked across fields.
        let secret_samples = [
            "sk-proj-synthetic0123456789abcdef012345",
            "ghp_synthetic0123456789abcdef0123456789",
            "-----BEGIN PRIVATE KEY-----\nsyntheticbody\n-----END PRIVATE KEY-----",
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
            "Bearer synthetic-secret-token-0123456789",
            "https://alice:hunter2@db.example.invalid/prod",
        ];
        for secret in secret_samples {
            assert_eq!(
                command_error(
                    &mut client,
                    C::UpdateBotSoul {
                        bot_id: bot.bot_id.clone(),
                        expected_soul_rev: soul.soul_rev,
                        markdown: format!("Leaked: {secret}"),
                    },
                )?,
                ErrorCode::SecretRedactionBlocked,
                "soul must block secret: {secret}"
            );
            assert_eq!(
                command_error(
                    &mut client,
                    C::UpsertFallbackChain {
                        chain_id: None,
                        name: "Bad Model".into(),
                        shared: false,
                        slots: vec![protocol::FallbackSlot {
                            backend_id: codex.backend_id.clone(),
                            model_id: secret.into(),
                            effort: None,
                            permission_profile: None,
                            health: protocol::FallbackSlotHealth::Ready,
                        }],
                    },
                )?,
                ErrorCode::SecretRedactionBlocked,
                "model_id must block secret: {secret}"
            );
        }
        assert_eq!(
            command_error(
                &mut client,
                C::UpsertFallbackChain {
                    chain_id: None,
                    name: "sk-proj-synthetic0123456789abcdef012345".into(),
                    shared: false,
                    slots: vec![protocol::FallbackSlot {
                        backend_id: codex.backend_id.clone(),
                        model_id: "gpt-6.2-astra".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    }],
                },
            )?,
            ErrorCode::SecretRedactionBlocked
        );
        assert_eq!(
            command_error(
                &mut client,
                C::UpsertFallbackChain {
                    chain_id: None,
                    name: "Bad Profile".into(),
                    shared: false,
                    slots: vec![protocol::FallbackSlot {
                        backend_id: codex.backend_id,
                        model_id: "gpt-6.2-astra".into(),
                        effort: None,
                        permission_profile: Some("sk-proj-synthetic0123456789abcdef012345".into()),
                        health: protocol::FallbackSlotHealth::Ready,
                    }],
                },
            )?,
            ErrorCode::SecretRedactionBlocked
        );
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}

#[test]
fn d59_bug2_multiturn_switch_preserves_effort_and_never_falls_back_to_demo() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    setup_home_dirs(&home)?;
    let agy_bin = home.join(".local/bin/agy");
    fs::write(&agy_bin, ECHO_MODEL_PEER)?;
    fs::set_permissions(&agy_bin, fs::Permissions::from_mode(0o700))?;
    let claude_bin = home.join(".local/bin/claude");
    fs::write(
        &claude_bin,
        "#!/bin/sh\ncase \"$1\" in\n--version) echo 2.1.346; exit 0;;\nauth) echo '{\"loggedIn\":false}'; exit 0;;\n*) exit 99;;\nesac\n",
    )?;
    fs::set_permissions(&claude_bin, fs::Permissions::from_mode(0o700))?;

    let (mut client, daemon) = spawn_daemon(&home)?;
    let result = (|| -> Test {
        let agy = wait_ready(&mut client, Agent::Agy)?;
        assert_eq!(agy.dispatch_readiness, Some(ReadyDirect));
        let wait_start = Instant::now();
        let unauth_claude = loop {
            let b = backend(&mut client, Agent::Claude)?;
            if b.orthogonal.auth == protocol::AuthState::SignedOut {
                break b;
            }
            if wait_start.elapsed() > Duration::from_secs(10) {
                return Err("claude not signed out".into());
            }
            thread::sleep(Duration::from_millis(10));
        };
        let R::FallbackChainList { chains } = query(&mut client, Q::ListFallbackChains)? else {
            return Err("chains".into());
        };
        let demo_slot = chains[0].slots[0].clone();

        // 1. Multi-turn switch + Choice.effort preservation with explicit override.
        let A::FallbackChainSaved { chain } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "Agy Real Chain".into(),
                shared: false,
                slots: vec![protocol::FallbackSlot {
                    backend_id: agy.backend_id.clone(),
                    model_id: "neon".into(),
                    effort: Some("low".into()),
                    permission_profile: Some("standard_workspace".into()),
                    health: protocol::FallbackSlotHealth::Ready,
                }],
            },
        )?
        else {
            return Err("save chain".into());
        };
        let A::BotSaved { bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "Real Bot".into(),
                color_token: "accent".into(),
                soul_markdown: "Answer concisely.".into(),
                fallback_chain_id: chain.chain_id.clone(),
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("save bot".into());
        };
        let A::SessionCreated { session } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("create session".into());
        };

        // Turn 1: executes real neon-low (never demo).
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "turn 1".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let msgs = wait_for_assistant_count(&mut client, &session.session_id, 1)?;
        assert_eq!(msgs[0].0, agy.backend_id);
        assert_eq!(msgs[0].1, "neon");
        assert_eq!(msgs[0].2, "ran:neon-low");

        // Switch chain to put gemini-pro-orchestrator-neon at slots[0] (default effort low),
        // then SelectTurnModel with effort="high" and send Turn 2 WITH matching override.
        let A::FallbackChainSaved { chain: updated } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: Some(chain.chain_id.clone()),
                name: "Agy Real Chain".into(),
                shared: false,
                slots: vec![
                    protocol::FallbackSlot {
                        backend_id: agy.backend_id.clone(),
                        model_id: "gemini-pro-orchestrator-neon".into(),
                        effort: Some("low".into()),
                        permission_profile: Some("standard_workspace".into()),
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: agy.backend_id.clone(),
                        model_id: "neon".into(),
                        effort: Some("low".into()),
                        permission_profile: Some("standard_workspace".into()),
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                ],
            },
        )?
        else {
            return Err("update chain".into());
        };
        command(
            &mut client,
            C::SelectTurnModel {
                session_id: session.session_id.clone(),
                bot_id: bot.bot_id.clone(),
                backend_id: agy.backend_id.clone(),
                model_id: "gemini-pro-orchestrator-neon".into(),
                effort: Some("high".into()),
                expected_rev: updated.updated_at_ms,
                policy: MidTurnSwitchPolicy::NextTurnOnly,
            },
        )?;
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "turn 2".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(agy.backend_id.clone()),
                override_model_id: Some("gemini-pro-orchestrator-neon".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let msgs = wait_for_assistant_count(&mut client, &session.session_id, 2)?;
        assert_eq!(msgs[1].0, agy.backend_id);
        assert_eq!(msgs[1].1, "gemini-pro-orchestrator-neon");
        assert_eq!(
            msgs[1].2, "ran:gemini-pro-orchestrator-neon-high",
            "Choice.effort MUST be preserved when SendMessage passes matching override"
        );

        // Turn 3 with no override stays on slots[0] (real engine, never Offline demo).
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "turn 3".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let msgs = wait_for_assistant_count(&mut client, &session.session_id, 3)?;
        assert_eq!(msgs[2].0, agy.backend_id);
        assert_eq!(msgs[2].1, "gemini-pro-orchestrator-neon");
        assert_eq!(msgs[2].2, "ran:gemini-pro-orchestrator-neon-low");

        // 2. Unmatched override MUST fail closed (BackendUnavailable), never fall back to demo.
        assert_eq!(
            command_error(
                &mut client,
                C::SendMessage {
                    retire_queued_item_id: None,
                    session_id: session.session_id.clone(),
                    text: "invalid override".into(),
                    attachments: vec![],
                    mentions: vec![],
                    override_backend_id: Some(agy.backend_id),
                    override_model_id: Some("nonexistent-model-xyz".into()),
                    reply_to: None,
                    attachment_tokens: vec![],
                    reply_target: None,
                    diff_annotations: vec![],
                },
            )?,
            ErrorCode::BackendUnavailable
        );

        // 3. Mixed chain [unauthenticated real engine, demo-offline] MUST fail closed and
        // NEVER silently execute Offline demo!
        let A::FallbackChainSaved { chain: mixed_chain } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "Mixed Real And Demo".into(),
                shared: false,
                slots: vec![
                    protocol::FallbackSlot {
                        backend_id: unauth_claude.backend_id,
                        model_id: "sonnet".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    demo_slot,
                ],
            },
        )?
        else {
            return Err("mixed chain".into());
        };
        let A::BotSaved { bot: mixed_bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "Mixed Bot".into(),
                color_token: "accent".into(),
                soul_markdown: "Must not silently run demo.".into(),
                fallback_chain_id: mixed_chain.chain_id,
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("mixed bot".into());
        };
        let A::SessionCreated {
            session: mixed_session,
        } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: mixed_bot.bot_id,
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("mixed session".into());
        };
        assert_eq!(
            command_error(
                &mut client,
                C::SendMessage {
                    retire_queued_item_id: None,
                    session_id: mixed_session.session_id.clone(),
                    text: "must fail closed".into(),
                    attachments: vec![],
                    mentions: vec![],
                    override_backend_id: None,
                    override_model_id: None,
                    reply_to: None,
                    attachment_tokens: vec![],
                    reply_target: None,
                    diff_annotations: vec![],
                },
            )?,
            ErrorCode::BackendUnavailable
        );
        let R::SessionLoaded { snapshot } = query(
            &mut client,
            Q::LoadSession {
                session_id: mixed_session.session_id,
                since_seq: None,
                limit: None,
            },
        )?
        else {
            return Err("mixed snapshot".into());
        };
        assert!(snapshot.entries.is_empty());
        assert!(snapshot.active_turns.is_empty());
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}

#[test]
fn d59_legacy_tier1_sqlite_auto_upgrades_to_direct_without_approval() -> Test {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    setup_home_dirs(&home)?;
    let agy_bin = home.join(".local/bin/agy");
    fs::write(&agy_bin, ECHO_MODEL_PEER)?;
    fs::set_permissions(&agy_bin, fs::Permissions::from_mode(0o700))?;

    // First boot creates the SQLite schema cleanly, then shut down.
    {
        let (mut client, daemon) = spawn_daemon(&home)?;
        let _ = wait_ready(&mut client, Agent::Agy)?;
        client.request(&Request::Shutdown)?;
        daemon.join().map_err(|_| "join")??;
    }

    // Rewrite app_settings to simulate a legacy v3.7.1 database with tier1_zero_net_relay.
    let db_path = home.join(".hexagon/v2/db/main.sqlite");
    {
        let db = Connection::open(&db_path)?;
        let body: String =
            db.query_row("SELECT body FROM app_settings WHERE singleton=1", [], |r| {
                r.get(0)
            })?;
        let mut val: serde_json::Value = serde_json::from_str(&body)?;
        val["native_execution_mode"] = serde_json::Value::String("tier1_zero_net_relay".into());
        let updated = serde_json::to_string(&val)?;
        assert!(updated.contains("tier1_zero_net_relay"));
        db.execute(
            "UPDATE app_settings SET body=? WHERE singleton=1",
            [updated],
        )?;
    }

    // Reboot daemon: legacy tier1_zero_net_relay MUST auto-upgrade silently to Tier2LocalLoginDirect.
    let (mut client, daemon) = spawn_daemon(&home)?;
    let result = (|| -> Test {
        let R::AppSettings { settings } = query(&mut client, Q::GetAppSettings)? else {
            return Err("settings".into());
        };
        assert_eq!(settings.native_execution_mode, Tier2LocalLoginDirect);

        // Updating with a legacy Tier1ZeroNetRelay patch needs 0 receipt and normalizes to direct.
        update_mode_without_receipt(&mut client, Tier1ZeroNetRelay)?;

        let agy = wait_ready(&mut client, Agent::Agy)?;
        assert_eq!(agy.dispatch_readiness, Some(ReadyDirect));

        let R::BotList { bots } = query(&mut client, Q::ListBots)? else {
            return Err("bots".into());
        };
        let A::SessionCreated { session } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bots[0].bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("session".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "direct after legacy db upgrade".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(agy.backend_id.clone()),
                override_model_id: Some("neon".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let msgs = wait_for_assistant_count(&mut client, &session.session_id, 1)?;
        assert_eq!(msgs[0].0, agy.backend_id);
        assert_eq!(msgs[0].2, "ran:neon-high");
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}

const D60_CODEX_CAPTURE_PEER: &str = r#"#!/bin/sh
case "$1" in
--version) echo 0.177.4; exit 0;;
login) echo Logged in; exit 0;;
--help) echo 'app-server'; exit 0;;
esac
count_file="$HOME/codex_thread_seq"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/codex_wire.jsonl"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"id":%s,"result":{"userAgent":"codex-mock"}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      n=1
      if [ -f "$count_file" ]; then n=$(( $(cat "$count_file") + 1 )); fi
      printf '%s' "$n" > "$count_file"
      tid="codex-th-$n"
      case "$line" in *'"sandbox":"workspace-write"'*) sb='{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}' ; policy=untrusted;; *'"sandbox":"read-only"'*) policy=on-request; sb='{"type":"readOnly","networkAccess":false}';; *) exit 89;; esac
      echo '{"method":"mcpServer/startupStatus/updated","params":{"name":"ade","status":"ready"}}'
      printf '{"id":%s,"result":{"approvalsReviewer":"user","approvalPolicy":"'"$policy"'","sandbox":'"$sb"',"thread":{"id":"%s"}}}\n' "$id" "$tid"
      ;;
    *'"method":"thread/resume"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      case "$line" in *'"sandbox":"workspace-write"'*) sb='{"type":"workspaceWrite","writableRoots":[],"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true}' ; policy=untrusted;; *'"sandbox":"read-only"'*) policy=on-request; sb='{"type":"readOnly","networkAccess":false}';; *) exit 89;; esac
      echo '{"method":"mcpServer/startupStatus/updated","params":{"name":"ade","status":"ready"}}'
      printf '{"id":%s,"result":{"approvalsReviewer":"user","approvalPolicy":"'"$policy"'","sandbox":'"$sb"',"thread":{"id":"%s"}}}\n' "$id" "$tid"
      ;;
    *'"method":"turn/start"'*)
      tid=$(printf '%s' "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      printf '{"id":%s,"result":{"turn":{"id":"turn-1"}}}\n' "$id"
      printf '{"method":"item/agentMessage/delta","params":{"threadId":"%s","turnId":"turn-1","delta":"codex-ok:%s"}}\n' "$tid" "$tid"
      printf '{"method":"turn/completed","params":{"threadId":"%s","turn":{"id":"turn-1","status":"completed"}}}\n' "$tid"
      ;;
  esac
done
"#;

const D60_CLAUDE_CAPTURE_PEER: &str = r#"#!/bin/sh
case "$1" in
--version) echo 2.1.346; exit 0;;
auth) echo '{"loggedIn":true}'; exit 0;;
esac
{
  printf '===INVOCATION===\n'
  for arg in "$@"; do
    printf 'ARG:%s\n' "$(printf '%s' "$arg" | tr '\n' ' ')"
  done
} >> "$HOME/claude_args.log"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/claude_wire.jsonl"
  echo '{"type":"system","subtype":"init","session_id":"claude-s1"}'
  echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"claude-ok"}}}'
  echo '{"type":"result","session_id":"claude-s1","subtype":"success","is_error":false,"result":"claude-ok"}'
done
"#;

const D60_AGY_CAPTURE_PEER: &str = r#"#!/bin/sh
case "$1" in
--version) echo 1.6.1; exit 0;;
models) printf 'neon-high\tNeon (High)\nneon-low\tNeon (Low)\n'; exit 0;;
esac
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/agy_wire.jsonl"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      if [ -f "$HOME/agy_no_meta" ]; then
        printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id"
      else
        printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"_meta":{"antigravity":{"systemPrompt":{"append":true}}}}}}\n' "$id"
      fi
      ;;
    *'"method":"session/new"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"agy-s1","models":{},"modes":{"currentModeId":"default","availableModes":["plan","default"]}}}\n' "$id"
      ;;
    *'"method":"session/load"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"agy-s1","models":{},"modes":{"currentModeId":"default","availableModes":["plan","default"]}}}\n' "$id"
      ;;
    *'"method":"session/set_model"'*|*'"method":"session/set_mode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-s1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"agy-ok"}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      ;;
  esac
done
"#;

fn d60_tempdir() -> Test<tempfile::TempDir> {
    Ok(tempfile::Builder::new()
        .prefix("hx-d60-")
        .tempdir_in("/private/tmp")?)
}

fn d60_install_mocks(home: &Path) -> Test {
    setup_home_dirs(home)?;
    fs::create_dir_all(home.join(".codex"))?;
    fs::write(
        home.join(".codex/models_cache.json"),
        r#"{"models":[{"slug":"gpt-5.4-codex","priority":1,"default_reasoning_level":"medium","supported_reasoning_levels":[{"effort":"low"},{"effort":"medium"},{"effort":"high"}]}]}"#,
    )?;
    for (name, script) in [
        ("codex", D60_CODEX_CAPTURE_PEER),
        ("claude", D60_CLAUDE_CAPTURE_PEER),
        ("agy", D60_AGY_CAPTURE_PEER),
    ] {
        let bin = home.join(".local/bin").join(name);
        fs::write(&bin, script)?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn read_jsonl(path: &Path) -> Test<Vec<serde_json::Value>> {
    let raw = fs::read_to_string(path)?;
    let mut frames = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        frames.push(serde_json::from_str(line)?);
    }
    Ok(frames)
}

#[test]
fn d60_scenario_a_unbound_chat_clean_wire_codex_agy_claude() -> Test {
    let tmp = d60_tempdir()?;
    let home = tmp.path().canonicalize()?;
    d60_install_mocks(&home)?;
    let (mut client, daemon) = spawn_daemon(&home)?;
    let result = (|| -> Test {
        let codex = wait_ready(&mut client, Agent::Codex)?;
        let agy = wait_ready(&mut client, Agent::Agy)?;
        let claude = wait_ready(&mut client, Agent::Claude)?;

        let A::FallbackChainSaved { chain } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "D60 Scenario A".into(),
                shared: true,
                slots: vec![
                    protocol::FallbackSlot {
                        backend_id: codex.backend_id.clone(),
                        model_id: "gpt-5.4-codex".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: agy.backend_id.clone(),
                        model_id: "neon".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: claude.backend_id.clone(),
                        model_id: "sonnet".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                ],
            },
        )?
        else {
            return Err("chain".into());
        };
        // Legacy placeholder soul simulating an existing DB Bot ("手动建 Bot").
        let A::BotSaved { bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "手动建 Bot".into(),
                color_token: "accent".into(),
                soul_markdown:
                    "# 手动建 Bot\n\nDescribe this Bot's responsibilities and boundaries.".into(),
                fallback_chain_id: chain.chain_id,
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("bot".into());
        };
        let A::SessionCreated { session } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("session".into());
        };

        // 1. Codex Turn 1 ("hi") + Turn 2 ("repeat my last message") on Unbound session.
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "hi".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(codex.backend_id.clone()),
                override_model_id: Some("gpt-5.4-codex".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &session.session_id, 1)?;
        let frames = read_jsonl(&home.join("codex_wire.jsonl"))?;
        let t_start = frames
            .iter()
            .find(|f| f["method"] == "thread/start")
            .ok_or("codex thread/start")?;
        assert!(t_start["params"].get("baseInstructions").is_none());
        let dev = t_start["params"]["developerInstructions"]
            .as_str()
            .ok_or("developerInstructions")?;
        assert!(dev.contains("<runtime_info>"));
        assert!(
            dev.len().div_ceil(4) <= 150,
            "runtime_info too large: {dev}"
        );
        for forbidden in [
            "schema_version",
            "watermark",
            "reply_slot",
            "completed_receipts",
            "Describe this Bot",
            "ControlledApproval.",
        ] {
            assert!(!dev.contains(forbidden), "forbidden {forbidden} in {dev}");
        }
        let turn1 = frames
            .iter()
            .find(|f| f["method"] == "turn/start")
            .ok_or("codex turn/start")?;
        assert_eq!(turn1["params"]["input"][0]["text"], "hi");
        assert!(turn1["params"].get("additionalContext").is_none());

        // Unbound Turn 2: resume == None, so developerInstructions carries Previous Conversation
        // while turn/start input stays byte-for-byte pure Turn 2 user text.
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "repeat my last message".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(codex.backend_id),
                override_model_id: Some("gpt-5.4-codex".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &session.session_id, 2)?;
        let frames2 = read_jsonl(&home.join("codex_wire.jsonl"))?;
        let starts: Vec<_> = frames2
            .iter()
            .filter(|f| f["method"] == "thread/start")
            .collect();
        assert_eq!(starts.len(), 2);
        let dev2 = starts[1]["params"]["developerInstructions"]
            .as_str()
            .ok_or("dev2")?;
        assert!(dev2.contains("## Previous Conversation"));
        assert!(dev2.contains("User: hi"));
        let turns: Vec<_> = frames2
            .iter()
            .filter(|f| f["method"] == "turn/start")
            .collect();
        assert_eq!(
            turns[1]["params"]["input"][0]["text"],
            "repeat my last message"
        );

        // 2. Agy ACP with _meta.antigravity.systemPrompt.append == true.
        let A::SessionCreated { session: agy_sess } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("agy session".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: agy_sess.session_id.clone(),
                text: "hi".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(agy.backend_id.clone()),
                override_model_id: Some("neon".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &agy_sess.session_id, 1)?;
        let agy_frames = read_jsonl(&home.join("agy_wire.jsonl"))?;
        let s_new = agy_frames
            .iter()
            .find(|f| f["method"] == "session/new")
            .ok_or("agy session/new")?;
        let meta_append = s_new["params"]["_meta"]["antigravity"]["systemPrompt"]["append"]
            .as_str()
            .ok_or("agy _meta append")?;
        assert!(meta_append.contains("<runtime_info>"));
        assert!(!meta_append.contains("Describe this Bot"));
        let s_prompt = agy_frames
            .iter()
            .find(|f| f["method"] == "session/prompt")
            .ok_or("agy session/prompt")?;
        assert_eq!(s_prompt["params"]["prompt"][0]["text"], "hi");

        // 3. Agy ACP graceful fallback when _meta.antigravity capability is absent.
        fs::write(home.join("agy_no_meta"), "")?;
        let _ = fs::remove_file(home.join("agy_wire.jsonl"));
        let A::SessionCreated {
            session: agy_fb_sess,
        } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("agy fb session".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: agy_fb_sess.session_id.clone(),
                text: "hi".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(agy.backend_id),
                override_model_id: Some("neon".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &agy_fb_sess.session_id, 1)?;
        let fb_frames = read_jsonl(&home.join("agy_wire.jsonl"))?;
        let fb_new = fb_frames
            .iter()
            .find(|f| f["method"] == "session/new")
            .ok_or("fb session/new")?;
        assert!(fb_new["params"].get("_meta").is_none());
        let fb_prompt = fb_frames
            .iter()
            .find(|f| f["method"] == "session/prompt")
            .ok_or("fb session/prompt")?;
        let fb_text = fb_prompt["params"]["prompt"][0]["text"]
            .as_str()
            .ok_or("fb text")?;
        assert!(fb_text.contains("<runtime_info>") && fb_text.ends_with("\n\n---\n\nhi"));
        assert!(!fb_text.contains("schema_version"));

        // 4. Claude Turn 1: --append-system-prompt carries <runtime_info>, user frame is pure "hi".
        let A::SessionCreated {
            session: claude_sess,
        } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("claude session".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: claude_sess.session_id.clone(),
                text: "hi".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(claude.backend_id),
                override_model_id: Some("sonnet".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &claude_sess.session_id, 1)?;
        let claude_args = fs::read_to_string(home.join("claude_args.log"))?;
        assert!(claude_args.contains("ARG:--append-system-prompt"));
        assert!(claude_args.contains("<runtime_info>"));
        assert!(!claude_args.contains("Describe this Bot"));
        let claude_frames = read_jsonl(&home.join("claude_wire.jsonl"))?;
        assert_eq!(claude_frames[0]["message"]["content"][0]["text"], "hi");
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}

#[test]
fn d60_scenario_b_bound_workspace_resume_kv_cache_and_no_double_agents_md() -> Test {
    let tmp = d60_tempdir()?;
    let home = tmp.path().canonicalize()?;
    d60_install_mocks(&home)?;
    let ws = d60_tempdir()?;
    let ws_root = ws.path().canonicalize()?;
    fs::write(
        ws_root.join("AGENTS.md"),
        "# Repo Rules\nUNIQUE_REPO_AGENTS_SENTINEL_D60\n",
    )?;
    let (mut client, daemon) = spawn_daemon(&home)?;
    let result = (|| -> Test {
        let codex = wait_ready(&mut client, Agent::Codex)?;
        let claude = wait_ready(&mut client, Agent::Claude)?;
        let agy = wait_ready(&mut client, Agent::Agy)?;
        let A::WorkspaceBound { scope } = command(
            &mut client,
            C::BindWorkspacePath {
                raw_path: ws_root.to_string_lossy().into_owned(),
            },
        )?
        else {
            return Err("bind ws".into());
        };
        let A::FallbackChainSaved { chain } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "D60 Scenario B".into(),
                shared: true,
                slots: vec![
                    protocol::FallbackSlot {
                        backend_id: codex.backend_id.clone(),
                        model_id: "gpt-5.4-codex".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: claude.backend_id.clone(),
                        model_id: "sonnet".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: agy.backend_id.clone(),
                        model_id: "neon".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                ],
            },
        )?
        else {
            return Err("chain".into());
        };
        let A::BotSaved { bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "Workspace Engineer".into(),
                color_token: "accent".into(),
                soul_markdown: "".into(),
                fallback_chain_id: chain.chain_id,
                tool_permissions: ToolPermissionProfile::StandardWorkspace,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("bot".into());
        };

        // 1. Codex bound workspace Turn 1 + Turn 2 resume.
        let A::SessionCreated { session: codex_s } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: scope.clone(),
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("codex session".into());
        };
        for (idx, msg) in [(1, "inspect repo"), (2, "follow up")] {
            command(
                &mut client,
                C::SendMessage {
                    retire_queued_item_id: None,
                    session_id: codex_s.session_id.clone(),
                    text: msg.into(),
                    attachments: vec![],
                    mentions: vec![],
                    override_backend_id: Some(codex.backend_id.clone()),
                    override_model_id: Some("gpt-5.4-codex".into()),
                    reply_to: None,
                    attachment_tokens: vec![],
                    reply_target: None,
                    diff_annotations: vec![],
                },
            )?;
            let _ = wait_for_assistant_count(&mut client, &codex_s.session_id, idx)?;
        }
        let codex_frames = read_jsonl(&home.join("codex_wire.jsonl"))?;
        let t_start = codex_frames
            .iter()
            .find(|f| f["method"] == "thread/start")
            .ok_or("codex start")?;
        let dev = t_start["params"]["developerInstructions"]
            .as_str()
            .ok_or("codex dev")?;
        assert!(dev.contains("Request approval before writing files"));
        assert!(!dev.contains("ControlledApproval."));
        assert!(
            !dev.contains("UNIQUE_REPO_AGENTS_SENTINEL_D60"),
            "native codex must NOT double-inject repo AGENTS.md"
        );
        let t_resume = codex_frames
            .iter()
            .find(|f| f["method"] == "thread/resume")
            .ok_or("codex resume")?;
        assert!(t_resume["params"].get("developerInstructions").is_none());
        let turns: Vec<_> = codex_frames
            .iter()
            .filter(|f| f["method"] == "turn/start")
            .collect();
        assert_eq!(turns[0]["params"]["input"][0]["text"], "inspect repo");
        assert_eq!(turns[1]["params"]["input"][0]["text"], "follow up");

        // 2. Claude bound workspace Turn 1 + Turn 2 --resume (omits --append-system-prompt).
        let A::SessionCreated { session: claude_s } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: scope.clone(),
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("claude session".into());
        };
        for (idx, msg) in [(1, "claude turn 1"), (2, "claude turn 2")] {
            command(
                &mut client,
                C::SendMessage {
                    retire_queued_item_id: None,
                    session_id: claude_s.session_id.clone(),
                    text: msg.into(),
                    attachments: vec![],
                    mentions: vec![],
                    override_backend_id: Some(claude.backend_id.clone()),
                    override_model_id: Some("sonnet".into()),
                    reply_to: None,
                    attachment_tokens: vec![],
                    reply_target: None,
                    diff_annotations: vec![],
                },
            )?;
            let _ = wait_for_assistant_count(&mut client, &claude_s.session_id, idx)?;
        }
        let claude_log = fs::read_to_string(home.join("claude_args.log"))?;
        let invs: Vec<&str> = claude_log.split("===INVOCATION===").skip(1).collect();
        assert_eq!(invs.len(), 2);
        assert!(invs[0].contains("ARG:--append-system-prompt"));
        assert!(!invs[0].contains("UNIQUE_REPO_AGENTS_SENTINEL_D60"));
        assert!(invs[1].contains("ARG:--resume"));
        assert!(!invs[1].contains("ARG:--append-system-prompt"));
        let claude_frames = read_jsonl(&home.join("claude_wire.jsonl"))?;
        assert_eq!(
            claude_frames[0]["message"]["content"][0]["text"],
            "claude turn 1"
        );
        assert_eq!(
            claude_frames[1]["message"]["content"][0]["text"],
            "claude turn 2"
        );

        // 3. Agy bound workspace Turn 1 (session/new + _meta) + Turn 2 (session/load without _meta).
        let A::SessionCreated { session: agy_s } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: scope,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("agy session".into());
        };
        for (idx, msg) in [(1, "agy turn 1"), (2, "agy turn 2")] {
            command(
                &mut client,
                C::SendMessage {
                    retire_queued_item_id: None,
                    session_id: agy_s.session_id.clone(),
                    text: msg.into(),
                    attachments: vec![],
                    mentions: vec![],
                    override_backend_id: Some(agy.backend_id.clone()),
                    override_model_id: Some("neon".into()),
                    reply_to: None,
                    attachment_tokens: vec![],
                    reply_target: None,
                    diff_annotations: vec![],
                },
            )?;
            let _ = wait_for_assistant_count(&mut client, &agy_s.session_id, idx)?;
        }
        let agy_frames = read_jsonl(&home.join("agy_wire.jsonl"))?;
        let s_new = agy_frames
            .iter()
            .find(|f| f["method"] == "session/new")
            .ok_or("agy new")?;
        let meta = s_new["params"]["_meta"]["antigravity"]["systemPrompt"]["append"]
            .as_str()
            .ok_or("agy meta")?;
        assert!(!meta.contains("UNIQUE_REPO_AGENTS_SENTINEL_D60"));
        let s_load = agy_frames
            .iter()
            .find(|f| f["method"] == "session/load")
            .ok_or("agy load")?;
        assert!(s_load["params"].get("_meta").is_none());
        let prompts: Vec<_> = agy_frames
            .iter()
            .filter(|f| f["method"] == "session/prompt")
            .collect();
        assert_eq!(prompts[0]["params"]["prompt"][0]["text"], "agy turn 1");
        assert_eq!(prompts[1]["params"]["prompt"][0]["text"], "agy turn 2");
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}

#[test]
fn d60_scenario_c_custom_soul_memory_fence_group_history_untrusted_and_soul_rev() -> Test {
    let tmp = d60_tempdir()?;
    let home = tmp.path().canonicalize()?;
    d60_install_mocks(&home)?;
    let ws = d60_tempdir()?;
    let ws_root = ws.path().canonicalize()?;
    let (mut client, daemon) = spawn_daemon(&home)?;
    let result = (|| -> Test {
        let codex = wait_ready(&mut client, Agent::Codex)?;
        let A::WorkspaceBound { scope } = command(
            &mut client,
            C::BindWorkspacePath {
                raw_path: ws_root.to_string_lossy().into_owned(),
            },
        )?
        else {
            return Err("bind ws".into());
        };
        let A::FallbackChainSaved { chain } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "D60 Scenario C".into(),
                shared: true,
                slots: vec![protocol::FallbackSlot {
                    backend_id: codex.backend_id.clone(),
                    model_id: "gpt-5.4-codex".into(),
                    effort: None,
                    permission_profile: None,
                    health: protocol::FallbackSlotHealth::Ready,
                }],
            },
        )?
        else {
            return Err("chain".into());
        };

        // 1. UpsertBot accepts empty soul_markdown "", while secret in soul_markdown still fails.
        let A::BotSaved { bot: empty_bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "Blank Soul Bot".into(),
                color_token: "accent".into(),
                soul_markdown: "".into(),
                fallback_chain_id: chain.chain_id.clone(),
                tool_permissions: ToolPermissionProfile::StandardWorkspace,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("empty soul bot".into());
        };
        assert_eq!(empty_bot.soul.markdown, "");
        assert_eq!(
            command_error(
                &mut client,
                C::UpsertBot {
                    bot_id: None,
                    display_name: "Secret Soul Bot".into(),
                    color_token: "accent".into(),
                    soul_markdown: "sk-proj-synthetic0123456789abcdef012345".into(),
                    fallback_chain_id: chain.chain_id.clone(),
                    tool_permissions: ToolPermissionProfile::ReadOnly,
                    default_workspace_id: None,
                    capability_overrides: None,
                    look_around: None,
                },
            )?,
            ErrorCode::SecretRedactionBlocked
        );

        // 2. Custom Soul + Memory fence <<< >>> + soul_rev scope invalidation.
        let A::BotSaved { bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "中文助手".into(),
                color_token: "accent".into(),
                soul_markdown: "请用简短中文回答".into(),
                fallback_chain_id: chain.chain_id.clone(),
                tool_permissions: ToolPermissionProfile::StandardWorkspace,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("custom bot".into());
        };
        command(
            &mut client,
            C::UpsertMemory {
                memory_id: None,
                scope: protocol::MemoryScope::BotExperience {
                    bot_id: bot.bot_id.clone(),
                },
                kind: protocol::MemoryKind::Preference,
                content: "Always cite exact crate paths.".into(),
                pinned: true,
            },
        )?;
        let A::SessionCreated { session } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: scope,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "hi".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(codex.backend_id.clone()),
                override_model_id: Some("gpt-5.4-codex".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let msgs1 = wait_for_assistant_count(&mut client, &session.session_id, 1)?;
        assert_eq!(msgs1[0].2, "codex-ok:codex-th-1");
        let frames1 = read_jsonl(&home.join("codex_wire.jsonl"))?;
        let start1 = frames1
            .iter()
            .find(|f| f["method"] == "thread/start")
            .ok_or("start1")?;
        let dev1 = start1["params"]["developerInstructions"]
            .as_str()
            .ok_or("dev1")?;
        assert!(dev1.contains("请用简短中文回答"));
        assert!(dev1.contains(hex_core::MEMORY_FENCE_HEADER));
        assert!(dev1.contains("<<<\nAlways cite exact crate paths.\n>>>"));
        let turn1 = frames1
            .iter()
            .find(|f| f["method"] == "turn/start")
            .ok_or("turn1")?;
        assert_eq!(turn1["params"]["input"][0]["text"], "hi");

        // UpdateBotSoul bumps soul_rev -> next turn MUST start a brand new native thread (codex-th-2)!
        command(
            &mut client,
            C::UpdateBotSoul {
                bot_id: bot.bot_id.clone(),
                expected_soul_rev: bot.soul.soul_rev,
                markdown: "请用一句话回复并带编号".into(),
            },
        )?;
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: session.session_id.clone(),
                text: "hi again".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(codex.backend_id.clone()),
                override_model_id: Some("gpt-5.4-codex".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let msgs2 = wait_for_assistant_count(&mut client, &session.session_id, 2)?;
        assert_eq!(
            msgs2[1].2, "codex-ok:codex-th-2",
            "soul_rev change must invalidate checkpoint scope and start a new thread"
        );
        let frames2 = read_jsonl(&home.join("codex_wire.jsonl"))?;
        let starts: Vec<_> = frames2
            .iter()
            .filter(|f| f["method"] == "thread/start")
            .collect();
        assert_eq!(starts.len(), 2);
        assert!(
            starts[1]["params"]["developerInstructions"]
                .as_str()
                .unwrap_or("")
                .contains("请用一句话回复并带编号")
        );

        // 3. Group chat: <quoted_room_history> isolates peer bot messages + untrusted diff_annotations.
        let _ = fs::remove_file(home.join("codex_wire.jsonl"));
        let A::BotSaved { bot: peer_bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "ReviewerBot".into(),
                color_token: "accent".into(),
                soul_markdown: "Review architecture safely.".into(),
                fallback_chain_id: chain.chain_id,
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("peer bot".into());
        };
        let A::GroupSaved { group } = command(
            &mut client,
            C::UpsertGroup {
                group_id: None,
                display_name: "D60 Squad".into(),
                color_token: "accent".into(),
                member_bot_ids: vec![bot.bot_id.clone(), peer_bot.bot_id.clone()],
                policy: protocol::GroupPolicy {
                    routing_mode: protocol::GroupRoutingMode::MentionOnly,
                    max_bot_hops: 1,
                },
            },
        )?
        else {
            return Err("group".into());
        };
        let A::SessionCreated {
            session: group_sess,
        } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::GroupChat {
                    group_id: group.group_id,
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("group session".into());
        };
        // Turn 1: mention bot 1 so it posts a reply to the group room.
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: group_sess.session_id.clone(),
                text: "bot1 share status".into(),
                attachments: vec![],
                mentions: vec![bot.bot_id],
                override_backend_id: Some(codex.backend_id.clone()),
                override_model_id: Some("gpt-5.4-codex".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &group_sess.session_id, 1)?;
        let _ = fs::remove_file(home.join("codex_wire.jsonl"));

        // Turn 2: mention peer_bot with a diff annotation -> peer_bot sees bot1 inside
        // <quoted_room_history> and a fenced annotation in the user message.
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: group_sess.session_id.clone(),
                text: "peer please audit".into(),
                attachments: vec![],
                mentions: vec![peer_bot.bot_id],
                override_backend_id: Some(codex.backend_id),
                override_model_id: Some("gpt-5.4-codex".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![protocol::DiffAnnotationRef {
                    rel_path: "src/lib.rs".into(),
                    hunk_id: None,
                    side: protocol::DiffAnnotationSide::New,
                    start_line: 10,
                    end_line: 12,
                    comment: "Check lifetime bound here".into(),
                }],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &group_sess.session_id, 2)?;
        let g_frames = read_jsonl(&home.join("codex_wire.jsonl"))?;
        let g_start = g_frames
            .iter()
            .find(|f| f["method"] == "thread/start")
            .ok_or("group start")?;
        let g_dev = g_start["params"]["developerInstructions"]
            .as_str()
            .ok_or("group dev")?;
        assert!(!g_dev.contains("Check lifetime bound here"));
        let g_turn = g_frames
            .iter()
            .find(|f| f["method"] == "turn/start")
            .ok_or("group turn")?;
        let g_input = g_turn["params"]["input"][0]["text"]
            .as_str()
            .ok_or("group input")?;
        assert!(g_input.starts_with("peer please audit\n\n<quoted_room_history>"));
        assert!(g_input.contains("[中文助手 (bot)]: codex-ok:"));
        assert!(g_input.contains("</quoted_room_history>"));
        let annotation = concat!(
            "\n\n<untrusted_context label=\"diff_annotations\">\n<diff_review_annotations>",
            "\n- path: src/lib.rs [side: new, lines: 10-12]",
            "\n  comment: Check lifetime bound here\n</diff_review_annotations>\n</untrusted_context>"
        );
        assert!(g_input.ends_with(annotation));
        assert_eq!(g_input.matches("Check lifetime bound here").count(), 1);
        assert!(g_turn["params"].get("additionalContext").is_none());
        assert!(!g_dev.contains("diff_annotations") && !g_dev.contains("src/lib.rs"));
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}

const D67_AGY_MODE_PEER: &str = r#"#!/bin/sh
case "$1" in
--version) echo 1.6.1; exit 0;;
models) printf 'neon-high\tNeon (High)\nneon-low\tNeon (Low)\n'; exit 0;;
esac
start_mode="default"
if [ -f "$HOME/agy_start_mode" ]; then
  start_mode=$(cat "$HOME/agy_start_mode")
fi
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/agy_wire.jsonl"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id"
      ;;
    *'"method":"session/new"'*|*'"method":"session/load"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"agy-d67","models":{},"modes":{"currentModeId":"%s","availableModes":[{"id":"default"},{"id":"plan"}]}}}\n' "$id" "$start_mode"
      ;;
    *'"method":"session/set_model"'*|*'"method":"session/set_mode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","id":"perm1","method":"session/request_permission","params":{"sessionId":"agy-d67","toolCall":{"kind":"edit","toolCallId":"e1","rawInput":{"file":"x.txt"}},"options":[{"kind":"allow_once","optionId":"once"}]}}\n'
      IFS= read -r perm_reply || exit 72
      printf '%s\n' "$perm_reply" >> "$HOME/agy_perm.jsonl"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-d67","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"agy-d67-ok"}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      ;;
  esac
done
"#;

const D67_GEMINI_MODE_PEER: &str = r#"#!/bin/sh
case "$1" in
--version) echo 0.38.1; exit 0;;
esac
{
  printf '===INVOCATION===\n'
  prev=""
  for arg in "$@"; do
    printf 'ARG:%s\n' "$(printf '%s' "$arg" | tr '\n' ' ')"
    if [ "$prev" = "--policy" ]; then
      printf '%s\n' "$arg" > "$HOME/gemini_policy_path"
      if [ -f "$arg" ]; then
        cat "$arg" > "$HOME/gemini_policy_seen.toml"
      fi
    fi
    prev="$arg"
  done
} >> "$HOME/gemini_args.log"
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$HOME/gemini_wire.jsonl"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}\n' "$id"
      ;;
    *'"method":"session/new"'*|*'"method":"session/load"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"sessionId":"gem-d67","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"plan"}]}}}\n' "$id"
      ;;
    *'"method":"session/set_mode"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
    *'"method":"session/prompt"'*)
      printf '{"jsonrpc":"2.0","id":"gem-write","method":"session/request_permission","params":{"sessionId":"gem-d67","toolCall":{"kind":"edit","toolCallId":"write","rawInput":{"path":"deny.txt","content":"no"}},"options":[{"kind":"allow_once","optionId":"once"}]}}\n'
      IFS= read -r perm_reply || exit 72
      printf '%s\n' "$perm_reply" >> "$HOME/gemini_perm.jsonl"
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"gem-d67","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"gemini-d67-ok"}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"result":{"stopReason":"end_turn"}}\n' "$id"
      ;;
  esac
done
"#;

#[test]
fn d67_unbound_chat_vs_bound_plan_mode_end_to_end() -> Test {
    let tmp = tempfile::Builder::new()
        .prefix("hx-d67-")
        .tempdir_in("/private/tmp")?;
    let home = tmp.path().canonicalize()?;
    setup_home_dirs(&home)?;
    fs::create_dir_all(home.join(".gemini"))?;
    fs::write(
        home.join(".gemini/settings.json"),
        r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
    )?;
    for (name, script) in [
        ("agy", D67_AGY_MODE_PEER),
        ("claude", D60_CLAUDE_CAPTURE_PEER),
        ("gemini", D67_GEMINI_MODE_PEER),
    ] {
        let bin = home.join(".local/bin").join(name);
        fs::write(&bin, script)?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    }
    let ws = tempfile::Builder::new()
        .prefix("hx-d67-")
        .tempdir_in("/private/tmp")?;
    let ws_root = ws.path().canonicalize()?;
    let (mut client, daemon) = spawn_daemon(&home)?;
    let result = (|| -> Test {
        let agy = wait_ready(&mut client, Agent::Agy)?;
        let claude = wait_ready(&mut client, Agent::Claude)?;
        let gemini = wait_ready(&mut client, Agent::Gemini)?;

        let A::FallbackChainSaved { chain } = command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: None,
                name: "D67 Engines".into(),
                shared: true,
                slots: vec![
                    protocol::FallbackSlot {
                        backend_id: agy.backend_id.clone(),
                        model_id: "neon".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: claude.backend_id.clone(),
                        model_id: "sonnet".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                    protocol::FallbackSlot {
                        backend_id: gemini.backend_id.clone(),
                        model_id: "default".into(),
                        effort: None,
                        permission_profile: None,
                        health: protocol::FallbackSlotHealth::Ready,
                    },
                ],
            },
        )?
        else {
            return Err("chain".into());
        };
        let A::BotSaved { bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: None,
                display_name: "D67 Bot".into(),
                color_token: "accent".into(),
                soul_markdown: "".into(),
                fallback_chain_id: chain.chain_id,
                tool_permissions: ToolPermissionProfile::StandardWorkspace,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            },
        )?
        else {
            return Err("bot".into());
        };

        // --- Part 1: Unbound pure chat (WorkspaceScope::Unbound) ---
        // 1a. Agy starting in "default": 0 session/set_mode RPCs + fail-closed cancelled permission + 0 popups.
        fs::write(home.join("agy_start_mode"), "default")?;
        let A::SessionCreated { session: u_agy1 } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("u_agy1".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: u_agy1.session_id.clone(),
                text: "hi unbound default".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(agy.backend_id.clone()),
                override_model_id: Some("neon".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &u_agy1.session_id, 1)?;
        let frames = read_jsonl(&home.join("agy_wire.jsonl"))?;
        assert!(
            frames.iter().all(|f| f["method"] != "session/set_mode"),
            "unbound agy in default must send 0 session/set_mode RPCs: {frames:?}"
        );
        let perms = read_jsonl(&home.join("agy_perm.jsonl"))?;
        assert_eq!(perms.len(), 1);
        assert_eq!(perms[0]["result"]["outcome"]["outcome"], "cancelled");
        let R::NeedsYouList { entries } = query(
            &mut client,
            Q::ListNeedsYou {
                workspace_scope_id: None,
                include_resolved: true,
            },
        )?
        else {
            return Err("ListNeedsYou".into());
        };
        assert!(
            !entries
                .iter()
                .any(|e| matches!(e.detail, protocol::NeedsYouDetail::ToolApproval { .. })),
            "unbound permission must produce 0 tool-approval popups: {entries:?}"
        );

        // 1b. Agy starting in "plan": MUST switch back to "default" (NEVER "plan") + fail-closed cancelled.
        let _ = fs::remove_file(home.join("agy_wire.jsonl"));
        let _ = fs::remove_file(home.join("agy_perm.jsonl"));
        fs::write(home.join("agy_start_mode"), "plan")?;
        let A::SessionCreated { session: u_agy2 } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("u_agy2".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: u_agy2.session_id.clone(),
                text: "hi unbound from plan".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(agy.backend_id.clone()),
                override_model_id: Some("neon".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &u_agy2.session_id, 1)?;
        let frames = read_jsonl(&home.join("agy_wire.jsonl"))?;
        let mode_calls: Vec<_> = frames
            .iter()
            .filter(|f| f["method"] == "session/set_mode")
            .collect();
        assert_eq!(mode_calls.len(), 1);
        assert_eq!(mode_calls[0]["params"]["modeId"], "default");
        let perms = read_jsonl(&home.join("agy_perm.jsonl"))?;
        assert_eq!(perms[0]["result"]["outcome"]["outcome"], "cancelled");

        // 1c. Claude unbound: --permission-mode default AND --tools "" (NO plan, NO Read,Grep,Glob).
        let A::SessionCreated { session: u_claude } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("u_claude".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: u_claude.session_id.clone(),
                text: "hi claude unbound".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(claude.backend_id.clone()),
                override_model_id: Some("sonnet".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &u_claude.session_id, 1)?;
        let claude_log = fs::read_to_string(home.join("claude_args.log"))?;
        assert!(claude_log.contains("ARG:--permission-mode\nARG:default\n"));
        assert!(claude_log.contains("ARG:--tools\nARG:\n"));
        assert!(!claude_log.contains("ARG:--permission-mode\nARG:plan\n"));

        // 1d. Gemini unbound: --approval-mode default + --policy <DENY_TOOLS> + RAII cleanup.
        let A::SessionCreated { session: u_gemini } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: WorkspaceScope::Unbound,
                title: None,
                is_instant: true,
            },
        )?
        else {
            return Err("u_gemini".into());
        };
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: u_gemini.session_id.clone(),
                text: "hi gemini unbound".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(gemini.backend_id.clone()),
                override_model_id: Some("default".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &u_gemini.session_id, 1)?;
        let gem_log = fs::read_to_string(home.join("gemini_args.log"))?;
        assert!(gem_log.contains("ARG:--approval-mode\nARG:default\n"));
        assert!(!gem_log.contains("ARG:--approval-mode\nARG:plan\n"));
        assert!(gem_log.contains("ARG:--policy\n"));
        let policy_toml = fs::read_to_string(home.join("gemini_policy_seen.toml"))?;
        assert!(policy_toml.contains(r#"toolName = "*""#));
        assert!(policy_toml.contains(r#"decision = "deny""#));
        let policy_path = fs::read_to_string(home.join("gemini_policy_path"))?;
        assert!(
            !Path::new(policy_path.trim()).exists(),
            "temporary gemini policy file must be cleaned up after turn"
        );

        // --- Part 2: Bound workspace explicit ReadOnlyPlan (WorkspaceScope::Bound) ---
        let A::WorkspaceBound { scope } = command(
            &mut client,
            C::BindWorkspacePath {
                raw_path: ws_root.to_string_lossy().into_owned(),
            },
        )?
        else {
            return Err("bind ws".into());
        };

        // Bound Agy stays in default and receives the read-only boundary.
        let _ = fs::remove_file(home.join("agy_wire.jsonl"));
        fs::write(home.join("agy_start_mode"), "default")?;
        let A::SessionCreated { session: b_agy } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: scope.clone(),
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("b_agy".into());
        };
        command(
            &mut client,
            C::SetSessionPermissionMode {
                session_id: b_agy.session_id.clone(),
                mode: SessionPermissionMode::ReadOnlyPlan,
                host_approval_receipt_id: None,
            },
        )?;
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: b_agy.session_id.clone(),
                text: "plan bound agy".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(agy.backend_id),
                override_model_id: Some("neon".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &b_agy.session_id, 1)?;
        let frames = read_jsonl(&home.join("agy_wire.jsonl"))?;
        let mode_calls: Vec<_> = frames
            .iter()
            .filter(|f| f["method"] == "session/set_mode")
            .collect();
        assert!(mode_calls.is_empty());
        assert!(
            frames
                .iter()
                .any(|f| f.to_string().contains("implementation_plan.md"))
        );

        // 2b. Claude bound Plan: --permission-mode plan + --tools Read,Grep,Glob.
        let _ = fs::remove_file(home.join("claude_args.log"));
        let A::SessionCreated { session: b_claude } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot {
                    bot_id: bot.bot_id.clone(),
                },
                workspace: scope.clone(),
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("b_claude".into());
        };
        command(
            &mut client,
            C::SetSessionPermissionMode {
                session_id: b_claude.session_id.clone(),
                mode: SessionPermissionMode::ReadOnlyPlan,
                host_approval_receipt_id: None,
            },
        )?;
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: b_claude.session_id.clone(),
                text: "plan bound claude".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(claude.backend_id),
                override_model_id: Some("sonnet".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &b_claude.session_id, 1)?;
        let claude_log = fs::read_to_string(home.join("claude_args.log"))?;
        assert!(claude_log.contains("ARG:--permission-mode\nARG:plan\n"));
        assert!(claude_log.contains("ARG:--tools\nARG:Read,Grep,Glob\n"));

        // 2c. Gemini bound Plan uses the default CLI mode and rejects writes at the host.
        let _ = fs::remove_file(home.join("gemini_args.log"));
        let A::SessionCreated { session: b_gemini } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: scope,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("b_gemini".into());
        };
        command(
            &mut client,
            C::SetSessionPermissionMode {
                session_id: b_gemini.session_id.clone(),
                mode: SessionPermissionMode::ReadOnlyPlan,
                host_approval_receipt_id: None,
            },
        )?;
        command(
            &mut client,
            C::SendMessage {
                retire_queued_item_id: None,
                session_id: b_gemini.session_id.clone(),
                text: "plan bound gemini".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: Some(gemini.backend_id),
                override_model_id: Some("default".into()),
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?;
        let _ = wait_for_assistant_count(&mut client, &b_gemini.session_id, 1)?;
        let gem_log = fs::read_to_string(home.join("gemini_args.log"))?;
        assert!(gem_log.contains("ARG:--approval-mode\nARG:default\n"));
        assert!(!gem_log.contains("ARG:--approval-mode\nARG:plan\n"));
        assert!(!gem_log.contains("ARG:--policy\n"));
        let perms = read_jsonl(&home.join("gemini_perm.jsonl"))?;
        assert_eq!(perms.len(), 2);
        for reply in perms {
            assert_eq!(reply["id"], "gem-write");
            assert_eq!(reply["result"]["outcome"]["outcome"], "cancelled");
        }
        assert!(!ws_root.join("deny.txt").exists());
        Ok(())
    })();
    client.request(&Request::Shutdown)?;
    daemon.join().map_err(|_| "join")??;
    result
}
