//! Offline deterministic E2E regressions for ClaudeStreamV1 and GeminiStreamV1 native wiring.
use super::*;
use hex_agent::{
    EffortLevel,
    cli_selection::{Evidence, Product, Target},
};
use hex_daemon::{
    auth::{AppKey, AuthGate, Op},
    platform::Agent,
    transport::{HostServices, NativeEvidence, NativeProfile, serve_native_host},
};
use nix::{
    errno::Errno,
    unistd::{Pid, getpgid},
};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, OnceLock},
};

#[path = "native_streams/negative.rs"]
mod negative;

pub(super) fn fixture_binary() -> Test<&'static Path> {
    static BIN: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    if let Some((_, path)) = BIN.get() {
        return Ok(path.as_path());
    }
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("stream_fixture");
    let status = Command::new("rustc")
        .args(["--edition=2024", "tests/wire/p2_c/stream_fixture.rs", "-o"])
        .arg(&out)
        .status()?;
    assert!(status.success(), "compile stream_fixture");
    let _ = BIN.set((dir, out));
    Ok(BIN.get().ok_or("fixture init")?.1.as_path())
}

fn pause(ms: u64) {
    let (_, rx) = std::sync::mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ChildSpec {
    id: uuid::Uuid,
    agent: Agent,
    version: String,
    model: String,
    with_codex_vision: bool,
}

#[test]
fn stream_child_entry() -> Test {
    let Ok(home_raw) = std::env::var("HEX_STREAM_WIRE_CHILD") else {
        return Ok(());
    };
    let home = PathBuf::from(home_raw).canonicalize()?;
    let spec: ChildSpec = serde_json::from_reader(std::io::stdin())?;
    let pin = hex_daemon::platform::inspect(
        spec.agent,
        &home,
        std::ffi::OsStr::new(""),
        spec.id.try_into()?,
        1,
        None,
    )?
    .selected()?
    .pin();
    let gate = AuthGate::new([11; 32]);
    let challenge = gate.challenge()?;
    let app_proof = AppKey::new([11; 32]).prove(challenge.bytes());
    let session = gate.accept(challenge, &app_proof)?;
    let permit = gate.issue(&session, spec.id, Op::Run, Duration::from_secs(10))?;
    let version = spec.version.clone();
    let probe = Arc::new(move || {
        Ok(NativeEvidence {
            pin,
            version: version.clone(),
            observed: Instant::now(),
            auth: hex_agent::Auth::Authenticated,
            session_ready: hex_agent::Ready::Ready,
            protocol: hex_core::ProtocolAxis::Cli,
        })
    });
    let bin_path = home
        .join(".local/bin")
        .join(spec.agent.binary())
        .canonicalize()?;
    let binary = hex_core::sha256(&fs::read(&bin_path)?);
    let product = match spec.agent {
        Agent::Claude => Product::Claude,
        Agent::Gemini => Product::Gemini,
        _ => return Err("unexpected agent".into()),
    };
    let levels: &[EffortLevel] = if spec.agent == Agent::Claude {
        &[EffortLevel::Minimal, EffortLevel::High]
    } else {
        // Supplying levels for Gemini verifies model-only clamping in daemon.
        &[EffortLevel::High]
    };
    let evidence = Evidence {
        target: Target {
            product,
            version: &spec.version,
            binary,
            model: &spec.model,
        },
        levels,
    };
    let profile = NativeProfile {
        id: spec.id,
        agent: spec.agent,
        pin,
        approved_version: spec.version.clone(),
        probe,
    };
    let host = if spec.with_codex_vision {
        let until = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as u64
            + 300_000;
        HostServices::default().with_codex_vision(
            BackendId::new(spec.id.to_string()),
            pin,
            spec.version.clone(),
            spec.model.clone(),
            until,
        )?
    } else {
        HostServices::default()
    };
    let root = home.join(".hexagon/v2/run");
    serve_native_host(
        &root,
        [42; 32],
        &gate,
        &session,
        permit,
        (profile, Some(&evidence)),
        host,
    )?;
    Ok(())
}

pub(super) fn spawn_stream_daemon(
    home: &Path,
    agent: Agent,
    version: &str,
    model: &str,
    with_codex_vision: bool,
    claude_symlink: bool,
) -> Test<(Daemon, Value)> {
    let id = uuid::Uuid::now_v7();
    let bin = home.join(".local/bin");
    fs::create_dir_all(&bin)?;
    fs::create_dir_all(home.join("tmp"))?;
    let fixture = fixture_binary()?;
    let link = bin.join(agent.binary());
    if claude_symlink && agent == Agent::Claude {
        let versions = home.join(".local/share/claude/versions");
        fs::create_dir_all(&versions)?;
        let target = versions.join(version);
        fs::copy(fixture, &target)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o700))?;
        std::os::unix::fs::symlink(&target, &link)?;
    } else {
        fs::copy(fixture, &link)?;
        fs::set_permissions(&link, fs::Permissions::from_mode(0o700))?;
    }
    let root = home.join(".hexagon/v2/run");
    fs::create_dir_all(root.parent().ok_or("root")?)?;
    let child = Command::new(std::env::current_exe()?)
        .args(["--exact", "p2_c::native_streams::stream_child_entry"])
        .env_clear()
        .env("HOME", home)
        .env("HEX_STREAM_WIRE_CHILD", home)
        .env("TMPDIR", home.join("tmp"))
        .env("HTTPS_PROXY", "http://proxy.invalid")
        .env("NODE_OPTIONS", "fixture-only")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    let mut daemon = Daemon(child, root.join("daemon.sock"));
    daemon
        .0
        .stdin
        .take()
        .ok_or("stdin")?
        .write_all(&serde_json::to_vec(&ChildSpec {
            id,
            agent,
            version: version.into(),
            model: model.into(),
            with_codex_vision,
        })?)?;
    Ok((daemon, json!({"id": id, "model": model})))
}

#[test]
fn claude_and_gemini_stream_stdin_flags_policy_and_bound_workspace() -> Test {
    for (agent, version, model, expected_text, symlink) in [
        (
            Agent::Claude,
            "2.1.248",
            "claude-sonnet-4",
            "claude ok",
            true,
        ),
        (
            Agent::Gemini,
            "0.38.0",
            "gemini-2.5-pro",
            "gemini ok",
            false,
        ),
    ] {
        let home = tempfile::tempdir()?;
        let bound_dir = home.path().join("bound-work");
        fs::create_dir_all(&bound_dir)?;
        fs::write(bound_dir.join("note.txt"), b"workspace-file")?;
        let (daemon, route) =
            spawn_stream_daemon(home.path(), agent, version, model, false, symlink)?;
        let mut client = daemon.client()?;
        let id = live::read_only_native(&mut client, &route)?;
        let workspace = client.bind(&bound_dir)?;
        client.cmd(C::BindWorkspace {
            session_id: id.clone(),
            workspace,
        })?;
        let R::BackendList { backends } = client.query(Q::ListBackends { kind_filter: None })?
        else {
            return Err("backends".into());
        };
        let backend_id = BackendId::new(route["id"].as_str().ok_or("id")?);
        let status = backends
            .iter()
            .find(|b| b.backend_id == backend_id)
            .ok_or("backend missing")?;
        assert_eq!(status.kind, BackendKind::Cli);
        assert_eq!(status.orthogonal.protocol, ProtocolState::Cli);
        assert_eq!(status.orthogonal.auth, AuthState::Authenticated);
        assert!(!status.capabilities.multimodal_vision);
        let chain = client.chains()?.remove(0);
        let bot = client.bots()?.remove(0).bot_id;
        let select = |effort: Option<&str>| C::SelectTurnModel {
            session_id: id.clone(),
            bot_id: bot.clone(),
            backend_id: backend_id.clone(),
            model_id: model.into(),
            effort: effort.map(str::to_owned),
            expected_rev: chain.updated_at_ms,
            policy: MidTurnSwitchPolicy::NextTurnOnly,
        };
        if agent == Agent::Claude {
            assert_eq!(status.brand_key.as_deref(), Some("anthropic"));
            assert_eq!(
                client.call(select(Some("minimal")))?,
                Err(ErrorCode::ValidationFailed)
            );
            client.cmd(select(Some("high")))?;
        } else {
            assert_eq!(status.brand_key.as_deref(), Some("google"));
            assert_eq!(
                client.call(select(Some("high")))?,
                Err(ErrorCode::ValidationFailed)
            );
            client.cmd(select(None))?;
        }
        let doc = stage(
            &mut client,
            &id,
            "document",
            "text/plain",
            b"stdin-doc-marker",
            "c3RkaW4tZG9jLW1hcmtlcg==",
        )?;
        let mut sub = daemon.client()?;
        sub.sub("stream", timeline(&id), None)?;
        let mut send = send_text(&id, "UNIQUE_STDIN_PROMPT_SENTINEL");
        if let C::SendMessage {
            attachment_tokens, ..
        } = &mut send
        {
            attachment_tokens.push(doc);
        }
        client.cmd(send)?;
        let events = sub.turn("stream", 1)?;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        let loaded = client.load(&id)?;
        assert!(loaded.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { text, .. } if text == expected_text
        )));
        let args = fs::read_to_string(home.path().join("args"))?;
        let env_text = fs::read_to_string(home.path().join("env"))?;
        let stdin_text = fs::read_to_string(home.path().join("stdin"))?;
        assert!(stdin_text.contains("UNIQUE_STDIN_PROMPT_SENTINEL"));
        assert!(stdin_text.contains("stdin-doc-marker"));
        assert!(!args.contains("UNIQUE_STDIN_PROMPT_SENTINEL"));
        assert!(!args.contains("stdin-doc-marker"));
        assert!(!env_text.contains("UNIQUE_STDIN_PROMPT_SENTINEL"));
        assert!(!env_text.contains("HTTPS_PROXY"));
        assert!(!env_text.contains("NODE_OPTIONS"));
        assert_eq!(fs::read_to_string(home.path().join("cwd-mode"))?, "500");
        assert_ne!(
            PathBuf::from(fs::read_to_string(home.path().join("cwd"))?),
            bound_dir.canonicalize()?
        );
        let mut argv: Vec<_> = args.lines().collect();
        if agent == Agent::Claude {
            assert!(env_text.contains("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1"));
            assert_eq!(
                argv,
                [
                    "-p",
                    "--verbose",
                    "--output-format",
                    "stream-json",
                    "--include-partial-messages",
                    "--restricted",
                    "--permission-mode",
                    "plan",
                    "--tools",
                    "",
                    "--strict-mcp-config",
                    "--disallowedTools",
                    "mcp__*",
                    "--disable-slash-commands",
                    "--no-session-persistence",
                    "--model",
                    model,
                    "--effort",
                    "high",
                ]
            );
        } else {
            let policy_path = PathBuf::from(argv.pop().ok_or("policy arg")?);
            assert!(!policy_path.exists(), "gemini temp policy leaked");
            assert_eq!(
                fs::read_to_string(home.path().join("policy"))?,
                "[[rule]]\ntoolName = \"*\"\ndecision = \"deny\"\npriority = 999\n"
            );
            assert_eq!(
                argv,
                [
                    "--output-format",
                    "stream-json",
                    "--approval-mode",
                    "plan",
                    "--extensions",
                    "none",
                    "--model",
                    model,
                    "--policy",
                ]
            );
            assert!(home.path().join("tmp").read_dir()?.next().is_none());
        }
        daemon.stop()?;
    }
    Ok(())
}

#[test]
fn claude_and_gemini_rich_tools_thinking_privacy_and_subscription_guard() -> Test {
    {
        let home = tempfile::tempdir()?;
        fs::write(home.path().join("mode-thinking"), b"1")?;
        let (daemon, route) = spawn_stream_daemon(
            home.path(),
            Agent::Claude,
            "2.1.248",
            "claude-sonnet",
            false,
            false,
        )?;
        let pool = uuid::Uuid::parse_str(route["id"].as_str().ok_or("id")?)?;
        let mut client = daemon.client()?;
        let id = live::configure(&mut client, &[route])?;
        limits(
            &mut client,
            SpendGuardrails {
                daily_hard_cap_micro_usd: Some(1.into()),
                ..Default::default()
            },
        )?;
        let ledger =
            hex_daemon::telemetry_store::Telemetry::open(&home.path().join(".hexagon/v2/run"))?;
        let gate = AuthGate::new([4; 32]);
        let ch = gate.challenge()?;
        let pr = AppKey::new([4; 32]).prove(ch.bytes());
        let sess = gate.accept(ch, &pr)?;
        let tok = gate.issue(&sess, pool, Op::Write, Duration::from_secs(1))?;
        assert!(ledger.observe_subscription(
            &gate,
            &sess,
            tok,
            pool,
            hex_telemetry::quota::Source::AppServer,
            &json!({"primary":{"usedPercent":15}})
        )?);
        let mut sub = daemon.client()?;
        sub.sub("think", timeline(&id), None)?;
        client.chat(&id, "Think privately")?;
        let events = sub.turn("think", 1)?;
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        assert!(!serde_json::to_string(&events)?.contains("private-claude-thought"));
        assert!(!serde_json::to_string(&client.load(&id)?)?.contains("private-claude-thought"));
        fs::remove_file(home.path().join("mode-thinking"))?;
        fs::write(home.path().join("mode-secret-thinking"), b"1")?;
        let check_session = client.direct()?;
        let mut sub2 = daemon.client()?;
        sub2.sub("redact", timeline(&check_session), None)?;
        client.chat(&check_session, "Check thinking")?;
        let failed = sub2.turn("redact", 1)?;
        assert!(matches!(
            failed.last(),
            Some(StreamDeltaEvent::TurnFailed { .. })
        ));
        assert!(!serde_json::to_string(&failed)?.contains("sk-ant-api03"));
        daemon.stop()?;
    }

    for (agent, version, model, event_line) in [
        (
            Agent::Claude,
            "2.1.248",
            "claude-sonnet",
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"c1","name":"Read","input":{"file_path":"demo.rs"}}]}}),
        ),
        (
            Agent::Gemini,
            "0.38.0",
            "gemini-2.5-pro",
            json!({"type":"tool_use","tool_id":"g1","tool_name":"read_file","parameters":{"file_path":"demo.rs"}}),
        ),
    ] {
        let home = tempfile::tempdir()?;
        fs::write(home.path().join("tool-events"), event_line.to_string())?;
        let (daemon, route) =
            spawn_stream_daemon(home.path(), agent, version, model, false, false)?;
        let mut client = daemon.client()?;
        let id = live::configure(&mut client, &[route])?;
        let mut sub = daemon.client()?;
        sub.sub("tools", timeline(&id), None)?;
        client.chat(&id, "Inspect file")?;
        let events = sub.turn("tools", 1)?;
        let card = events
            .iter()
            .find_map(|e| {
                if let StreamDeltaEvent::ToolEvent { receipt, .. } = e {
                    Some(receipt)
                } else {
                    None
                }
            })
            .ok_or("missing tool event")?;
        assert_eq!(card.tier, ToolExecutionTier::ReadChip);
        assert_eq!(card.status, ToolExecutionStatus::OutcomeUnknown);
        assert!(card.digest.is_none());
        assert_eq!(serde_json::to_value(&card.payload)?["kind"], "explore");
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnFailed {
                failure: SwitchoverFailureKind::UnknownSideEffectInFlight,
                ..
            })
        ));
        assert!(client.load(&id)?.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { tool_receipts, .. } if tool_receipts.contains(card)
        )));
        daemon.stop()?;
    }
    Ok(())
}

#[test]
fn claude_and_gemini_mid_turn_cancel_reaps_process_group_and_recovers() -> Test {
    for (agent, version, model, expected_text) in [
        (Agent::Claude, "2.1.248", "claude-sonnet", "claude ok"),
        (Agent::Gemini, "0.38.0", "gemini-2.5-pro", "gemini ok"),
    ] {
        let home = tempfile::tempdir()?;
        fs::write(home.path().join("mode-cancel"), b"1")?;
        let (daemon, route) =
            spawn_stream_daemon(home.path(), agent, version, model, false, false)?;
        let mut client = daemon.client()?;
        let id = live::configure(&mut client, &[route])?;
        let mut sub = daemon.client()?;
        sub.sub("cancel", timeline(&id), None)?;
        client.chat(&id, "Run then cancel")?;
        let StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnStarted { turn_id, .. },
        } = sub.event("cancel", 1)?
        else {
            return Err("expected TurnStarted".into());
        };
        let pid_file = home.path().join("descendant-pid");
        let start = Instant::now();
        while !pid_file.is_file() {
            assert!(
                start.elapsed() < Duration::from_secs(4),
                "{} fixture did not start",
                agent.binary()
            );
            pause(5);
        }
        let pids: Vec<i32> = fs::read_to_string(&pid_file)?
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        assert_eq!(pids.len(), 2);
        let (leader, descendant) = (Pid::from_raw(pids[0]), Pid::from_raw(pids[1]));
        assert!(leader.as_raw() > 1 && descendant.as_raw() > 1);
        assert!(
            matches!(sub.event("cancel",2)?,StreamPayload::SessionDelta{delta:StreamDeltaEvent::TextDelta{delta,..}} if delta=="partial")
        );
        let queued = "Fresh turn after cancel";
        assert!(matches!(
            client.cmd(C::SteerTurn {
                session_id: id.clone(),
                turn_id: turn_id.clone(),
                text: queued.into(),
                attachment_tokens: vec![]
            })?,
            A::TurnSteered {
                disposition: SteerDisposition::QueuedAfterActive,
                ..
            }
        ));
        client.cmd(C::CancelTurn {
            session_id: id.clone(),
            turn_id,
        })?;
        let events = sub.turn("cancel", 3)?;
        let prior = client.load(&id)?;
        assert!(prior.entries.iter().any(|e|matches!(&e.kind,TimelineEntryKind::AssistantMessage{interrupted:true,text,..} if text=="partial")));
        assert!(!prior.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::UserMessage {
                steered_turn_id: Some(_),
                ..
            }
        )));
        assert!(matches!(
            events.last(),
            Some(StreamDeltaEvent::TurnCancelled { .. })
        ));
        let reap_start = Instant::now();
        while getpgid(Some(leader)) != Err(Errno::ESRCH)
            || getpgid(Some(descendant)) != Err(Errno::ESRCH)
        {
            assert!(
                reap_start.elapsed() < Duration::from_secs(4),
                "{} process group survived cancel",
                agent.binary()
            );
            pause(10);
        }
        if agent == Agent::Gemini {
            let policy_path = PathBuf::from(fs::read_to_string(home.path().join("policy-path"))?);
            let clean_start = Instant::now();
            while policy_path.exists() {
                assert!(
                    clean_start.elapsed() < Duration::from_secs(3),
                    "gemini policy leaked after cancel"
                );
                pause(10);
            }
        }
        fs::remove_file(home.path().join("mode-cancel"))?;
        let next_session = client.direct()?;
        let mut sub2 = daemon.client()?;
        sub2.sub("after-cancel", timeline(&next_session), None)?;
        client.chat(&next_session, queued)?;
        let after = sub2.turn("after-cancel", 1)?;
        assert_eq!(client.load(&next_session)?.entries.iter().filter(|e|matches!(&e.kind,TimelineEntryKind::UserMessage{steered_turn_id:None,text,..} if text==queued)).count(),1);
        assert!(matches!(
            after.last(),
            Some(StreamDeltaEvent::TurnCompleted { .. })
        ));
        assert!(client.load(&next_session)?.entries.iter().any(|e| matches!(
            &e.kind,
            TimelineEntryKind::AssistantMessage { text, .. } if text == expected_text
        )));
        daemon.stop()?;
    }
    Ok(())
}

#[test]
fn native_turn_cleans_tmpdir_before_terminal_event_is_visible() -> Test {
    for (agent, version, model) in [
        (Agent::Gemini, "0.38.0", "gemini-2.5-pro"),
        (Agent::Claude, "2.1.248", "claude-sonnet-4"),
    ] {
        let home = tempfile::tempdir()?;
        let (daemon, route) =
            spawn_stream_daemon(home.path(), agent, version, model, false, false)?;
        let mut client = daemon.client()?;
        let id = live::configure(&mut client, &[route])?;
        let tmp_dir = home.path().join("tmp");
        for round in 0..3 {
            let session = if round == 0 {
                id.clone()
            } else {
                client.direct()?
            };
            let tag = format!("clean-ok-{round}");
            let mut sub = daemon.client()?;
            sub.sub(&tag, timeline(&session), None)?;
            client.chat(&session, "Return immediately")?;
            let events = sub.turn(&tag, 1)?;
            assert!(matches!(
                events.last(),
                Some(StreamDeltaEvent::TurnCompleted { .. })
            ));
            assert!(
                tmp_dir.read_dir()?.next().is_none(),
                "{} round {round} left tmp entries after TurnCompleted",
                agent.binary()
            );
        }
        if agent == Agent::Claude {
            fs::write(home.path().join("mode-secret-thinking"), b"1")?;
        } else {
            let secret_line = json!({
                "type": "message",
                "role": "assistant",
                "content": "leak sk-ant-api03-1234567890abcdef1234567890abcdef",
                "delta": true
            });
            fs::write(home.path().join("tool-events"), secret_line.to_string())?;
        }
        let fail_session = client.direct()?;
        let mut fail_sub = daemon.client()?;
        fail_sub.sub("clean-fail", timeline(&fail_session), None)?;
        client.chat(&fail_session, "Fail deterministically")?;
        let failed = fail_sub.turn("clean-fail", 1)?;
        assert!(matches!(
            failed.last(),
            Some(StreamDeltaEvent::TurnFailed { .. })
        ));
        assert!(
            tmp_dir.read_dir()?.next().is_none(),
            "{} left tmp entries after TurnFailed",
            agent.binary()
        );
        daemon.stop()?;
    }
    Ok(())
}
