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
    transport::{Client, HostServices, Reply, Request, serve_host},
};
use hex_protocol::{
    self as protocol, AppSettingsPatch, ApprovalReceiptId, BackendDispatchReadiness::*,
    ClientFrame, CommandRequest as C, CommandResponse as A, EffortSpec, NativeExecutionMode::*,
    QueryRequest as Q, QueryResponse as R, ServerFrame, SessionTarget, WorkspaceScope,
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

fn digest(value: &impl serde::Serialize) -> Test<[u8; 32]> {
    Ok(*hex_core::sha256(&serde_json::to_vec(value)?).as_bytes())
}

fn attest(
    c: &mut Client,
    kind: &str,
    target_id: &str,
    expected_rev_or_pin: String,
    resource_digest: [u8; 32],
    decision_digest: [u8; 32],
) -> Test<ApprovalReceiptId> {
    let Reply::ApprovalAttested(id) = c.request(&Request::AttestHumanApproval {
        kind: kind.into(),
        target_id: target_id.into(),
        expected_rev_or_pin,
        resource_digest,
        decision_digest,
    })?
    else {
        return Err("attestation denied".into());
    };
    Ok(id.to_string().into())
}

fn command(c: &mut Client, cmd: C) -> Test<A> {
    match c.ping(cmd_frame(cmd))? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        frame => Err(format!("command rejected: {frame:?}").into()),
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
fn change(c: &mut Client, direct: bool, approve: bool) -> Test {
    let R::AppSettings { settings } = query(c, Q::GetAppSettings)? else {
        return Err("settings".into());
    };
    let mode = if direct {
        Tier2LocalLoginDirect
    } else {
        Tier1ZeroNetRelay
    };
    let patch = AppSettingsPatch {
        native_execution_mode: Some(mode),
        ..Default::default()
    };
    let grant = if approve {
        let resource = digest(&settings)?;
        let kind = "UpdateAppSettings";
        Some(attest(
            c,
            kind,
            "global_app_settings",
            hex_core::ContentDigest::from_bytes(resource).to_hex(),
            resource,
            digest(&(kind, &patch))?,
        )?)
    } else {
        None
    };
    let A::AppSettingsUpdated { settings } = command(
        c,
        C::UpdateAppSettings {
            patch,
            host_approval_receipt_id: grant,
        },
    )?
    else {
        return Err("update".into());
    };
    assert_eq!(settings.native_execution_mode, mode);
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

        // Switching to Tier2LocalLoginDirect must still keep unauthenticated claude fail-closed
        // while preserving full 4/4 model catalog + 5-level effort metadata.
        change(&mut client, true, true)?;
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
    assert!(change(c, true, false).is_err());
    assert_eq!(b.dispatch_readiness, Some(NeedsDirectOrRelay));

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
    command(c, send.clone())?;
    let check = |c: &mut Client, success: bool| -> Test {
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
                assert!(snapshot.entries.iter().any(|e| match &e.kind {
                    protocol::TimelineEntryKind::SystemNotice { message, code, .. } =>
                        !success
                            && *code == Some(protocol::ErrorCode::PolicyHardRefusal)
                            && message.contains("relay"),
                    protocol::TimelineEntryKind::AssistantMessage { text, .. } =>
                        success && text == "done",
                    _ => false,
                }));
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(6) {
                return Err(format!(
                    "timeout success={success} completed={} states={:?}",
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
    check(c, false)?;
    change(c, true, true)?;
    assert_eq!(
        backend(c, Agent::Agy)?.dispatch_readiness,
        Some(ReadyDirect)
    );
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
    check(c, true)?;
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
        check(c, true)?;
    }
    command(c, send)?;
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
    let start = Instant::now();
    change(c, false, false)?;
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
        Some(NeedsDirectOrRelay)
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
