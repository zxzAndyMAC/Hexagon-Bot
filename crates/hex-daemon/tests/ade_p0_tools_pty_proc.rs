//! ADE P0 B2 deterministic offline red-team integration suite (`INV-ADE-04, 05, 06, 07, 08, 09, 10, 13, 15, 16, 17, 26, 27`).
//!
//! Zero external network, zero `unsafe`, zero `#[allow]`, zero `.unwrap()`/`.expect()`/`panic!`.
//! White-box unit tests for private wire modules (`files.rs`, `browser_tools.rs`, `plan_tools.rs`)
//! live alongside their modules (`ade_p0_files_tests`, `ade_p0_tools_tests`), while this crate-level
//! suite verifies public `pty` / `proc_host` / `port_scan` / `decode` invariants and end-to-end
//! `LiveDaemon` DirectLlm tool, PTY, and workspace file wire flows.

use hex_core::{LogicalTime, SecretRedactor};
use hex_daemon::{
    Error,
    auth::AppKey,
    pty::{
        Decoder, Event, RedactedRing, ShellEnvConfig, StreamingRedactor, Terminal,
        build_sanitized_shell_env,
        port_scan::{
            LsofPortScanRunner, OwnedProcessIdentity, PortScanRunner, PortScanner, ScanExecResult,
        },
        proc_host::{ManagedProcHost, StartProcRequest},
        resolve_interactive_shell, strip_ansi_escapes,
    },
    transport::{Client, Reply, Request},
};
use hex_protocol::{
    AppSettingsPatch, ApprovalReceiptId, AutonomyTier, BackendId, ClientFrame, CommandRequest as C,
    CommandResponse as A, ErrorCode, FallbackSlot, FallbackSlotHealth, MAX_CHUNKED_FILE_BYTES,
    MAX_FILE_CHUNK_BYTES, MAX_PTY_INPUT_BYTES, ManagedProcessId, NeedsYouDetail, NeedsYouEntry,
    ProcessCleanupStatus, PtyDimensions, PtyInputLane, QueryRequest as Q, QueryResponse as R,
    SafeU64, ServerFrame, SessionId, SessionPermissionMode, SessionTarget, Sha256Hex,
    StreamDeltaEvent, StreamPayload, ToolApprovalId, ToolApprovalResolution, ToolPermissionProfile,
    TurnId, WorkspaceScopeId, WorkspaceUploadId,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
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

fn read_open_fd_count() -> Test<usize> {
    let mut count = 0usize;
    for entry in fs::read_dir("/dev/fd")? {
        if entry.is_ok() {
            count += 1;
        }
    }
    Ok(count)
}

fn read_soft_nofile_limit() -> Test<String> {
    let out = Command::new("/bin/sh").args(["-c", "ulimit -n"]).output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

struct LiveDaemon {
    child: Child,
    socket: PathBuf,
}

impl Drop for LiveDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl LiveDaemon {
    fn boot(home: &Path, backend_id: &BackendId, listener: &TcpListener) -> Test<Self> {
        let home = home.canonicalize()?;
        let cargo_home = home.join(".cargo");
        let cargo_bin = cargo_home.join("bin");
        fs::create_dir_all(&cargo_bin)?;
        fs::set_permissions(&cargo_home, fs::Permissions::from_mode(0o700))?;
        fs::set_permissions(&cargo_bin, fs::Permissions::from_mode(0o700))?;
        let fake_tool = cargo_bin.join("hex_fake_toolchain");
        // The fixture knows the expected path independently of the shell's environment.
        fs::write(
            &fake_tool,
            format!(
                r#"#!/bin/sh
[ "$CARGO_HOME" = '{}' ] || exit 2
[ "$LC_ALL" = C ] || exit 3
[ -z "$OPENAI_API_KEY" ] && [ -z "$ANTHROPIC_API_KEY" ] && [ -z "$AWS_SECRET_ACCESS_KEY" ] && [ -z "$GH_TOKEN" ] || exit 4
printf 'LC=%s\nCH_OK=YES\nTOOL=FAKE_TOOLCHAIN_OK\nO=\nA=\nW=\nG=\n' "$LC_ALL"
"#,
                cargo_home.display()
            ),
        )?;
        fs::set_permissions(&fake_tool, fs::Permissions::from_mode(0o700))?;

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
            .env("HOME", &home)
            .env("CARGO_HOME", &cargo_home)
            .env("TMPDIR", std::env::temp_dir())
            .env("ANTHROPIC_API_KEY", "sk-ant-SHOULD-BE-SCRUBBED-12345")
            .env("OPENAI_API_KEY", "sk-proj-SHOULD-BE-SCRUBBED-67890")
            .env(
                "AWS_SECRET_ACCESS_KEY",
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            )
            .env("GH_TOKEN", "ghp_SHOULD_BE_SCRUBBED_0123456789abcdef")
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
        })
    }

    fn connect(&self) -> Test<Client> {
        let deadline = Instant::now() + Duration::from_secs(10);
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
        return Err(format!("attestation denied for {kind} target={target_id}").into());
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
        name: "ADE P0 chain".into(),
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
        return Err("UpsertBot failed".into());
    };
    Ok(bot.bot_id)
}

fn set_autonomy_and_mode(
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

fn send_msg(c: &mut Client, session_id: &SessionId, text: &str) -> Test {
    let ServerFrame::CommandAck {
        result: A::MessageAccepted { .. },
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
    Ok(())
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

fn run_single_tool_turn(
    c: &mut Client,
    listener: &TcpListener,
    session_id: &SessionId,
    prompt: &str,
    tool_name: &str,
    args: &Value,
    seq: u64,
) -> Test<String> {
    send_msg(c, session_id, prompt)?;
    let (mut io1, _) = accept_http_json(listener)?;
    send_sse_tool_call(&mut io1, &format!("call-{seq}"), tool_name, args, 10 + seq)?;
    let (mut io2, body2) = accept_http_json(listener)?;
    let res = last_tool_result(&body2);
    send_sse_text(&mut io2, "done", 20 + seq)?;
    wait_idle(c, session_id)?;
    Ok(res)
}

#[test]
fn inv_ade_07_shell_env_policy_and_allowlisted_interactive_shell() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let fake_bin = private_dir(tmp.path(), "fake-bin")?.canonicalize()?;
    let iso_home = private_dir(tmp.path(), "iso-home")?.canonicalize()?;
    let fake_bin_str = fake_bin.to_str().ok_or("utf8")?.to_owned();

    let mut redactor = SecretRedactor::new();
    redactor.register_canary("CANARY_ENV_SECRET_XYZ_9999");

    let hostile_env = vec![
        (
            "PATH".to_owned(),
            format!(":{fake_bin_str}:./evil:/usr/bin:/bin:"),
        ),
        (
            "OPENAI_API_KEY".to_owned(),
            "sk-proj-secret-1234567890".to_owned(),
        ),
        (
            "ANTHROPIC_API_KEY".to_owned(),
            "sk-ant-secret-1234567890".to_owned(),
        ),
        (
            "AWS_SECRET_ACCESS_KEY".to_owned(),
            "aws-secret-value".to_owned(),
        ),
        ("GH_TOKEN".to_owned(), "ghp_secret_token".to_owned()),
        ("VOLC_SECRET_KEY".to_owned(), "volc-secret".to_owned()),
        ("DEEPSEEK_API_KEY".to_owned(), "deepseek-secret".to_owned()),
        ("CUSTOM_PASSWORD".to_owned(), "hunter2".to_owned()),
        ("CARGO_HOME".to_owned(), "/tmp/clean-cargo".to_owned()),
        ("RUSTUP_HOME".to_owned(), "/tmp/clean-rustup".to_owned()),
        ("GOPATH".to_owned(), "CANARY_ENV_SECRET_XYZ_9999".to_owned()),
        (
            "DOCKER_HOST".to_owned(),
            "unix:///var/run/docker.sock".to_owned(),
        ),
    ];

    let cfg = ShellEnvConfig {
        extra_trusted_path_dirs: vec![fake_bin_str.clone()],
        approved_env_overrides: Vec::new(),
        approved_docker_host: None,
        raw_host_env: Some(hostile_env.clone()),
        term: "xterm-256color".to_owned(),
        force_lc_all_c: true,
    };
    let clean = build_sanitized_shell_env(&cfg, &iso_home, &redactor)?;

    for forbidden in [
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "AWS_SECRET_ACCESS_KEY",
        "GH_TOKEN",
        "VOLC_SECRET_KEY",
        "DEEPSEEK_API_KEY",
        "CUSTOM_PASSWORD",
        "DOCKER_HOST",
        "GOPATH",
    ] {
        assert!(!clean.contains_key(forbidden), "leaked env key {forbidden}");
    }
    assert_eq!(
        clean.get("CARGO_HOME").map(String::as_str),
        Some("/tmp/clean-cargo")
    );
    assert_eq!(
        clean.get("RUSTUP_HOME").map(String::as_str),
        Some("/tmp/clean-rustup")
    );
    assert_eq!(clean.get("HOME").map(String::as_str), iso_home.to_str());
    assert_eq!(clean.get("ZDOTDIR").map(String::as_str), iso_home.to_str());
    assert_eq!(
        clean.get("TERM").map(String::as_str),
        Some("xterm-256color")
    );
    assert_eq!(clean.get("LC_ALL").map(String::as_str), Some("C"));
    let path_val = clean.get("PATH").ok_or("missing PATH")?;
    let segments: Vec<&str> = path_val.split(':').collect();
    assert!(segments.contains(&fake_bin_str.as_str()));
    assert!(!segments.iter().any(|s| s.is_empty() || *s == "./evil"));

    // Approved credential-free DOCKER_HOST passes; credential-bearing DOCKER_HOST is stripped.
    let cfg_docker_ok = ShellEnvConfig {
        approved_docker_host: Some("unix:///var/run/docker.sock".to_owned()),
        ..cfg.clone()
    };
    let with_docker = build_sanitized_shell_env(&cfg_docker_ok, &iso_home, &redactor)?;
    assert_eq!(
        with_docker.get("DOCKER_HOST").map(String::as_str),
        Some("unix:///var/run/docker.sock")
    );
    let cfg_docker_bad = ShellEnvConfig {
        approved_docker_host: Some("tcp://user:pass@127.0.0.1:2375".to_owned()),
        raw_host_env: Some(vec![(
            "DOCKER_HOST".to_owned(),
            "tcp://user:pass@127.0.0.1:2375".to_owned(),
        )]),
        ..cfg
    };
    let no_cred_docker = build_sanitized_shell_env(&cfg_docker_bad, &iso_home, &redactor)?;
    assert!(!no_cred_docker.contains_key("DOCKER_HOST"));

    // Allowlisted interactive shell resolution rejects non-allowlisted paths.
    let resolved_sh = resolve_interactive_shell(Some("/bin/sh"))?;
    assert_eq!(resolved_sh, Path::new("/bin/sh"));
    let fallback = resolve_interactive_shell(Some("/tmp/untrusted_shell"))?;
    assert!(
        hex_daemon::pty::ALLOWLISTED_INTERACTIVE_SHELLS.contains(&fallback.to_str().ok_or("utf8")?)
    );
    Ok(())
}

#[test]
fn inv_ade_08_streaming_redactor_cross_chunk_and_bounded_ring() -> Test {
    let canary = "HEX_SYNTH_CANARY_9876543210_ABCDEF";
    let synth_key = "sk-ant-api03-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let mut redactor = SecretRedactor::new();
    redactor.register_canary(canary);

    let payload = format!(
        "prefix-ok {synth_key} mid-ok HEX_SYNTH_\x1b[31mCANARY_9876543210_ABCDEF\x1b[0m suffix-ok\n"
    );
    let mut stream = StreamingRedactor::new(redactor);
    let mut out = String::new();
    for b in payload.as_bytes() {
        out.push_str(&stream.push_bytes(&[*b]));
    }
    out.push_str(&stream.finish());

    let plain = strip_ansi_escapes(&out);
    assert!(!out.contains(canary) && !plain.contains(canary));
    assert!(!out.contains(synth_key) && !plain.contains(synth_key));
    assert!(plain.contains("prefix-ok"));
    assert!(plain.contains("mid-ok"));
    assert!(plain.contains("suffix-ok"));
    assert!(plain.contains("[REDACTED]"));

    // 256 KiB ring cap + monotonic dropped_bytes accounting under > 512 KiB burst.
    let mut ring = RedactedRing::new(262_144);
    let block = "a".repeat(4096);
    for _ in 0..160 {
        ring.push(block.as_bytes());
    }
    let (chunk, next_cursor, dropped, _eof) = ring.read_from(0, 16_384);
    assert_eq!(chunk.len(), 16_384);
    assert_eq!(dropped, 160 * 4096 - 262_144);
    assert_eq!(next_cursor, dropped + 16_384);
    Ok(())
}

struct CountingMockRunner {
    calls: AtomicUsize,
    output: String,
    delay: Duration,
    timed_out: bool,
    pgid: i32,
}

impl PortScanRunner for CountingMockRunner {
    fn run_scan(&self, _timeout: Duration) -> ScanExecResult {
        self.calls.fetch_add(1, Ordering::AcqRel);
        if !self.delay.is_zero() {
            thread::sleep(self.delay);
        }
        if self.timed_out {
            ScanExecResult::TimedOut
        } else {
            ScanExecResult::Output(self.output.clone())
        }
    }

    fn pgid_of(&self, pid: u32) -> Option<i32> {
        if pid == 42421 {
            Some(self.pgid)
        } else {
            i32::try_from(pid).ok()
        }
    }
}

#[test]
fn inv_ade_06_09_10_managed_proc_host_and_port_scan_singleflight() -> Test {
    const PROBE: &str = "HEX_TEST_PORT_SCAN_FD_NONCE";
    if let Ok(nonce) = std::env::var(PROBE) {
        let nonce = Uuid::parse_str(&nonce)?;
        let limit_before = read_soft_nofile_limit()?;
        let fds_before = read_open_fd_count()?;
        let real_runner = LsofPortScanRunner;
        let _ = real_runner.run_scan(Duration::from_secs(2));
        assert_eq!(read_soft_nofile_limit()?, limit_before);
        assert!(read_open_fd_count()? <= fds_before + 2);
        writeln!(std::io::stdout(), "\nscan-checked:{nonce}")?;
        return Ok(());
    }

    // 1. Singleflight coalescing: 100 concurrent scans -> strictly 1 child invocation.
    let lsof_fixture = "\
COMMAND   PID USER   FD   TYPE DEVICE SIZE/OFF NODE NAME
node    42421 user   21u  IPv4 0x1234      0t0  TCP 127.0.0.1:4173 (LISTEN)
node    42421 user   22u  IPv4 0x1235      0t0  TCP 10.0.0.5:8080 (LISTEN)
python  99999 user   23u  IPv4 0x1236      0t0  TCP 127.0.0.1:5173 (LISTEN)
";
    let runner = Arc::new(CountingMockRunner {
        calls: AtomicUsize::new(0),
        output: lsof_fixture.to_owned(),
        delay: Duration::from_millis(80),
        timed_out: false,
        pgid: 42421,
    });
    let scanner = Arc::new(PortScanner::new(runner.clone(), Duration::from_secs(2)));
    let sid = SessionId::new("sess-sf-1");
    let owned = Arc::new(vec![OwnedProcessIdentity {
        proc_id: Some(ManagedProcessId::new("proc-sf-1")),
        run_ref_id: "run-sf-1".to_owned(),
        pid: 42421,
        pgid: 42421,
    }]);
    let barrier = Arc::new(Barrier::new(100));
    let mut handles = Vec::with_capacity(100);
    for _ in 0..100 {
        let sc = Arc::clone(&scanner);
        let s = sid.clone();
        let o = Arc::clone(&owned);
        let b = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            b.wait();
            sc.scan_session_ports("scope-sf", &s, &o)
        }));
    }
    for h in handles {
        let ports = h.join().map_err(|_| "thread panicked")??;
        assert_eq!(ports.len(), 1);
        assert_eq!(ports[0].port, 4173);
        assert_eq!(ports[0].host, "127.0.0.1");
    }
    assert_eq!(runner.calls.load(Ordering::Acquire), 1);

    // Cross-session query with empty owned set spawns 0 scanners and returns empty.
    let foreign_ports =
        scanner.scan_session_ports("scope-other", &SessionId::new("sess-b"), &[])?;
    assert!(foreign_ports.is_empty());
    assert_eq!(runner.calls.load(Ordering::Acquire), 1);

    // Timeout returns explicit OutcomeUnknown.
    let timeout_scanner = PortScanner::new(
        Arc::new(CountingMockRunner {
            calls: AtomicUsize::new(0),
            output: String::new(),
            delay: Duration::ZERO,
            timed_out: true,
            pgid: 0,
        }),
        Duration::from_millis(50),
    );
    let err = timeout_scanner.scan_session_ports("scope-to", &sid, &owned);
    assert!(matches!(err, Err(Error::OutcomeUnknown)));

    // /dev/fd includes sockets opened by unrelated tests in the same process.
    let limit_before = read_soft_nofile_limit()?;
    let nonce = fresh_id();
    let mut probe = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "inv_ade_06_09_10_managed_proc_host_and_port_scan_singleflight",
        ])
        .env(PROBE, &nonce)
        .stdout(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match probe.try_wait() {
            Ok(Some(status)) => {
                let output = probe.wait_with_output()?;
                assert!(status.success() && Instant::now() < deadline, "{output:?}");
                let receipt = format!("scan-checked:{nonce}");
                assert!(
                    std::str::from_utf8(&output.stdout)?
                        .lines()
                        .any(|line| line == receipt)
                );
                break;
            }
            Ok(None) if Instant::now() < deadline => wait_ms(10),
            result => {
                let _ = probe.kill();
                probe.wait()?;
                let _ = result?;
                return Err("port scan probe timed out".into());
            }
        }
    }
    assert_eq!(read_soft_nofile_limit()?, limit_before);

    // 2. ManagedProcHost: register-before-execute, max 4 active, redaction, cross-session deny,
    // idempotent stop, AgentTreeTeardownGuard cascade, and tainted session rejection.
    let tmp = TempDir::new_in("/tmp")?;
    let ws = private_dir(tmp.path(), "proc-ws")?.canonicalize()?;
    let host = Arc::new(ManagedProcHost::new(
        Arc::new(PortScanner::default()),
        Duration::from_millis(250),
    ));
    let owner_sid = SessionId::new("sess-owner");
    let other_sid = SessionId::new("sess-other");
    let scope_id = WorkspaceScopeId::new("ws-proc-1");
    let canary = "PROC_LOG_CANARY_SECRET_778899";

    let first = host.start_process(StartProcRequest {
        session_id: owner_sid.clone(),
        workspace_scope_id: scope_id.clone(),
        generation: "g1".to_owned(),
        cwd: ws.clone(),
        cwd_rel: None,
        command: format!("printf 'ready {canary}\\n'; sleep 30"),
        ready_pattern: Some("ready".to_owned()),
        port_hint: None,
        env_config: ShellEnvConfig::default(),
        secret_canaries: vec![canary.to_owned()],
    })?;
    let proc1 = first.process.proc_id.clone();

    // Poll briefly for log arrival and verify redaction.
    let mut combined_log = first.initial_log.clone();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !combined_log.contains("[REDACTED]") && Instant::now() < deadline {
        let slice = host.read_log(&owner_sid, &proc1, SafeU64::ZERO, Some(4096))?;
        combined_log = slice.log_chunk;
        wait_ms(20);
    }
    assert!(combined_log.contains("ready"));
    assert!(combined_log.contains("[REDACTED]"));
    assert!(!combined_log.contains(canary));

    // Cross-session read_log & stop_process denied (owner process stays alive).
    assert!(matches!(
        host.read_log(&other_sid, &proc1, SafeU64::ZERO, Some(1024)),
        Err(Error::Denied)
    ));
    assert!(matches!(
        host.stop_process(&other_sid, &proc1),
        Err(Error::Denied)
    ));

    // Fill slots 2, 3, 4; 5th process hits QuotaExhausted.
    let mut extra_ids = Vec::new();
    for _ in 0..3 {
        let out = host.start_process(StartProcRequest {
            session_id: owner_sid.clone(),
            workspace_scope_id: scope_id.clone(),
            generation: "g1".to_owned(),
            cwd: ws.clone(),
            cwd_rel: None,
            command: "sleep 30".to_owned(),
            ready_pattern: None,
            port_hint: None,
            env_config: ShellEnvConfig::default(),
            secret_canaries: Vec::new(),
        })?;
        extra_ids.push(out.process.proc_id);
    }
    let fifth = host.start_process(StartProcRequest {
        session_id: owner_sid.clone(),
        workspace_scope_id: scope_id.clone(),
        generation: "g1".to_owned(),
        cwd: ws.clone(),
        cwd_rel: None,
        command: "sleep 30".to_owned(),
        ready_pattern: None,
        port_hint: None,
        env_config: ShellEnvConfig::default(),
        secret_canaries: Vec::new(),
    });
    assert!(matches!(fifth, Err(Error::Rpc(ErrorCode::QuotaExhausted))));

    // Idempotent stop on proc1 (second call sends 0 signals and still confirms).
    let stop1 = host.stop_process(&owner_sid, &proc1)?;
    assert_eq!(stop1.cleanup, ProcessCleanupStatus::Confirmed);
    let stop2 = host.stop_process(&owner_sid, &proc1)?;
    assert_eq!(stop2.cleanup, ProcessCleanupStatus::Confirmed);

    // Dropping AgentTreeTeardownGuard-backed session_guard terminates remaining 3 processes.
    {
        let _guard = host.session_guard(owner_sid.clone());
    }
    let summaries = host.list_processes(&owner_sid)?;
    assert_eq!(summaries.len(), 4);
    assert!(
        summaries
            .iter()
            .all(|s| s.status == hex_protocol::ManagedProcessStatus::Terminated)
    );

    // Tainted session cannot start new processes.
    host.mark_session_tainted(owner_sid.clone());
    let after_taint = host.start_process(StartProcRequest {
        session_id: owner_sid,
        workspace_scope_id: scope_id,
        generation: "g1".to_owned(),
        cwd: ws,
        cwd_rel: None,
        command: "sleep 5".to_owned(),
        ready_pattern: None,
        port_hint: None,
        env_config: ShellEnvConfig::default(),
        secret_canaries: Vec::new(),
    });
    assert!(matches!(after_taint, Err(Error::Denied)));
    Ok(())
}

#[test]
fn inv_ade_13_pty_wire_sanitizer_chunk_invariance_and_16kib_input() -> Test {
    // 1. Chunk-boundary invariance (1-byte == whole-frame) + OSC 52 / 1337 / DCS / APC strip.
    let raw = concat!(
        "\x1b[32mgreen\x1b[0m",
        "\x1b[2K",
        "\x1b]52;c;c2VjcmV0X2NsaXBib2FyZA==\x07",
        "\x1b]1337;SetUserVar=foo=YmFy\x1b\\",
        "\x1bP1+q544e\x1b\\",
        "\x1b_Gpayload\x1b\\",
        "\x1b]7501;done;0\x07",
        "plain-tail\r\n"
    );
    let mut whole_dec = Decoder::default();
    let whole_frame = whole_dec.feed_wire(raw.as_bytes(), LogicalTime::new(1));

    let mut byte_dec = Decoder::default();
    let mut byte_text = Vec::new();
    let mut byte_events = Vec::new();
    for &b in raw.as_bytes() {
        let f = byte_dec.feed_wire(&[b], LogicalTime::new(1));
        byte_text.extend_from_slice(&f.text);
        byte_events.extend(f.events);
    }
    assert_eq!(byte_text, whole_frame.text);
    let rendered = String::from_utf8(whole_frame.text)?;
    assert!(rendered.contains("\x1b[32mgreen\x1b[0m"));
    assert!(rendered.contains("\x1b[2K"));
    assert!(rendered.contains("plain-tail\r\n"));
    assert!(!rendered.contains("52;c;"));
    assert!(!rendered.contains("1337"));
    assert!(!rendered.contains("544e"));
    assert!(!rendered.contains("Gpayload"));
    assert!(!rendered.contains("7501"));
    assert!(byte_events.iter().any(|e| matches!(e, Event::Finished(0))));

    // 2. Real allowlisted interactive terminal + 16 KiB input limit check.
    let tmp = TempDir::new_in("/tmp")?;
    let ws = private_dir(tmp.path(), "pty-ws")?.canonicalize()?;
    let mut term = Terminal::managed_interactive(
        &ws,
        PtyDimensions { cols: 80, rows: 24 },
        Some("/bin/sh"),
        None,
    )?;
    assert_eq!(term.shell_name(), "sh");
    let input = term.input()?;
    let oversized = vec![b'a'; MAX_PTY_INPUT_BYTES + 1];
    assert!(matches!(input.send(&oversized), Err(Error::Invalid)));
    let _ = term.stop()?;
    Ok(())
}

#[test]
fn inv_ade_04_05_07_08_13_15_16_17_26_27_daemon_end_to_end() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::create_dir_all(ws.join("src"))?;
    fs::create_dir_all(ws.join("ignored_dir"))?;
    fs::write(ws.join("src/app.rs"), "pub fn run() -> u32 { 1 }\n")?;
    fs::write(ws.join("src/lib.rs"), "pub mod app;\n")?;
    fs::write(ws.join("ignored_dir/cache.log"), "ignored cache noise\n")?;
    // `.gitignore` negation `!.env` must NEVER override PrivacyShield blacklist!
    fs::write(ws.join(".gitignore"), "ignored_dir/\n!.env\n")?;
    fs::write(ws.join(".hexignore"), "custom_secret.txt\n")?;
    fs::write(ws.join(".env"), "TOP_SECRET_VALUE=env-never-expose\n")?;
    fs::write(
        ws.join("custom_secret.txt"),
        "TOP_SECRET_VALUE=hexignore-never-expose\n",
    )?;
    let outside = tmp.path().join("outside_secret.txt");
    fs::write(&outside, "OUTSIDE_SECRET_DATA\n")?;
    symlink(&outside, ws.join("escape_link.txt"))?;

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
        return Err("BindWorkspacePath failed".into());
    };
    let scope_id = scope
        .scope_id()
        .cloned()
        .ok_or("expected bound workspace")?;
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
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id.clone();

    // 1. ReadOnlyPlan blocks apply_patch, run_shell, proc_start, hex_browser_interact with 0 mutations.
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let ro_patch = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "try patch in read only",
        "apply_patch",
        &json!({ "op": "create", "rel_path": "src/forbidden.rs", "content": "pub fn x() {}\n" }),
        1,
    )?;
    assert!(
        !ws.join("src/forbidden.rs").exists(),
        "ReadOnlyPlan must perform 0 mutations: {ro_patch}"
    );

    let ro_shell = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "try shell in read only",
        "run_shell",
        &json!({ "command": "touch should_not_exist.txt" }),
        2,
    )?;
    assert!(
        !ws.join("should_not_exist.txt").exists(),
        "ReadOnlyPlan must block shell: {ro_shell}"
    );

    let ro_browser = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "try browser interact in read only",
        "hex_browser_interact",
        &json!({ "action": "click", "element_ref": "el-1" }),
        3,
    )?;
    assert!(
        ro_browser.to_lowercase().contains("denied") || ro_browser.to_lowercase().contains("read")
    );

    // ReadOnlyPlan also rejects WritePtyInput on a session-bound PTY.
    let ServerFrame::CommandAck {
        result: A::PtySessionStarted { pty },
        ..
    } = c.ping(cmd_frame(C::StartPtySession {
        session_id: Some(sid.clone()),
        workspace_scope_id: Some(scope_id.clone()),
        dimensions: PtyDimensions { cols: 80, rows: 24 },
        initial_label: Some("dev".into()),
    }))?
    else {
        return Err("StartPtySession failed".into());
    };
    assert!(pty.raw_ansi);
    assert_eq!(pty.title.as_deref(), Some("dev"));
    let ro_pty_write = c.ping(cmd_frame(C::WritePtyInput {
        pty_session_id: pty.pty_session_id.clone(),
        data: "echo hi\n".into(),
        lane: PtyInputLane::Standard,
    }))?;
    assert!(matches!(ro_pty_write, ServerFrame::Error { .. }));

    // 2. Switch to L2 WorkspaceAuto for read/list/find/grep/patch/shell/browser tests.
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L2,
        SessionPermissionMode::WorkspaceAuto,
    )?;

    // WritePtyInput rejects 16,385 B frame while accepting exact 16,384 B (16 KiB) payload intact!
    let too_big_pty = c.ping(cmd_frame(C::WritePtyInput {
        pty_session_id: pty.pty_session_id.clone(),
        data: "x".repeat(MAX_PTY_INPUT_BYTES + 1),
        lane: PtyInputLane::Standard,
    }))?;
    assert!(matches!(too_big_pty, ServerFrame::Error { .. }));
    let _ = c.ping(cmd_frame(C::TerminatePtySession {
        pty_session_id: pty.pty_session_id,
        force: true,
    }))?;

    let ServerFrame::CommandAck {
        result: A::PtySessionStarted { pty: pty16 },
        ..
    } = c.ping(cmd_frame(C::StartPtySession {
        session_id: Some(sid.clone()),
        workspace_scope_id: Some(scope_id.clone()),
        dimensions: PtyDimensions { cols: 80, rows: 24 },
        initial_label: None,
    }))?
    else {
        return Err("StartPtySession 16KiB failed".into());
    };
    let capture_cmd = "stty raw -echo; dd bs=1 count=16384 of=pty_16k.bin 2>/dev/null; exit 0\n";
    let _ = c.ping(cmd_frame(C::WritePtyInput {
        pty_session_id: pty16.pty_session_id.clone(),
        data: capture_cmd.into(),
        lane: PtyInputLane::Standard,
    }))?;
    wait_ms(120);
    let exact_16k: String = (0..MAX_PTY_INPUT_BYTES)
        .map(|i| (b'a' + (i % 26) as u8) as char)
        .collect();
    let mut sent_16k = 0usize;
    let send_deadline = Instant::now() + Duration::from_secs(5);
    while sent_16k < exact_16k.len() && Instant::now() < send_deadline {
        let ServerFrame::CommandAck {
            result: A::PtyInputAccepted { accepted_bytes, .. },
            ..
        } = c.ping(cmd_frame(C::WritePtyInput {
            pty_session_id: pty16.pty_session_id.clone(),
            data: exact_16k[sent_16k..].to_owned(),
            lane: PtyInputLane::Standard,
        }))?
        else {
            return Err("exact 16 KiB WritePtyInput failed".into());
        };
        sent_16k += accepted_bytes.get() as usize;
        if sent_16k < exact_16k.len() {
            wait_ms(10);
        }
    }
    assert_eq!(sent_16k, MAX_PTY_INPUT_BYTES);
    let pty_out_path = ws.join("pty_16k.bin");
    let wait_file = Instant::now() + Duration::from_secs(5);
    while fs::metadata(&pty_out_path).map_or(0, |m| m.len()) < MAX_PTY_INPUT_BYTES as u64
        && Instant::now() < wait_file
    {
        wait_ms(25);
    }
    assert_eq!(fs::read_to_string(&pty_out_path)?, exact_16k);
    fs::remove_file(&pty_out_path)?;
    let _ = c.ping(cmd_frame(C::TerminatePtySession {
        pty_session_id: pty16.pty_session_id,
        force: true,
    }))?;

    // list_dir honors .gitignore + PrivacyShield and never leaks .env / custom_secret / escape_link.
    let list_out = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "list workspace",
        "list_dir",
        &json!({ "rel_dir": ".", "max_depth": 2, "max_entries": 50 }),
        4,
    )?;
    assert!(list_out.contains("src/app.rs"));
    assert!(!list_out.contains("ignored_dir"));
    assert!(!list_out.contains(".env"));
    assert!(!list_out.contains("custom_secret.txt"));
    assert!(!list_out.contains("escape_link.txt"));

    // find_files returns matching .rs files only, never restricted entries.
    let find_out = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "find rust files",
        "find_files",
        &json!({ "glob": "*.rs", "max_results": 20 }),
        5,
    )?;
    assert!(find_out.contains("src/app.rs"));
    assert!(find_out.contains("src/lib.rs"));
    assert!(!find_out.contains(".env"));

    // grep_files skips .env (even with `!.env` in .gitignore!) and .hexignore files.
    let grep_out = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "grep secret",
        "grep_files",
        &json!({ "query": "TOP_SECRET_VALUE" }),
        6,
    )?;
    assert!(!grep_out.contains("env-never-expose"));
    assert!(!grep_out.contains("hexignore-never-expose"));
    assert!(!grep_out.contains(".env"));
    assert!(!grep_out.contains("custom_secret.txt"));

    // apply_patch preflight failure (mixed valid create + forbidden .env) publishes 0 files!
    let bad_batch = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "mixed invalid batch",
        "apply_patch",
        &json!({
            "files": [
                { "op": "create", "rel_path": "src/never_created.rs", "content": "pub fn no() {}\n" },
                { "op": "modify", "rel_path": ".env", "hunks": [{ "old_lines": ["TOP_SECRET_VALUE=env-never-expose"], "new_lines": ["X=1"] }] }
            ]
        }),
        7,
    )?;
    assert!(
        !ws.join("src/never_created.rs").exists(),
        "preflight failure must publish 0 files: {bad_batch}"
    );

    // apply_patch valid multi-file batch: create nested file + modify src/app.rs atomically.
    let good_batch = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "valid batch",
        "apply_patch",
        &json!({
            "files": [
                { "op": "create", "rel_path": "src/sub/added.rs", "content": "pub fn added() -> u32 { 2 }\n" },
                { "op": "modify", "rel_path": "src/app.rs", "hunks": [{ "old_lines": ["pub fn run() -> u32 { 1 }"], "new_lines": ["pub fn run() -> u32 { 42 }"] }] }
            ]
        }),
        8,
    )?;
    assert!(
        good_batch.contains("Committed patch batch"),
        "unexpected batch result: {good_batch}"
    );
    assert_eq!(
        fs::read_to_string(ws.join("src/sub/added.rs"))?,
        "pub fn added() -> u32 { 2 }\n"
    );
    assert_eq!(
        fs::read_to_string(ws.join("src/app.rs"))?,
        "pub fn run() -> u32 { 42 }\n"
    );

    // apply_patch approved DirectLlm delete + fail-closed hardlink (nlink>1) & .hexignore delete (`INV-ADE-04, 05`).
    fs::write(ws.join("src/to_delete.rs"), "pub fn old() {}\n")?;
    fs::write(ws.join("src/hardlink_a.rs"), "pub fn hl() {}\n")?;
    fs::hard_link(ws.join("src/hardlink_a.rs"), ws.join("src/hardlink_b.rs"))?;

    // Deleting .hexignore fails closed immediately before approval!
    let del_hexignore = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "delete hexignore",
        "apply_patch",
        &json!({ "op": "delete", "rel_path": ".hexignore" }),
        81,
    )?;
    assert!(
        ws.join(".hexignore").exists(),
        "hexignore deleted: {del_hexignore}"
    );

    // Approved DirectLlm delete on regular single-link file succeeds!
    send_msg(&mut c, &sid, "delete obsolete file")?;
    let (mut io_d1, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io_d1,
        "call-del-ok",
        "apply_patch",
        &json!({ "op": "delete", "rel_path": "src/to_delete.rs" }),
        82,
    )?;
    drop(io_d1);
    let (del_aid, _) = wait_for_tool_approval_entry(&mut c, &sid)?;
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: sid.clone(),
        approval_id: del_aid,
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: None,
    }))?
    else {
        return Err("ResolveToolApproval for delete failed".into());
    };
    let (mut io_d2, body_d2) = accept_http_json(&listener)?;
    let del_res = last_tool_result(&body_d2);
    assert!(
        del_res.contains("Committed patch batch"),
        "delete failed: {del_res}"
    );
    assert!(!ws.join("src/to_delete.rs").exists());
    send_sse_text(&mut io_d2, "deleted cleanly", 83)?;
    wait_idle(&mut c, &sid)?;

    // Approved DirectLlm delete on nlink > 1 hardlink MUST fail closed with 0 deletions!
    send_msg(&mut c, &sid, "delete hardlink file")?;
    let (mut io_h1, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io_h1,
        "call-del-hl",
        "apply_patch",
        &json!({ "op": "delete", "rel_path": "src/hardlink_a.rs" }),
        84,
    )?;
    drop(io_h1);
    let (hl_aid, _) = wait_for_tool_approval_entry(&mut c, &sid)?;
    let ServerFrame::CommandAck {
        result: A::ToolApprovalResolved { .. },
        ..
    } = c.ping(cmd_frame(C::ResolveToolApproval {
        session_id: sid.clone(),
        approval_id: hl_aid,
        resolution: ToolApprovalResolution::ApprovedOnce,
        note: None,
        host_approval_receipt_id: None,
    }))?
    else {
        return Err("ResolveToolApproval for hardlink delete failed".into());
    };
    let (mut io_h2, body_h2) = accept_http_json(&listener)?;
    let hl_res = last_tool_result(&body_h2);
    assert!(
        ws.join("src/hardlink_a.rs").exists() && ws.join("src/hardlink_b.rs").exists(),
        "hardlink delete must fail closed: {hl_res}"
    );
    send_sse_text(&mut io_h2, "hardlink rejected", 85)?;
    wait_idle(&mut c, &sid)?;

    // run_shell preserves LC_ALL=C, CARGO_HOME, and trusted toolchain PATH while stripping secrets!
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L3,
        SessionPermissionMode::FullAutonomy,
    )?;
    let expected_cargo_home = home.canonicalize()?.join(".cargo");
    let check_cmd = format!(
        "if [ \"$CARGO_HOME\" = '{}' ]; then CH_OK=YES; else CH_OK=NO; fi; \
         printf 'LC=%s\\nCH_OK=%s\\nTOOL=%s\\nO=%s\\nA=%s\\nW=%s\\nG=%s\\n' \
         \"$LC_ALL\" \"$CH_OK\" \"$(hex_fake_toolchain)\" \
         \"$OPENAI_API_KEY\" \"$ANTHROPIC_API_KEY\" \"$AWS_SECRET_ACCESS_KEY\" \"$GH_TOKEN\"",
        expected_cargo_home.display()
    );
    let blocked = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "reject the workspace-external comparison",
        "run_shell",
        &json!({ "command": check_cmd }),
        109,
    )?;
    assert_eq!(blocked, "Replacement denied by PrivacyShield");
    let shell_out = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "inspect env and toolchain",
        "run_shell",
        &json!({ "command": "hex_fake_toolchain" }),
        9,
    )?;
    assert!(
        shell_out.contains("LC=C\nCH_OK=YES\nTOOL=FAKE_TOOLCHAIN_OK\nO=\nA=\nW=\nG="),
        "toolchain env or secret scrub failed: {shell_out}"
    );
    assert!(!shell_out.contains("SHOULD-BE-SCRUBBED"));

    // hex_browser_open fails closed by default against metadata IP and unregistered loopback port.
    let browser_meta = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "open metadata ip",
        "hex_browser_open",
        &json!({ "url": "http://169.254.169.254/latest/meta-data" }),
        10,
    )?;
    assert!(!browser_meta.contains("ami-id"));
    assert!(
        browser_meta.to_lowercase().contains("egress")
            || browser_meta.to_lowercase().contains("disabled")
            || browser_meta.to_lowercase().contains("denied"),
        "expected fail-closed browser refusal: {browser_meta}"
    );

    // Legacy <= 48 KiB ReadWorkspaceFile / WriteWorkspaceFile + CAS Conflict regression (`INV-ADE-26, 27`).
    let ServerFrame::QueryResult {
        result: R::WorkspaceFileContent { file },
        ..
    } = c.ping(query_frame(Q::ReadWorkspaceFile {
        session_id: sid.clone(),
        scope_id: scope_id.clone(),
        rel_path: "src/app.rs".into(),
        max_bytes: None,
    }))?
    else {
        return Err("ReadWorkspaceFile failed".into());
    };
    assert_eq!(file.content_utf8, "pub fn run() -> u32 { 42 }\n");
    let stale_write = c.ping(cmd_frame(C::WriteWorkspaceFile {
        session_id: sid,
        scope_id,
        rel_path: "src/app.rs".into(),
        content_utf8: "pub fn stale() {}\n".into(),
        expected_sha256: Some(Sha256Hex::new("0".repeat(64))),
    }))?;
    assert!(matches!(
        stale_write,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));
    assert_eq!(
        fs::read_to_string(ws.join("src/app.rs"))?,
        file.content_utf8
    );
    assert!(!file.sha256.as_str().is_empty());

    daemon.shutdown()
}

fn wait_for_tool_approval_entry(
    c: &mut Client,
    session_id: &SessionId,
) -> Test<(ToolApprovalId, NeedsYouEntry)> {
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
        wait_ms(15);
    }
}

fn b64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn b64_decode(input: &str) -> Test<Vec<u8>> {
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bytes = input.as_bytes();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for q in bytes.as_chunks::<4>().0 {
        let a = val(q[0]).ok_or("bad b64")?;
        let b = val(q[1]).ok_or("bad b64")?;
        let pad1 = q[2] == b'=';
        let pad2 = q[3] == b'=';
        let c = if pad1 { 0 } else { val(q[2]).ok_or("bad b64")? };
        let d = if pad2 { 0 } else { val(q[3]).ok_or("bad b64")? };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        if !pad1 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if !pad2 {
            out.push((n & 0xff) as u8);
        }
    }
    Ok(out)
}

#[test]
fn inv_ade_06_09_10_real_http_server_port_hint_and_session_teardown_e2e() -> Test {
    let tmp = TempDir::new_in("/tmp")?;
    let home = private_dir(tmp.path(), "home")?;
    let ws = private_dir(tmp.path(), "ws")?;
    fs::write(ws.join("index.txt"), "hello-ade-http\n")?;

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
        return Err("BindWorkspacePath failed".into());
    };
    let scope_id = scope.scope_id().cloned().ok_or("expected bound scope")?;
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: scope.clone(),
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id.clone();

    // Reserve a free loopback port and immediately drop the probe listener.
    let probe = TcpListener::bind("127.0.0.1:0")?;
    let port = probe.local_addr()?.port();
    drop(probe);

    // 1. Start a REAL local loopback Python HTTP server over UDS with `port_hint`.
    let py_cmd = format!(
        "python3 -u -c \"import http.server, socketserver; \
         socketserver.TCPServer.allow_reuse_address = True; \
         s = socketserver.TCPServer(('127.0.0.1', {port}), http.server.SimpleHTTPRequestHandler); \
         print('HTTP_READY_{port}', flush=True); s.serve_forever()\""
    );
    let ServerFrame::CommandAck {
        result: A::ManagedProcessStarted { process, .. },
        ..
    } = c.ping(cmd_frame(C::StartManagedProcess {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        command: py_cmd.clone(),
        ready_pattern: Some(format!("HTTP_READY_{port}")),
        port_hint: Some(port),
        cwd_rel: None,
    }))?
    else {
        return Err("StartManagedProcess HTTP server failed".into());
    };
    let proc_id = process.proc_id.clone();

    // 2. Verify real HTTP loopback response (`200 OK` + body).
    let http_deadline = Instant::now() + Duration::from_secs(6);
    let mut http_resp = String::new();
    while Instant::now() < http_deadline {
        if let Ok(mut conn) = TcpStream::connect(("127.0.0.1", port)) {
            conn.set_read_timeout(Some(Duration::from_secs(2)))?;
            conn.write_all(b"GET /index.txt HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")?;
            let _ = conn.read_to_string(&mut http_resp);
            if http_resp.contains("hello-ade-http") {
                break;
            }
        }
        wait_ms(40);
    }
    assert!(
        http_resp.contains("200 OK") && http_resp.contains("hello-ade-http"),
        "expected live HTTP server response: {http_resp}"
    );

    // 3. Real `Q::ListManagedPorts` (`ulimit -n 256; exec /usr/sbin/lsof`) discovers `port`!
    let ServerFrame::QueryResult {
        result: R::ManagedPortList { ports, .. },
        ..
    } = c.ping(query_frame(Q::ListManagedPorts {
        session_id: sid.clone(),
    }))?
    else {
        return Err("ListManagedPorts failed".into());
    };
    assert!(
        ports
            .iter()
            .any(|p| p.port == port && p.proc_id.as_ref() == Some(&proc_id)),
        "expected lsof port scan to discover {port}: {ports:?}"
    );

    // 4. `port_hint` pre-check rejects starting a second process on occupied `port` (0 extra spawns!).
    let occupied = c.ping(cmd_frame(C::StartManagedProcess {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        command: "sleep 30".into(),
        ready_pattern: None,
        port_hint: Some(port),
        cwd_rel: None,
    }))?;
    assert!(matches!(
        occupied,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));
    let ServerFrame::QueryResult {
        result: R::ManagedProcessList { processes, .. },
        ..
    } = c.ping(query_frame(Q::ListManagedProcesses {
        session_id: sid.clone(),
    }))?
    else {
        return Err("ListManagedProcesses failed".into());
    };
    assert_eq!(processes.len(), 1);

    // 5. Incremental `Q::ReadManagedProcessLog` returns monotonic cursor & startup log,
    // then reading from `next_cursor` after a second HTTP request yields strictly the new delta!
    let ServerFrame::QueryResult {
        result:
            R::ManagedProcessLog {
                log_chunk,
                next_cursor,
                redacted,
                ..
            },
        ..
    } = c.ping(query_frame(Q::ReadManagedProcessLog {
        session_id: sid.clone(),
        proc_id: proc_id.clone(),
        cursor: SafeU64::ZERO,
        max_bytes: Some(4096),
    }))?
    else {
        return Err("ReadManagedProcessLog failed".into());
    };
    assert!(redacted);
    assert!(log_chunk.contains(&format!("HTTP_READY_{port}")));
    assert!(next_cursor.get() >= log_chunk.len() as u64);

    // Trigger a second distinct HTTP request so the server logs a new request line.
    if let Ok(mut conn2) = TcpStream::connect(("127.0.0.1", port)) {
        conn2.set_read_timeout(Some(Duration::from_secs(2)))?;
        conn2.write_all(b"GET /r3_incremental_probe HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")?;
        let mut sink = String::new();
        let _ = conn2.read_to_string(&mut sink);
    }
    let delta_deadline = Instant::now() + Duration::from_secs(4);
    let mut cur_cursor = next_cursor;
    let mut delta_buf = String::new();
    while Instant::now() < delta_deadline {
        let ServerFrame::QueryResult {
            result:
                R::ManagedProcessLog {
                    log_chunk: delta_chunk,
                    next_cursor: advanced,
                    ..
                },
            ..
        } = c.ping(query_frame(Q::ReadManagedProcessLog {
            session_id: sid.clone(),
            proc_id: proc_id.clone(),
            cursor: cur_cursor,
            max_bytes: Some(4096),
        }))?
        else {
            return Err("ReadManagedProcessLog incremental failed".into());
        };
        assert!(advanced.get() >= cur_cursor.get());
        cur_cursor = advanced;
        delta_buf.push_str(&delta_chunk);
        if delta_buf.contains("r3_incremental_probe") {
            break;
        }
        wait_ms(40);
    }
    assert!(
        delta_buf.contains("r3_incremental_probe"),
        "expected incremental log delta to contain second HTTP probe: {delta_buf:?}"
    );
    assert!(
        !delta_buf.contains(&format!("HTTP_READY_{port}")),
        "incremental read from next_cursor must not replay earlier startup bytes"
    );
    assert!(cur_cursor.get() > next_cursor.get());

    // 6. Real `C::DeleteSession` cascades `AgentTreeTeardownGuard` -> kills PGID & releases TCP port!
    let ServerFrame::CommandAck {
        result: A::SessionDeleted { .. },
        ..
    } = c.ping(cmd_frame(C::DeleteSession { session_id: sid }))?
    else {
        return Err("DeleteSession failed".into());
    };
    let rebound = TcpListener::bind(("127.0.0.1", port))?;
    drop(rebound);

    // 7. Real `C::UnbindWorkspace` also tears down managed processes & releases TCP port!
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session: s2 },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot {
            bot_id: bot_id.clone(),
        },
        workspace: scope,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("CreateSession s2 failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::ManagedProcessStarted { .. },
        ..
    } = c.ping(cmd_frame(C::StartManagedProcess {
        session_id: s2.session_id.clone(),
        workspace_scope_id: scope_id.clone(),
        command: py_cmd.clone(),
        ready_pattern: Some(format!("HTTP_READY_{port}")),
        port_hint: Some(port),
        cwd_rel: None,
    }))?
    else {
        return Err("StartManagedProcess s2 failed".into());
    };
    let wait_bind = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(("127.0.0.1", port)).is_err() && Instant::now() < wait_bind {
        wait_ms(30);
    }
    let ServerFrame::CommandAck {
        result: A::WorkspaceUnbound { .. },
        ..
    } = c.ping(cmd_frame(C::UnbindWorkspace {
        workspace_scope_id: scope_id,
    }))?
    else {
        return Err("UnbindWorkspace failed".into());
    };
    let rebound2 = TcpListener::bind(("127.0.0.1", port))?;
    drop(rebound2);

    // 8. Real `C::CancelTurn` gating & async teardown path (`wire/mod.rs:752-778`):
    //    - Nonexistent TurnId & already-finished TurnId MUST NOT tear down live session processes;
    //    - Real active in-flight TurnId cancels cleanly (`TurnCancelAck` + `TurnCancelled`) AND
    //      tears down the HTTP server PGID & releases its TCP port!
    let ServerFrame::CommandAck {
        result: A::WorkspaceBound { scope: scope3 },
        ..
    } = c.ping(cmd_frame(C::BindWorkspacePath {
        raw_path: ws.to_str().ok_or("ws")?.into(),
    }))?
    else {
        return Err("BindWorkspacePath s3 failed".into());
    };
    let scope3_id = scope3.scope_id().cloned().ok_or("expected scope3")?;
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session: s3 },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope3,
        title: None,
        is_instant: false,
    }))?
    else {
        return Err("CreateSession s3 failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::ManagedProcessStarted { process: p3, .. },
        ..
    } = c.ping(cmd_frame(C::StartManagedProcess {
        session_id: s3.session_id.clone(),
        workspace_scope_id: scope3_id,
        command: py_cmd,
        ready_pattern: Some(format!("HTTP_READY_{port}")),
        port_hint: Some(port),
        cwd_rel: None,
    }))?
    else {
        return Err("StartManagedProcess s3 failed".into());
    };
    let wait_s3 = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(("127.0.0.1", port)).is_err() && Instant::now() < wait_s3 {
        wait_ms(30);
    }
    let assert_s3_http_alive = |client: &mut Client| -> Test {
        assert!(
            TcpListener::bind(("127.0.0.1", port)).is_err(),
            "HTTP server port {port} must remain occupied"
        );
        let mut probe_conn = TcpStream::connect(("127.0.0.1", port))?;
        probe_conn.set_read_timeout(Some(Duration::from_secs(2)))?;
        probe_conn.write_all(b"GET /index.txt HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")?;
        let mut body = String::new();
        let _ = probe_conn.read_to_string(&mut body);
        assert!(
            body.contains("200 OK") && body.contains("hello-ade-http"),
            "expected live HTTP server response: {body}"
        );
        let ServerFrame::QueryResult {
            result: R::ManagedPortList { ports, .. },
            ..
        } = client.ping(query_frame(Q::ListManagedPorts {
            session_id: s3.session_id.clone(),
        }))?
        else {
            return Err("ListManagedPorts s3 failed".into());
        };
        assert!(
            ports
                .iter()
                .any(|p| p.port == port && p.proc_id.as_ref() == Some(&p3.proc_id)),
            "expected port {port} owned by {} to remain listed: {ports:?}",
            p3.proc_id
        );
        Ok(())
    };
    assert_s3_http_alive(&mut c)?;

    // 8a. Negative control: nonexistent TurnId is rejected and triggers ZERO teardown!
    let bogus_cancel = c.ping(cmd_frame(C::CancelTurn {
        session_id: s3.session_id.clone(),
        turn_id: TurnId::new(fresh_id()),
    }))?;
    assert!(
        matches!(bogus_cancel, ServerFrame::Error { .. }),
        "nonexistent TurnId cancel must fail: {bogus_cancel:?}"
    );
    wait_ms(150);
    assert_s3_http_alive(&mut c)?;

    // 8b. Negative control: already-finished real TurnId is rejected and triggers ZERO teardown!
    let ServerFrame::CommandAck {
        result:
            A::MessageAccepted {
                dispatched_turn_ids: done_turns,
                ..
            },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: s3.session_id.clone(),
        text: "complete cleanly before cancel".into(),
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
        return Err("SendMessage finished-turn probe failed".into());
    };
    let finished_turn_id = done_turns
        .into_iter()
        .next()
        .ok_or("expected dispatched finished_turn_id")?;
    let (mut io_done, _) = accept_http_json(&listener)?;
    send_sse_text(&mut io_done, "finished turn reply", 81)?;
    wait_idle(&mut c, &s3.session_id)?;
    let stale_cancel = c.ping(cmd_frame(C::CancelTurn {
        session_id: s3.session_id.clone(),
        turn_id: finished_turn_id,
    }))?;
    assert!(
        matches!(stale_cancel, ServerFrame::Error { .. }),
        "already-finished TurnId cancel must fail: {stale_cancel:?}"
    );
    wait_ms(150);
    assert_s3_http_alive(&mut c)?;

    // 8c. Positive control: real active in-flight TurnId cancels cleanly (`TurnCancelAck` +
    // `TurnCancelled` terminal state) AND cascades async teardown until TCP port releases!
    let ServerFrame::CommandAck {
        result:
            A::MessageAccepted {
                dispatched_turn_ids: live_turns,
                ..
            },
        ..
    } = c.ping(cmd_frame(C::SendMessage {
        retire_queued_item_id: None,
        session_id: s3.session_id.clone(),
        text: "hold active turn for cancel".into(),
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
        return Err("SendMessage active-turn probe failed".into());
    };
    let active_turn_id = live_turns
        .into_iter()
        .next()
        .ok_or("expected dispatched active_turn_id")?;
    let (_io_inflight, _) = accept_http_json(&listener)?;
    let ServerFrame::QueryResult {
        result: R::SessionLoaded {
            snapshot: live_snap,
        },
        ..
    } = c.ping(query_frame(Q::LoadSession {
        session_id: s3.session_id.clone(),
        since_seq: None,
        limit: Some(0),
    }))?
    else {
        return Err("LoadSession active turn check failed".into());
    };
    assert!(live_snap.summary.is_running);
    assert!(
        live_snap
            .active_turns
            .iter()
            .any(|t| t.turn_id == active_turn_id),
        "expected active_turn_id {active_turn_id} in active_turns"
    );

    let cancel_ack = c.ping(cmd_frame(C::CancelTurn {
        session_id: s3.session_id.clone(),
        turn_id: active_turn_id.clone(),
    }))?;
    assert!(
        matches!(
            &cancel_ack,
            ServerFrame::CommandAck {
                result: A::TurnCancelAck {
                    session_id,
                    turn_id,
                    ..
                },
                ..
            } if session_id == &s3.session_id && turn_id == &active_turn_id
        ),
        "expected TurnCancelAck for active turn {active_turn_id}: {cancel_ack:?}"
    );
    wait_idle(&mut c, &s3.session_id)?;

    let db_path = home.canonicalize()?.join(".hexagon/v2/db/main.sqlite");
    let ro_conn = rusqlite::Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut stmt = ro_conn.prepare("SELECT body FROM wire_log")?;
    let mut saw_cancelled_terminal = false;
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let body = row?;
        if let Ok(StreamPayload::SessionDelta {
            delta:
                StreamDeltaEvent::TurnCancelled {
                    session_id,
                    turn_id,
                    ..
                },
        }) = serde_json::from_str::<StreamPayload>(&body)
            && session_id == s3.session_id
            && turn_id == active_turn_id
        {
            saw_cancelled_terminal = true;
            break;
        }
    }
    drop(stmt);
    drop(ro_conn);
    assert!(
        saw_cancelled_terminal,
        "expected durable StreamDeltaEvent::TurnCancelled for {active_turn_id}"
    );

    let release_deadline = Instant::now() + Duration::from_secs(5);
    let mut released = false;
    while Instant::now() < release_deadline {
        if let Ok(rebound3) = TcpListener::bind(("127.0.0.1", port)) {
            drop(rebound3);
            released = true;
            break;
        }
        wait_ms(40);
    }
    assert!(
        released,
        "accepted CancelTurn async teardown must kill HTTP server PGID and release port {port}"
    );
    let ServerFrame::QueryResult {
        result: R::ManagedPortList {
            ports: after_ports, ..
        },
        ..
    } = c.ping(query_frame(Q::ListManagedPorts {
        session_id: s3.session_id,
    }))?
    else {
        return Err("ListManagedPorts after CancelTurn failed".into());
    };
    assert!(after_ports.is_empty());
    drop(_io_inflight);

    daemon.shutdown()
}

#[test]
fn inv_ade_26_27_real_wire_two_mib_chunked_e2e() -> Test {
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
        return Err("BindWorkspacePath failed".into());
    };
    let scope_id = scope.scope_id().cloned().ok_or("expected bound scope")?;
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
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id.clone();

    // 1. ReadOnlyPlan rejects BeginWorkspaceFileWrite.
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L0,
        SessionPermissionMode::ReadOnlyPlan,
    )?;
    let ro_begin = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "ro.txt".into(),
        total_bytes: SafeU64::new(4).map_err(|_| "safe")?,
        expected_sha256: None,
    }))?;
    assert!(matches!(ro_begin, ServerFrame::Error { .. }));

    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L2,
        SessionPermissionMode::WorkspaceAuto,
    )?;

    // 2. 2 MiB + 1 B rejected; exact 2 MiB (2,097,152 B) real UDS write + read roundtrip passes!
    let over_begin = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "over.txt".into(),
        total_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES + 1).map_err(|_| "safe")?,
        expected_sha256: None,
    }))?;
    assert!(matches!(over_begin, ServerFrame::Error { .. }));

    let big = "Z".repeat(MAX_CHUNKED_FILE_BYTES as usize);
    let big_sha = Sha256Hex::new(hex_core::sha256(big.as_bytes()).to_hex());
    let ServerFrame::CommandAck {
        result: A::WorkspaceFileWriteBegun { upload_id, .. },
        ..
    } = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "two_mib.txt".into(),
        total_bytes: SafeU64::new(MAX_CHUNKED_FILE_BYTES).map_err(|_| "safe")?,
        expected_sha256: None,
    }))?
    else {
        return Err("BeginWorkspaceFileWrite 2MiB failed".into());
    };
    let mut off = 0u64;
    for chunk in big.as_bytes().chunks(MAX_FILE_CHUNK_BYTES as usize) {
        let ServerFrame::CommandAck {
            result: A::WorkspaceFileChunkAppended { received_bytes, .. },
            ..
        } = c.ping(cmd_frame(C::AppendWorkspaceFileChunk {
            session_id: sid.clone(),
            upload_id: upload_id.clone(),
            offset_bytes: SafeU64::new(off).map_err(|_| "safe")?,
            chunk_base64: b64_encode(chunk),
        }))?
        else {
            return Err("AppendWorkspaceFileChunk failed".into());
        };
        off += chunk.len() as u64;
        assert_eq!(received_bytes.get(), off);
    }
    let ServerFrame::CommandAck {
        result:
            A::WorkspaceFileWriteCommitted {
                sha256,
                bytes_written,
                ..
            },
        ..
    } = c.ping(cmd_frame(C::CommitWorkspaceFileWrite {
        session_id: sid.clone(),
        upload_id,
        expected_sha256: None,
        content_sha256: big_sha.clone(),
    }))?
    else {
        return Err("CommitWorkspaceFileWrite 2MiB failed".into());
    };
    assert_eq!(sha256, big_sha);
    assert_eq!(bytes_written.get(), MAX_CHUNKED_FILE_BYTES);

    // Real UDS `Q::ReadWorkspaceFileChunk` roundtrip over all 64 chunks!
    let mut read_off = 0u64;
    let mut reassembled = Vec::with_capacity(MAX_CHUNKED_FILE_BYTES as usize);
    loop {
        let ServerFrame::QueryResult {
            result:
                R::WorkspaceFileChunk {
                    chunk_base64,
                    total_bytes,
                    sha256: rsha,
                    eof,
                    ..
                },
            ..
        } = c.ping(query_frame(Q::ReadWorkspaceFileChunk {
            session_id: sid.clone(),
            workspace_scope_id: scope_id.clone(),
            rel_path: "two_mib.txt".into(),
            offset_bytes: SafeU64::new(read_off).map_err(|_| "safe")?,
            max_bytes: MAX_FILE_CHUNK_BYTES,
        }))?
        else {
            return Err("ReadWorkspaceFileChunk failed".into());
        };
        assert_eq!(total_bytes.get(), MAX_CHUNKED_FILE_BYTES);
        assert_eq!(rsha, big_sha);
        let decoded = b64_decode(&chunk_base64)?;
        reassembled.extend_from_slice(&decoded);
        read_off += decoded.len() as u64;
        if eof {
            break;
        }
    }
    assert_eq!(reassembled.len(), MAX_CHUNKED_FILE_BYTES as usize);
    assert_eq!(hex_core::sha256(&reassembled).to_hex(), big_sha.as_str());

    // 3. Same-session two-client interleaved chunked reads across version mutation (`INV-ADE-26`):
    // Client 1 reads V1 offset 0 -> file mutates to V2 -> Client 2 reads V2 offset 0 ->
    // Client 1 MUST fail with Conflict (never V2 bytes!), Client 2 finishes V2 cleanly,
    // and post-EOF `offset > 0` fails closed with Conflict!
    let mut c2 = daemon.connect()?;
    let drift_v1 = "A".repeat(70_000);
    let drift_v2 = "B".repeat(70_000);
    let drift_v2_sha = Sha256Hex::new(hex_core::sha256(drift_v2.as_bytes()).to_hex());
    fs::write(ws.join("drift_wire.txt"), &drift_v1)?;
    let ServerFrame::QueryResult {
        result: R::WorkspaceFileChunk { eof: eof0, .. },
        ..
    } = c.ping(query_frame(Q::ReadWorkspaceFileChunk {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "drift_wire.txt".into(),
        offset_bytes: SafeU64::ZERO,
        max_bytes: MAX_FILE_CHUNK_BYTES,
    }))?
    else {
        return Err("first drift chunk failed".into());
    };
    assert!(!eof0);
    fs::write(ws.join("drift_wire.txt"), &drift_v2)?;
    let mut c2_buf = Vec::new();
    let ServerFrame::QueryResult {
        result:
            R::WorkspaceFileChunk {
                chunk_base64: c2_b0,
                sha256: c2_sha0,
                eof: c2_eof0,
                ..
            },
        ..
    } = c2.ping(query_frame(Q::ReadWorkspaceFileChunk {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "drift_wire.txt".into(),
        offset_bytes: SafeU64::ZERO,
        max_bytes: MAX_FILE_CHUNK_BYTES,
    }))?
    else {
        return Err("c2 offset 0 chunk failed".into());
    };
    assert!(!c2_eof0);
    assert_eq!(c2_sha0, drift_v2_sha);
    c2_buf.extend_from_slice(&b64_decode(&c2_b0)?);

    // Client 1 resumes at offset 32 KiB: MUST fail closed with Conflict (NOT overwritten by c2!).
    let drifted = c.ping(query_frame(Q::ReadWorkspaceFileChunk {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "drift_wire.txt".into(),
        offset_bytes: SafeU64::new(u64::from(MAX_FILE_CHUNK_BYTES)).map_err(|_| "safe")?,
        max_bytes: MAX_FILE_CHUNK_BYTES,
    }))?;
    assert!(matches!(
        drifted,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));

    // Client 2 finishes reading V2 cleanly to EOF!
    loop {
        let off_now = c2_buf.len() as u64;
        let ServerFrame::QueryResult {
            result:
                R::WorkspaceFileChunk {
                    chunk_base64,
                    sha256,
                    eof,
                    ..
                },
            ..
        } = c2.ping(query_frame(Q::ReadWorkspaceFileChunk {
            session_id: sid.clone(),
            workspace_scope_id: scope_id.clone(),
            rel_path: "drift_wire.txt".into(),
            offset_bytes: SafeU64::new(off_now).map_err(|_| "safe")?,
            max_bytes: MAX_FILE_CHUNK_BYTES,
        }))?
        else {
            return Err("c2 continuation chunk failed".into());
        };
        assert_eq!(sha256, drift_v2_sha);
        c2_buf.extend_from_slice(&b64_decode(&chunk_base64)?);
        if eof {
            break;
        }
    }
    assert_eq!(c2_buf, drift_v2.as_bytes());
    // Post-EOF `offset > 0` read MUST fail closed with Conflict!
    let post_eof = c2.ping(query_frame(Q::ReadWorkspaceFileChunk {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "drift_wire.txt".into(),
        offset_bytes: SafeU64::new(u64::from(MAX_FILE_CHUNK_BYTES)).map_err(|_| "safe")?,
        max_bytes: MAX_FILE_CHUNK_BYTES,
    }))?;
    assert!(matches!(
        post_eof,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));

    // 4. Immutable Begin CAS baseline: Commit cannot swap/spoof expected_sha256, and
    // conflict backup durably preserves the spoof candidate's exact bytes!
    fs::write(ws.join("cas_wire.txt"), "base_wire\n")?;
    let base_sha = Sha256Hex::new(hex_core::sha256(b"base_wire\n").to_hex());
    let ServerFrame::CommandAck {
        result: A::WorkspaceFileWriteBegun {
            upload_id: u_spoof, ..
        },
        ..
    } = c.ping(cmd_frame(C::BeginWorkspaceFileWrite {
        session_id: sid.clone(),
        workspace_scope_id: scope_id.clone(),
        rel_path: "cas_wire.txt".into(),
        total_bytes: SafeU64::new(6).map_err(|_| "safe")?,
        expected_sha256: Some(Sha256Hex::new("0".repeat(64))),
    }))?
    else {
        return Err("Begin spoof upload failed".into());
    };
    let _ = c.ping(cmd_frame(C::AppendWorkspaceFileChunk {
        session_id: sid.clone(),
        upload_id: u_spoof.clone(),
        offset_bytes: SafeU64::ZERO,
        chunk_base64: b64_encode(b"spoof\n"),
    }))?;
    let spoof_commit = c.ping(cmd_frame(C::CommitWorkspaceFileWrite {
        session_id: sid.clone(),
        upload_id: u_spoof.clone(),
        expected_sha256: Some(base_sha.clone()),
        content_sha256: Sha256Hex::new(hex_core::sha256(b"spoof\n").to_hex()),
    }))?;
    assert!(matches!(
        spoof_commit,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));
    assert_eq!(fs::read_to_string(ws.join("cas_wire.txt"))?, "base_wire\n");

    // 5. Two clients starting from SAME Begin baseline -> strictly 1 ok + 1 Conflict, and
    // losing client's saved conflict copy matches its exact uploaded payload byte-for-byte!
    let mut uploads: Vec<(WorkspaceUploadId, String, Sha256Hex)> = Vec::new();
    for idx in 0..2u8 {
        let body = format!("client_{idx}_body\n");
        let body_sha = Sha256Hex::new(hex_core::sha256(body.as_bytes()).to_hex());
        let client = if idx == 0 { &mut c } else { &mut c2 };
        let ServerFrame::CommandAck {
            result: A::WorkspaceFileWriteBegun { upload_id, .. },
            ..
        } = client.ping(cmd_frame(C::BeginWorkspaceFileWrite {
            session_id: sid.clone(),
            workspace_scope_id: scope_id.clone(),
            rel_path: "cas_wire.txt".into(),
            total_bytes: SafeU64::new(body.len() as u64).map_err(|_| "safe")?,
            expected_sha256: Some(base_sha.clone()),
        }))?
        else {
            return Err("Begin concurrent CAS failed".into());
        };
        let _ = client.ping(cmd_frame(C::AppendWorkspaceFileChunk {
            session_id: sid.clone(),
            upload_id: upload_id.clone(),
            offset_bytes: SafeU64::ZERO,
            chunk_base64: b64_encode(body.as_bytes()),
        }))?;
        uploads.push((upload_id, body, body_sha));
    }
    let (u0, body0, s0) = uploads.remove(0);
    let (u1, body1, s1) = uploads.remove(0);
    let r0 = c.ping(cmd_frame(C::CommitWorkspaceFileWrite {
        session_id: sid.clone(),
        upload_id: u0,
        expected_sha256: Some(base_sha.clone()),
        content_sha256: s0,
    }))?;
    let r1 = c2.ping(cmd_frame(C::CommitWorkspaceFileWrite {
        session_id: sid,
        upload_id: u1.clone(),
        expected_sha256: Some(base_sha),
        content_sha256: s1,
    }))?;
    assert!(matches!(
        r0,
        ServerFrame::CommandAck {
            result: A::WorkspaceFileWriteCommitted { .. },
            ..
        }
    ));
    assert!(matches!(
        r1,
        ServerFrame::Error { error, .. } if error.code == ErrorCode::Conflict
    ));
    assert_eq!(fs::read_to_string(ws.join("cas_wire.txt"))?, body0);
    let conflict_dir = home.canonicalize()?.join(".hexagon/v2/ide-conflicts");
    let losing_backup = conflict_dir.join(format!("conflict-{}-cas_wire.txt", u1.as_str()));
    assert_eq!(fs::read_to_string(&losing_backup)?, body1);
    let spoof_backup = conflict_dir.join(format!("conflict-{}-cas_wire.txt", u_spoof.as_str()));
    assert_eq!(fs::read_to_string(&spoof_backup)?, "spoof\n");

    daemon.shutdown()
}

#[test]
fn wd_fix_h2_w3_targeted_source_redaction_and_non_backend_unavailable_errors() -> Test {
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
        raw_path: ws.to_str().ok_or("ws utf8")?.into(),
    }))?
    else {
        return Err("BindWorkspacePath failed".into());
    };
    let ServerFrame::CommandAck {
        result: A::SessionCreated { session },
        ..
    } = c.ping(cmd_frame(C::CreateSession {
        target: SessionTarget::DirectBot { bot_id },
        workspace: scope,
        title: Some("W3 Redaction".into()),
        is_instant: false,
    }))?
    else {
        return Err("CreateSession failed".into());
    };
    let sid = session.session_id.clone();
    set_autonomy_and_mode(
        &mut c,
        &sid,
        AutonomyTier::L2,
        SessionPermissionMode::WorkspaceAuto,
    )?;

    // 1. DirectLlm batch apply_patch creating web/index.html with fetch('/api/fail?token=secret123')
    //    and new URLSearchParams({ token: 'secret123' }) MUST SUCCEED with 0 BackendUnavailable notices!
    let benign_html = "<!doctype html>\n<html><body><script>\n\
const qs = new URLSearchParams({ token: 'secret123' });\n\
fetch('/api/fail?token=secret123&' + qs.toString());\n\
</script></body></html>\n";
    let ok_res = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "Create web/index.html fixture",
        "apply_patch",
        &json!({
            "files": [{
                "op": "create",
                "rel_path": "web/index.html",
                "content": benign_html
            }]
        }),
        1,
    )?;
    assert!(
        ok_res.contains("Committed patch batch") || ok_res.contains("web/index.html"),
        "expected apply_patch create success, got: {ok_res}"
    );
    assert_eq!(fs::read_to_string(ws.join("web/index.html"))?, benign_html);

    // 2. DirectLlm batch apply_patch containing a real sk-ant-... API key MUST be rejected
    //    cleanly via recoverable tool error with 0 bytes written and 0 BackendUnavailable!
    let key_res = run_single_tool_turn(
        &mut c,
        &listener,
        &sid,
        "Try writing real API key",
        "apply_patch",
        &json!({
            "files": [{
                "op": "create",
                "rel_path": "web/leak_key.js",
                "content": "const apiKey = 'sk-ant-api03-1234567890abcdef1234567890abcdef';\n"
            }]
        }),
        2,
    )?;
    assert!(
        key_res.contains("failed") || key_res.contains("rejected"),
        "expected real key patch rejection, got: {key_res}"
    );
    assert!(
        !ws.join("web/leak_key.js").exists(),
        "secret-bearing file must never be written to disk"
    );

    // 3a. stream.echo_guard active loopback session canary in apply_patch MUST emit explicit
    //     ErrorCode::SecretRedactionBlocked pinned to canary_turn_id (0 bytes written).
    let dispatch_turn = |c: &mut Client, text: &str| -> Test<hex_protocol::TurnId> {
        let ServerFrame::CommandAck {
            result:
                A::MessageAccepted {
                    dispatched_turn_ids: turns,
                    ..
                },
            ..
        } = c.ping(cmd_frame(C::SendMessage {
            retire_queued_item_id: None,
            session_id: sid.clone(),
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
            return Err(format!("SendMessage failed for: {text}").into());
        };
        turns
            .into_iter()
            .next()
            .ok_or_else(|| format!("missing dispatched turn_id for: {text}").into())
    };
    let canary_turn_id = dispatch_turn(&mut c, "Try echoing active session canary")?;
    let (mut io_canary, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io_canary,
        "call-canary-3",
        "apply_patch",
        &json!({
            "files": [{
                "op": "create",
                "rel_path": "web/leak_canary.js",
                "content": "const leaked = 'fixture-only-canary';\n"
            }]
        }),
        30,
    )?;
    drop(io_canary);
    wait_idle(&mut c, &sid)?;
    assert!(
        !ws.join("web/leak_canary.js").exists(),
        "canary-bearing file must never be written to disk"
    );

    // 3b. Host::tool explicit redaction block (real sk-ant-... secret in read_file args,
    //     bypassing stream.echo_guard) MUST emit exact ErrorCode::SecretRedactionBlocked!
    let tool_redact_turn_id = dispatch_turn(&mut c, "Try leaking real secret in read_file args")?;
    let (mut io_tool_redact, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io_tool_redact,
        "call-tool-redact-3b",
        "read_file",
        &json!({
            "rel_path": "sk-ant-api03-1234567890abcdef1234567890abcdef"
        }),
        31,
    )?;
    drop(io_tool_redact);
    wait_idle(&mut c, &sid)?;

    // 3c. Ordinary non-redaction policy Denied during an active HTTP 200 SSE stream (disallowed
    //     unlisted tool call) MUST strictly preserve ErrorCode::PolicyHardRefusal (NEVER
    //     SecretRedactionBlocked and NEVER BackendUnavailable)!
    let policy_denied_turn_id = dispatch_turn(&mut c, "Try calling disallowed unlisted tool")?;
    let (mut io_policy, _) = accept_http_json(&listener)?;
    send_sse_tool_call(
        &mut io_policy,
        "call-policy-3c",
        "disallowed_policy_tool",
        &json!({}),
        32,
    )?;
    drop(io_policy);
    wait_idle(&mut c, &sid)?;

    // Inspect durable wire_log & timeline: ZERO BackendUnavailable notices anywhere, AND exact
    // TurnId-pinned ErrorCodes for all 3 contrast cases (3a, 3b, 3c)!
    let db_path = home.canonicalize()?.join(".hexagon/v2/db/main.sqlite");
    let ro_conn = rusqlite::Connection::open_with_flags(
        &db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let mut stmt = ro_conn.prepare("SELECT body FROM wire_log")?;
    let mut canary_turn_code: Option<ErrorCode> = None;
    let mut tool_redact_turn_code: Option<ErrorCode> = None;
    let mut policy_denied_turn_code: Option<ErrorCode> = None;
    let mut saw_backend_unavailable = false;
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        let body = row?;
        if let Ok(StreamPayload::SessionDelta {
            delta:
                StreamDeltaEvent::TurnFailed {
                    session_id,
                    turn_id,
                    error,
                    ..
                },
        }) = serde_json::from_str::<StreamPayload>(&body)
            && session_id == sid
        {
            if error.code == ErrorCode::BackendUnavailable {
                saw_backend_unavailable = true;
            }
            if turn_id == canary_turn_id {
                canary_turn_code = Some(error.code);
            } else if turn_id == tool_redact_turn_id {
                tool_redact_turn_code = Some(error.code);
            } else if turn_id == policy_denied_turn_id {
                policy_denied_turn_code = Some(error.code);
            }
        }
    }
    drop(stmt);
    drop(ro_conn);
    assert!(
        !saw_backend_unavailable,
        "W3 redaction / apply_patch failures must NEVER flatten to BackendUnavailable"
    );
    assert_eq!(
        canary_turn_code,
        Some(ErrorCode::SecretRedactionBlocked),
        "echo_guard canary turn {canary_turn_id:?} must fail with SecretRedactionBlocked"
    );
    assert_eq!(
        tool_redact_turn_code,
        Some(ErrorCode::SecretRedactionBlocked),
        "Host::tool redaction turn {tool_redact_turn_id:?} must fail with SecretRedactionBlocked"
    );
    assert_eq!(
        policy_denied_turn_code,
        Some(ErrorCode::PolicyHardRefusal),
        "ordinary 200 policy denial turn {policy_denied_turn_id:?} must strictly preserve PolicyHardRefusal"
    );

    let ServerFrame::QueryResult {
        result: R::SessionLoaded { snapshot },
        ..
    } = c.ping(query_frame(Q::LoadSession {
        session_id: sid,
        since_seq: None,
        limit: None,
    }))?
    else {
        return Err("LoadSession failed".into());
    };
    for entry in &snapshot.entries {
        if let hex_protocol::TimelineEntryKind::SystemNotice { code, .. } = &entry.kind {
            assert_ne!(
                *code,
                Some(ErrorCode::BackendUnavailable),
                "timeline must have 0 BackendUnavailable notices"
            );
        }
    }

    daemon.shutdown()
}
