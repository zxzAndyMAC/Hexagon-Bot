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
    NativeExecutionMode::*, QueryRequest as Q, QueryResponse as R, ServerFrame, SessionTarget,
    SoulPolishMode, ToolPermissionProfile, WorkspaceScope,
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
        home.join(".gemini/oauth_creds.json"),
        r#"{"expiry_date":1}"#,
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
        if g.orthogonal.auth == protocol::AuthState::Expired {
            assert_eq!(g.dispatch_readiness, Some(NeedsLogin));
            break;
        }
        if start.elapsed() > Duration::from_secs(6) {
            return Err("expired status".into());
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
test "$PATH" = /usr/bin:/bin:/usr/sbin:/sbin && test "$LANG" = en_US.UTF-8 && test "$NO_COLOR" = 1 || exit 90
case "$TMPDIR" in /private/tmp/hx-n-*) ;; *) exit 89;; esac
recv initialize
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
recv session/new
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"offline","models":{},"modes":{"availableModes":["plan"]}}}'
if test -e "$HOME/low"; then recv neon-low; else recv neon-high; fi
echo '{"jsonrpc":"2.0","id":4,"result":{}}'
recv plan
echo '{"jsonrpc":"2.0","id":5,"result":{}}'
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
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"echo-sess","models":{},"modes":{"availableModes":["plan"]}}}'
read -r model_line || exit 91
selected=$(printf '%s' "$model_line" | sed -n 's/.*"modelId":"\([^"]*\)".*/\1/p')
echo '{"jsonrpc":"2.0","id":4,"result":{}}'
read -r _mode || exit 91
echo '{"jsonrpc":"2.0","id":5,"result":{}}'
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
