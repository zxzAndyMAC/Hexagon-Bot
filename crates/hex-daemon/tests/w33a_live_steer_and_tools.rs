//! W33A-DAEMON-LIVE deterministic offline end-to-end regression suite:
//! 1. DirectLlm tool exposure (workspace-bound vs unbound vs draft) + honest `SteerCapability`
//! 2. `read_file` & `grep_files` (`hashline`, `400L`/`32 KiB`, `O_NOFOLLOW`, `PrivacyShield`,
//!    corrupt `.hexignore` fail-closed, noise dirs, `SecretRedactor` + active HTTP secret canary)
//! 3. `apply_patch` (`AutonomyPolicy` L0/L1/L2, human deny w/ 0 lost context, L1 approve,
//!    L1 cancel preemption, 4-level fuzzy + `AmbiguousMatch` fail-closed, Shadow Checkpoint +
//!    `GetTurnDiff.current_sha256` + `RevertTurnHunk` end-to-end)
//! 4. `run_shell` (`AutonomyPolicy` L0–L3, destructive escalation forced approval even at L3,
//!    env scrubbing, `cwd` workspace lock, timeout PGID cleanup, `> 8 KiB` output spooled via
//!    `SpoolStore::ingest` with active HTTP `self.secret` canary guaranteed ABSENT from disk!)
//! 5. Multi-tool loop + fresh `RequestId` per round (0 `UsageLedger` conflict) + tool-boundary
//!    `SteerTurn` + `SendMessage.diff_annotations` L3 tail injection (L0/L1/L2 byte-identical)
//!    + `SteerTurn` edge cases (slash, empty, idle `QueuedAfterActive`, one-time `AssetStore` token).

use hex_daemon::{
    auth::AppKey,
    transport::{Client, Reply, Request},
};
use hex_protocol::{
    AppSettingsPatch, ApprovalReceiptId, AttachmentKind, AttachmentPurpose, AttachmentToken,
    AutonomyTier, BackendId, ClientFrame, CommandRequest as C, CommandResponse as A,
    DiffAnnotationRef, DiffAnnotationSide, ErrorCode, FallbackSlot, FallbackSlotHealth,
    NeedsYouDetail, NeedsYouEntry, QueryRequest as Q, QueryResponse as R, SafeU64, ServerFrame,
    SessionId, SessionPermissionMode, SessionTarget, Sha256Hex, SteerCapability, SteerDisposition,
    ToolApprovalResolution, ToolPermissionProfile, TurnId, WorkspaceScope,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn wait_ms(ms: u64) {
    let (_tx, rx) = mpsc::channel::<()>();
    let _ = rx.recv_timeout(Duration::from_millis(ms));
}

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

fn private_dir(parent: &Path, name: &str) -> Test<PathBuf> {
    let path = parent.join(name);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

struct LiveDaemon {
    child: Child,
    socket: PathBuf,
    v2_root: PathBuf,
}

impl Drop for LiveDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl LiveDaemon {
    fn boot(home: &Path, backend_id: &BackendId, listener: &TcpListener) -> Test<Self> {
        let v2_root = home.join(".hexagon/v2");
        let run = v2_root.join("run");
        fs::create_dir_all(&v2_root)?;
        fs::set_permissions(&v2_root, fs::Permissions::from_mode(0o700))?;
        let providers = json!([{
            "id": backend_id,
            "model": "demo-chat",
            "api": "chat",
            "address": listener.local_addr()?,
            "composer": true
        }]);
        let mut child = Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&run)
            .arg("--loopback-v1")
            .env_clear()
            .env("HOME", home)
            .env("TMPDIR", std::env::temp_dir())
            .env("ANTHROPIC_API_KEY", "sk-ant-SHOULD-BE-SCRUBBED-12345")
            .env("OPENAI_API_KEY", "sk-proj-SHOULD-BE-SCRUBBED-67890")
            .stdin(Stdio::piped())
            .spawn()?;
        {
            let mut input = child.stdin.take().ok_or("missing stdin")?;
            input.write_all(&[42; 32])?;
            input.write_all(&serde_json::to_vec(&providers)?)?;
        }
        Ok(Self {
            child,
            socket: run.join("daemon.sock"),
            v2_root,
        })
    }

    fn connect(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match Client::connect(&self.socket, &AppKey::new([42; 32])) {
                Ok(client) => return Ok(client),
                Err(_) if Instant::now() < deadline => wait_ms(10),
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn shutdown(mut self) -> Test {
        let mut client = self.connect()?;
        let _ = client.request(&Request::Shutdown)?;
        let status = self.child.wait()?;
        assert!(status.success());
        Ok(())
    }
}

fn accept_http_json(listener: &TcpListener) -> Test<(TcpStream, Value)> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut stream = loop {
        match listener.accept() {
            Ok((io, _)) => break io,
            Err(_) if Instant::now() < deadline => wait_ms(5),
            Err(err) => return Err(err.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") && header.len() < 16384 {
        let mut b = [0_u8; 1];
        stream.read_exact(&mut b)?;
        header.push(b[0]);
    }
    let content_len = String::from_utf8(header)?
        .to_lowercase()
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .ok_or("missing content-length")?
        .trim()
        .parse::<usize>()?;
    let mut body = vec![0_u8; content_len];
    stream.read_exact(&mut body)?;
    let json_val: Value = serde_json::from_slice(&body)?;
    Ok((stream, json_val))
}

fn send_sse_tool_call(
    stream: &mut TcpStream,
    call_id: &str,
    name: &str,
    args: &Value,
    prompt_toks: u64,
) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"tool_calls\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":10}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
}

fn send_sse_text(stream: &mut TcpStream, text: &str, prompt_toks: u64) -> Test {
    let chunk = json!({
        "choices": [{
            "index": 0,
            "delta": { "content": text }
        }]
    });
    let payload = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n\
data: {chunk}\n\n\
data: {{\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n\
data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{prompt_toks},\"completion_tokens\":6}}}}\n\n\
data: [DONE]\n\n"
    );
    stream.write_all(payload.as_bytes())?;
    stream.flush()?;
    Ok(())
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

fn configure_live_bot(c: &mut Client, backend_id: &BackendId) -> Test<hex_protocol::BotId> {
    let ServerFrame::QueryResult {
        result: R::BotList { bots },
        ..
    } = c.ping(query_frame(Q::ListBots))?
    else {
        return Err("ListBots failed".into());
    };
    let bot = bots.into_iter().next().ok_or("no bots")?;
    let ServerFrame::CommandAck {
        result: A::FallbackChainSaved { .. },
        ..
    } = c.ping(cmd_frame(C::UpsertFallbackChain {
        chain_id: Some(bot.fallback_chain_id.clone()),
        name: "Live chain".into(),
        shared: true,
        slots: vec![FallbackSlot {
            backend_id: backend_id.clone(),
            model_id: "demo-chat".into(),
            effort: None,
            permission_profile: None,
            health: FallbackSlotHealth::Ready,
        }],
    }))?
    else {
        return Err("UpsertFallbackChain failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::BotSaved { bot },
        ..
    } = c.ping(cmd_frame(C::UpsertBot {
        bot_id: Some(bot.bot_id.clone()),
        display_name: bot.display_name,
        color_token: bot.color_token,
        soul_markdown: bot.soul.markdown,
        fallback_chain_id: bot.fallback_chain_id,
        tool_permissions: ToolPermissionProfile::StandardWorkspace,
        default_workspace_id: bot.default_workspace_id,
        capability_overrides: Some(bot.capability_overrides),
        look_around: Some(bot.look_around),
    }))?
    else {
        return Err("UpsertBot StandardWorkspace failed".into());
    };
    Ok(bot.bot_id)
}

fn raise_autonomy_and_mode(
    c: &mut Client,
    session_id: &SessionId,
    tier: AutonomyTier,
    mode: SessionPermissionMode,
) -> Test {
    let ServerFrame::QueryResult {
        result: R::AppSettings { settings },
        ..
    } = c.ping(query_frame(Q::GetAppSettings))?
    else {
        return Err("GetAppSettings failed".into());
    };
    let patch = AppSettingsPatch {
        default_autonomy_tier: Some(tier),
        ..Default::default()
    };
    let grant = if matches!(tier, AutonomyTier::L2 | AutonomyTier::L3) {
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
    let ServerFrame::CommandAck {
        result: A::AppSettingsUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::UpdateAppSettings {
        patch,
        host_approval_receipt_id: grant,
    }))?
    else {
        return Err("UpdateAppSettings failed".into());
    };

    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = c.ping(query_frame(Q::LoadSession {
        session_id: session_id.clone(),
        since_seq: None,
        limit: Some(0),
    }))?
    else {
        return Err("LoadSession failed".into());
    };
    let s = &snapshot.summary;
    let mode_grant = if matches!(
        mode,
        SessionPermissionMode::WorkspaceAuto | SessionPermissionMode::FullAutonomy
    ) {
        let kind = "SetSessionPermissionMode";
        Some(attest(
            c,
            kind,
            session_id.as_str(),
            s.updated_at_ms.get().to_string(),
            digest(&(session_id, &s.target, &s.workspace, s.permission_mode))?,
            digest(&(kind, session_id, mode))?,
        )?)
    } else {
        None
    };
    let ServerFrame::CommandAck {
        result: A::SessionPermissionModeUpdated { .. },
        ..
    } = c.ping(cmd_frame(C::SetSessionPermissionMode {
        session_id: session_id.clone(),
        mode,
        host_approval_receipt_id: mode_grant,
    }))?
    else {
        return Err("SetSessionPermissionMode failed".into());
    };
    Ok(())
}

fn wait_idle(c: &mut Client, session_id: &SessionId) -> Test {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = c.ping(query_frame(Q::LoadSession {
            session_id: session_id.clone(),
            since_seq: None,
            limit: Some(0),
        }))?
        else {
            return Err("LoadSession failed".into());
        };
        if !snapshot.summary.is_running {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for idle session".into());
        }
        wait_ms(15);
    }
}

fn send_msg(c: &mut Client, session_id: &SessionId, text: &str) -> Test<TurnId> {
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            mut dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session_id.clone(),
        text: text.into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage failed".into());
    };
    Ok(dispatched_turn_ids.remove(0))
}

fn tool_names(req_body: &Value) -> Vec<String> {
    req_body["tools"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn last_tool_result(req_body: &Value) -> String {
    req_body["messages"]
        .as_array()
        .and_then(|arr| {
            arr.iter()
                .rev()
                .find(|m| m["role"] == "tool")
                .and_then(|m| m["content"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

#[test]
fn tool_exposure_workspace_vs_unbound_and_honest_steer_capability() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;

    // 1. Honest SteerCapability projection from ListBackends.
    let ServerFrame::QueryResult {
        result: R::BackendList { backends },
        ..
    } = c.ping(query_frame(Q::ListBackends { kind_filter: None }))?
    else {
        return Err("ListBackends failed".into());
    };
    let live_b = backends
        .iter()
        .find(|b| b.backend_id == backend_id)
        .ok_or("live backend missing")?;
    assert_eq!(live_b.steer_capability, SteerCapability::ActiveToolBoundary);
    for other in backends.iter().filter(|b| b.backend_id != backend_id) {
        assert_eq!(other.steer_capability, SteerCapability::Unsupported);
    }

    // 2. Unbound session exposes 0 coding tools (only legacy ask_user/count/request_approval).
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session: unbound },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create unbound session failed".into());
    };
    send_msg(&mut c, &unbound.session_id, "hello unbound")?;
    let (mut io, body) = accept_http_json(&listener)?;
    let names = tool_names(&body);
    assert!(
        !names
            .iter()
            .any(|n| n == "read_file" || n == "apply_patch" || n == "run_shell")
    );
    send_sse_text(&mut io, "ok unbound", 12)?;
    wait_idle(&mut c, &unbound.session_id)?;

    // 3. Workspace-bound session exposes all 4 coding primitives + preserved ask_user/request_approval.
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("bind ws failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session: bound },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create bound session failed".into());
    };
    send_msg(&mut c, &bound.session_id, "hello workspace")?;
    let (mut io, body) = accept_http_json(&listener)?;
    let names = tool_names(&body);
    for expected in [
        "read_file",
        "grep_files",
        "apply_patch",
        "run_shell",
        "ask_user",
        "request_approval",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "missing tool {expected} in {names:?}"
        );
    }
    send_sse_text(&mut io, "ok workspace", 15)?;
    wait_idle(&mut c, &bound.session_id)?;

    daemon.shutdown()
}

#[test]
fn read_file_and_grep_files_security_hashline_caps_and_canary() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::create_dir_all(ws.join("src"))?;
    fs::create_dir_all(ws.join("target"))?;
    fs::write(ws.join("src/main.rs"), "fn alpha() {}\nfn beta() {}\n")?;
    let many_lines: String = (1..=450).map(|i| format!("line-{i:03}\n")).collect();
    fs::write(ws.join("src/long.txt"), many_lines)?;
    fs::write(
        ws.join("src/canary.txt"),
        "leaked fixture-only-canary here\n",
    )?;
    fs::write(ws.join(".env"), "DB_PASS=super_secret_env\n")?;
    fs::write(ws.join("target/noise.rs"), "fn alpha() {}\n")?;
    let outside = tmp.path().join("outside.txt");
    fs::write(&outside, "outside secret\n")?;
    symlink(&outside, ws.join("src/link.txt"))?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("bind ws failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create session failed".into());
    };

    send_msg(&mut c, &session.session_id, "probe workspace files")?;

    // Round 0: read_file with_hashline=true on src/main.rs
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "c1",
        "read_file",
        &json!({"rel_path": "src/main.rs", "with_hashline": true}),
        10,
    )?;

    // Round 1: verify hashline format, then probe symlink -> MUST be rejected!
    let (mut io, body1) = accept_http_json(&listener)?;
    let r1 = last_tool_result(&body1);
    let expected_line1 = hex_core::patch_engine::format_hashline(1, "fn alpha() {}");
    assert!(r1.contains(&expected_line1), "got: {r1}");
    send_sse_tool_call(
        &mut io,
        "c2",
        "read_file",
        &json!({"rel_path": "src/link.txt"}),
        20,
    )?;

    // Round 2: verify symlink rejected, then probe .env -> PrivacyShield MUST block!
    let (mut io, body2) = accept_http_json(&listener)?;
    let r2 = last_tool_result(&body2);
    assert!(!r2.contains("outside secret"), "symlink leaked: {r2}");
    send_sse_tool_call(&mut io, "c3", "read_file", &json!({"rel_path": ".env"}), 30)?;

    // Round 3: verify .env blocked, then read canary file -> active HTTP secret MUST be redacted!
    let (mut io, body3) = accept_http_json(&listener)?;
    let r3 = last_tool_result(&body3);
    assert!(!r3.contains("super_secret_env"), ".env leaked: {r3}");
    send_sse_tool_call(
        &mut io,
        "c4",
        "read_file",
        &json!({"rel_path": "src/canary.txt"}),
        40,
    )?;

    // Round 4: verify canary blocked, then grep_files skipping target/ & symlinks & .env
    let (mut io, body4) = accept_http_json(&listener)?;
    let r4 = last_tool_result(&body4);
    assert!(!r4.contains("fixture-only-canary"), "canary leaked: {r4}");
    send_sse_tool_call(
        &mut io,
        "c5",
        "grep_files",
        &json!({"query": "alpha", "glob": "*.rs"}),
        50,
    )?;

    // Round 5: verify grep found src/main.rs and skipped target/noise.rs, then test 400L cap on long.txt!
    let (mut io, body5) = accept_http_json(&listener)?;
    let r5 = last_tool_result(&body5);
    assert!(r5.contains("src/main.rs:1:"), "missing match: {r5}");
    assert!(
        !r5.contains("target/noise.rs"),
        "noise dir not skipped: {r5}"
    );
    send_sse_tool_call(
        &mut io,
        "c5b",
        "read_file",
        &json!({"rel_path": "src/long.txt", "start_line": 1, "line_count": 400}),
        55,
    )?;

    // Round 5b: verify <= 400 lines cap + [truncated], then test corrupt .hexignore fail-closed!
    let (mut io, body5b) = accept_http_json(&listener)?;
    let r5b = last_tool_result(&body5b);
    assert!(r5b.contains("line-400") && !r5b.contains("line-401") && r5b.contains("[truncated]"));
    fs::write(ws.join(".hexignore"), "bad\0corrupt")?;
    send_sse_tool_call(
        &mut io,
        "c6",
        "read_file",
        &json!({"rel_path": "src/main.rs"}),
        60,
    )?;

    // Round 6: verify corrupt .hexignore fails closed and finish turn!
    let (mut io, body6) = accept_http_json(&listener)?;
    let r6 = last_tool_result(&body6);
    assert!(
        !r6.contains("fn alpha"),
        "corrupt .hexignore did not fail closed: {r6}"
    );
    send_sse_text(&mut io, "all probes verified", 70)?;
    wait_idle(&mut c, &session.session_id)?;

    daemon.shutdown()
}

#[test]
fn apply_patch_autonomy_levels_l1_deny_approve_and_shadow_revert_hunk() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::write(ws.join("note.txt"), "line1\nline2\nline3\nline4\nline5\n")?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("bind ws failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create session failed".into());
    };

    // 1. L0 (ReadOnlyPlan): apply_patch denied immediately without touching disk.
    raise_autonomy_and_mode(
        &mut c,
        &session.session_id,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    send_msg(&mut c, &session.session_id, "try edit at L0")?;
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "p0",
        "apply_patch",
        &json!({
            "rel_path": "note.txt",
            "hunks": [{"old_lines": ["line2"], "new_lines": ["LINE2_L0"]}]
        }),
        10,
    )?;
    let (mut io, body) = accept_http_json(&listener)?;
    assert!(last_tool_result(&body).contains("Denied by read-only"));
    assert_eq!(
        fs::read_to_string(ws.join("note.txt"))?,
        "line1\nline2\nline3\nline4\nline5\n"
    );
    send_sse_text(&mut io, "denied at L0", 15)?;
    wait_idle(&mut c, &session.session_id)?;

    // 2. L1 (ControlledApproval): human DENY returns "User denied tool execution" with 0 lost context!
    raise_autonomy_and_mode(
        &mut c,
        &session.session_id,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    send_msg(&mut c, &session.session_id, "edit at L1 deny")?;
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "p1",
        "apply_patch",
        &json!({
            "rel_path": "note.txt",
            "hunks": [{"old_lines": ["line2"], "new_lines": ["LINE2_DENIED"]}]
        }),
        20,
    )?;
    drop(io); // HTTP socket closed BEFORE human resolves approval!
    let approval_id = wait_for_tool_approval(&mut c, &session.session_id)?;
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id,
        resolution: ToolApprovalResolution::Rejected,
        note: None,
        host_approval_receipt_id: None,
    }))?
    else {
        return Err("ResolveToolApproval reject failed".into());
    };
    let (mut io, body) = accept_http_json(&listener)?;
    assert_eq!(last_tool_result(&body), "User denied tool execution");
    assert_eq!(
        fs::read_to_string(ws.join("note.txt"))?,
        "line1\nline2\nline3\nline4\nline5\n"
    );
    send_sse_text(&mut io, "understood denial", 25)?;
    wait_idle(&mut c, &session.session_id)?;

    // 2b. L1 cancel preemption: CancelTurn aborts pending approval wait immediately without modifying disk!
    let cancel_turn_id = send_msg(&mut c, &session.session_id, "edit at L1 then cancel")?;
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "p1c",
        "apply_patch",
        &json!({
            "rel_path": "note.txt",
            "hunks": [{"old_lines": ["line2"], "new_lines": ["LINE2_CANCELLED"]}]
        }),
        26,
    )?;
    drop(io);
    let _pending_id = wait_for_tool_approval(&mut c, &session.session_id)?;
    let ServerFrame::CommandAck {
        result: A::TurnCancelAck { .. },
        ..
    } = c.ping(cmd_frame(C::CancelTurn {
        session_id: session.session_id.clone(),
        turn_id: cancel_turn_id,
    }))?
    else {
        return Err("CancelTurn during L1 approval failed".into());
    };
    wait_idle(&mut c, &session.session_id)?;
    assert_eq!(
        fs::read_to_string(ws.join("note.txt"))?,
        "line1\nline2\nline3\nline4\nline5\n"
    );

    // 3. L2 (WorkspaceAuto): auto-allowed apply_patch + AmbiguousMatch fail-closed + Shadow Checkpoint + RevertTurnHunk!
    raise_autonomy_and_mode(
        &mut c,
        &session.session_id,
        AutonomyTier::L2,
        SessionPermissionMode::WorkspaceAuto,
    )?;
    fs::write(ws.join("dup.txt"), "dup\nmid\ndup\n")?;
    let patch_turn_id = send_msg(&mut c, &session.session_id, "apply fuzzy patch at L2")?;
    let (mut io, _) = accept_http_json(&listener)?;
    // First try an ambiguous hunk on dup.txt -> MUST fail-closed with AmbiguousMatch!
    send_sse_tool_call(
        &mut io,
        "p2_amb",
        "apply_patch",
        &json!({
            "rel_path": "dup.txt",
            "hunks": [{"old_lines": ["dup"], "new_lines": ["CHANGED"]}]
        }),
        28,
    )?;
    let (mut io, amb_body) = accept_http_json(&listener)?;
    assert!(last_tool_result(&amb_body).contains("AmbiguousMatch"));
    assert_eq!(fs::read_to_string(ws.join("dup.txt"))?, "dup\nmid\ndup\n");
    // Now apply fuzzy whitespace-trimmed patch to note.txt!
    send_sse_tool_call(
        &mut io,
        "p2",
        "apply_patch",
        &json!({
            "rel_path": "note.txt",
            "hunks": [{"old_lines": ["  line2  "], "new_lines": ["LINE2_PATCHED"]}]
        }),
        30,
    )?;
    let (mut io, body) = accept_http_json(&listener)?;
    assert!(last_tool_result(&body).contains("Applied 1 hunk"));
    assert_eq!(
        fs::read_to_string(ws.join("note.txt"))?,
        "line1\nLINE2_PATCHED\nline3\nline4\nline5\n"
    );
    send_sse_text(&mut io, "patched cleanly", 35)?;
    wait_idle(&mut c, &session.session_id)?;

    // Verify GetTurnDiff returns current_sha256 & RevertTurnHunk restores note.txt!
    let ServerFrame::QueryResult {
        result: R::TurnDiff { diff },
        ..
    } = c.ping(query_frame(Q::GetTurnDiff {
        session_id: session.session_id.clone(),
        turn_id: Some(patch_turn_id.clone()),
    }))?
    else {
        return Err("GetTurnDiff failed".into());
    };
    assert!(diff.checkpoint_available);
    let file_entry = diff
        .files
        .iter()
        .find(|f| f.relative_path == "note.txt")
        .ok_or("note.txt missing from diff")?;
    let expected_sha = file_entry
        .current_sha256
        .clone()
        .ok_or("current_sha256 missing")?;
    let ServerFrame::CommandAck {
        result: A::TurnHunkReverted { .. },
        ..
    } = c.ping(cmd_frame(C::RevertTurnHunk {
        session_id: session.session_id.clone(),
        turn_id: patch_turn_id,
        rel_path: "note.txt".into(),
        hunk_index: 0,
        expected_sha256: expected_sha,
    }))?
    else {
        return Err("RevertTurnHunk failed".into());
    };
    assert_eq!(
        fs::read_to_string(ws.join("note.txt"))?,
        "line1\nline2\nline3\nline4\nline5\n"
    );

    daemon.shutdown()
}

#[test]
fn run_shell_destructive_escalation_env_scrub_timeout_and_spool_canary() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("bind ws failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create session failed".into());
    };

    // Raise to L3 (FullAutonomy): non-destructive shell auto-runs, destructive STILL requires approval!
    raise_autonomy_and_mode(
        &mut c,
        &session.session_id,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;

    send_msg(&mut c, &session.session_id, "test shell safety")?;

    // Round 0: verify env scrubbing (ANTHROPIC_API_KEY & OPENAI_API_KEY absent) and workspace cwd.
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "s1",
        "run_shell",
        &json!({"command": "env; pwd"}),
        10,
    )?;

    // Round 1: verify scrubbed env, then emit > 8 KiB output containing active HTTP self.secret canary!
    // Construct the canary string inside the shell so the SSE response itself does not trip echo_guard.
    let (mut io, body1) = accept_http_json(&listener)?;
    let out1 = last_tool_result(&body1);
    assert!(
        out1.contains("LC_ALL=C"),
        "expected minimal scrubbed env: {out1}"
    );
    assert!(
        !out1.contains("SHOULD-BE-SCRUBBED"),
        "env secret leaked: {out1}"
    );
    assert!(
        !out1.contains("ANTHROPIC_API_KEY"),
        "ANTHROPIC_API_KEY not scrubbed: {out1}"
    );
    assert!(
        !out1.contains("OPENAI_API_KEY"),
        "OPENAI_API_KEY not scrubbed: {out1}"
    );
    send_sse_tool_call(
        &mut io,
        "s2",
        "run_shell",
        &json!({
            "command": "a=fixture; b=only; c=canary; i=0; while [ $i -lt 300 ]; do echo \"line $i payload ${a}-${b}-${c} padding_0123456789\"; i=$((i+1)); done"
        }),
        20,
    )?;

    // Round 2: verify spool summary <= 4 KiB & ZERO canary bytes on disk in <v2_root>/spool!
    let (mut io, body2) = accept_http_json(&listener)?;
    let out2 = last_tool_result(&body2);
    assert!(
        !out2.contains("fixture-only-canary"),
        "canary leaked to model: {out2}"
    );
    assert!(
        out2.len() <= 4_200,
        "spooled summary exceeded 4 KiB: {}",
        out2.len()
    );
    let spool_dir = daemon.v2_root.join("spool");
    assert!(spool_dir.is_dir(), "spool dir missing");
    let mut spool_files = 0usize;
    for entry in fs::read_dir(&spool_dir)? {
        let p = entry?.path();
        if p.is_file() {
            spool_files += 1;
            let bytes = fs::read(&p)?;
            assert!(
                !bytes
                    .windows(b"fixture-only-canary".len())
                    .any(|w| w == b"fixture-only-canary"),
                "SECURITY REGRESSION: active HTTP canary hit disk in spool file {:?}",
                p
            );
        }
    }
    assert!(
        spool_files >= 1,
        "expected >8 KiB shell output to create a spool file"
    );

    // Round 2 -> test timeout PGID cleanup (200ms timeout on sleep 30).
    send_sse_tool_call(
        &mut io,
        "s3",
        "run_shell",
        &json!({"command":format!("echo '{}'; sleep 30",ws.canonicalize()?.display()), "timeout_ms": 200}),
        30,
    )?;

    // Round 3: verify [timed_out], then test destructive escalation (rm -rf .) at L3 -> MUST require human approval!
    let (mut io, body3) = accept_http_json(&listener)?;
    assert!(last_tool_result(&body3).contains("[timed_out]"));
    send_sse_tool_call(
        &mut io,
        "s4",
        "run_shell",
        &json!({"command": "rm -rf ./nonexistent_dir"}),
        40,
    )?;
    drop(io);
    let approval_id = wait_for_tool_approval(&mut c, &session.session_id)?;
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id,
        resolution: ToolApprovalResolution::Rejected,
        note: None,
        host_approval_receipt_id: None,
    }))?
    else {
        return Err("reject destructive shell failed".into());
    };
    let (mut io, body4) = accept_http_json(&listener)?;
    assert_eq!(last_tool_result(&body4), "User denied tool execution");
    let db = rusqlite::Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    let body:String=db.query_row("SELECT body FROM wire_log WHERE json_extract(body,'$.delta.receipt.call_id')='s3' AND body LIKE '%timed out%'",[],|row|row.get(0))?;
    let value: Value = serde_json::from_str(&body)?;
    let receipt = &value["delta"]["receipt"];
    assert_eq!(
        receipt["payload"]["command"],
        "echo '<workspace>'; sleep 30"
    );
    assert_eq!(receipt["affected_target"], receipt["payload"]["command"]);
    assert!(!body.contains(ws.canonicalize()?.to_str().ok_or("workspace")?));
    send_sse_text(&mut io, "shell checks done", 50)?;
    wait_idle(&mut c, &session.session_id)?;

    daemon.shutdown()
}

#[test]
fn steer_turn_tool_boundary_and_diff_annotations_preserve_l0_l1_l2_prefix() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::write(ws.join("app.rs"), "pub fn v() -> i32 { 1 }\n")?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("bind ws failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create session failed".into());
    };

    // 1. L0/L1/L2 prefix invariance test for SendMessage.diff_annotations:
    //    Capture baseline turn 1 (no annotations) vs turn 2 (with diff_annotations).
    send_msg(&mut c, &session.session_id, "review app")?;
    let (mut io, base_req) = accept_http_json(&listener)?;
    send_sse_text(&mut io, "base reply", 10)?;
    wait_idle(&mut c, &session.session_id)?;

    // Reject invalid diff_annotation path traversal.
    let bad = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session.session_id.clone(),
        text: "bad ann".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![DiffAnnotationRef {
            rel_path: "../etc/passwd".into(),
            hunk_id: None,
            side: DiffAnnotationSide::New,
            start_line: 1,
            end_line: 1,
            comment: "bad".into(),
        }],
    }))?;
    assert!(matches!(bad, ServerFrame::Error { .. }));

    // Valid diff_annotations injected ONLY in L3 tail; L0/L1 system message stays byte-identical!
    let ServerFrame::CommandAck {
        result: A::MessageAccepted {
            dispatched_turn_ids,
            ..
        },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session.session_id.clone(),
        text: "review with comments".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![],
        reply_target: None,
        diff_annotations: vec![DiffAnnotationRef {
            rel_path: "app.rs".into(),
            hunk_id: Some("h0".into()),
            side: DiffAnnotationSide::New,
            start_line: 1,
            end_line: 1,
            comment: "Avoid hardcoding /Users/alice/secret in return value".into(),
        }],
    }))?
    else {
        return Err("SendMessage with diff_annotations failed".into());
    };
    let active_turn = dispatched_turn_ids[0].clone();
    let (mut io, ann_req) = accept_http_json(&listener)?;
    // L0/L1 system prompt (messages[0]) MUST be 100% byte-identical!
    assert_eq!(base_req["messages"][0], ann_req["messages"][0]);
    let last_user = ann_req["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_str())
        .unwrap_or("");
    assert!(last_user.contains("<diff_review_annotations>"));
    assert!(last_user.contains("app.rs"));
    assert!(!last_user.contains("/Users/alice/"));

    // 2. SteerTurn edge cases & tool-boundary injection:
    //    Pause on L1 apply_patch approval, test slash rejection, then enqueue live SteerTurn!
    send_sse_tool_call(
        &mut io,
        "st1",
        "apply_patch",
        &json!({
            "rel_path": "app.rs",
            "hunks": [{"old_lines": ["pub fn v() -> i32 { 1 }"], "new_lines": ["pub fn v() -> i32 { 2 }"]}]
        }),
        20,
    )?;
    drop(io);
    let approval_id = wait_for_tool_approval(&mut c, &session.session_id)?;

    // Slash command rejected fail-closed!
    let slash_err = c.ping(cmd_frame(C::SteerTurn {
        session_id: session.session_id.clone(),
        turn_id: active_turn.clone(),
        text: "/compact".into(),
        attachment_tokens: vec![],
    }))?;
    assert!(matches!(
        slash_err,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::ValidationFailed
    ));

    let secret = c.ping(cmd_frame(C::SteerTurn {
        session_id: session.session_id.clone(),
        turn_id: active_turn.clone(),
        text: "Bearer sk-123456789012345678901234567890123".into(),
        attachment_tokens: vec![],
    }))?;
    assert!(
        matches!(secret, ServerFrame::Error {error,..} if error.code == ErrorCode::SecretRedactionBlocked)
    );
    // Real live SteerTurn enqueues cleanly while awaiting tool approval!
    let ServerFrame::CommandAck {
        result:
            A::TurnSteered {
                disposition,
                steer_seq,
                ..
            },
        ..
    } = c.ping(cmd_frame(C::SteerTurn {
        session_id: session.session_id.clone(),
        turn_id: active_turn.clone(),
        text: "Also verify return type is i32".into(),
        attachment_tokens: vec![],
    }))?
    else {
        return Err("SteerTurn failed".into());
    };
    assert_eq!(disposition, SteerDisposition::Unknown);
    assert_eq!(steer_seq, Some(1.into()));

    // Approve tool -> round 2 HTTP request MUST receive <steering_instruction> & keep messages[0] identical!
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id,
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: None,
    }))?
    else {
        return Err("ResolveToolApproval approve failed".into());
    };
    let (mut io, steered_req) = accept_http_json(&listener)?;
    assert_eq!(base_req["messages"][0], steered_req["messages"][0]);
    let wire_str = steered_req["messages"].to_string();
    assert!(
        wire_str.contains("<steering_instruction>")
            && wire_str.contains("verify return type is i32"),
        "missing steering instruction in round 2: {wire_str}"
    );
    for completed in [false, true] {
        if completed {
            send_sse_text(&mut io, "steered completion", 30)?;
            wait_idle(&mut c, &session.session_id)?;
        }
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = c.ping(query_frame(Q::LoadSession {
            session_id: session.session_id.clone(),
            since_seq: None,
            limit: None,
        }))?
        else {
            return Err("snapshot".into());
        };
        let delivered = snapshot.entries.iter().filter(|e| matches!(
            &e.kind, hex_protocol::TimelineEntryKind::UserMessage { steered_turn_id:Some(id),text,.. }
                if id==&active_turn && text=="Also verify return type is i32"
        )).count();
        assert_eq!(delivered, usize::from(completed));
    }

    // 3. SteerTurn on completed/idle turn returns QueuedAfterActive!
    let ServerFrame::CommandAck {
        result: A::TurnSteered { disposition, .. },
        ..
    } = c.ping(cmd_frame(C::SteerTurn {
        session_id: session.session_id.clone(),
        turn_id: active_turn,
        text: "follow up after finish".into(),
        attachment_tokens: vec![],
    }))?
    else {
        return Err("idle SteerTurn failed".into());
    };
    assert_eq!(disposition, SteerDisposition::QueuedAfterActive);

    daemon.shutdown()
}

fn wait_for_tool_approval(
    c: &mut Client,
    session_id: &SessionId,
) -> Test<hex_protocol::ToolApprovalId> {
    wait_for_tool_approval_entry(c, session_id).map(|(id, _)| id)
}

fn wait_for_tool_approval_entry(
    c: &mut Client,
    session_id: &SessionId,
) -> Test<(hex_protocol::ToolApprovalId, NeedsYouEntry)> {
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let ServerFrame::QueryResult {
            result: R::NeedsYouList { entries },
            ..
        } = c.ping(query_frame(Q::ListNeedsYou {
            workspace_scope_id: None,
            include_resolved: false,
        }))?
        else {
            return Err("ListNeedsYou failed".into());
        };
        for item in entries {
            if let NeedsYouDetail::ToolApproval {
                session_id: sid,
                approval_id,
                ..
            } = &item.detail
                && sid == session_id
            {
                return Ok((approval_id.clone(), item));
            }
        }
        if Instant::now() >= deadline {
            return Err("timed out waiting for ToolApproval in NeedsYou".into());
        }
        wait_ms(20);
    }
}

fn stage_media_token(
    c: &mut Client,
    session_id: &SessionId,
    asset_kind: AttachmentKind,
    display_name: &str,
    mime_type: &str,
    raw_bytes: &[u8],
    data_base64: &str,
) -> Test<AttachmentToken> {
    let Reply::MediaStarted { upload_id } = c.request(&Request::BeginMedia {
        purpose: AttachmentPurpose::ComposerAttachment,
        session_id: Some(session_id.clone()),
        asset_kind,
        display_name: display_name.into(),
        mime_type: mime_type.into(),
        byte_len: SafeU64::new(raw_bytes.len() as u64)?,
        sha256: Sha256Hex::new(hex_core::sha256(raw_bytes).to_hex()),
    })?
    else {
        return Err("BeginMedia failed".into());
    };
    let Reply::MediaProgress { .. } = c.request(&Request::AppendMedia {
        upload_id,
        offset: SafeU64::ZERO,
        data_base64: data_base64.into(),
    })?
    else {
        return Err("AppendMedia failed".into());
    };
    let Reply::MediaStaged {
        attachment_token, ..
    } = c.request(&Request::FinishMedia { upload_id })?
    else {
        return Err("FinishMedia failed".into());
    };
    Ok(attachment_token)
}

#[test]
fn live_tool_approval_enforces_host_attestation_and_preserves_waiter_on_denied() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::write(ws.join("target.txt"), "before\n")?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("bind ws failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create session failed".into());
    };

    // 1. Destructive run_shell at L3 requires host approval receipt for BOTH ApprovedOnce & ApprovedSession.
    raise_autonomy_and_mode(
        &mut c,
        &session.session_id,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    send_msg(&mut c, &session.session_id, "run destructive shell")?;
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "dest1",
        "run_shell",
        &json!({"command": "rm -rf ./missing_subdir_ok"}),
        10,
    )?;
    drop(io);

    let (approval_id, entry) = wait_for_tool_approval_entry(&mut c, &session.session_id)?;
    assert!(entry.requires_host_approval_receipt);
    assert!(matches!(
        entry.detail,
        NeedsYouDetail::ToolApproval {
            requires_host_approval_receipt: true,
            ..
        }
    ));

    // Missing receipt on ApprovedOnce MUST fail with Denied AND leave waiter intact!
    let err_once = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id: approval_id.clone(),
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: None,
    }))?;
    assert!(
        matches!(err_once, ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized)
    );

    // Missing receipt on ApprovedSession MUST fail with Denied AND leave waiter intact!
    let err_sess = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id: approval_id.clone(),
        resolution: ToolApprovalResolution::ApprovedSession,
        note: None,
        host_approval_receipt_id: None,
    }))?;
    assert!(
        matches!(err_sess, ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized)
    );

    // Forged receipt MUST fail with Denied AND leave waiter intact!
    let err_forged = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id: approval_id.clone(),
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: Some(fresh_id().into()),
    }))?;
    assert!(
        matches!(err_forged, ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized)
    );

    // Verify waiting live turn is STILL pending & unharmed.
    let (still_id, still_entry) = wait_for_tool_approval_entry(&mut c, &session.session_id)?;
    assert_eq!(still_id, approval_id);

    // Issue genuine AttestHumanApproval receipt and resolve -> live Turn resumes cleanly!
    let kind = "ResolveToolApproval";
    let receipt = attest(
        &mut c,
        kind,
        approval_id.as_str(),
        still_entry.rev.get().to_string(),
        digest(&still_entry)?,
        digest(&(
            kind,
            &session.session_id,
            &approval_id,
            ToolApprovalResolution::ApprovedOnce,
            None::<&String>,
        ))?,
    )?;
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id,
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: Some(receipt),
    }))?
    else {
        return Err("attested ResolveToolApproval failed".into());
    };
    let (mut io, body) = accept_http_json(&listener)?;
    assert!(last_tool_result(&body).contains("[exit_code: 0]"));
    send_sse_text(&mut io, "destructive shell attested and executed", 20)?;
    wait_idle(&mut c, &session.session_id)?;

    // 2. L1 apply_patch ApprovedSession without host receipt -> Denied + waiter preserved -> attested succeeds!
    raise_autonomy_and_mode(
        &mut c,
        &session.session_id,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    send_msg(&mut c, &session.session_id, "patch with session approval")?;
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "patch_sess",
        "apply_patch",
        &json!({
            "rel_path": "target.txt",
            "hunks": [{"old_lines": ["before"], "new_lines": ["after"]}]
        }),
        25,
    )?;
    drop(io);

    let (patch_aid, patch_entry) = wait_for_tool_approval_entry(&mut c, &session.session_id)?;
    let err_no_receipt = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id: patch_aid.clone(),
        resolution: ToolApprovalResolution::ApprovedSession,
        note: None,
        host_approval_receipt_id: None,
    }))?;
    assert!(
        matches!(err_no_receipt, ServerFrame::Error { error, .. } if error.code == ErrorCode::Unauthorized)
    );
    let patch_receipt = attest(
        &mut c,
        kind,
        patch_aid.as_str(),
        patch_entry.rev.get().to_string(),
        digest(&patch_entry)?,
        digest(&(
            kind,
            &session.session_id,
            &patch_aid,
            ToolApprovalResolution::ApprovedSession,
            None::<&String>,
        ))?,
    )?;
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: session.session_id.clone(),
        approval_id: patch_aid,
        resolution: ToolApprovalResolution::ApprovedSession,
        note: None,
        host_approval_receipt_id: Some(patch_receipt),
    }))?
    else {
        return Err("attested ApprovedSession apply_patch failed".into());
    };
    let (mut io, body2) = accept_http_json(&listener)?;
    assert!(last_tool_result(&body2).contains("Applied 1 hunk"));
    assert_eq!(fs::read_to_string(ws.join("target.txt"))?, "after\n");
    send_sse_text(&mut io, "patch applied", 30)?;
    wait_idle(&mut c, &session.session_id)?;

    daemon.shutdown()
}

#[test]
fn steer_turn_non_destructive_attachments_and_image_fail_closed() -> Test {
    const DOC_BYTES: &[u8] = b"preserved steer doc";
    const DOC_B64: &str = "cHJlc2VydmVkIHN0ZWVyIGRvYw==";
    const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    const PNG_BYTES: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 252, 207, 192, 80,
        15, 0, 4, 133, 1, 128, 132, 169, 140, 33, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::write(ws.join("f.txt"), "hello\n")?;

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend_id = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend_id, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend_id)?;

    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("bind ws failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("create session failed".into());
    };

    let doc_token = stage_media_token(
        &mut c,
        &session.session_id,
        AttachmentKind::Document,
        "notes.txt",
        "text/plain",
        DOC_BYTES,
        DOC_B64,
    )?;
    let img_token = stage_media_token(
        &mut c,
        &session.session_id,
        AttachmentKind::Image,
        "pixel.png",
        "image/png",
        PNG_BYTES,
        PNG_B64,
    )?;

    // 1. QueueAfterActive on idle turn MUST NOT burn attachment_tokens!
    let ServerFrame::CommandAck {
        result: A::TurnSteered { disposition, .. },
        ..
    } = c.ping(cmd_frame(C::SteerTurn {
        session_id: session.session_id.clone(),
        turn_id: TurnId::new(fresh_id()),
        text: "queued steer with doc".into(),
        attachment_tokens: vec![doc_token.clone()],
    }))?
    else {
        return Err("idle SteerTurn with doc failed".into());
    };
    assert_eq!(disposition, SteerDisposition::QueuedAfterActive);

    // 2. Start a live turn paused on L1 apply_patch approval.
    let active_turn = send_msg(&mut c, &session.session_id, "pause for steer tests")?;
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "pause1",
        "apply_patch",
        &json!({
            "rel_path": "f.txt",
            "hunks": [{"old_lines": ["hello"], "new_lines": ["world"]}]
        }),
        10,
    )?;
    drop(io);
    let approval_id = wait_for_tool_approval(&mut c, &session.session_id)?;

    // 3. Image attachment on SteerTurn MUST fail closed with Unsupported and NOT enqueue!
    let img_err = c.ping(cmd_frame(C::SteerTurn {
        session_id: session.session_id.clone(),
        turn_id: active_turn.clone(),
        text: "steer with image".into(),
        attachment_tokens: vec![img_token],
    }))?;
    assert!(
        matches!(img_err, ServerFrame::Error { ref error, .. } if error.code == ErrorCode::Unsupported),
        "expected Unsupported for image SteerTurn, got: {img_err:?}"
    );

    // 4. Fill SteerMailbox to capacity 8; the 9th SteerTurn with doc_token MUST fail with
    //    QuotaExhausted WITHOUT burning doc_token!
    for i in 0..8 {
        let ServerFrame::CommandAck {
            result: A::TurnSteered { disposition, .. },
            ..
        } = c.ping(cmd_frame(C::SteerTurn {
            session_id: session.session_id.clone(),
            turn_id: active_turn.clone(),
            text: format!("fill {i}"),
            attachment_tokens: vec![],
        }))?
        else {
            return Err("fill SteerTurn failed".into());
        };
        assert_eq!(disposition, SteerDisposition::Unknown);
    }
    let full_err = c.ping(cmd_frame(C::SteerTurn {
        session_id: session.session_id.clone(),
        turn_id: active_turn.clone(),
        text: "overflow steer with doc".into(),
        attachment_tokens: vec![doc_token.clone()],
    }))?;
    assert!(
        matches!(full_err, ServerFrame::Error { ref error, .. } if error.code == ErrorCode::QuotaExhausted),
        "expected QuotaExhausted on 9th steer, got: {full_err:?}"
    );

    // Cancel paused turn cleanly (draining the 8 queued steers and unblocking approval wait).
    let ServerFrame::CommandAck {
        result: A::TurnCancelAck { .. },
        ..
    } = c.ping(cmd_frame(C::CancelTurn {
        session_id: session.session_id.clone(),
        turn_id: active_turn,
    }))?
    else {
        return Err("CancelTurn failed".into());
    };
    let _ = approval_id;
    wait_idle(&mut c, &session.session_id)?;

    // 5. Prove doc_token survived BOTH QueueAfterActive and QuotaExhausted unburned!
    let ServerFrame::CommandAck {
        result: A::MessageAccepted { .. },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: session.session_id.clone(),
        text: "use surviving doc token".into(),
        attachments: vec![],
        mentions: vec![],
        override_backend_id: None,
        override_model_id: None,
        reply_to: None,
        attachment_tokens: vec![doc_token],
        reply_target: None,
        diff_annotations: vec![],
    }))?
    else {
        return Err("SendMessage with surviving doc_token failed — token was burned!".into());
    };
    let (mut io, body) = accept_http_json(&listener)?;
    assert!(body["messages"].to_string().contains("preserved steer doc"));
    send_sse_text(&mut io, "received doc", 30)?;
    wait_idle(&mut c, &session.session_id)?;

    daemon.shutdown()
}

fn process_fixture(
    home: &Path,
    ws: &Path,
) -> Test<(
    LiveDaemon,
    Client,
    TcpListener,
    SessionId,
    hex_protocol::WorkspaceScopeId,
)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(home, &backend, &listener)?;
    let mut c = daemon
        .connect()
        .map_err(|e| format!("proc fixture connect: {e}"))?;
    let bot_id = configure_live_bot(&mut c, &backend)?;
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("workspace".into());
    };
    let sc = scope.scope_id().ok_or("scope")?.clone();
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("session".into());
    };
    let sid = session.session_id;

    Ok((daemon, c, listener, sid, sc))
}

fn durable_receipts(
    daemon: &LiveDaemon,
    sid: &SessionId,
    turn: &TurnId,
    call: &str,
) -> Test<Vec<hex_protocol::ToolReceiptSummary>> {
    let db = rusqlite::Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    let mut stmt = db.prepare(
        "SELECT json_extract(body,'$.receipt') FROM wire_records WHERE kind='ToolReceipt'
         AND json_extract(body,'$.session_id')=? AND json_extract(body,'$.turn_id')=?
         AND json_extract(body,'$.receipt.call_id')=?",
    )?;
    let mut receipts = vec![];
    for row in stmt.query_map([sid.as_str(), turn.as_str(), call], |r| {
        r.get::<_, String>(0)
    })? {
        receipts.push(serde_json::from_str(&row?)?);
    }
    Ok(receipts)
}

#[test]
fn sec2_proc_start_stays_a_writer_until_the_group_quiesces() -> Test {
    use std::os::unix::fs::MetadataExt;
    for (manual, cancel) in [(true, false), (true, true), (false, false), (false, true)] {
        let tmp = TempDir::new()?;
        let home = private_dir(tmp.path(), "home")?;
        let ws = private_dir(tmp.path(), "ws")?;
        fs::create_dir(ws.join("target"))?;
        fs::write(ws.join("Makefile"), "test:\n\t@sh worker.sh\n")?;
        fs::write(
            ws.join("worker.sh"),
            "exec 1>&- 2>&-\n: >target/ready\nwhile [ ! -e target/go ]; do sleep 0.02; done\nmkdir reports && printf artifact >reports/artifact.log\n: >target/done\n",
        )?;
        fs::write(ws.join("note.txt"), "original\n")?;
        let human = ws.join("pause.txt");
        fs::write(&human, "review")?;
        let (daemon, mut c, listener, sid, sc) = process_fixture(&home, &ws)?;
        let (tier, mode) = if manual {
            (AutonomyTier::L1, SessionPermissionMode::ControlledApproval)
        } else {
            (AutonomyTier::L3, SessionPermissionMode::FullAutonomy)
        };
        raise_autonomy_and_mode(&mut c, &sid, tier, mode)?;
        let turn = send_msg(&mut c, &sid, "start then patch")?;
        let (mut io, init) = accept_http_json(&listener)?;
        assert!(tool_names(&init).contains(&"proc_start".to_owned()));
        send_sse_tool_call(
            &mut io,
            "pstart",
            "proc_start",
            &json!({"command":"make test"}),
            20,
        )?;
        drop(io);
        let write = |expected: &[u8], new: &str| {
            cmd_frame(C::WriteWorkspaceFile {
                session_id: sid.clone(),
                scope_id: sc.clone(),
                rel_path: "pause.txt".into(),
                content_utf8: new.into(),
                expected_sha256: Some(hex_core::sha256(expected).to_hex().into()),
            })
        };
        if manual {
            let (id, entry) = wait_for_tool_approval_entry(&mut c, &sid)?;
            let NeedsYouDetail::ToolApproval {
                target, tool_name, ..
            } = &entry.detail
            else {
                return Err("ticket".into());
            };
            assert_eq!(tool_name, "proc_start");
            assert_eq!(
                serde_json::from_str::<Value>(target)?,
                json!({"command":"make test","ready_pattern":null,"port_hint":null,"cwd_rel":null})
            );
            assert!(matches!(
                c.ping(write(b"review", "human"))?,
                ServerFrame::CommandAck { .. }
            ));
            // A process cannot start around the other side of an admitted review.
            assert!(matches!(c.ping(cmd_frame(C::StartManagedProcess{
                session_id:sid.clone(),workspace_scope_id:sc.clone(),command:"echo blocked".into(),
                cwd_rel:None,ready_pattern:None,port_hint:None,
            }))?,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict));
            let decision = ToolApprovalResolution::ApprovedOnce;
            let kind = "ResolveToolApproval";
            let receipt = attest(
                &mut c,
                kind,
                id.as_str(),
                entry.rev.get().to_string(),
                digest(&entry)?,
                digest(&(kind, &sid, &id, decision, None::<&String>))?,
            )?;
            assert!(matches!(
                c.ping(cmd_frame(C::ResolveToolApproval {
                    session_id: sid.clone(),
                    approval_id: id,
                    resolution: decision,
                    note: None,
                    host_approval_receipt_id: Some(receipt)
                }))?,
                ServerFrame::CommandAck { .. }
            ));
        }
        let preserved = if manual { "human" } else { "review" };
        let inode = human.metadata()?.ino();
        let (mut io, req) = accept_http_json(&listener)?;
        let value: Value = serde_json::from_str(&last_tool_result(&req))
            .map_err(|_| format!("proc_start: {}", last_tool_result(&req)))?;
        let proc_id = value["proc_id"].as_str().ok_or("no process")?;
        let wait = |name: &str| -> Test {
            let until = Instant::now() + Duration::from_secs(5);
            while !ws.join("target").join(name).exists() {
                if Instant::now() > until {
                    return Err("barrier".into());
                }
                wait_ms(10);
            }
            Ok(())
        };
        wait("ready")?;
        if manual {
            send_sse_tool_call(
                &mut io,
                "pcheck",
                "apply_patch",
                &json!({"rel_path":"note.txt",
                "hunks":[{"old_lines":["original"],"new_lines":["patched"]}]}),
                26,
            )?;
        } else {
            send_sse_tool_call(
                &mut io,
                "pcheck",
                "run_shell",
                &json!({"command":"rm -rf ./missing_subdir_ok"}),
                26,
            )?;
        }
        drop(io);
        let next =
            wait_for_tool_approval(&mut c, &sid).map_err(|e| format!("patch approval: {e}"))?;
        let blocked = c.ping(write(preserved.as_bytes(), "forbidden"))?;
        fs::write(ws.join("target/go"), [])?;
        wait("done")?;
        assert!(matches!(blocked,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict));
        assert!(matches!(
            c.ping(cmd_frame(C::StopManagedProcess {
                session_id: sid.clone(),
                proc_id: proc_id.into()
            }))?,
            ServerFrame::CommandAck { .. }
        ));
        if cancel {
            assert!(matches!(
                c.ping(cmd_frame(C::CancelTurn {
                    session_id: sid.clone(),
                    turn_id: turn.clone()
                }))?,
                ServerFrame::CommandAck { .. }
            ));
        } else {
            assert!(matches!(
                c.ping(cmd_frame(C::ResolveToolApproval {
                    session_id: sid.clone(),
                    approval_id: next,
                    resolution: if manual {
                        ToolApprovalResolution::ApprovedOnce
                    } else {
                        ToolApprovalResolution::Rejected
                    },
                    note: None,
                    host_approval_receipt_id: None
                }))?,
                ServerFrame::CommandAck { .. }
            ));
            let (mut io, _) = accept_http_json(&listener)?;
            send_sse_text(&mut io, "done", 32)?;
        }
        wait_idle(&mut c, &sid)?;
        // Cancellation can release the session before the worker commits its checkpoint.
        let db = rusqlite::Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
        let until = Instant::now() + Duration::from_secs(5);
        while db
            .prepare("SELECT 1 FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?")?
            .exists([turn.as_str()])?
        {
            if Instant::now() > until {
                return Err("pending shadow not finalized".into());
            }
            wait_ms(10);
        }
        let answer = c.ping(query_frame(Q::GetTurnDiff {
            session_id: sid.clone(),
            turn_id: Some(turn.clone()),
        }))?;
        let ServerFrame::QueryResult {
            result: R::TurnDiff { diff },
            ..
        } = answer
        else {
            return Err(format!("no diff manual={manual} cancel={cancel} {answer:?}").into());
        };
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = c.ping(query_frame(Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        }))?
        else {
            return Err("load".into());
        };
        let starts = snapshot
            .entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                hex_protocol::TimelineEntryKind::AssistantMessage { tool_receipts, .. } => {
                    Some(tool_receipts)
                }
                _ => None,
            })
            .flatten()
            .filter(|receipt| receipt.call_id == "pstart")
            .collect::<Vec<_>>();
        assert_eq!(starts.len(), usize::from(!cancel));
        let starts = durable_receipts(&daemon, &sid, &turn, "pstart")?;
        assert_eq!(starts.len(), 1);
        assert_eq!(
            starts[0].status,
            hex_protocol::ToolExecutionStatus::Committed
        );
        assert!(diff.checkpoint_available);
        assert!(
            diff.files
                .iter()
                .any(|f| f.relative_path == "reports/artifact.log")
        );
        assert!(!diff.files.iter().any(|f| f.relative_path == "pause.txt"));
        assert_eq!(
            fs::read_to_string(ws.join("note.txt"))?,
            if manual && !cancel {
                "patched\n"
            } else {
                "original\n"
            }
        );
        assert!(matches!(
            c.ping(cmd_frame(C::RevertTurnCheckpoint {
                session_id: sid,
                turn_id: turn
            }))?,
            ServerFrame::CommandAck { .. }
        ));
        assert!(!ws.join("reports/artifact.log").exists());
        assert_eq!(fs::read_to_string(ws.join("note.txt"))?, "original\n");
        assert_eq!(fs::read(&human)?, preserved.as_bytes());
        assert_eq!(human.metadata()?.ino(), inode);
        daemon.shutdown()?;
    }
    Ok(())
}

#[test]
fn sec2_process_ticket_requires_all_arguments_and_its_own_operation() -> Test {
    let tmp = TempDir::new()?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::write(ws.join("Makefile"), "test:\n\t@touch ran\n")?;
    let (daemon, mut c, listener, sid, _) = process_fixture(&home, &ws)?;

    raise_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L1,
        SessionPermissionMode::ControlledApproval,
    )?;
    let db = rusqlite::Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    let mut args =
        json!({"command":"make test","cwd_rel":".","ready_pattern":"","port_hint":34567});
    let spare = 512 - args.to_string().len();
    // Escape expansion exercises the encoded byte cap within the 256-byte pattern limit.
    let remaining = spare - "文".len();
    args["ready_pattern"] = json!(format!(
        "文{}{}",
        "\"".repeat(remaining / 2),
        "x".repeat(remaining % 2)
    ));
    assert_eq!(args.to_string().len(), 512);
    let mut oversized = args.clone();
    oversized["ready_pattern"] = json!(format!(
        "{}z",
        args["ready_pattern"].as_str().ok_or("pattern")?
    ));
    assert_eq!(oversized.to_string().len(), 513);
    for (tool, input, expect_ticket) in [
        ("proc_start", args.clone(), true),
        ("run_shell", json!({"command":"make test"}), true),
        ("proc_start", oversized, false),
        (
            "proc_start",
            json!({"command":"make test","ready_pattern":"password=fixturecredential"}),
            false,
        ),
    ] {
        send_msg(&mut c, &sid, "check process approval")?;
        let (mut io, _) = accept_http_json(&listener)?;
        send_sse_tool_call(&mut io, "attempt", tool, &input, 20)?;
        drop(io);
        if expect_ticket {
            let (id, entry) = wait_for_tool_approval_entry(&mut c, &sid)?;
            let NeedsYouDetail::ToolApproval {
                target, tool_name, ..
            } = &entry.detail
            else {
                return Err("ticket".into());
            };
            assert_eq!(tool_name, tool);
            let raw: String = db.query_row(
                "SELECT body FROM tool_approvals WHERE id=?",
                [id.as_str()],
                |r| r.get(0),
            )?;
            let mut variants = vec![];
            if tool == "proc_start" {
                assert_eq!(target, &args.to_string());
                variants.push(("run_shell", "make test".to_owned()));
                variants.push(("proc_start", "make test".to_owned()));
                for (field, new) in [
                    ("command", json!("make tesx")),
                    ("cwd_rel", json!("a")),
                    ("ready_pattern", json!("changed")),
                    ("port_hint", json!(34568)),
                ] {
                    let mut changed = args.clone();
                    changed[field] = new;
                    variants.push((tool, changed.to_string()));
                }
            } else {
                variants.push(("proc_start", args.to_string()));
            }
            for (op, replacement) in variants {
                let mut changed = entry.clone();
                let NeedsYouDetail::ToolApproval {
                    tool_name, target, ..
                } = &mut changed.detail
                else {
                    return Err("entry".into());
                };
                *tool_name = op.into();
                *target = replacement;
                let mut tampered: Value = serde_json::from_str(&raw)?;
                tampered["entry"] = serde_json::to_value(&changed)?;
                let replace = |body: &str| {
                    db.execute(
                        "UPDATE tool_approvals SET body=? WHERE id=? AND resolution IS NULL",
                        rusqlite::params![body, id.as_str()],
                    )
                };
                assert_eq!(replace(&tampered.to_string())?, 1);
                let label = "ResolveToolApproval";
                let proof = attest(
                    &mut c,
                    label,
                    id.as_str(),
                    entry.rev.get().to_string(),
                    digest(&changed)?,
                    digest(&(
                        label,
                        &sid,
                        &id,
                        ToolApprovalResolution::ApprovedOnce,
                        None::<&String>,
                    ))?,
                );
                assert_eq!(replace(&raw)?, 1);
                assert!(proof.is_err(), "changed {op} must not attest");
            }
            assert!(matches!(
                c.ping(cmd_frame(C::ResolveToolApproval {
                    session_id: sid.clone(),
                    approval_id: id,
                    resolution: ToolApprovalResolution::Rejected,
                    note: None,
                    host_approval_receipt_id: None
                }))?,
                ServerFrame::CommandAck { .. }
            ));
        }
        if input["ready_pattern"] == "password=fixturecredential" {
            // The upstream tool guard rejects this before dispatch or any model follow-up.
            wait_idle(&mut c, &sid)?;
            let last:String=db.query_row("SELECT json_extract(body,'$.delta.kind') FROM wire_log WHERE json_extract(body,'$.delta.kind') IS NOT NULL ORDER BY rowid DESC LIMIT 1",[],|r|r.get(0))?;
            assert_eq!(last, "turn_failed");
        } else {
            let (mut io, reply) = accept_http_json(&listener)?;
            assert!(!last_tool_result(&reply).contains("fixturecredential"));
            send_sse_text(&mut io, "done", 30)?;
            wait_idle(&mut c, &sid)?;
        }
        assert!(!ws.join("ran").exists());
        assert!(
            matches!(c.ping(query_frame(Q::ListManagedProcesses{session_id:sid.clone()}))?,
            ServerFrame::QueryResult{result:R::ManagedProcessList{processes,..},..} if processes.is_empty())
        );
        for table in ["tool_approvals", "wire_log", "wire_timeline"] {
            assert!(
                !db.prepare(&format!(
                    "SELECT 1 FROM {table} WHERE instr(body,'fixturecredential')>0"
                ))?
                .exists([])?
            );
        }
    }
    daemon.shutdown()
}

#[test]
fn sec2_proc_start_receipt_survives_immediate_cancel_and_failure_once() -> Test {
    for (started, cancel) in [(true, true), (true, false), (false, false)] {
        let tmp = TempDir::new()?;
        let home = private_dir(tmp.path(), "home")?;
        let ws = private_dir(tmp.path(), "ws")?;
        fs::write(ws.join("Makefile"), "test:\n\t@printf started >ran\n")?;
        let (daemon, mut c, listener, sid, _) = process_fixture(&home, &ws)?;
        raise_autonomy_and_mode(
            &mut c,
            &sid,
            AutonomyTier::L3,
            SessionPermissionMode::FullAutonomy,
        )?;
        let turn = send_msg(&mut c, &sid, "start a managed process")?;
        let (mut io, _) = accept_http_json(&listener)?;
        let port = listener.local_addr()?.port();
        let mut input = json!({"command":"make test"});
        if !started {
            input["port_hint"] = json!(port);
        }
        send_sse_tool_call(&mut io, "proc", "proc_start", &input, 20)?;
        drop(io);
        let (io, req) = accept_http_json(&listener)?;
        assert_eq!(last_tool_result(&req).contains("proc_id"), started);
        if cancel {
            assert!(matches!(
                c.ping(cmd_frame(C::CancelTurn {
                    session_id: sid.clone(),
                    turn_id: turn.clone()
                }))?,
                ServerFrame::CommandAck { .. }
            ));
        }
        // EOF after the tool result exercises failure recovery independently of cancellation.
        drop(io);
        wait_idle(&mut c, &sid)?;
        for _ in 0..2 {
            let ServerFrame::QueryResult {
                result: R::SessionLoaded { snapshot },
                ..
            } = c.ping(query_frame(Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            }))?
            else {
                return Err("load".into());
            };
            let results = snapshot
                .entries
                .iter()
                .filter_map(|entry| match &entry.kind {
                    hex_protocol::TimelineEntryKind::AssistantMessage { tool_receipts, .. } => {
                        Some(tool_receipts)
                    }
                    _ => None,
                })
                .flatten()
                .filter(|r| r.call_id == "proc")
                .map(|r| r.status)
                .collect::<Vec<_>>();
            if started {
                assert!(results.is_empty());
            }
            let durable = durable_receipts(&daemon, &sid, &turn, "proc")?;
            assert_eq!(durable.len(), usize::from(started));
            let results = results
                .into_iter()
                .chain(durable.iter().map(|r| r.status))
                .collect::<Vec<_>>();
            assert_eq!(
                results,
                [if started {
                    hex_protocol::ToolExecutionStatus::Committed
                } else {
                    hex_protocol::ToolExecutionStatus::Failed
                }]
            );
        }
        if started {
            assert!(matches!(
                c.ping(cmd_frame(C::RetryLastTurn {
                    session_id: sid.clone(),
                    command_id: fresh_id().into(),
                }))?,
                ServerFrame::Error { .. }
            ));
        } else {
            assert!(!ws.join("ran").exists());
        }
        daemon.shutdown()?;
    }
    Ok(())
}

#[test]
fn sec2_written_before_ready_cancel_owns_one_reversible_launch() -> Test {
    use std::os::unix::fs::MetadataExt;
    let tmp = TempDir::new()?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    let human = ws.join("pause.txt");
    fs::write(&human, b"human note\n")?;
    let inode = human.metadata()?.ino();
    fs::create_dir(ws.join("target"))?;
    fs::write(
        ws.join("Makefile"),
        "test:\n\t@mkdir reports && mkfifo target/hold && printf started >reports/artifact.log && cat target/hold\n",
    )?;
    let (daemon, mut c, listener, sid, _) = process_fixture(&home, &ws)?;
    raise_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let turn = send_msg(&mut c, &sid, "launch then interrupt")?;
    let (mut io, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io,
        "first",
        "proc_start",
        &json!({"command":"make test","ready_pattern":"never-ready"}),
        20,
    )?;
    drop(io);
    let artifact = ws.join("reports/artifact.log");
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read(&artifact).as_deref().ok() != Some(b"started".as_slice()) {
        if Instant::now() >= deadline {
            return Err("missing pre-ready artifact".into());
        }
        std::thread::yield_now();
    }
    assert!(matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    assert!(matches!(
        c.ping(cmd_frame(C::CancelTurn {
            session_id: sid.clone(),
            turn_id: turn.clone()
        }))?,
        ServerFrame::CommandAck {
            result: A::TurnCancelAck { .. },
            ..
        }
    ));
    wait_idle(&mut c, &sid)?;
    let db = rusqlite::Connection::open(home.join(".hexagon/v2/db/main.sqlite"))?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while db
        .prepare("SELECT 1 FROM wire_records WHERE kind='TurnShadowInterrupted' AND id=?")?
        .exists([turn.as_str()])?
    {
        if Instant::now() >= deadline {
            return Err("shadow did not settle".into());
        }
        wait_ms(10);
    }
    assert!(db.prepare("SELECT 1 FROM wire_log WHERE json_extract(body,'$.delta.kind')='turn_cancelled' AND json_extract(body,'$.delta.turn_id')=?")?.exists([turn.as_str()])?);
    let ServerFrame::QueryResult {
        result: R::ManagedProcessList { processes, .. },
        ..
    } = c.ping(query_frame(Q::ListManagedProcesses {
        session_id: sid.clone(),
    }))?
    else {
        return Err("managed process list".into());
    };
    assert_eq!(processes.len(), 1);
    assert_eq!(
        processes[0].status,
        hex_protocol::ManagedProcessStatus::Terminated
    );
    for _ in 0..2 {
        let ServerFrame::QueryResult {
            result: R::SessionLoaded { snapshot },
            ..
        } = c.ping(query_frame(Q::LoadSession {
            session_id: sid.clone(),
            since_seq: None,
            limit: None,
        }))?
        else {
            return Err("snapshot".into());
        };
        let receipts = snapshot
            .entries
            .iter()
            .filter_map(|e| match &e.kind {
                hex_protocol::TimelineEntryKind::AssistantMessage {
                    turn_id,
                    tool_receipts,
                    ..
                } if turn_id == &turn => Some(tool_receipts),
                _ => None,
            })
            .flatten()
            .filter(|r| r.call_id == "first")
            .collect::<Vec<_>>();
        assert!(receipts.is_empty());
        assert!(
            !snapshot.entries.iter().any(|e| matches!(&e.kind,
            hex_protocol::TimelineEntryKind::AssistantMessage { turn_id, .. } if turn_id == &turn))
        );
        let receipts = durable_receipts(&daemon, &sid, &turn, "first")?;
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].tool_name, "proc_start");
        assert_eq!(
            receipts[0].status,
            hex_protocol::ToolExecutionStatus::Committed
        );
    }
    assert!(matches!(
        c.ping(cmd_frame(C::RetryLastTurn {
            session_id: sid.clone(),
            command_id: fresh_id().into()
        }))?,
        ServerFrame::Error { .. }
    ));
    let ServerFrame::QueryResult {
        result: R::TurnDiff { diff },
        ..
    } = c.ping(query_frame(Q::GetTurnDiff {
        session_id: sid.clone(),
        turn_id: Some(turn.clone()),
    }))?
    else {
        return Err("turn diff missing".into());
    };
    assert!(diff.checkpoint_available);
    assert_eq!(
        diff.files
            .iter()
            .map(|f| f.relative_path.as_str())
            .collect::<Vec<_>>(),
        ["reports/artifact.log"]
    );
    assert!(matches!(
        c.ping(cmd_frame(C::RevertTurnCheckpoint {
            session_id: sid,
            turn_id: turn
        }))?,
        ServerFrame::CommandAck { .. }
    ));
    assert!(!artifact.exists());
    assert_eq!(fs::read(&human)?, b"human note\n");
    assert_eq!(human.metadata()?.ino(), inode);
    daemon.shutdown()
}

fn steer_counts(db: &rusqlite::Connection) -> Test<[i64; 3]> {
    let count = |sql| db.query_row(sql, [], |r| r.get(0));
    Ok([
        count("SELECT count(*) FROM wire_timeline WHERE body LIKE '%steermarker%'")?,
        count(
            "SELECT count(*) FROM session_history_fts WHERE session_history_fts MATCH 'steermarker'",
        )?,
        count(
            "SELECT count(*) FROM wire_log WHERE json_extract(body,'$.delta.kind')='turn_steered'",
        )?,
    ])
}

#[test]
fn v415_direct_steer_requires_round_acceptance() -> Test {
    for outcome in ["reject", "disconnect", "cancel", "unsent", "success"] {
        let tmp = TempDir::new()?;
        let home = private_dir(tmp.path(), "h")?;
        let ws = private_dir(tmp.path(), "w")?;
        let (daemon, mut c, listener, sid, _) = process_fixture(&home, &ws)?;
        let turn = send_msg(&mut c, &sid, "check")?;
        let (mut first, _) = accept_http_json(&listener)?;
        let db = rusqlite::Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
        let ack = c.ping(cmd_frame(C::SteerTurn {
            session_id: sid.clone(),
            turn_id: turn.clone(),
            text: "steermarker".into(),
            attachment_tokens: vec![],
        }))?;
        assert!(matches!(
            ack,
            ServerFrame::CommandAck {
                result: A::TurnSteered {
                    steer_seq: Some(_),
                    disposition: SteerDisposition::Unknown,
                    reason: Some(_),
                    ..
                },
                ..
            }
        ));
        assert_eq!(steer_counts(&db)?, [0; 3]);
        if outcome == "cancel" {
            assert!(matches!(
                c.ping(cmd_frame(C::CancelTurn {
                    session_id: sid.clone(),
                    turn_id: turn
                }))?,
                ServerFrame::CommandAck { .. }
            ));
            assert_eq!(
                listener.accept().err().ok_or("unexpected request")?.kind(),
                std::io::ErrorKind::WouldBlock
            );
        } else if outcome == "unsent" {
            drop(listener);
            send_sse_text(&mut first, "round one", 10)?;
        } else {
            send_sse_text(&mut first, "round one", 10)?;
            let (mut io, body) = accept_http_json(&listener)?;
            assert!(body["messages"].to_string().contains("steermarker"));
            assert_eq!(steer_counts(&db)?, [0; 3], "request pending");
            match outcome {
                "reject" => io.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")?,
                "success" => send_sse_text(&mut io, "accepted", 20)?,
                _ => drop(io),
            }
        }
        drop(first);
        wait_idle(&mut c, &sid)?;
        assert_eq!(
            steer_counts(&db)?,
            [i64::from(outcome == "success"); 3],
            "{outcome}"
        );
        daemon.shutdown()?;
    }
    Ok(())
}

#[test]
fn v415_committed_patch_cancel_retry() -> Test {
    for (group, partial) in [(false, false), (false, true), (true, false), (true, true)] {
        let tmp = TempDir::new()?;
        let home = private_dir(tmp.path(), "h")?;
        let ws = private_dir(tmp.path(), "w")?;
        let file = ws.join("note.txt");
        fs::write(&file, "before\n")?;
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let backend = BackendId::new(fresh_id());
        let mut daemon = LiveDaemon::boot(&home, &backend, &listener)?;
        let mut c = daemon.connect()?;
        let bot_id = configure_live_bot(&mut c, &backend)?;
        let target = if group {
            let ServerFrame::QueryResult {
                result: R::BotList { bots },
                ..
            } = c.ping(query_frame(Q::ListBots))?
            else {
                return Err("bots".into());
            };
            let ServerFrame::CommandAck {
                result: A::BotSaved { bot },
                ..
            } = c.ping(cmd_frame(C::UpsertBot {
                bot_id: None,
                display_name: "helper".into(),
                color_token: "teal".into(),
                soul_markdown: "Assist cleanly".into(),
                fallback_chain_id: bots[0].fallback_chain_id.clone(),
                tool_permissions: ToolPermissionProfile::ReadOnly,
                default_workspace_id: None,
                capability_overrides: None,
                look_around: None,
            }))?
            else {
                return Err("helper".into());
            };
            let ServerFrame::CommandAck {
                result: A::GroupSaved { group },
                ..
            } = c.ping(cmd_frame(C::UpsertGroup {
                group_id: None,
                display_name: "Editors".into(),
                color_token: "indigo".into(),
                member_bot_ids: vec![bot_id, bot.bot_id],
                policy: hex_protocol::GroupPolicy {
                    routing_mode: hex_protocol::GroupRoutingMode::SmartRoute { max_active_bots: 1 },
                    max_bot_hops: 2,
                },
            }))?
            else {
                return Err("group".into());
            };
            SessionTarget::GroupChat {
                group_id: group.group_id,
            }
        } else {
            SessionTarget::DirectBot { bot_id }
        };
        let ServerFrame::CommandAck {
            result: A::WorkspaceBound { scope },
            ..
        } = c.ping(cmd_frame(C::BindWorkspacePath {
            raw_path: ws.to_str().ok_or("ws")?.into(),
        }))?
        else {
            return Err("workspace".into());
        };
        let ServerFrame::CommandAck {
            result: A::SessionCreated { session },
            ..
        } = c.ping(cmd_frame(C::CreateSession {
            target,
            workspace: scope,
            title: None,
            is_instant: false,
        }))?
        else {
            return Err("session".into());
        };
        let sid = session.session_id;
        raise_autonomy_and_mode(
            &mut c,
            &sid,
            AutonomyTier::L2,
            SessionPermissionMode::WorkspaceAuto,
        )?;
        let turn = send_msg(&mut c, &sid, "edit")?;
        let (mut first, _) = accept_http_json(&listener)?;
        send_sse_tool_call(
            &mut first,
            "patch415",
            "apply_patch",
            &json!({"rel_path":"note.txt","hunks":[{"old_lines":["before"],"new_lines":["after"]}]}),
            10,
        )?;
        let (mut io, _) = accept_http_json(&listener)?;
        assert_eq!(fs::read_to_string(&file)?, "after\n");
        assert_eq!(durable_receipts(&daemon, &sid, &turn, "patch415")?.len(), 1);
        if partial {
            io.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partialmarker more \"}}]}\n\n")?;
            let db = rusqlite::Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
            let deadline = Instant::now() + Duration::from_secs(5);
            while !db.query_row(
                "SELECT EXISTS(SELECT 1 FROM wire_log WHERE body LIKE '%partialmarker%')",
                [],
                |r| r.get::<_, bool>(0),
            )? {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
        }
        assert!(matches!(
            c.ping(cmd_frame(C::CancelTurn {
                session_id: sid.clone(),
                turn_id: turn.clone()
            }))?,
            ServerFrame::CommandAck { .. }
        ));
        drop(io);
        wait_idle(&mut c, &sid)?;
        for restart in [false, true] {
            if restart {
                drop(c);
                daemon.shutdown()?;
                daemon = LiveDaemon::boot(&home, &backend, &listener)?;
                c = daemon.connect()?;
            }
            let ServerFrame::QueryResult {
                result: R::SessionLoaded { snapshot },
                ..
            } = c.ping(query_frame(Q::LoadSession {
                session_id: sid.clone(),
                since_seq: None,
                limit: None,
            }))?
            else {
                return Err("snapshot".into());
            };
            let receipts = snapshot
                .entries
                .iter()
                .filter_map(|e| match &e.kind {
                    hex_protocol::TimelineEntryKind::AssistantMessage { tool_receipts, .. } => {
                        Some(tool_receipts)
                    }
                    _ => None,
                })
                .flatten()
                .filter(|r| r.call_id == "patch415")
                .map(|r| r.status)
                .collect::<Vec<_>>();
            assert_eq!(
                receipts,
                vec![hex_protocol::ToolExecutionStatus::Committed; usize::from(partial)]
            );
            let replies = snapshot.entries.iter().filter(|e| matches!(&e.kind,
                hex_protocol::TimelineEntryKind::AssistantMessage { turn_id, .. } if turn_id == &turn)).count();
            assert_eq!(replies, usize::from(partial));
            let receipts = durable_receipts(&daemon, &sid, &turn, "patch415")?
                .into_iter()
                .map(|r| r.status)
                .collect::<Vec<_>>();
            assert_eq!(receipts, [hex_protocol::ToolExecutionStatus::Committed]);
            let has_partial = snapshot.entries.iter().any(|e| matches!(
                &e.kind, hex_protocol::TimelineEntryKind::AssistantMessage { interrupted:true,text,.. }
                if text.contains("partialmarker")
            ));
            assert_eq!(has_partial, partial);
        }
        assert!(matches!(
            c.ping(cmd_frame(C::RetryLastTurn {
                session_id: sid.clone(),
                command_id: fresh_id().into()
            }))?,
            ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
        ));
        assert_eq!(
            listener.accept().err().ok_or("unexpected request")?.kind(),
            std::io::ErrorKind::WouldBlock
        );
        daemon.shutdown()?;
    }
    Ok(())
}

#[test]
fn fix15_direct_rejected_tail_keeps_both_accepted_steers() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let backend = BackendId::new(fresh_id());
    let daemon = LiveDaemon::boot(&home, &backend, &listener)?;
    let mut c = daemon.connect()?;
    let bot_id = configure_live_bot(&mut c, &backend)?;
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: WorkspaceScope::Unbound,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("session".into());
    };
    let sid = session.session_id;
    let turn = send_msg(&mut c, &sid, "check")?;
    let db = rusqlite::Connection::open(daemon.v2_root.join("db/main.sqlite"))?;
    let (mut io, _) = accept_http_json(&listener)?;
    for (i, text) in ["abcdefghijklmnop", "QRSTUVWXYZ012345"].iter().enumerate() {
        let marker = format!("steermarker {i}");
        assert!(matches!(
            c.ping(cmd_frame(C::SteerTurn {
                session_id: sid.clone(),
                turn_id: turn.clone(),
                text: marker.clone(),
                attachment_tokens: vec![],
            }))?,
            ServerFrame::CommandAck {
                result: A::TurnSteered {
                    steer_seq: Some(_),
                    ..
                },
                ..
            }
        ));
        send_sse_text(&mut io, text, 10)?;
        drop(io);
        let (next, body) = accept_http_json(&listener)?;
        assert!(body["messages"].to_string().contains(&marker));
        assert_eq!(steer_counts(&db)?, [i as i64; 3]);
        io = next;
    }
    io.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\n\r\n",
    )?;
    drop(io);
    wait_idle(&mut c, &sid)?;
    assert_eq!(steer_counts(&db)?, [2; 3]);
    let texts = db
        .prepare("SELECT json_extract(body,'$.kind.text') FROM wire_timeline ORDER BY rowid")?
        .query_map([], |r| r.get::<_, Option<String>>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        texts.into_iter().flatten().collect::<Vec<_>>(),
        [
            "check",
            "abcdefghijklmnop",
            "steermarker 0",
            "steermarker 1"
        ]
    );
    daemon.shutdown()
}
