mod common;
use hex_daemon::auth::AppKey;
use hex_daemon::transport::{Client, Reply, Request};
use hex_protocol::{ClientFrame, ServerFrame};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
type Test = Result<(), Box<dyn std::error::Error>>;

struct Process {
    child: Child,
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn root() -> std::io::Result<tempfile::TempDir> {
    let tmp = tempfile::Builder::new().prefix("hx").tempdir_in("/tmp")?;
    fs::create_dir(tmp.path().join("home"))?;
    Ok(tmp)
}
fn launch(dir: &std::path::Path) -> Result<(Process, PathBuf), Box<dyn std::error::Error>> {
    // First exec of the freshly linked test binary can dominate every
    // concurrent startup before main. Touch it with no root or key first:
    // this exits at argument validation and cannot create a store or socket.
    static IMAGE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    assert!(*IMAGE.get_or_init(|| {
        Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .env_clear()
            .stdin(Stdio::null())
            .status()
            .is_ok_and(|s| s.code() == Some(1))
    }));
    let mut p = Process {
        child: Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(dir)
            .current_dir(dir.parent().ok_or("parent")?)
            .env("HOME", dir.parent().ok_or("parent")?.join("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    };
    p.child.stdin.take().ok_or("stdin")?.write_all(&[6; 32])?;
    let sock = dir.join("daemon.sock");
    let start = Instant::now();
    let mut entered = None;
    while !sock.exists() || UnixStream::connect(&sock).is_err() {
        if entered.is_none() && dir.exists() {
            entered = Some(start.elapsed());
        }
        let status = p.child.try_wait()?;
        if status.is_some() || start.elapsed() > Duration::from_secs(5) {
            return Err(format!(
                "startup elapsed={:?} run_dir={entered:?} socket={} status={status:?}",
                start.elapsed(),
                sock.exists()
            )
            .into());
        }
        std::thread::sleep(Duration::from_micros(100));
    }
    Ok((p, sock))
}

#[test]
fn real_daemon_requires_application_proof_and_reclaims_socket() -> Test {
    let temp = root()?;
    let dir = temp.path().join("run");
    let (mut p, path) = launch(&dir)?;
    assert_eq!(fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    let mut raw = UnixStream::connect(&path)?;
    raw.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut nonce = [0; 32];
    raw.read_exact(&mut nonce)?;
    raw.write_all(&[0; 32])?;
    assert!(raw.read_exact(&mut [0; 1]).is_err());
    assert!(Client::connect(&path, &AppKey::new([0; 32])).is_err());
    let mut client = Client::connect(&path, &AppKey::new([6; 32]))?;
    assert!(matches!(
        client.ping(ClientFrame::Ping { seq: 71 })?,
        ServerFrame::Pong { seq: 71, .. }
    ));
    assert!(matches!(client.request(&Request::Shutdown)?, Reply::Ok));
    assert!(p.child.wait()?.success());
    assert!(!path.exists());
    Ok(())
}

use hex_daemon::ids::BackendId;
use hex_daemon::store::{Fence, Switch};
use uuid::Uuid;
fn select_dir(
    client: &mut Client,
    dir: &std::path::Path,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let command = hex_protocol::CommandRequest::BindWorkspacePath {
        raw_path: dir.to_str().ok_or("path")?.to_owned(),
    };
    let ServerFrame::CommandAck {
        result: hex_protocol::CommandResponse::WorkspaceBound { scope },
        ..
    } = client.ping(ClientFrame::Command {
        request_id: "picker".into(),
        command,
    })?
    else {
        return Err("workspace binding".into());
    };
    Ok(dir
        .join("run/logs/workspaces")
        .join(scope.scope_id().ok_or("scope")?.as_str())
        .join("current.jsonl"))
}
fn begin(client: &mut Client) -> Result<Fence, Box<dyn std::error::Error>> {
    match client.request(&Request::Open {
        backends: vec![
            hex_daemon::ids::BackendId::fresh(),
            hex_daemon::ids::BackendId::fresh(),
        ],
    })? {
        Reply::Started(f) => Ok(f),
        _ => Err("open".into()),
    }
}
#[test]
fn stream_batches_bypass_ping_and_switch_survives_sigkill() -> Test {
    let temp = root()?;
    let dir = temp.path().join("run");
    let (mut p, path) = launch(&dir)?;
    let key = AppKey::new([6; 32]);
    let mut client = Client::connect(&path, &key)?;
    let old = begin(&mut client)?;
    let at = Instant::now();
    client.delta(old, "aa")?;
    client.delta(old, "bb")?;
    client.ping(ClientFrame::Ping { seq: 1 })?;
    assert!(matches!(client.batch()?, Reply::Committed(2)));
    assert!(at.elapsed() >= Duration::from_millis(48));
    let Reply::Started(next) = client.request(&Request::Switch(old, Switch::RateLimited))? else {
        return Err("switch".into());
    };
    p.child.kill()?;
    p.child.wait()?;
    drop(client);
    let (_new, path) = launch(&dir)?;
    let mut client = Client::connect(&path, &key)?;
    assert!(matches!(
        client.request(&Request::Switch(old, Switch::QuotaExhausted))?,
        Reply::Rejected
    ));
    let Reply::Events(events) = client.request(&Request::Since(old.session, 1))? else {
        return Err("events".into());
    };
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].body, "aabb");
    assert_eq!(events[1].attempt, next.attempt);
    Ok(())
}

#[test]
fn authenticated_services_mask_secrets_and_reconcile_late_accounting() -> Test {
    use hex_daemon::{
        memory::Domain,
        telemetry_store::{Domain as Ledger, Source, Usage},
    };
    let temp = root()?;
    let dir = temp.path().join("run");
    let (_p, path) = launch(&dir)?;
    let mut client = Client::connect(&path, &AppKey::new([6; 32]))?;
    let f = begin(&mut client)?;
    assert!(matches!(
        client.request(&Request::Remember(
            f,
            Domain::Soul,
            "password example".into(),
            None
        ))?,
        Reply::Rejected
    ));
    let Reply::Saved(id) =
        client.request(&Request::Remember(f, Domain::Soul, "rust".into(), None))?
    else {
        return Err("save".into());
    };
    let Reply::Entries(list) = client.request(&Request::Search(f, None))? else {
        return Err("search".into());
    };
    assert_eq!(list[0].id, id);
    let action = hex_daemon::ids::ActionId::fresh();
    assert!(matches!(
        client.request(&Request::Intent(f, action))?,
        Reply::Ok
    ));
    assert!(matches!(
        client.request(&Request::Switch(f, Switch::ContextOverflow))?,
        Reply::Rejected
    ));
    assert!(matches!(
        client.request(&Request::Receipt(f, action, [1; 32]))?,
        Reply::Ok
    ));
    assert!(matches!(
        client.request(&Request::Switch(f, Switch::ContextOverflow))?,
        Reply::Started(_)
    ));
    assert!(matches!(
        client.request(&Request::Remember(f, Domain::Soul, "stale".into(), None))?,
        Reply::Rejected
    ));
    let record = Usage {
        attempt_id: f.attempt,
        request_id: hex_daemon::ids::RequestId::fresh(),
        domain: Ledger::Local,
        sample: 1,
        input: 1,
        output: 2,
        source: Source::Exact,
    };
    assert!(matches!(
        client.request(&Request::Account(record))?,
        Reply::Recorded(true)
    ));
    assert!(matches!(
        client.request(&Request::Account(record))?,
        Reply::Recorded(false)
    ));
    Ok(())
}

#[test]
fn bound_agent_is_restarted_only_for_committed_generation_and_reconnect_loses_binding() -> Test {
    use hex_daemon::platform::{Agent, Mode};
    let temp = root()?;
    let dir = temp.path().join("run");
    common::compile_agent(&temp.path().join("home"), "agy")?;
    let (_p, path) = launch(&dir)?;
    let key = AppKey::new([6; 32]);
    let mut client = Client::connect(&path, &key)?;
    let a = BackendId::fresh();
    let b = BackendId::fresh();
    for backend in [a, b] {
        let inspected = client.request(&Request::Inspect(Agent::Agy, backend, false))?;
        let wire = serde_json::to_value(&inspected)?;
        let axes = &wire["Candidates"][0];
        assert_eq!(axes["installation"], "Available");
        assert_eq!(axes["protocol"], "Unknown");
        assert_eq!(axes["auth"], "Unknown");
        assert_eq!(axes["profile"], backend.to_string());
        assert_eq!(axes["adapter"], 1);
        assert!(axes["observedAt"].as_u64().is_some_and(|ms| ms > 0));
        assert_eq!(axes["reason"], "PublisherUnverified");
        assert_eq!(axes["candidateSources"][0], "LocalBin");
        assert_eq!(
            wire["Candidates"][1][0]["fingerprint"]
                .as_array()
                .ok_or("fingerprint")?
                .len(),
            32
        );
        let Reply::Candidates(_, pins) = inspected else {
            return Err("inspect".into());
        };
        assert_eq!(pins.len(), 1);
        assert!(matches!(
            client.request(&Request::Bind(backend, pins[0]))?,
            Reply::Ok
        ));
    }
    let dispatch_log = select_dir(&mut client, temp.path())?;
    let Reply::Started(f) = client.request(&Request::Workspace {
        backends: vec![a, b],
    })?
    else {
        return Err("open".into());
    };
    assert!(matches!(
        client.request(&Request::Start(f, Mode::Restricted))?,
        Reply::Rejected
    ));
    assert!(
        matches!(
            client.request(&Request::Start(f, Mode::LocalUser))?,
            Reply::Ok
        ),
        "dispatch {:?}",
        fs::read_to_string(&dispatch_log)
    );
    let Reply::Started(next) = client.request(&Request::Switch(f, Switch::RateLimited))? else {
        return Err("switch".into());
    };
    assert!(matches!(
        client.request(&Request::Running(next))?,
        Reply::Ok
    ));
    assert!(matches!(
        client.request(&Request::Start(f, Mode::LocalUser))?,
        Reply::Rejected
    ));
    let stop = serde_json::to_value(client.request(&Request::Cancel(next))?)?;
    assert_eq!(stop["Stopped"]["groupCleanup"], "Confirmed");
    assert_eq!(stop["Stopped"]["cleanup"], "Unknown");
    assert_eq!(stop["Stopped"]["reason"], "UntrackedDescendants");
    assert_eq!(stop["Stopped"]["protocolCancel"], "Unsupported");
    assert_eq!(stop["Stopped"]["eof"], true);
    assert_eq!(stop["Stopped"]["leaderExit"]["signal"], nix::libc::SIGTERM);
    drop(client);
    let mut new = Client::connect(&path, &key)?;
    let Reply::Started(other) = new.request(&Request::Workspace { backends: vec![a] })? else {
        return Err("new".into());
    };
    assert!(matches!(
        new.request(&Request::Start(other, Mode::LocalUser))?,
        Reply::Rejected
    ));
    Ok(())
}

#[test]
fn forged_success_byte_does_not_authenticate_a_server() -> Test {
    let tmp = root()?;
    let path = tmp.path().join("spoof.sock");
    let server = std::os::unix::net::UnixListener::bind(&path)?;
    let mock = std::thread::spawn(move || -> std::io::Result<()> {
        let (mut s, _) = server.accept()?;
        s.write_all(&[8; 32])?;
        s.read_exact(&mut [0; 32])?;
        s.write_all(&[1])
    });
    let result = Client::connect(&path, &AppKey::new([1; 32]));
    mock.join().map_err(|_| "join")??;
    assert!(result.is_err());
    Ok(())
}

#[test]
fn temporary_guide_is_connection_private_and_has_no_transcript() -> Test {
    use hex_daemon::platform::Agent;
    let temp = root()?;
    let dir = temp.path().join("run");
    common::compile_agent(&temp.path().join("home"), "codex")?;
    fs::write(temp.path().join("home/split-pty"), b"")?;
    let (_p, path) = launch(&dir)?;
    let key = AppKey::new([6; 32]);
    let mut client = Client::connect(&path, &key)?;
    let backend = BackendId::fresh();
    assert!(matches!(
        client.request(&Request::DeleteSecret(backend))?,
        Reply::Rejected
    ));
    assert!(matches!(
        client.request(&Request::Install(backend.into()))?,
        Reply::Rejected
    ));
    let Reply::Candidates(_, pins) =
        client.request(&Request::Inspect(Agent::Codex, backend, false))?
    else {
        return Err("inspect".into());
    };
    client.request(&Request::Bind(backend, pins[0]))?;
    assert!(matches!(
        client.request(&Request::Login(backend))?,
        Reply::Ok
    ));
    let mut another = Client::connect(&path, &key)?;
    assert!(matches!(
        another.guide_read(),
        Err(hex_daemon::Error::Denied)
    ));
    assert!(matches!(
        client.guide_read(),
        Err(hex_daemon::Error::Timeout)
    ));
    fs::remove_file(temp.path().join("home/split-pty"))?;
    assert!(
        client
            .guide_read_min(11, Duration::from_secs(2))?
            .starts_with(b"fixture-tty")
    );
    assert!(matches!(client.request(&Request::CloseGuide)?, Reply::Ok));
    let Reply::Stopped(report) = client.request(&Request::GuideReport)? else {
        return Err("guide report".into());
    };
    assert!(report.leader_exit.is_some());
    assert_eq!(report.cleanup, hex_daemon::platform::Cleanup::Partial);
    assert_eq!(report.reason, hex_daemon::platform::StopReason::MayDetach);
    assert!(matches!(
        client.guide_read(),
        Err(hex_daemon::Error::Denied)
    ));
    for file in fs::read_dir(dir)? {
        let path = file?.path();
        if path.is_file() {
            assert!(!fs::read(path)?.windows(11).any(|w| w == b"fixture-tty"));
        }
    }
    Ok(())
}

#[test]
fn large_catchup_pages_preserve_all_events_without_losing_the_connection() -> Test {
    let tmp = root()?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let f = begin(&mut c)?;
    for _ in 0..5 {
        c.delta(f, &"a".repeat(14000))?;
        c.batch()?;
    }
    let mut seq = 0;
    while seq < 6 {
        let Reply::Events(events) = c.request(&Request::Since(f.session, seq))? else {
            return Err("page".into());
        };
        assert!(!events.is_empty());
        for e in events {
            seq += 1;
            assert_eq!(e.seq, seq);
        }
    }
    c.ping(ClientFrame::Ping { seq: 1 })?;
    Ok(())
}

#[test]
fn singleton_rejects_second_instance_and_unsupported_dtos_cannot_signal_success() -> Test {
    use hex_daemon::transport::Transport;
    let tmp = root()?;
    let dir = tmp.path().join("run");
    let (_p, path) = launch(&dir)?;
    let mut second = Process {
        child: Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(&dir)
            .stdin(Stdio::piped())
            .spawn()?,
    };
    second
        .child
        .stdin
        .take()
        .ok_or("pipe")?
        .write_all(&[5; 32])?;
    let limit = Instant::now() + Duration::from_secs(3);
    while second.child.try_wait()?.is_none() && Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(second.child.try_wait()?.is_some_and(|s| !s.success()));
    let mut socket = UnixStream::connect(path)?;
    let mut nonce = [0; 32];
    socket.read_exact(&mut nonce)?;
    socket.write_all(&AppKey::new([6; 32]).prove(&nonce))?;
    socket.write_all(&[9; 32])?;
    socket.read_exact(&mut [0; 32])?;
    for frame in [
        br#"{"type":"subscribe","since_seq":1}"#.as_slice(),
        br#"{"type":"emergency_stop_cua","session_id":null}"#,
    ] {
        socket.transmit(frame)?;
        assert_eq!(socket.receive()?, br#""Rejected""#);
    }
    socket.write_all(&65537u32.to_be_bytes())?;
    assert!(socket.receive().is_err());
    Ok(())
}

#[test]
fn group_turn_continues_after_one_bot_is_cancelled() -> Test {
    let tmp = root()?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let a = begin(&mut c)?;
    let b = begin(&mut c)?;
    let Reply::Saved(group_session) = c.request(&Request::Group(vec![a.bot, b.bot]))? else {
        return Err("group".into());
    };
    let Reply::Started(left) = c.request(&Request::Begin(group_session.try_into()?, a.bot))? else {
        return Err("left".into());
    };
    let Reply::Started(right) = c.request(&Request::Begin(group_session.try_into()?, b.bot))?
    else {
        return Err("right".into());
    };
    assert!(matches!(c.request(&Request::Cancel(left))?, Reply::Ok));
    c.delta(right, "peer")?;
    assert!(matches!(c.batch()?, Reply::Committed(4)));
    assert!(matches!(
        c.request(&Request::Begin(group_session.try_into()?, a.bot))?,
        Reply::Started(_)
    ));
    Ok(())
}

#[test]
fn interleaved_fences_flush_independently_on_switch_and_disconnect() -> Test {
    let tmp = root()?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let key = AppKey::new([6; 32]);
    let mut c = Client::connect(&path, &key)?;
    let a = begin(&mut c)?;
    let b = begin(&mut c)?;
    let Reply::Saved(s) = c.request(&Request::Group(vec![a.bot, b.bot]))? else {
        return Err("group".into());
    };
    let Reply::Started(a) = c.request(&Request::Begin(s.try_into()?, a.bot))? else {
        return Err("a".into());
    };
    let Reply::Started(b) = c.request(&Request::Begin(s.try_into()?, b.bot))? else {
        return Err("b".into());
    };
    c.delta(a, "left")?;
    c.delta(b, "right")?;
    c.delta(a, "!")?;
    c.ping(ClientFrame::Ping { seq: 2 })?;
    assert!(matches!(
        c.request(&Request::Switch(a, Switch::RateLimited))?,
        Reply::Started(_)
    ));
    c.delta(b, "done")?;
    drop(c);
    let mut reader = Client::connect(&path, &key)?;
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        let Reply::Events(events) = reader.request(&Request::Since(s.try_into()?, 2))? else {
            return Err("list".into());
        };
        if events.len() == 4 {
            assert_eq!(events[0].body, "left!");
            assert_eq!(events[1].body, "right");
            assert_eq!(events[2].kind, "switch");
            assert_eq!(events[3].body, "done");
            assert_eq!(events[3].attempt, b.attempt);
            return Ok(());
        }
        if Instant::now() >= end {
            return Err("lost complete frame".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn bind_pair(
    client: &mut Client,
) -> Result<Vec<hex_daemon::ids::BackendId>, Box<dyn std::error::Error>> {
    let backends = [BackendId::fresh(), BackendId::fresh()];
    for id in backends {
        let Reply::Candidates(_, pins) = client.request(&Request::Inspect(
            hex_daemon::platform::Agent::Agy,
            id,
            false,
        ))?
        else {
            return Err("inspect".into());
        };
        assert!(matches!(
            client.request(&Request::Bind(id, pins[0]))?,
            Reply::Ok
        ));
    }
    Ok(vec![backends[0], backends[1]])
}
#[test]
fn switchback_requires_context_receipt_and_matches_watermark() -> Test {
    use hex_daemon::platform::Mode;
    let tmp = root()?;
    common::compile_agent(&tmp.path().join("home"), "agy")?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let backends = bind_pair(&mut c)?;
    select_dir(&mut c, tmp.path())?;
    let Reply::Started(a) = c.request(&Request::Workspace { backends })? else {
        return Err("open".into());
    };
    assert!(matches!(
        c.request(&Request::Start(a, Mode::LocalUser))?,
        Reply::Ok
    ));
    let action = hex_daemon::ids::ActionId::fresh();
    c.request(&Request::Intent(a, action))?;
    c.request(&Request::Receipt(a, action, [3; 32]))?;
    c.delta(a, "question-a")?;
    let Reply::Started(b) = c.request(&Request::Switch(a, Switch::RateLimited))? else {
        return Err("switch".into());
    };
    // A delayed duplicate is idempotent only for the exact original fence.
    assert!(matches!(
        c.request(&Request::Receipt(a, action, [3; 32]))?,
        Reply::Ok
    ));
    for stale in [
        Request::Receipt(a, action, [4; 32]),
        Request::Receipt(b, action, [3; 32]),
        Request::Receipt(
            hex_daemon::store::Fence {
                bot: hex_daemon::ids::BotId::fresh(),
                ..a
            },
            action,
            [3; 32],
        ),
    ] {
        assert!(matches!(c.request(&stale)?, Reply::Rejected));
    }
    c.delta(b, "answer-b")?;
    let expected = format!(
        "\"completed_tool_receipts\":{}\n\"identity_header\":{}\n\"digest_through_seq\":4\n\"messages\":[[2,\"question-a\"],[4,\"answer-b\"]]\n\"through\":5",
        serde_json::json!([[action, vec![3u8; 32]]]),
        serde_json::to_value(b)?
    );
    fs::write(tmp.path().join("expected"), expected)?;
    let Reply::Started(back) = c.request(&Request::Switch(b, Switch::Manual(a.backend)))? else {
        return Err("back".into());
    };
    assert_eq!(fs::read(tmp.path().join("restored"))?, b"ok");
    let Reply::Binding(plan) = c.request(&Request::Resume(back))? else {
        return Err("plan".into());
    };
    assert_eq!(plan.through, 5);
    assert!(plan.native.is_some());
    assert!(matches!(
        c.request(&Request::Intent(back, action))?,
        Reply::Rejected
    ));
    drop(c);
    fs::remove_file(tmp.path().join("restored"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    rebind(&mut c, back)?;
    let until = Instant::now() + Duration::from_secs(4);
    while !matches!(
        c.request(&Request::Start(back, Mode::LocalUser))?,
        Reply::Ok
    ) {
        if Instant::now() > until {
            return Err("same generation restore".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read(tmp.path().join("restored"))?, b"ok");
    let Reply::Binding(rebuilt) = c.request(&Request::Resume(back))? else {
        return Err("missing binding".into());
    };
    assert_eq!(rebuilt.through, 5);
    assert!(rebuilt.native.is_some() && rebuilt.native != plan.native);
    assert!(matches!(
        c.request(&Request::Intent(back, action))?,
        Reply::Rejected
    ));
    // A fresh process must not inherit the old exact watermark if import
    // subsequently fails, even when no new message has advanced the head.
    let later = hex_daemon::ids::ActionId::fresh();
    assert!(matches!(
        c.request(&Request::Intent(back, later))?,
        Reply::Ok
    ));
    assert!(matches!(
        c.request(&Request::Receipt(back, later, [9; 32]))?,
        Reply::Ok
    ));
    drop(c);
    fs::write(tmp.path().join("expected"), "deliberate-mismatch")?;
    fs::write(tmp.path().join("starts"), b"")?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    rebind(&mut c, back)?;
    let until = Instant::now() + Duration::from_secs(4);
    while fs::read(tmp.path().join("starts"))?.is_empty() {
        assert!(matches!(
            c.request(&Request::Start(back, Mode::LocalUser))?,
            Reply::Rejected
        ));
        if Instant::now() > until {
            return Err("retry never attempted".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let Reply::Binding(after) = c.request(&Request::Resume(back))? else {
        return Err("missing".into());
    };
    assert!(after.native.is_none());
    assert!(matches!(
        c.request(&Request::Intent(back, hex_daemon::ids::ActionId::fresh()))?,
        Reply::Rejected
    ));
    fs::write(
        tmp.path().join("expected"),
        format!(
            "\"completed_tool_receipts\":{}\n\"through\":5",
            serde_json::json!([[action, vec![3u8; 32]], [later, vec![9u8; 32]]])
        ),
    )?;
    assert!(matches!(
        c.request(&Request::Start(back, Mode::LocalUser))?,
        Reply::Ok
    ));
    assert!(matches!(
        c.request(&Request::Intent(back, later))?,
        Reply::Rejected
    ));
    c.request(&Request::Cancel(back))?;
    Ok(())
}

#[test]
fn import_failure_or_missing_extension_never_grants_a_synced_binding() -> Test {
    use hex_daemon::platform::Mode;
    let tmp = root()?;
    common::compile_agent(&tmp.path().join("home"), "agy")?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let pair = bind_pair(&mut c)?;
    let dispatch_log = select_dir(&mut c, tmp.path())?;
    for fault in ["bad-watermark", "force-reject", "unsupported"] {
        let Reply::Started(a) = c.request(&Request::Workspace {
            backends: pair.clone(),
        })?
        else {
            return Err("open".into());
        };
        assert!(
            matches!(c.request(&Request::Start(a, Mode::LocalUser))?, Reply::Ok),
            "dispatch {:?}",
            fs::read_to_string(&dispatch_log)
        );
        if fault == "unsupported" {
            fs::write(tmp.path().join("no-extension"), "")?;
        }
        c.delta(a, fault)?;
        let wire = serde_json::to_value(c.request(&Request::Switch(a, Switch::RateLimited))?)?;
        let b: Fence = serde_json::from_value(wire["Suspended"].clone())?;
        assert!(matches!(c.request(&Request::Running(b))?, Reply::Rejected));
        assert!(matches!(
            c.request(&Request::Intent(b, hex_daemon::ids::ActionId::fresh()))?,
            Reply::Rejected
        ));
        assert!(matches!(
            c.request(&Request::Synced(b, Uuid::now_v7(), 3))?,
            Reply::Rejected
        ));
        let Reply::Binding(plan) = c.request(&Request::Resume(b))? else {
            return Err("plan".into());
        };
        assert!(plan.native.is_none());
    }
    Ok(())
}

#[test]
fn managed_group_restore_does_not_disclose_peer_context() -> Test {
    use hex_daemon::platform::Mode;
    let tmp = root()?;
    common::compile_agent(&tmp.path().join("home"), "agy")?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let pair = bind_pair(&mut c)?;
    let dispatch_log = select_dir(&mut c, tmp.path())?;
    let Reply::Started(a) = c.request(&Request::Workspace { backends: pair })? else {
        return Err("a".into());
    };
    let b = begin(&mut c)?;
    let Reply::Saved(s) = c.request(&Request::WorkspaceGroup(vec![a.bot, b.bot]))? else {
        return Err("group".into());
    };
    let Reply::Started(left) = c.request(&Request::Begin(s.try_into()?, a.bot))? else {
        return Err("left".into());
    };
    let Reply::Started(right) = c.request(&Request::Begin(s.try_into()?, b.bot))? else {
        return Err("right".into());
    };
    assert!(
        matches!(
            c.request(&Request::Start(left, Mode::LocalUser))?,
            Reply::Ok
        ),
        "dispatch {:?}",
        fs::read_to_string(&dispatch_log)
    );
    c.delta(left, "question-a")?;
    c.delta(right, "hidden-peer")?;
    let Reply::Started(next) = c.request(&Request::Switch(left, Switch::RateLimited))? else {
        return Err("peer leaked".into());
    };
    c.delta(right, "hidden-peer")?;
    let Reply::Binding(plan) = c.request(&Request::Resume(next))? else {
        return Err("plan".into());
    };
    assert!(plan.native.is_some());
    assert_eq!(plan.through, 5);
    c.request(&Request::Cancel(next))?;
    Ok(())
}

#[test]
fn synthetic_keychain_roundtrip_is_local_to_one_authenticated_client() -> Test {
    use hex_daemon::platform::{Mode, SecretStore};
    use zeroize::Zeroizing;
    struct Synthetic;
    impl SecretStore for Synthetic {
        fn put(&self, _: Uuid, b: &[u8]) -> hex_daemon::Result<()> {
            if b == [42, 13, 8] {
                Ok(())
            } else {
                Err(hex_daemon::Error::Denied)
            }
        }
        fn read(&self, _: Uuid) -> hex_daemon::Result<Zeroizing<Vec<u8>>> {
            Ok(Zeroizing::new(vec![42, 13, 8]))
        }
        fn remove(&self, _: Uuid) -> hex_daemon::Result<()> {
            if !std::path::Path::new("delete-attempt").exists() {
                fs::write("delete-attempt", b"")?;
                let until = Instant::now() + Duration::from_secs(2);
                while !std::path::Path::new("release-delete").exists() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(10))
                }
                return Err(hex_daemon::Error::Denied);
            }
            Ok(())
        }
    }
    if let Some(dir) = std::env::var_os("HEX_TEST_EPHEMERAL_VAULT") {
        return Ok(hex_daemon::transport::serve_with_store(
            std::path::Path::new(&dir),
            [6; 32],
            None,
            Synthetic,
        )?);
    }
    let tmp = root()?;
    common::compile_agent(&tmp.path().join("home"), "agy")?;
    fs::write(tmp.path().join("verify-pipe"), b"")?;
    let dir = tmp.path().join("run");
    let mut p = Process {
        child: Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "synthetic_keychain_roundtrip_is_local_to_one_authenticated_client",
            ])
            .current_dir(tmp.path())
            .env("HOME", tmp.path().join("home"))
            .env("HEX_TEST_EPHEMERAL_VAULT", &dir)
            .stdout(Stdio::null())
            .spawn()?,
    };
    let path = dir.join("daemon.sock");
    let start = Instant::now();
    // bind creates the socket node before listen accepts connections.
    // Require the same readiness probe as launch(), within this fixture's budget.
    while !path.exists() || UnixStream::connect(&path).is_err() {
        if p.child.try_wait()?.is_some() || start.elapsed() > Duration::from_secs(4) {
            return Err("startup".into());
        }
        std::thread::sleep(Duration::from_millis(5))
    }
    let key = AppKey::new([6; 32]);
    let mut client = Client::connect(&path, &key)?;
    let pair = bind_pair(&mut client)?;
    let backend = pair[0];
    select_dir(&mut client, tmp.path())?;
    let Reply::Started(f) = client.request(&Request::Workspace { backends: pair })? else {
        return Err("open".into());
    };
    assert!(matches!(
        client.request(&Request::StartWithCredential(f, Mode::LocalUser))?,
        Reply::Rejected
    ));
    client.save_secret(backend, &[42, 13, 8])?;
    let mut second = Client::connect(&path, &key)?;
    let Reply::Candidates(_, pins) = second.request(&Request::Inspect(
        hex_daemon::platform::Agent::Agy,
        backend,
        false,
    ))?
    else {
        return Err("inspect".into());
    };
    assert!(matches!(
        second.request(&Request::Bind(backend, pins[0]))?,
        Reply::Ok
    ));
    client.request(&Request::Inspect(
        hex_daemon::platform::Agent::Agy,
        backend,
        false,
    ))?;
    assert!(matches!(
        client.request(&Request::Bind(backend, pins[0]))?,
        Reply::Rejected
    ));
    assert!(matches!(
        second.request(&Request::StartWithCredential(f, Mode::LocalUser))?,
        Reply::Rejected
    ));
    let action = hex_daemon::ids::ActionId::fresh();
    assert!(matches!(
        client.request(&Request::Intent(f, action))?,
        Reply::Ok
    ));
    assert!(matches!(
        client.request(&Request::Receipt(f, action, [8; 32]))?,
        Reply::Ok
    ));
    let Reply::Capabilities(caps) =
        client.request(&Request::StartWithCredential(f, Mode::LocalUser))?
    else {
        return Err("launch".into());
    };
    assert!(caps.credential_pipe);
    let observed = serde_json::to_value(&caps)?;
    assert_eq!(observed["targetReady"], false);
    assert_eq!(observed["publisherVerified"], false);
    assert_eq!(caps.protocol, hex_daemon::platform::Protocol::Acp);
    assert_eq!(caps.auth, hex_daemon::platform::Auth::Unknown);
    let deletion = std::thread::spawn(move || {
        let result = client.request(&Request::DeleteSecret(backend));
        (client, result)
    });
    let until = Instant::now() + Duration::from_secs(3);
    while !tmp.path().join("delete-attempt").exists() {
        if Instant::now() > until {
            return Err("no removal".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let raced = second.save_secret(backend, &[42, 13, 8]);
    fs::write(tmp.path().join("release-delete"), b"")?;
    let (mut client, first) = deletion.join().map_err(|_| "delete")?;
    assert!(matches!(raced, Err(hex_daemon::Error::Denied)));
    let report = serde_json::to_value(first?)?;
    assert_eq!(report["Revoked"]["deleted"], false);
    assert_eq!(report["Revoked"]["pending"], true);
    assert_eq!(report["Revoked"]["consumers"][0]["cancelled"], true);
    assert_eq!(
        report["Revoked"]["consumers"][0]["stop"]["groupCleanup"],
        "Confirmed"
    );
    let Reply::Started(probe) = client.request(&Request::Workspace {
        backends: vec![backend],
    })?
    else {
        return Err("probe".into());
    };
    assert!(matches!(
        client.request(&Request::StartWithCredential(probe, Mode::LocalUser))?,
        Reply::Rejected
    ));
    assert!(matches!(
        client.save_secret(backend, &[42, 13, 8]),
        Err(hex_daemon::Error::Denied)
    ));
    assert!(matches!(
        client.request(&Request::DeleteSecret(backend))?,
        Reply::Ok
    ));
    assert!(matches!(
        client.request(&Request::Running(f))?,
        Reply::Rejected
    ));
    assert!(matches!(
        client.request(&Request::StartWithCredential(f, Mode::LocalUser))?,
        Reply::Rejected
    ));
    second.save_secret(backend, &[42, 13, 8])?;
    assert!(matches!(
        client.request(&Request::DeleteSecret(backend))?,
        Reply::Rejected
    ));
    assert!(matches!(
        second.request(&Request::StartWithCredential(probe, Mode::LocalUser))?,
        Reply::Capabilities(_)
    ));
    // Only inject a write failure in the private test DB. Observe all
    // revocation behavior and recovery through the authenticated socket.
    let fault = rusqlite::Connection::open(dir.with_file_name("db").join("main.sqlite"))?;
    fault.execute_batch(
        "CREATE TRIGGER synthetic_failure BEFORE UPDATE ON turns
        BEGIN SELECT raise(ABORT,'fixture'); END;",
    )?;
    let Reply::Revoked(interrupted) = second.request(&Request::Revoke(backend))? else {
        return Err("interrupted".into());
    };
    assert!(interrupted.deleted && interrupted.pending);
    assert!(!interrupted.consumers[0].cancelled);
    assert!(interrupted.consumers[0].stop.leader_exit.is_some());
    assert!(matches!(
        second.request(&Request::Running(probe))?,
        Reply::Rejected
    ));
    fault.execute_batch("DROP TRIGGER synthetic_failure;")?;
    drop(fault);
    let Reply::Revoked(final_report) = second.request(&Request::Revoke(backend))? else {
        return Err("revocation".into());
    };
    assert!(!final_report.pending && final_report.deleted);
    assert_eq!(final_report.consumers.len(), 1);
    assert!(final_report.consumers[0].cancelled);
    let Reply::Revoked(again) = second.request(&Request::Revoke(backend))? else {
        return Err("repeated revoke".into());
    };
    assert!(again.deleted && !again.pending);
    assert_eq!(again.consumers[0].fence, probe);
    revoke_after_independent_change(&dir, &mut client, &mut second, backend, false)?;
    revoke_after_independent_change(&dir, &mut client, &mut second, backend, true)?;
    client.request(&Request::Shutdown)?;
    assert!(p.child.wait()?.success());
    Ok(())
}

#[test]
fn process_benchmark_enforces_strict_limits() -> Test {
    assert!(
        Command::new("/usr/bin/nice")
            .args(["-n", "15", "python3", "-B", "benches/test_daemon.py"])
            .status()?
            .success()
    );
    Ok(())
}

#[test]
fn synchronous_delta_returns_its_batch_ack() -> Test {
    let tmp = root()?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut client = Client::connect(&path, &AppKey::new([6; 32]))?;
    let f = begin(&mut client)?;
    assert!(matches!(
        client.request(&Request::Delta(f, "one".into()))?,
        Reply::Committed(2)
    ));
    Ok(())
}

fn rebind(c: &mut Client, f: Fence) -> Test {
    let Reply::Candidates(_, pins) = c.request(&Request::Inspect(
        hex_daemon::platform::Agent::Agy,
        f.backend,
        false,
    ))?
    else {
        return Err("inspect".into());
    };
    assert!(matches!(
        c.request(&Request::Bind(f.backend, pins[0]))?,
        Reply::Ok
    ));
    Ok(())
}

#[test]
fn cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed() -> Test {
    use hex_daemon::platform::Mode;
    if let Some(dir) = std::env::var_os("HEX_TEST_CONFIRMATION") {
        return Ok(hex_daemon::transport::serve_with_cleanup_check(
            std::path::Path::new(&dir),
            [6; 32],
            || std::path::Path::new("confirmed").exists(),
        )?);
    }
    let tmp = root()?;
    common::compile_agent(&tmp.path().join("home"), "agy")?;
    // This case measures dispatch counts across a cleanup barrier. Pay the
    // fresh Mach-O first-exec cost before the Start deadline, without entering
    // ACP. concurrent_cold_start_has_bounded_initialize_budget stays cold.
    assert!(
        Command::new(tmp.path().join("home/.local/bin/agy"))
            .arg("--fixture-ready")
            .env_clear()
            .current_dir(tmp.path())
            .status()?
            .success()
    );
    let starts = tmp.path().join("starts");
    fs::write(&starts, b"")?;
    let path = tmp.path().join("run/daemon.sock");
    let key = AppKey::new([6; 32]);
    let spawn = || -> Result<(Process, Client), Box<dyn std::error::Error>> {
        let child = Process {
            child: Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "cleanup_barrier_survives_retry_rebind_and_reopen_until_confirmed",
                ])
                .current_dir(tmp.path())
                .env("HOME", tmp.path().join("home"))
                .env("HEX_TEST_CONFIRMATION", tmp.path().join("run"))
                .stdout(Stdio::null())
                .spawn()?,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(c) = Client::connect(&path, &key) {
                return Ok((child, c));
            }
            if Instant::now() >= deadline {
                return Err("startup".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let (mut p, mut c) = spawn()?;
    let backends = bind_pair(&mut c)?;
    let dispatch_log = select_dir(&mut c, tmp.path())?;
    let Reply::Started(a) = c.request(&Request::Workspace { backends })? else {
        return Err("open".into());
    };
    let started = c.request(&Request::Start(a, Mode::LocalUser))?;
    assert!(
        matches!(started, Reply::Ok),
        "Start {:?}, entry markers {:?}, {:?}",
        serde_json::to_value(started)?,
        fs::metadata(&starts).map(|m| m.len()),
        fs::read_to_string(&dispatch_log)
    );
    let wire = serde_json::to_value(c.request(&Request::Switch(a, Switch::RateLimited))?)?;
    let next: Fence = serde_json::from_value(wire["CleanupPending"].clone())?;
    let retry = |c: &mut Client| -> Test {
        let wire = serde_json::to_value(c.request(&Request::Start(next, Mode::LocalUser))?)?;
        assert_eq!(wire["CleanupPending"], serde_json::to_value(next)?);
        assert_eq!(fs::read(&starts)?, b"x");
        Ok(())
    };
    retry(&mut c)?;
    drop(c);
    let mut c = Client::connect(&path, &key)?;
    rebind(&mut c, next)?;
    retry(&mut c)?;
    c.request(&Request::Shutdown)?;
    assert!(p.child.wait()?.success());
    let (mut p, mut c) = spawn()?;
    rebind(&mut c, next)?;
    retry(&mut c)?;
    fs::write(tmp.path().join("confirmed"), b"")?;
    assert!(matches!(
        c.request(&Request::Start(next, Mode::LocalUser))?,
        Reply::Ok
    ));
    assert_eq!(fs::read(starts)?, b"xx");
    c.request(&Request::Cancel(next))?;
    c.request(&Request::Shutdown)?;
    assert!(p.child.wait()?.success());
    Ok(())
}

#[test]
fn binding_commands_require_a_backend_uuid_v7() {
    let bad = "00000000-0000-4000-8000-000000000001";
    for cmd in [
        serde_json::json!({"Inspect":["Agy",bad,false]}),
        serde_json::json!({"SaveSecret":bad}),
        serde_json::json!({"DeleteSecret":bad}),
        serde_json::json!({"Login":bad}),
    ] {
        assert!(serde_json::from_value::<Request>(cmd).is_err());
    }
}

#[test]
fn rejected_overflow_cannot_steal_another_bots_ack() -> Test {
    let tmp = root()?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let a = begin(&mut c)?;
    let b = begin(&mut c)?;
    let left = c.submit_delta(a, "valid")?;
    let rejected = c.submit_delta(a, &"x".repeat(16385))?;
    c.ping(ClientFrame::Ping { seq: 4 })?;
    assert!(matches!(
        c.request(&Request::Delta(b, "peer".into()))?,
        Reply::Committed(2)
    ));
    let mut receipts = [c.batch_ack()?, c.batch_ack()?];
    receipts.sort_by_key(|ack| ack.deltas[0]);
    assert_eq!(receipts[0].fence, a);
    assert_eq!(receipts[0].deltas, [left]);
    assert_eq!(receipts[0].committed, Some(2));
    assert_eq!(receipts[1].fence, a);
    assert_eq!(receipts[1].deltas, [rejected]);
    assert_eq!(receipts[1].committed, None);
    let Reply::Events(list) = c.request(&Request::Since(a.session, 1))? else {
        return Err("list".into());
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].body, "valid");
    Ok(())
}

fn revoke_after_independent_change(
    dir: &std::path::Path,
    other: &mut Client,
    owner: &mut Client,
    backend: BackendId,
    switch: bool,
) -> Test {
    use hex_daemon::platform::Mode;
    let Reply::Started(old) = owner.request(&Request::Workspace {
        backends: vec![backend, BackendId::fresh()],
    })?
    else {
        return Err("workspace".into());
    };
    owner.save_secret(backend, &[42, 13, 8])?;
    assert!(matches!(
        owner.request(&Request::StartWithCredential(old, Mode::LocalUser))?,
        Reply::Capabilities(_)
    ));
    let fault = rusqlite::Connection::open(dir.with_file_name("db").join("main.sqlite"))?;
    fault.execute_batch(
        "CREATE TRIGGER interrupt_revoke BEFORE UPDATE ON turns
        BEGIN SELECT raise(ABORT,'fixture'); END;",
    )?;
    let Reply::Revoked(first) = owner.request(&Request::Revoke(backend))? else {
        return Err("revoke".into());
    };
    assert!(first.deleted && first.pending && !first.consumers[0].cancelled);
    fault.execute_batch("DROP TRIGGER interrupt_revoke;")?;
    drop(fault);

    // Independent authenticated work wins the race with the retry.
    let successor = if switch {
        other.request(&Request::Switch(old, Switch::RateLimited))?
    } else {
        assert!(matches!(other.request(&Request::Cancel(old))?, Reply::Ok));
        other.request(&Request::Begin(old.session, old.bot))?
    };
    let Reply::Started(next) = successor else {
        return Err("successor".into());
    };
    let Reply::Revoked(retried) = owner.request(&Request::Revoke(backend))? else {
        return Err("retry".into());
    };
    assert_eq!(retried.consumers[0].fence, old);
    assert!(retried.deleted);
    assert_eq!(retried.pending, switch);
    assert_eq!(retried.consumers[0].cancelled, !switch);
    assert!(matches!(
        other.request(&Request::Delta(next, "still live".into()))?,
        Reply::Committed(_)
    ));
    let Reply::Events(events) = other.request(&Request::Since(old.session, 0))? else {
        return Err("events".into());
    };
    let cancelled: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "cancel")
        .map(|e| e.attempt)
        .collect();
    if switch {
        assert!(cancelled.is_empty());
        assert!(matches!(other.request(&Request::Cancel(next))?, Reply::Ok));
        let Reply::Revoked(unproven) = owner.request(&Request::Revoke(backend))? else {
            return Err("proof".into());
        };
        assert!(unproven.pending && !unproven.consumers[0].cancelled);
        assert!(owner.save_secret(backend, &[42, 13, 8]).is_err());
    } else {
        assert_eq!(cancelled, [old.attempt]);
    }
    Ok(())
}

#[test]
fn legacy_delta_consumes_only_its_ordinal_in_a_committed_batch() -> Test {
    let tmp = root()?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let f = begin(&mut c)?;
    assert_eq!(c.submit_delta(f, "one")?, 1);
    assert!(matches!(
        c.request(&Request::Delta(f, "two".into()))?,
        Reply::Committed(2)
    ));
    // A single row with both parts rules out accidentally passing in two windows.
    let Reply::Events(events) = c.request(&Request::Since(f.session, 1))? else {
        return Err("events".into());
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].body, "onetwo");
    assert_eq!(c.submit_delta(f, "marker")?, 3);
    c.request(&Request::Since(f.session, 2))?;
    for (ordinal, seq) in [(1, 2), (3, 3)] {
        let ack = c.batch_ack()?;
        assert_eq!(ack.fence, f);
        assert_eq!(ack.deltas, [ordinal]);
        assert_eq!(ack.committed, Some(seq));
    }
    Ok(())
}

#[test]
fn rejected_mixed_batch_preserves_async_members_and_peer_order() -> Test {
    let tmp = root()?;
    let (_p, path) = launch(&tmp.path().join("run"))?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let peer = begin(&mut c)?;
    let stale = begin(&mut c)?;
    assert!(matches!(c.request(&Request::Cancel(stale))?, Reply::Ok));
    let first = c.submit_delta(peer, "left")?;
    let old = c.submit_delta(stale, "refused")?;
    let second = c.submit_delta(peer, "right")?;
    let late = c.submit_delta(stale, "late")?;
    assert!(matches!(
        c.request(&Request::Delta(stale, "sync".into()))?,
        Reply::BatchRejected
    ));
    let marker = c.submit_delta(peer, "marker")?;
    let Reply::Events(events) = c.request(&Request::Since(peer.session, 1))? else {
        return Err("events".into());
    };
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].body, "leftright");
    assert_eq!(events[1].body, "marker");
    let Reply::Events(rejected) = c.request(&Request::Since(stale.session, 2))? else {
        return Err("rejected".into());
    };
    assert!(rejected.is_empty());
    for (fence, ids, seq) in [
        (peer, vec![first, second], Some(2)),
        (stale, vec![old, late], None),
        (peer, vec![marker], Some(3)),
    ] {
        let ack = c.batch_ack()?;
        assert_eq!(ack.fence, fence);
        assert_eq!(ack.deltas, ids);
        assert_eq!(ack.committed, seq);
    }
    Ok(())
}

// Reject only the complete joined payload. If a timer split these two
// submissions, the synchronous part would commit and the test would fail.
#[test]
fn rejection_of_a_joined_payload_returns_each_ordinal_once() -> Test {
    let tmp = root()?;
    let dir = tmp.path().join("run");
    let (_p, path) = launch(&dir)?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let f = begin(&mut c)?;
    let fault = rusqlite::Connection::open(dir.with_file_name("db").join("main.sqlite"))?;
    fault.execute_batch(
        "CREATE TRIGGER reject_joined BEFORE INSERT ON canonical_events
         WHEN new.body='joined' BEGIN SELECT raise(ABORT,'fixture'); END;",
    )?;
    assert_eq!(c.submit_delta(f, "join")?, 1);
    assert!(matches!(
        c.request(&Request::Delta(f, "ed".into()))?,
        Reply::BatchRejected
    ));
    assert_eq!(c.submit_delta(f, "after")?, 3);
    let Reply::Events(events) = c.request(&Request::Since(f.session, 1))? else {
        return Err("events".into());
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].body, "after");
    for (ordinal, seq) in [(1, None), (3, Some(2))] {
        let ack = c.batch_ack()?;
        assert_eq!(ack.fence, f);
        assert_eq!(ack.deltas, [ordinal]);
        assert_eq!(ack.committed, seq);
    }
    Ok(())
}

#[test]
fn concurrent_cold_start_has_bounded_initialize_budget() -> Test {
    let h = root()?;
    common::compile_agent(&h.path().join("home"), "agy")?;
    let (mut p, path) = launch(&h.path().join("run"))?;
    let key = AppKey::new([6; 32]);
    let mut peer = Client::connect(&path, &key)?;
    let mut c = Client::connect(&path, &key)?;
    let backends = bind_pair(&mut c)?;
    let dispatch_log = select_dir(&mut c, h.path())?;
    let Reply::Started(a) = c.request(&Request::Workspace { backends })? else {
        return Err("open".into());
    };
    // Bound the whole Start latency from the client, including first exec.
    // Sleeping inside the child stacks an uncontrolled OS delay on the case.
    fs::write(h.path().join("hold-initialize"), "")?;
    let at = Instant::now();
    let start = std::thread::spawn(move || {
        c.request(&Request::Start(a, hex_daemon::platform::Mode::LocalUser))
    });
    std::thread::sleep(Duration::from_millis(100));
    assert!(matches!(
        peer.ping(ClientFrame::Ping { seq: 1 })?,
        ServerFrame::Pong { seq: 1, .. }
    ));
    assert!(!start.is_finished());
    std::thread::sleep(Duration::from_millis(2250).saturating_sub(at.elapsed()));
    assert!(!start.is_finished());
    fs::remove_file(h.path().join("hold-initialize"))?;
    let reply = start.join().map_err(|_| "worker")??;
    assert!(
        matches!(reply, Reply::Ok),
        "Start {:?} at {:?}, {:?}",
        serde_json::to_value(reply)?,
        at.elapsed(),
        fs::read_to_string(&dispatch_log)
    );
    assert!(at.elapsed() < Duration::from_secs(3));
    peer.request(&Request::Shutdown)?;
    assert!(p.child.wait()?.success());
    Ok(())
}
#[test]
fn dispatch_failure_distinguishes_timeout_eof_and_recheck() -> Test {
    use hex_daemon::platform::Mode;
    let h = root()?;
    common::compile_agent(&h.path().join("home"), "agy")?;
    let dir = h.path().join("run");
    let (mut p, path) = launch(&dir)?;
    let mut c = Client::connect(&path, &AppKey::new([6; 32]))?;
    let backends = bind_pair(&mut c)?;
    let dispatch_log = select_dir(&mut c, h.path())?;
    let Reply::Started(a) = c.request(&Request::Workspace { backends })? else {
        return Err("open".into());
    };
    for (stage, class) in [
        ("initialize", "eof"),
        ("initialize", "timeout"),
        ("recheck", "denied"),
    ] {
        match class {
            "eof" => fs::write(h.path().join("exit-early"), "")?,
            "timeout" => {
                fs::remove_file(h.path().join("exit-early"))?;
                fs::write(h.path().join("initialize-delay"), "4500")?;
            }
            _ => fs::set_permissions(
                h.path().join("home/.local/bin/agy"),
                fs::Permissions::from_mode(0o600),
            )?,
        }
        assert!(matches!(
            c.request(&Request::Start(a, Mode::LocalUser))?,
            Reply::Rejected
        ));
        let data = fs::read_to_string(&dispatch_log)?;
        let last: serde_json::Value = serde_json::from_str(data.lines().last().ok_or("log")?)?;
        assert_eq!(last["phase"], stage);
        assert_eq!(last["failure"], class, "{last}");
        assert!(last["elapsed_us"].as_u64().is_some_and(|v| v > 0));
        assert!(
            !data.contains("agy") && !data.contains("protocolVersion") && !data.contains("/tmp")
        );
    }
    c.request(&Request::Shutdown)?;
    assert!(p.child.wait()?.success());
    Ok(())
}
