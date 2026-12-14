static FIXTURE_BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());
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
    tempfile::Builder::new().prefix("hx").tempdir_in("/tmp")
}
fn launch(dir: &std::path::Path) -> Result<(Process, PathBuf), Box<dyn std::error::Error>> {
    let mut p = Process {
        child: Command::new(env!("CARGO_BIN_EXE_hex-daemon"))
            .arg(dir)
            .current_dir(dir.parent().ok_or("parent")?)
            .env("HOME", dir.parent().ok_or("parent")?)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?,
    };
    p.child.stdin.take().ok_or("stdin")?.write_all(&[6; 32])?;
    let sock = dir.join("daemon.sock");
    let start = Instant::now();
    while !sock.exists() || UnixStream::connect(&sock).is_err() {
        if p.child.try_wait()?.is_some() || start.elapsed() > Duration::from_secs(5) {
            return Err("startup".into());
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

use hex_daemon::store::{Fence, Switch};
use uuid::Uuid;
fn begin(client: &mut Client) -> Result<Fence, Box<dyn std::error::Error>> {
    match client.request(&Request::Open {
        backends: vec![Uuid::now_v7(), Uuid::now_v7()],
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
    let action = Uuid::now_v7();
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
        request_id: Uuid::now_v7(),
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
    let bin = temp.path().join(".local/bin");
    fs::create_dir_all(&bin)?;
    let build = FIXTURE_BUILD.lock().map_err(|_| "compile lock")?;
    assert!(
        Command::new("/usr/bin/nice")
            .args([
                "-n",
                "15",
                "rustc",
                "--edition=2024",
                "tests/fixture/agent.rs",
                "-o"
            ])
            .arg(bin.join("agy"))
            .status()?
            .success()
    );
    drop(build);
    let (_p, path) = launch(&dir)?;
    let key = AppKey::new([6; 32]);
    let mut client = Client::connect(&path, &key)?;
    let a = Uuid::now_v7();
    let b = Uuid::now_v7();
    for backend in [a, b] {
        let Reply::Candidates(_, pins) =
            client.request(&Request::Inspect(Agent::Agy, backend, false))?
        else {
            return Err("inspect".into());
        };
        assert_eq!(pins.len(), 1);
        assert!(matches!(
            client.request(&Request::Bind(backend, pins[0]))?,
            Reply::Ok
        ));
    }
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
    assert!(matches!(
        client.request(&Request::Start(f, Mode::LocalUser))?,
        Reply::Ok
    ));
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
    assert!(matches!(client.request(&Request::Cancel(next))?, Reply::Ok));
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
    let bin = temp.path().join(".local/bin");
    fs::create_dir_all(&bin)?;
    let build = FIXTURE_BUILD.lock().map_err(|_| "compile lock")?;
    assert!(
        Command::new("/usr/bin/nice")
            .args([
                "-n",
                "15",
                "rustc",
                "--edition=2024",
                "tests/fixture/agent.rs",
                "-o"
            ])
            .arg(bin.join("codex"))
            .status()?
            .success()
    );
    drop(build);
    let (_p, path) = launch(&dir)?;
    let key = AppKey::new([6; 32]);
    let mut client = Client::connect(&path, &key)?;
    let backend = Uuid::now_v7();
    assert!(matches!(
        client.request(&Request::DeleteSecret(backend))?,
        Reply::Rejected
    ));
    assert!(matches!(
        client.request(&Request::Install(backend))?,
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
    assert!(another.guide_read().is_err());
    assert!(client.guide_read()?.starts_with(b"fixture-tty"));
    assert!(matches!(client.request(&Request::CloseGuide)?, Reply::Ok));
    assert!(client.guide_read().is_err());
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
    let Reply::Started(left) = c.request(&Request::Begin(group_session, a.bot))? else {
        return Err("left".into());
    };
    let Reply::Started(right) = c.request(&Request::Begin(group_session, b.bot))? else {
        return Err("right".into());
    };
    assert!(matches!(c.request(&Request::Cancel(left))?, Reply::Ok));
    c.delta(right, "peer")?;
    assert!(matches!(c.batch()?, Reply::Committed(4)));
    assert!(matches!(
        c.request(&Request::Begin(group_session, a.bot))?,
        Reply::Started(_)
    ));
    Ok(())
}
