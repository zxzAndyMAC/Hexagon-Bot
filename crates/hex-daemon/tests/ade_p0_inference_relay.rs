// Isolated OS probes and resource accounting. No installed CLI or host credentials.
use hex_agent::{
    Api,
    live::{
        NativeProtocol, TurnCancel,
        inference_relay::{Relay, Scope},
    },
};
use hex_daemon::platform::{native_sandbox_policy, native_sandbox_policy_with_relay};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const KEY: &str = "fixture-only-canary";
const WAIT: Duration = Duration::from_secs(4);

fn directory(parent: &Path, name: &str) -> Test<PathBuf> {
    let dir = parent.join(name);
    fs::create_dir(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

fn scope() -> Scope {
    Scope {
        protocol: NativeProtocol::CodexAppServer,
        model: "m".into(),
        expires: Instant::now() + Duration::from_secs(15),
        turn: TurnCancel::default(),
        revoked: TurnCancel::default(),
        reached: Arc::default(),
        active: Arc::new(AtomicBool::new(true)),
        current: Arc::new(|| true),
    }
}

fn relay(up: &TcpListener, scope: Scope) -> Test<Relay> {
    Ok(Relay::loopback(
        Api::OpenAiResponses,
        up.local_addr()?,
        scope,
    )?)
}

fn post(port: u16, token: &str) -> Test<TcpStream> {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.set_read_timeout(Some(WAIT))?;
    write!(
        stream,
        "POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Length: 13\r\n\r\n{{\"model\":\"m\"}}"
    )?;
    Ok(stream)
}

fn denied(ip: [u8; 4], port: u16) -> Test {
    let err = TcpStream::connect_timeout(&(ip, port).into(), Duration::from_secs(1))
        .err()
        .ok_or("Seatbelt permitted an unregistered endpoint")?;
    assert_eq!(err.raw_os_error(), Some(nix::libc::EPERM));
    Ok(())
}

fn relay_port(config: &str) -> Test<u16> {
    Ok(config
        .lines()
        .find_map(|l| l.strip_prefix("base_url = \"http://127.0.0.1:"))
        .and_then(|s| s.strip_suffix("/v1\""))
        .ok_or("relay url")?
        .parse()?)
}

fn child() -> Test {
    let private = PathBuf::from(std::env::var_os("HOME").ok_or("HOME")?);
    assert_eq!(private.metadata()?.permissions().mode() & 0o777, 0o700);
    assert!(std::env::vars_os().all(|(_, v)| !v.to_string_lossy().contains(KEY)));
    assert!(std::env::args_os().all(|v| !v.to_string_lossy().contains(KEY)));
    let config = fs::read_to_string(private.join(".codex/config.toml"))?;
    let token = std::env::var("HEX_RELAY_TOKEN")?;
    assert!(!config.contains(KEY) && !config.contains(&token));
    let port = relay_port(&config)?;
    let other = fs::read_to_string("other")?.parse()?;
    denied([127, 0, 0, 1], other)?;
    // Only the already confined child attempts connect. No application data is sent.
    denied([169, 254, 169, 254], 80)?;
    denied([1, 1, 1, 1], 443)?;
    let mut response = String::new();
    post(port, &token)?.read_to_string(&mut response)?;
    assert!(response.contains("data:") && response.contains("hello") && !response.contains(KEY));
    assert!(fs::write("source", "overwrite").is_err());
    assert!(fs::read("../outside").is_err());
    fs::write(private.join("done"), "ok")?;
    Ok(())
}

fn upstream(socket: &TcpListener) -> Test<TcpStream> {
    let deadline = Instant::now() + WAIT;
    socket.set_nonblocking(true)?;
    let mut stream = loop {
        match socket.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e.into()),
        }
    };
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(WAIT))?;
    let mut data = Vec::new();
    while !data.ends_with(b"}") {
        let mut chunk = [0; 4096];
        let n = stream.read(&mut chunk)?;
        assert!(n != 0 && data.len() < 16384);
        data.extend_from_slice(&chunk[..n]);
    }
    let wire = String::from_utf8(data)?;
    assert!(wire.starts_with("POST /v1/responses HTTP/1.1\r\n"));
    assert!(wire.ends_with("\r\n\r\n{\"model\":\"m\"}"));
    assert!(wire.contains(&format!("authorization: Bearer {KEY}")));
    assert!(!wire.contains("hex-relay-"));
    Ok(stream)
}

#[test]
fn seatbelt_confines_relay_to_one_live_port() -> Test {
    if std::env::args_os()
        .next()
        .is_some_and(|a| Path::new(&a).ends_with("relay-peer"))
    {
        return child();
    }
    let tmp = tempfile::tempdir_in("/tmp")?;
    let base = tmp.path().canonicalize()?;
    let root = directory(&base, "root")?;
    let private = directory(&base, "private")?;
    fs::write(root.join("source"), "original")?;
    fs::write(base.join("outside"), KEY)?;
    let program = base.join("relay-peer");
    fs::copy(std::env::current_exe()?, &program)?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o500))?;
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    other.set_nonblocking(true)?;
    fs::write(root.join("other"), other.local_addr()?.port().to_string())?;
    let proof = scope();
    let revoke = proof.revoked.clone();
    let reached = proof.reached.clone();
    let relay = relay(&up, proof)?;
    let empty = native_sandbox_policy(&root)?;
    assert!(!empty.contains("network"));
    let profile = native_sandbox_policy_with_relay(&root, Some(&relay))?;
    assert_eq!(
        profile,
        format!(
            "{empty} (allow network-outbound (remote tcp \"localhost:{}\"))",
            relay.port()
        )
    );
    let mut command = Command::new("/usr/bin/sandbox-exec");
    for (name, path) in [
        ("ROOT", &root),
        ("PRIVATE", &private),
        ("PROGRAM", &program),
        ("SCRIPT", &program),
        ("INTERPRETER", &program),
    ] {
        command.arg("-D").arg(format!("{name}={}", path.display()));
    }
    command
        .arg("-p")
        .arg(profile)
        .arg(&program)
        .args(["--exact", thread::current().name().ok_or("test name")?])
        .current_dir(&root)
        .env_clear()
        .env("HOME", &private)
        .env("TMPDIR", &private)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    relay.configure(&mut command, &private)?;
    let mut peer = command.spawn()?;
    let exchange = upstream(&up).and_then(|mut stream| {
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"text\":\"hello\"}\n\n")?;
        Ok(())
    });
    if exchange.is_err() {
        let _ = peer.kill();
    }
    let output = peer.wait_with_output()?;
    exchange?;
    assert!(output.status.success());
    for bytes in [output.stdout, output.stderr] {
        assert!(!String::from_utf8_lossy(&bytes).contains(KEY));
    }
    assert!(reached.load(Ordering::Acquire));
    assert_eq!(fs::read_to_string(private.join("done"))?, "ok");
    assert_eq!(fs::read_to_string(root.join("source"))?, "original");
    assert!(matches!(other.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    revoke.cancel();
    assert!(native_sandbox_policy_with_relay(&root, Some(&relay)).is_err());
    Ok(())
}

#[test]
fn relay_reaps_inflight_requests_and_descriptors() -> Test {
    if std::env::var_os("RELAY_FD_FIXTURE").is_none() {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let status = Command::new(std::env::current_exe()?)
            .args(["--exact", thread::current().name().ok_or("test name")?])
            .env_clear()
            .env("HOME", tmp.path())
            .env("TMPDIR", tmp.path())
            .env("RELAY_FD_FIXTURE", "1")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let fds = || fs::read_dir("/dev/fd").map(Iterator::count);
    let mut baseline = None;
    for action in 0..6 {
        let tmp = tempfile::tempdir_in("/tmp")?;
        let proof = scope();
        let cancel = proof.turn.clone();
        let revoke = proof.revoked.clone();
        let alive = Arc::new(AtomicBool::new(true));
        let owner = Arc::downgrade(&alive);
        let scope = Scope {
            current: Arc::new(move || alive.load(Ordering::Acquire)),
            ..proof
        };
        let relay = relay(&up, scope)?;
        let mut cmd = Command::new("never-executed");
        relay.configure(&mut cmd, &tmp.path().canonicalize()?)?;
        let token = cmd
            .get_envs()
            .find(|(k, _)| *k == "HEX_RELAY_TOKEN")
            .and_then(|(_, v)| v?.to_str())
            .ok_or("missing turn token")?;
        let port = relay.port();
        let mut client = post(port, token)?;
        let mut server = upstream(&up)?;
        match action {
            1 => revoke.cancel(),
            2 => cancel.cancel(),
            3 => relay.cancel(),
            _ => {}
        }
        drop(relay);
        assert!(owner.upgrade().is_none());
        assert_eq!(client.read(&mut [0])?, 0);
        assert_eq!(server.read(&mut [0])?, 0);
        drop((client, server));
        assert!(
            matches!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)), Err(e) if e.kind() == ErrorKind::ConnectionRefused)
        );
        // Warm the platform TLS library once before comparing descriptor counts.
        assert_eq!(fds()?, *baseline.get_or_insert(fds()?));
    }
    Ok(())
}

// Run the authenticated socket path in both builds. Only the daemon's cfg(test)
// build can supply the in-memory stand-in for an enrolled service.
use hex_daemon::{
    auth::AppKey,
    platform::{probe_cache::InferenceTarget, relay_issuer::ServiceGrant},
    transport::{Client, HostServices, Request},
};
use hex_protocol::{
    CanonicalSessionSnapshot, ClientFrame, CommandRequest as C, CommandResponse as A, FallbackSlot,
    FallbackSlotHealth, QueryRequest as Q, QueryResponse as R, ServerFrame, SessionId,
    SessionTarget, StreamDeltaEvent, StreamPayload, StreamTopic, TimelineEntryKind, TurnId,
    TurnState,
};
use std::thread;
use uuid::Uuid;

fn command(client: &mut Client, command: C) -> Test<A> {
    match client.ping(ClientFrame::Command {
        request_id: Uuid::now_v7().to_string().into(),
        command,
    })? {
        ServerFrame::CommandAck { result, .. } => Ok(result),
        _ => Err("command rejected".into()),
    }
}

fn query(client: &mut Client, query: Q) -> Test<R> {
    match client.ping(ClientFrame::Query {
        request_id: Uuid::now_v7().to_string().into(),
        query,
    })? {
        ServerFrame::QueryResult { result, .. } => Ok(result),
        _ => Err("query rejected".into()),
    }
}

const CODEX: &str = r#"#!/bin/bash
set -eu
case "$1" in
--version) echo 0.177.4; exit 0;;
--help) printf 'exec\napp-server\n'; exit 0;;
login) echo 'Logged in'; exit 0;;
models) echo sample; exit 0;;
--no-daemon)
    while IFS= read -r row; do :; done
    printf '%s\n' '{"type":"item.completed","item":{"id":"one","type":"agent_message","text":"baseline"}}' '{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":2}}'
    exit 0;;
app-server) ;;
*) exit 30;;
esac
recv() { IFS= read -r row; case "$row" in *"$1"*) ;; *) exit 31 ;; esac; }
emit() { printf '%s\n' "$1"; }
recv initialize
emit '{"id":1,"result":{"userAgent":"offline"}}'
recv initialized
recv thread/start
emit '{"id":2,"result":{"thread":{"id":"bound1"}}}'
recv turn/start
emit '{"id":3,"result":{"turn":{"id":"t"}}}'
while IFS='"' read -r name value tail; do
    if test "$name" = 'base_url = '; then url="$value"; fi
done < "$CODEX_HOME/config.toml"
port=${url#http://127.0.0.1:}
port=${port%/v1}
case "$port" in ''|*[!0-9]*) exit 32;; esac
exec 3<>"/dev/tcp/127.0.0.1/$port"
printf 'POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:%s\r\nAuthorization: Bearer %s\r\nContent-Length: 13\r\n\r\n{"model":"m"}' "$port" "$HEX_RELAY_TOKEN" >&3
while IFS= read -r line <&3; do
    if test "$line" = 'data: {"text":"hello"}'; then
        emit '{"method":"item/agentMessage/delta","params":{"threadId":"bound1","turnId":"t","delta":"hello"}}'
        emit '{"method":"turn/completed","params":{"threadId":"bound1","turn":{"id":"t","status":"completed"}}}'
        while IFS= read -r row; do :; done
        exit 0
    fi
done
exit 33
"#;

#[derive(PartialEq, Eq)]
enum HostCase {
    ReadOnly,
    Reply,
    Cancel,
}

fn load_session(client: &mut Client, id: &SessionId) -> Test<Box<CanonicalSessionSnapshot>> {
    let R::SessionLoaded { snapshot } = query(
        client,
        Q::LoadSession {
            session_id: id.clone(),
            since_seq: None,
            limit: None,
        },
    )?
    else {
        return Err("load".into());
    };
    assert!(snapshot.summary.session_id == *id);
    Ok(snapshot)
}

fn cancel_host_turn(
    client: &mut Client,
    data: &Path,
    session: &SessionId,
    turn: &TurnId,
    up: &TcpListener,
    request: &TcpStream,
    sent: Instant,
) -> Test {
    // Count dispatch and all observations against one budget, well before
    // the fixture grant expires after 20 seconds.
    let until = sent + WAIT;
    let note = |stage: &str| {
        assert!(Instant::now() < until);
        writeln!(
            std::io::stderr(),
            "relay_cancel {stage} elapsed_ms={}",
            sent.elapsed().as_millis()
        )
    };
    let live = load_session(client, session)?;
    assert!(live.summary.is_running);
    let [active] = live.active_turns.as_slice() else {
        return Err("expected one active turn".into());
    };
    assert!(active.turn_id == *turn && active.state == TurnState::Streaming);

    // This fresh daemon has exactly one native HOME. Hold a silent connection
    // to the same endpoint the confined peer used, without sending a second POST.
    let mut port = None;
    for entry in fs::read_dir(data.join("run"))? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_dir() && name.as_encoded_bytes().starts_with(b"native-") {
            let config = fs::read_to_string(entry.path().join(".codex/config.toml"))?;
            assert!(port.replace(relay_port(&config)?).is_none());
        }
    }
    let port = port.ok_or("no bound native relay")?;
    assert!(port >= 1024 && port != up.local_addr()?.port());
    let addr = (Ipv4Addr::LOCALHOST, port).into();
    let witness = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
    for peer in [request, &witness] {
        peer.set_nonblocking(true)?;
        assert!(matches!(peer.peek(&mut [0]), Err(e) if e.kind() == ErrorKind::WouldBlock));
    }
    assert!(matches!(up.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    note("streaming listener_live upstream_pending")?;
    let ack = command(
        client,
        C::CancelTurn {
            session_id: session.clone(),
            turn_id: turn.clone(),
        },
    )?;
    assert!(matches!(
        ack,
        A::TurnCancelAck { session_id, turn_id, .. } if session_id == *session && turn_id == *turn
    ));
    note("matching_ack")?;
    for peer in [request, &witness] {
        peer.set_nonblocking(false)?;
        peer.set_read_timeout(Some(until.saturating_duration_since(Instant::now())))?;
        assert_eq!(peer.peek(&mut [0])?, 0);
    }
    let remaining = until.saturating_duration_since(Instant::now());
    assert!(matches!(
        TcpStream::connect_timeout(&addr, remaining),
        Err(e) if e.kind() == ErrorKind::ConnectionRefused
    ));
    note("upstream_eof witness_eof connection_refused")?;

    // An online ack alone does not certify cleanup. Check the committed
    // terminal for this exact turn and query the still-running daemon.
    let db = rusqlite::Connection::open_with_flags(
        data.join("db/main.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    db.busy_timeout(until.saturating_duration_since(Instant::now()))?;
    let topic = serde_json::to_string(&StreamTopic::SessionTimeline {
        session_id: session.clone(),
    })?;
    let last: String = db.query_row(
        "SELECT body FROM wire_log WHERE topic=? ORDER BY seq DESC LIMIT 1",
        [topic],
        |row| row.get(0),
    )?;
    assert!(matches!(
        serde_json::from_str::<StreamPayload>(&last)?,
        StreamPayload::SessionDelta {
            delta: StreamDeltaEvent::TurnCancelled { session_id, turn_id, .. }
        } if session_id == *session && turn_id == *turn
    ));
    let idle = load_session(client, session)?;
    assert!(!idle.summary.is_running && idle.active_turns.is_empty());
    assert!(matches!(up.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    note("terminal_cancelled idle no_retry before_shutdown")?;
    Ok(())
}

fn host_roundtrip(
    case: HostCase,
    authorize: impl Fn(&InferenceTarget, std::net::SocketAddr) -> Option<ServiceGrant>
    + Send
    + Sync
    + 'static,
) -> Test {
    const APP: [u8; 32] = [41; 32];
    let approved = case == HostCase::Reply || case == HostCase::Cancel;
    let tmp = tempfile::tempdir_in("/tmp")?;
    let home = directory(&tmp.path().canonicalize()?, "home")?;
    let root = directory(&home, "work")?;
    let bin = directory(&directory(&home, ".local")?, "bin")?.join("codex");
    fs::write(&bin, CODEX)?;
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
    let data = directory(&directory(&home, ".hexagon")?, "v2")?;
    let run = directory(&data, "run")?;
    let socket = run.join("daemon.sock");
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = up.local_addr()?;
    let called = Arc::new(AtomicBool::new(false));
    let observed = called.clone();
    let services = HostServices::default().with_home_dir(home);
    let daemon = thread::spawn(move || {
        services.serve_with_relay_authority(&run, APP, move |target| {
            if target.protocol != NativeProtocol::CodexAppServer
                || target.binary != hex_core::sha256(CODEX.as_bytes())
            {
                return None;
            }
            observed.store(true, Ordering::Release);
            authorize(target, address)
        })
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut client = loop {
        match Client::connect(&socket, &AppKey::new(APP)) {
            Ok(client) => break client,
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.into()),
        }
    };
    let exercise = || -> Test {
        let backend = loop {
            let R::BackendList { backends } =
                query(&mut client, Q::ListBackends { kind_filter: None })?
            else {
                return Err("backends".into());
            };
            if let Some(b) = backends.into_iter().find(|b| {
                b.display_name == "codex"
                    && b.orthogonal.auth == hex_protocol::AuthState::Authenticated
                    && b.capabilities.streaming
            }) {
                break b;
            }
            if Instant::now() >= deadline {
                return Err("no authenticated fixture".into());
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert!(!backend.capabilities.native_tools && !called.load(Ordering::Acquire));
        let R::BotList { bots } = query(&mut client, Q::ListBots)? else {
            return Err("bots".into());
        };
        let bot = bots.into_iter().next().ok_or("bot")?;
        command(
            &mut client,
            C::UpsertFallbackChain {
                chain_id: Some(bot.fallback_chain_id.clone()),
                name: "Relay".into(),
                shared: true,
                slots: vec![FallbackSlot {
                    backend_id: backend.backend_id,
                    model_id: backend.available_models.first().ok_or("model")?.clone(),
                    effort: None,
                    permission_profile: None,
                    health: FallbackSlotHealth::Ready,
                }],
            },
        )?;
        let A::BotSaved { bot } = command(
            &mut client,
            C::UpsertBot {
                bot_id: Some(bot.bot_id),
                display_name: bot.display_name,
                color_token: bot.color_token,
                soul_markdown: bot.soul.markdown,
                fallback_chain_id: bot.fallback_chain_id,
                tool_permissions: hex_protocol::ToolPermissionProfile::StandardWorkspace,
                default_workspace_id: bot.default_workspace_id,
                capability_overrides: Some(bot.capability_overrides),
                look_around: Some(bot.look_around),
            },
        )?
        else {
            return Err("configure bot".into());
        };
        let A::WorkspaceBound { scope } = command(
            &mut client,
            C::BindWorkspacePath {
                raw_path: root.to_str().ok_or("workspace")?.into(),
            },
        )?
        else {
            return Err("bind".into());
        };
        let A::SessionCreated { session } = command(
            &mut client,
            C::CreateSession {
                target: SessionTarget::DirectBot { bot_id: bot.bot_id },
                workspace: scope,
                title: None,
                is_instant: false,
            },
        )?
        else {
            return Err("session".into());
        };
        let id = session.session_id;
        command(
            &mut client,
            C::SetSessionPermissionMode {
                session_id: id.clone(),
                mode: if approved {
                    hex_protocol::SessionPermissionMode::ControlledApproval
                } else {
                    hex_protocol::SessionPermissionMode::ReadOnlyPlan
                },
                host_approval_receipt_id: None,
            },
        )?;
        let sent = Instant::now();
        let A::MessageAccepted {
            session_id,
            dispatched_turn_ids,
            ..
        } = command(
            &mut client,
            C::SendMessage {
                session_id: id.clone(),
                text: "one turn".into(),
                attachments: vec![],
                mentions: vec![],
                override_backend_id: None,
                override_model_id: None,
                reply_to: None,
                attachment_tokens: vec![],
                reply_target: None,
                diff_annotations: vec![],
            },
        )?
        else {
            return Err("send".into());
        };
        assert!(session_id == id);
        assert_eq!(dispatched_turn_ids.len(), 1);
        if approved {
            let mut request = upstream(&up)?;
            if case == HostCase::Cancel {
                assert!(called.load(Ordering::Acquire));
                let turn = &dispatched_turn_ids[0];
                return cancel_host_turn(&mut client, &data, &id, turn, &up, &request, sent);
            }
            request.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"text\":\"hello\"}\n\n")?;
        }
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            let snapshot = load_session(&mut client, &id)?;
            if !snapshot.summary.is_running {
                let reply = snapshot.entries.into_iter().find_map(|e| match e.kind {
                    TimelineEntryKind::AssistantMessage { text, turn_id, .. }
                        if turn_id == dispatched_turn_ids[0] =>
                    {
                        Some(text)
                    }
                    _ => None,
                });
                assert!(called.load(Ordering::Acquire));
                assert_eq!(
                    reply.as_deref(),
                    Some(if approved { "hello" } else { "baseline" })
                );
                break;
            }
            if Instant::now() >= until {
                return Err("unfinished turn".into());
            }
            thread::sleep(Duration::from_millis(10));
        }
        up.set_nonblocking(true)?;
        assert!(matches!(up.accept(), Err(e) if e.kind()==ErrorKind::WouldBlock));
        Ok(())
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(exercise));
    let _ = client.request(&Request::Shutdown)?;
    drop(client);
    daemon.join().map_err(|_| "host thread")??;
    match result {
        Ok(outcome) => outcome,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

#[test]
fn relay_authority_without_approval_preserves_only_the_read_path() -> Test {
    host_roundtrip(HostCase::ReadOnly, |_, _| None)
}
