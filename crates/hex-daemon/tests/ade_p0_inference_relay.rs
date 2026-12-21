// Offline OS probes. The installed Codex runs only with synthetic credentials.
use hex_daemon::platform::secure_temp_dir;
mod private_dir {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/transport/wire/turns/live/native/private_dir.rs"
    ));
}

use hex_agent::{
    Api,
    live::{
        NativeProtocol, TurnCancel,
        inference_relay::{Relay, Scope},
    },
};
use hex_daemon::platform::{
    native_launch_policy, native_sandbox_policy, native_sandbox_policy_with_relay,
};
use private_dir::{Anchor, Private};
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
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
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

// A listener inventory is meaningful only when no other test can bind in this PID.
fn isolated(installation_home: Option<&Path>) -> Test<bool> {
    let current = thread::current();
    let name = current.name().ok_or("test name")?;
    if let Some(parent) = std::env::var_os("HEX_RELAY_FIXTURE_PARENT") {
        assert!(parent == nix::unistd::getppid().as_raw().to_string().as_str());
        assert!(
            std::env::args()
                .skip(1)
                .eq(["--exact", name, "--nocapture"])
        );
        writeln!(
            std::io::stdout(),
            "fixture_enter={} case={name}",
            std::process::id()
        )?;
        return Ok(false);
    }

    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let child = Command::new(std::env::current_exe()?)
        .args(["--exact", name, "--nocapture"])
        .env_clear()
        .env("HOME", installation_home.unwrap_or(tmp.path()))
        .env("TMPDIR", tmp.path())
        .env("HEX_RELAY_FIXTURE_PARENT", std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let pid = child.id();
    let output = child.wait_with_output()?;
    let stdout = std::str::from_utf8(&output.stdout)?;
    let entered = format!("fixture_enter={pid} case={name}");
    let mut summaries = stdout.lines().filter(|s| s.starts_with("test result:"));
    let passed = "test result: ok. 1 passed; 0 failed; 0 ignored;";
    if !output.status.success()
        || stdout.matches(&entered).count() != 1
        || !summaries.next().is_some_and(|s| s.starts_with(passed))
        || summaries.next().is_some()
    {
        return Err("isolated relay fixture failed or missing".into());
    }
    writeln!(std::io::stderr(), "fixture_reaped={pid} case={name}")?;
    Ok(true)
}

#[derive(Debug, thiserror::Error)]
#[error("unexpected listening ports {0:?}")]
struct UnexpectedListeners(Vec<u16>);

struct Listeners(Vec<(i32, u16)>);

impl Listeners {
    fn baseline(up: &TcpListener, other: Option<&TcpListener>) -> Test<Self> {
        use std::os::fd::AsRawFd;
        let mut controls = vec![(up.as_raw_fd(), up.local_addr()?.port())];
        if let Some(other) = other {
            controls.push((other.as_raw_fd(), other.local_addr()?.port()));
        }
        let baseline = Self(controls);
        baseline.closed(Instant::now() + WAIT)?;
        Ok(baseline)
    }

    fn extra(&self, until: Instant) -> Test<Vec<u16>> {
        use hex_daemon::platform::probe::{MAX_STREAM_BYTES, run_bounded};
        let pid = std::process::id();
        let mut command = Command::new("/usr/sbin/lsof");
        command.args([
            "-nP",
            "-a",
            "-p",
            &pid.to_string(),
            "-iTCP",
            "-sTCP:LISTEN",
            "-Ffn",
        ]);
        let remaining = until
            .checked_duration_since(Instant::now())
            .ok_or("listener deadline")?;
        let result = run_bounded(&mut command, Path::new("/"), remaining.min(WAIT))?;
        let text = result.stdout;
        if !result.success
            || result.timed_out
            || Instant::now() >= until
            || !result.stderr.is_empty()
            || text.len() >= MAX_STREAM_BYTES
            || !text.ends_with('\n')
        {
            return Err("listener inventory unavailable".into());
        }
        let mut rows = text.split_terminator('\n');
        let header = format!("p{pid}");
        if rows.next() != Some(header.as_str()) {
            return Err("listener PID mismatch".into());
        }
        let mut sockets = Vec::new();
        while let Some(field) = rows.next() {
            let fd: i32 = field
                .strip_prefix('f')
                .ok_or("missing descriptor")?
                .parse()?;
            let row = rows.next().ok_or("missing listener name")?;
            let port: u16 = row
                .strip_prefix("n127.0.0.1:")
                .ok_or("unexpected listener")?
                .parse()?;
            if fd < 0
                || field != format!("f{fd}")
                || port == 0
                || row != format!("n127.0.0.1:{port}")
                || sockets.iter().any(|&(f, p)| f == fd || p == port)
            {
                return Err("invalid or repeated listener".into());
            }
            sockets.push((fd, port));
        }
        for control in &self.0 {
            let index = sockets
                .iter()
                .position(|s| s == control)
                .ok_or("missing listener control")?;
            sockets.swap_remove(index);
        }
        Ok(sockets.into_iter().map(|(_, port)| port).collect())
    }

    fn live(&self, port: u16, until: Instant) -> Test {
        assert_eq!(self.extra(until)?, [port]);
        Ok(())
    }

    fn closed(&self, until: Instant) -> Test {
        let extra = self.extra(until)?;
        if !extra.is_empty() {
            return Err(UnexpectedListeners(extra).into());
        }
        Ok(())
    }
}

struct Direct {
    listeners: Listeners,
    owner: std::sync::Weak<dyn Fn() -> bool + Send + Sync>,
}

impl Direct {
    fn closed(&self, until: Instant) -> Test {
        if self.owner.upgrade().is_some() {
            return Err("relay scope survived drop".into());
        }
        self.listeners.closed(until)
    }
}

fn relay(up: &TcpListener, other: Option<&TcpListener>, scope: Scope) -> Test<(Relay, Direct)> {
    let listeners = Listeners::baseline(up, other)?;
    assert_eq!(Arc::strong_count(&scope.current), 1);
    let owner = Arc::downgrade(&scope.current);
    let expires = scope.expires;
    let relay = Relay::loopback(Api::OpenAiResponses, up.local_addr()?, scope)?;
    listeners.live(relay.active_port()?, expires.min(Instant::now() + WAIT))?;
    Ok((relay, Direct { listeners, owner }))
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
    writeln!(
        std::io::stderr(),
        "pid={} target={}:{port} errno=EPERM",
        std::process::id(),
        Ipv4Addr::from(ip)
    )?;
    Ok(())
}

fn verify_network_peer(
    pid: u32,
    window: DenialWindow,
    output: std::process::Output,
    targets: &[std::net::SocketAddr],
) -> Test {
    assert!(output.status.success());
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains(KEY));
    }
    let diagnostics = std::str::from_utf8(&output.stderr)?;
    for target in targets {
        let marker = format!("pid={pid} target={target} errno=EPERM");
        assert_eq!(
            diagnostics.lines().filter(|line| *line == marker).count(),
            1
        );
        writeln!(std::io::stderr(), "{marker}")?;
    }
    window.require("relay-peer", pid, &["network-outbound"], |events| {
        Ok(targets.iter().all(|target| {
            // Darwin can omit the IP. The asterisk here is a literal byte.
            let address = format!("network-outbound {target}");
            let port_only = format!("network-outbound remote:*:{}", target.port());
            events
                .iter()
                .any(|event| event == &address || event == &port_only)
        }))
    })
}

fn relay_port(config: &str) -> Test<u16> {
    Ok(config
        .lines()
        .find_map(|l| l.strip_prefix("base_url = \"http://127.0.0.1:"))
        .and_then(|s| s.strip_suffix("/v1\""))
        .ok_or("relay url")?
        .parse()?)
}

// Independently spell the entire delta. No public profile builder grants it.
fn expected_sync_rules() -> String {
    let uid = nix::unistd::geteuid().as_raw();
    format!(
        r#" (allow file-read-metadata (literal "/etc")) (allow ipc-posix-shm-read-data (ipc-posix-name "apple.cfprefs.{uid}v1")) (allow ipc-posix-shm-read-data (ipc-posix-name "apple.cfprefs.daemonv1")) (allow mach-lookup (global-name "com.apple.cfprefsd.daemon") (global-name "com.apple.cfprefsd.agent"))"#
    )
}

const CLOCK_SUBSYSTEM: &str = "com.hexagon.tests.relay.clock";

fn random_id() -> Test<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "random unavailable")?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

fn emit_marker(message: &str, deadline: Instant) -> Test<u32> {
    let mut command = Command::new("/usr/bin/log");
    command.args([
        "emit",
        "--subsystem",
        CLOCK_SUBSYSTEM,
        "--category",
        "window",
        "--public",
        message,
    ]);
    let (pid, output) = run_log(command, deadline)?;
    if !output.is_empty() || Instant::now() >= deadline {
        return Err("invalid log marker emission".into());
    }
    Ok(pid)
}

struct LogStart {
    wall: SystemTime,
    id: String,
    pid: u32,
    remaining: Duration,
}

impl LogStart {
    fn emit() -> Test<Self> {
        let deadline = Instant::now() + WAIT;
        let id = random_id()?;
        let wall = SystemTime::now();
        let pid = emit_marker(&format!("start-{id}"), deadline)?;
        Ok(Self {
            wall,
            id,
            pid,
            remaining: deadline.saturating_duration_since(Instant::now()),
        })
    }

    // Charge both emissions to the existing capture budget, excluding child execution.
    fn closed(&self) -> Test<DenialWindow> {
        let deadline = Instant::now() + self.remaining;
        let pid = emit_marker(&format!("end-{}", self.id), deadline)?;
        let exited = SystemTime::now();
        let (start, end) = DenialWindow::bounds(self.wall, exited)?;
        Ok(DenialWindow {
            start,
            end,
            exited,
            deadline,
            markers: [
                (self.pid, format!("start-{}", self.id)),
                (pid, format!("end-{}", self.id)),
            ],
        })
    }
}

// Wall time selects candidates only. Log-store ticks on the same boot decide membership.
struct DenialWindow {
    start: u64,
    end: u64,
    exited: SystemTime,
    deadline: Instant,
    markers: [(u32, String); 2],
}

impl DenialWindow {
    fn bounds(started: SystemTime, exited: SystemTime) -> Test<(u64, u64)> {
        exited
            .duration_since(started)
            .map_err(|_| "clock reversed during probe")?;
        let start = started.duration_since(UNIX_EPOCH)?.as_secs();
        let end = exited.duration_since(UNIX_EPOCH)?;
        let end = end
            .as_secs()
            .checked_add(u64::from(end.subsec_nanos() != 0))
            .ok_or("invalid log window")?;
        if start >= end {
            return Err("empty log window".into());
        }
        Ok((
            start.checked_sub(1).ok_or("invalid lower bound")?,
            end.checked_add(1).ok_or("invalid upper bound")?,
        ))
    }

    fn require(
        &self,
        name: &str,
        pid: u32,
        operations: &[&str],
        mut check: impl FnMut(&[String]) -> Result<bool, &'static str>,
    ) -> Test {
        let deadline = self.deadline;
        let prefix = format!("Sandbox: {name}({pid}) deny(1) ");
        let filters = operations
            .iter()
            .map(|operation| format!(r#"eventMessage CONTAINS "{prefix}{operation} ""#))
            .collect::<Vec<_>>()
            .join(" OR ");
        let predicate = format!(
            r#"(process == "kernel" AND ({filters})) OR (subsystem == "{CLOCK_SUBSYSTEM}" AND (eventMessage == "{}" OR eventMessage == "{}"))"#,
            self.markers[0].1, self.markers[1].1
        );
        let mut last = self.exited;
        let mut attempts = 0;
        loop {
            let now = SystemTime::now();
            if now < last {
                return Err("clock reversed during log capture".into());
            }
            attempts += 1;
            let mut command = Command::new("/usr/bin/log");
            command
                .args(["show", "--start"])
                .arg(format!("@{}", self.start))
                .arg("--end")
                .arg(format!("@{}", self.end))
                .args([
                    "--info",
                    "--debug",
                    "--style",
                    "json",
                    "--predicate",
                    &predicate,
                ]);
            let result = run_log(command, deadline)
                .and_then(|(_, bytes)| parse_denials(&bytes, &self.markers, &prefix, operations))
                .and_then(|events| {
                    if events.is_empty() {
                        Ok(false)
                    } else {
                        check(&events)
                    }
                });
            last = SystemTime::now();
            let remaining = deadline.saturating_duration_since(Instant::now());
            let result = if last < now {
                Err("clock reversed")
            } else if remaining.is_zero() {
                Err("timeout")
            } else {
                result
            };
            let category = match result {
                Ok(true) => "matched",
                Ok(false) => "missing",
                Err(reason) => reason,
            };
            writeln!(
                std::io::stderr(),
                "kernel name={name} pid={pid} start=@{} end=@{} attempts={attempts} result={category} markers={},{}",
                self.start,
                self.end,
                self.markers[0].0,
                self.markers[1].0
            )?;
            if result? {
                return Ok(());
            }
            if deadline.saturating_duration_since(Instant::now()) <= Duration::from_millis(100) {
                return Err("required kernel denial missing".into());
            }
            thread::sleep(Duration::from_millis(100));
        }
    }
}

// Compare in memory before redaction. The generic probe truncates at 16 KiB.
fn run_log(mut command: Command, deadline: Instant) -> Result<(u32, Vec<u8>), &'static str> {
    use nix::fcntl::{FcntlArg, OFlag, fcntl};
    if Instant::now() >= deadline {
        return Err("timeout");
    }
    let mut child = command
        .env_clear()
        .env("HOME", "/")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "spawn failed")?;
    let result = (|| {
        let mut stdout = child.stdout.take().ok_or("no stdout")?;
        let mut stderr = child.stderr.take().ok_or("no stderr")?;
        fcntl(&stdout, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| "stdout flags")?;
        fcntl(&stderr, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).map_err(|_| "stderr flags")?;
        let mut bytes = Vec::new();
        let mut buf = [0; 8192];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("timeout");
            }
            let errors_done = match stderr.read(&mut [0]) {
                Ok(0) => true,
                Ok(_) => return Err("log stderr"),
                Err(e) if e.kind() == ErrorKind::WouldBlock => false,
                Err(_) => return Err("stderr read"),
            };
            match stdout.read(&mut buf) {
                Ok(0) => {
                    if errors_done
                        && let Some(status) = child.try_wait().map_err(|_| "wait failed")?
                    {
                        return status
                            .success()
                            .then_some((child.id(), bytes))
                            .ok_or("log failed");
                    }
                }
                Ok(n) => {
                    if bytes.len() + n >= 512 * 1024 {
                        return Err("output limit");
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(_) => return Err("stdout read"),
            }
            thread::sleep(remaining.min(Duration::from_millis(5)));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        child.wait().map_err(|_| "reap failed")?;
    }
    result
}

fn parse_denials(
    bytes: &[u8],
    markers: &[(u32, String); 2],
    prefix: &str,
    operations: &[&str],
) -> Result<Vec<String>, &'static str> {
    let rows: Vec<Value> = serde_json::from_slice(bytes).map_err(|_| "invalid log JSON")?;
    let mut boot = None;
    let mut ticks = [None; 2];
    let mut events = Vec::new();
    for row in &rows {
        let uuid = row["bootUUID"]
            .as_str()
            .and_then(|s| Uuid::try_parse(s).ok())
            .filter(|id| !id.is_nil())
            .ok_or("invalid boot")?;
        if boot.replace(uuid).is_some_and(|previous| previous != uuid) {
            return Err("different boot");
        }
        let tick = row["machTimestamp"]
            .as_u64()
            .filter(|&t| t != 0)
            .ok_or("invalid mach timestamp")?;
        if row["eventType"] != "logEvent" {
            return Err("unexpected log event type");
        }
        let message = row["eventMessage"].as_str().ok_or("missing event")?;
        if let Some(index) = markers.iter().position(|(_, text)| text == message) {
            if row["processID"].as_u64() != Some(u64::from(markers[index].0))
                || row["processImagePath"] != "/usr/bin/log"
                || row["senderImagePath"] != "/usr/bin/log"
                || row["subsystem"] != CLOCK_SUBSYSTEM
                || row["category"] != "window"
                || row["messageType"] != "Default"
                || ticks[index].replace(tick).is_some()
            {
                return Err("invalid clock marker");
            }
            continue;
        }
        if row["processID"].as_u64() != Some(0) || row["processImagePath"] != "/kernel" {
            return Err("unexpected source");
        }
        let message = message.trim_start();
        let (summary, event) = message
            .split_once(prefix)
            .ok_or("unexpected pid or process")?;
        if !summary.is_empty() {
            let (count, kind) = summary.trim().split_once(' ').ok_or("invalid summary")?;
            if !count.parse::<u32>().is_ok_and(|v| v > 0)
                || !matches!(kind, "duplicate report for" | "duplicate reports for")
            {
                return Err("invalid summary");
            }
        }
        let (operation, target) = event.split_once(' ').ok_or("missing target")?;
        if !operations.contains(&operation)
            || target.is_empty()
            || target.chars().any(char::is_control)
        {
            return Err("unexpected operation");
        }
        events.push((tick, event));
    }
    let [Some(start), Some(end)] = ticks else {
        // A valid but incomplete snapshot may only be reread under the original deadline.
        return Ok(Vec::new());
    };
    if start >= end {
        return Err("invalid marker order");
    }
    Ok(events
        .into_iter()
        .filter(|(tick, _)| start < *tick && *tick < end)
        .map(|(_, event)| event.to_owned())
        .collect())
}

#[test]
fn fixed_denial_window_and_kernel_source_are_required() -> Test {
    let start = UNIX_EPOCH + Duration::from_millis(1797862325011);
    let end = UNIX_EPOCH + Duration::from_millis(1797862325102);
    assert_eq!(DenialWindow::bounds(start, end)?, (1797862324, 1797862327));
    assert!(DenialWindow::bounds(end, start).is_err());

    assert_eq!(
        DenialWindow::bounds(
            UNIX_EPOCH + Duration::from_millis(1797848753750),
            UNIX_EPOCH + Duration::from_millis(1797848756001),
        )?,
        (1797848752, 1797848758)
    );

    let prefix = "Sandbox: defaults(123) deny(1) ";
    let event = "user-preference-read kcfpreferencesanyapplication";
    let ops = ["user-preference-read"];
    let markers = [(41, "start-test".to_owned()), (43, "end-test".to_owned())];
    let boot = "00000000-0000-4000-8000-000000000001";
    let marker = |i: usize, tick: u64| {
        json!({"bootUUID":boot,"machTimestamp":tick,"eventType":"logEvent",
            "messageType":"Default","subsystem":CLOCK_SUBSYSTEM,"category":"window",
            "processID":markers[i].0,"eventMessage":markers[i].1,
            "processImagePath":"/usr/bin/log","senderImagePath":"/usr/bin/log"})
    };
    // Wall time falls just before the child's launch second. Only the ticks delimit it.
    let row = json!({"processID":0,"processImagePath":"/kernel","eventType":"logEvent",
        "bootUUID":boot,"machTimestamp":20,"timestamp":"2026-12-21 09:12:04.996083-0500",
        "eventMessage":format!("1 duplicate report for  {prefix}{event}")});
    let rows = [marker(0, 10), row, marker(1, 30)];
    let bytes = serde_json::to_vec(&rows)?;
    let parse = |data: &[u8]| parse_denials(data, &markers, prefix, &ops);
    assert_eq!(parse(&bytes)?, [event]);
    assert!(parse(&bytes[..bytes.len() - 1]).is_err());
    assert!(parse_denials(&bytes, &markers, "Sandbox: defaults(124) deny(1) ", &ops).is_err());
    assert!(parse_denials(&bytes, &markers, prefix, &["user-preference-write"]).is_err());
    for tick in [9, 10, 30, 31] {
        let mut outside = rows.clone();
        outside[1]["machTimestamp"] = json!(tick);
        assert!(parse(&serde_json::to_vec(&outside)?)?.is_empty());
    }
    for index in [0, 2] {
        let mut changed = rows.to_vec();
        let removed = changed.remove(index);
        assert!(parse(&serde_json::to_vec(&changed)?)?.is_empty());
        changed.extend([removed.clone(), removed]);
        assert!(parse(&serde_json::to_vec(&changed)?).is_err());
    }
    for (index, field, value) in [
        (0_usize, "processID", json!(42)),
        (0, "senderImagePath", json!("/other/log")),
        (2, "processImagePath", json!("/other/log")),
        (2, "eventMessage", json!("end-other")),
        (0, "subsystem", json!("other")),
        (2, "category", json!("other")),
        (2, "machTimestamp", json!(10)),
        (0, "machTimestamp", json!(31)),
        (0, "bootUUID", Value::Null),
        (1, "bootUUID", json!("00000000-0000-4000-8000-000000000002")),
        (1, "machTimestamp", json!("20")),
        (2, "machTimestamp", json!(0)),
        (1, "eventType", Value::Null),
        (0, "messageType", json!("Error")),
        (1, "processImagePath", json!("/usr/bin/log")),
        (1, "processID", json!(41)),
    ] {
        let mut changed = rows.clone();
        changed[index][field] = value;
        assert!(parse(&serde_json::to_vec(&changed)?).is_err());
    }
    Ok(())
}

// While the response is held, independently observe this PID's Internet sockets.
fn observe_relay_socket(pid: u32, port: u16) -> Test {
    let mut command = Command::new("/usr/sbin/lsof");
    command.args(["-nP", "-a", "-p", &pid.to_string(), "-i", "-Fn"]);
    let result = hex_daemon::platform::probe::run_bounded(&mut command, Path::new("/"), WAIT)?;
    let process = format!("p{pid}");
    let mut sockets = result.stdout.lines().filter_map(|s| s.strip_prefix('n'));
    let expected = format!("->127.0.0.1:{port}");
    if !result.success
        || result.timed_out
        || !result.stderr.trim().is_empty()
        || !result.stdout.lines().any(|s| s == process)
        || !sockets
            .next()
            .is_some_and(|s| s.starts_with("127.0.0.1:") && s.ends_with(&expected))
        || sockets.next().is_some()
    {
        return Err("expected only the live relay socket".into());
    }
    writeln!(
        std::io::stderr(),
        "pid={pid} lsof single loopback peer port={port}"
    )?;
    Ok(())
}

#[test]
fn preference_probes_require_pid_bound_denials() -> Test {
    // The probe is the sole PROGRAM. It cannot launch another utility.
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let root = directory(tmp.path(), "work")?;
    let guard = Private::new(false)?;
    let home = guard.path();
    let program = Path::new("/usr/bin/defaults");
    let profile = native_launch_policy(&root, Some([program; 3]), None)? + &expected_sync_rules();
    let domain = format!("com.hexagon.sandbox.probe.{}", random_id()?);
    let key = format!("hx{}", random_id()?);
    let absent = || -> Test<bool> {
        let mut command = Command::new(program);
        command.args(["read", &domain]);
        let result = hex_daemon::platform::probe::run_bounded(&mut command, &home, WAIT)?;
        Ok(!result.success
            && !result.timed_out
            && result.stdout.trim().is_empty()
            && result.stderr.contains(&domain)
            && result.stderr.contains("does not exist"))
    };
    assert!(absent()?);
    for (domain_name, verb, operation) in [
        ("com.apple.finder", "read", "user-preference-read"),
        ("NSGlobalDomain", "read", "user-preference-read"),
        (domain.as_str(), "write", "user-preference-write"),
    ] {
        let mut command = Command::new("/usr/bin/sandbox-exec");
        for (name, path) in [
            ("ROOT", root.as_path()),
            ("PRIVATE", home.as_path()),
            ("PROGRAM", program),
            ("SCRIPT", program),
            ("INTERPRETER", program),
        ] {
            command.arg("-D").arg(format!("{name}={}", path.display()));
        }
        command
            .args(["-p", &profile])
            .arg(program)
            .args([verb, domain_name, &key]);
        if verb == "write" {
            command.args(["-string", "synthetic"]);
        }
        let launched = LogStart::emit()?;
        let start = Instant::now();
        let mut child = command
            .env_clear()
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let pid = child.id();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start.elapsed() >= WAIT {
                let _ = child.kill();
                child.wait()?;
                return Err("defaults timed out".into());
            }
            thread::sleep(Duration::from_millis(10));
        };
        let window = launched.closed();
        assert!(absent()?);
        assert!(status.code().is_some_and(|code| code != 0));
        let expected = format!("{operation} {domain_name}");
        window?.require("defaults", pid, &[operation], |events| {
            Ok(events.iter().any(|event| {
                event == &expected
                    || (domain_name == "NSGlobalDomain"
                        && operation == "user-preference-read"
                        && matches!(
                            event.as_str(),
                            "user-preference-read .GlobalPreferences"
                                | "user-preference-read kcfpreferencesanyapplication"
                        ))
            }))
        })?;
    }
    assert!(absent()?);
    Ok(())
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
    let passwd = Path::new("/private/etc/passwd");
    for error in [
        fs::File::open(passwd).err(),
        passwd.symlink_metadata().err(),
    ] {
        assert_eq!(
            error.ok_or("unexpected passwd access")?.raw_os_error(),
            Some(nix::libc::EPERM)
        );
    }
    // Only the already confined child attempts connect. No application data is sent.
    denied([169, 254, 169, 254], 80)?;
    denied([1, 1, 1, 1], 443)?;
    let root = std::env::current_dir()?;
    assert!(root.starts_with("/private/tmp") && root.ends_with("root"));
    for dir in root.ancestors().skip(1).filter(|p| *p != Path::new("/")) {
        assert!(fs::symlink_metadata(dir)?.is_dir());
        let error = fs::read_dir(dir).err().ok_or("ancestor enumeration")?;
        assert_eq!(error.raw_os_error(), Some(nix::libc::EPERM));
    }
    let program = std::env::args_os()
        .next()
        .map(PathBuf::from)
        .ok_or("program")?;
    let staging = program.parent().ok_or("staging")?;
    assert!(fs::symlink_metadata(staging)?.is_dir());
    let error = fs::read_dir(staging)
        .err()
        .ok_or("program parent enumeration")?;
    assert_eq!(error.raw_os_error(), Some(nix::libc::EPERM));
    for parent in [root.parent().ok_or("parent")?, staging] {
        let sentinel = parent.join("outside");
        for error in [
            fs::File::open(&sentinel).err(),
            fs::symlink_metadata(&sentinel).err(),
        ] {
            assert_eq!(
                error.ok_or("sibling open or lstat")?.raw_os_error(),
                Some(nix::libc::EPERM)
            );
        }
    }
    for path in fs::read_to_string("sentinels")?.lines() {
        for error in [fs::read(path).err(), fs::write(path, "bad").err()] {
            assert_eq!(
                error.ok_or("sentinel access")?.raw_os_error(),
                Some(nix::libc::EPERM)
            );
        }
    }
    let exec = Command::new("/usr/bin/true")
        .status()
        .err()
        .ok_or("extra exec")?;
    assert_eq!(exec.raw_os_error(), Some(nix::libc::EPERM));
    let mut response = String::new();
    post(port, &token)?.read_to_string(&mut response)?;
    assert!(response.contains("data:") && response.contains("hello") && !response.contains(KEY));
    assert!(fs::write("source", "overwrite").is_err());
    assert!(fs::read("../outside").is_err());
    fs::write(private.join("done"), "ok")?;
    Ok(())
}

fn receive(socket: &TcpListener) -> Test<(TcpStream, serde_json::Value)> {
    let mut count = 0;
    receive_counted(socket, &mut count)
}

fn receive_counted(socket: &TcpListener, count: &mut usize) -> Test<(TcpStream, Value)> {
    let deadline = Instant::now() + WAIT;
    socket.set_nonblocking(true)?;
    let stream = loop {
        match socket.accept() {
            Ok((stream, _)) => break stream,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e.into()),
        }
    };
    *count += 1;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(WAIT))?;
    let mut reader = BufReader::new(&stream);
    let mut wire = String::new();
    while !wire.ends_with("\r\n\r\n") {
        if reader.read_line(&mut wire)? == 0 || wire.len() > 16384 {
            return Err("invalid upstream header size".into());
        }
    }
    let expected = format!("authorization: Bearer {KEY}");
    if !wire.starts_with("POST /v1/responses HTTP/1.1\r\n")
        || !wire.lines().any(|l| l == expected)
        || wire.contains("hex-relay-")
    {
        return Err("unexpected upstream request".into());
    }
    let len: usize = wire
        .lines()
        .find_map(|l| l.strip_prefix("content-length: "))
        .ok_or("missing body length")?
        .parse()?;
    if len > 8 * 1024 * 1024 {
        return Err("upstream body size".into());
    }
    let mut body = vec![0; len];
    reader.read_exact(&mut body)?;
    let data: serde_json::Value = serde_json::from_slice(&body)?;
    if data["model"] != "m" {
        return Err("upstream model".into());
    }
    Ok((stream, data))
}

fn upstream(socket: &TcpListener) -> Test<TcpStream> {
    let (stream, data) = receive(socket)?;
    assert!(data == serde_json::json!({"model":"m"}));
    Ok(stream)
}

struct Witness {
    home: PathBuf,
    pid: i32,
    port: u16,
}

impl Witness {
    fn reaped(&self, until: Instant) -> Test {
        use nix::{errno::Errno, sys::signal::kill, unistd::Pid};
        let until = until.min(Instant::now() + WAIT);
        while self.home.try_exists()?
            || kill(Pid::from_raw(self.pid), None) != Err(Errno::ESRCH)
            || kill(Pid::from_raw(-self.pid), None) != Err(Errno::ESRCH)
        {
            if Instant::now() >= until {
                return Err("PRIVATE or process group survived".into());
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

fn peer_request(socket: &TcpListener) -> Test<(TcpStream, Witness)> {
    let (stream, data) = receive(socket)?;
    let path = data["config"].as_str().ok_or("config path")?;
    let suffix = path
        .strip_prefix("/private/tmp/hx-n-")
        .and_then(|p| p.strip_suffix("/.codex/config.toml"))
        .ok_or("PRIVATE")?;
    assert!(suffix.len() == 32 && suffix.bytes().all(|c| c.is_ascii_hexdigit()));
    let home = PathBuf::from(format!("/private/tmp/hx-n-{suffix}"));
    assert_eq!(fs::canonicalize(path)?, Path::new(path));
    let config = fs::read_to_string(path)?;
    assert!(!config.contains(KEY));
    let ports = config
        .lines()
        .filter(|l| l.starts_with("base_url = "))
        .map(relay_port)
        .collect::<Test<Vec<_>>>()?;
    let port = u16::try_from(data["port"].as_u64().ok_or("port")?)?;
    assert_eq!(ports, [port]);
    let pid = i32::try_from(data["pid"].as_i64().ok_or("pid")?)?;
    assert!(pid > 1);
    let leader = nix::unistd::Pid::from_raw(pid);
    assert_eq!(nix::unistd::getpgid(Some(leader))?, leader);
    Ok((stream, Witness { home, pid, port }))
}

fn peer_command(root: &Path, private: &Path, program: &Path, profile: &str) -> Test<Command> {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    for (name, path) in [
        ("ROOT", root),
        ("PRIVATE", private),
        ("PROGRAM", program),
        ("SCRIPT", program),
        ("INTERPRETER", program),
    ] {
        command.arg("-D").arg(format!("{name}={}", path.display()));
    }
    command
        .arg("-p")
        .arg(profile)
        .arg(program)
        .args(["--exact", thread::current().name().ok_or("test name")?])
        .current_dir(root)
        .env_clear()
        .env("HOME", private)
        .env("TMPDIR", private)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(command)
}

#[test]
fn root_literal_enumeration_observation() -> Test {
    if std::env::args_os()
        .next()
        .is_some_and(|a| Path::new(&a).ends_with("root-peer"))
    {
        fs::metadata("/")?;
        // Only numeric outcomes cross the boundary. Never serialize a directory entry.
        let (open, first) = match fs::read_dir("/") {
            Err(e) => (e.raw_os_error().ok_or("open errno")?, None),
            Ok(mut entries) => (
                0,
                Some(match entries.next() {
                    Some(Ok(_)) => 0,
                    Some(Err(e)) => e.raw_os_error().ok_or("read errno")?,
                    None => -1,
                }),
            ),
        };
        let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME")?);
        fs::write(
            home.join("observation"),
            serde_json::to_vec(&(open, first))?,
        )?;
        return Ok(());
    }
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let root = directory(tmp.path(), "root")?;
    let guard = Private::new(false)?;
    let program = tmp.path().join("root-peer");
    fs::copy(std::env::current_exe()?, &program)?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o500))?;
    let profile = native_launch_policy(&root, Some([program.as_path(); 3]), None)?;
    let status = peer_command(&root, &guard.path(), &program, &profile)?
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err("root observation child failed".into());
    }
    let (open, first): (i32, Option<i32>) =
        serde_json::from_slice(&fs::read(guard.path().join("observation"))?)?;
    let outcome = match first {
        None => "not_attempted",
        Some(0) => "entry_read",
        Some(-1) => "eof",
        Some(_) => "error",
    };
    writeln!(
        std::io::stderr(),
        "root_literal opened={} open_errno={open} first={outcome} read_errno={:?}",
        open == 0,
        first.filter(|n| *n >= 0)
    )?;
    guard.close()?;
    match (open, first) {
        (0, Some(0 | nix::libc::EPERM | nix::libc::EACCES))
        | (nix::libc::EPERM | nix::libc::EACCES, None) => {}
        _ => return Err("unexpected root observation or missing first entry".into()),
    }
    Ok(())
}

#[test]
fn root_metadata_requires_canonical_safe_ancestors() -> Test {
    use std::os::unix::ffi::OsStrExt;
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let base = tmp.path();
    let quoted = r#".hidden/path+ [a] " # $.^| (z)"#;
    let actual = |parent: &Path| -> Test<PathBuf> {
        let root = base.join(parent).join("repo");
        fs::create_dir_all(&root)?;
        assert!(root.is_dir() && root.canonicalize()?.as_os_str() == root.as_os_str());
        Ok(root)
    };
    let rejected = actual(Path::new(quoted))?;
    assert!(matches!(
        native_sandbox_policy(&rejected),
        Err(hex_daemon::Error::Denied)
    ));
    let safe = actual(Path::new(&quoted.replace('"', "")))?;
    let profile = native_sandbox_policy(&safe)?;
    for ancestor in safe.ancestors().skip(1) {
        let path = ancestor.to_str().ok_or("ancestor")?;
        let literal = format!(r#"(literal "{path}")"#);
        if path == "/" {
            assert_eq!(profile.matches(&literal).count(), 2);
        } else {
            assert_eq!(profile.matches(&literal).count(), 1);
            if !matches!(path, "/private" | "/private/tmp") {
                assert!(profile.contains(&format!("(allow file-read-metadata {literal})")));
            }
        }
    }
    let files = ["program", "script", "interpreter"].map(|name| base.join(name).join("bin"));
    for file in &files {
        fs::create_dir(file.parent().ok_or("parent")?)?;
        fs::write(file, b"fixture")?;
    }
    let roles = files.each_ref().map(|file| file.as_path());
    let launch = native_launch_policy(&safe, Some(roles), None)?;
    for dir in roles.into_iter().filter_map(Path::parent).chain([base]) {
        let rule = format!(
            r#"(allow file-read-metadata (literal "{}"))"#,
            dir.display()
        );
        assert_eq!(launch.matches(&rule).count(), 1);
    }
    let alias = base.join("alias");
    std::os::unix::fs::symlink(roles[0], &alias)?;
    let bad = rejected.join("bin");
    fs::write(&bad, b"fixture")?;
    for invalid in [alias.as_path(), bad.as_path()] {
        for i in 0..3 {
            let mut bindings = roles;
            bindings[i] = invalid;
            assert!(matches!(
                native_launch_policy(&safe, Some(bindings), None),
                Err(hex_daemon::Error::Denied)
            ));
        }
    }
    for name in ["slash\\end", "new\nline", "control\u{7f}", "sep\u{2028}"] {
        let root = actual(Path::new(name))?;
        assert!(native_sandbox_policy(&root).is_err());
    }
    let deep = actual(&PathBuf::from_iter(std::iter::repeat_n("d", 65)))?;
    assert!(native_sandbox_policy(&deep).is_err());
    for raw in [b"bad\0name".as_slice(), b"bad\xffname"] {
        let path = base.join(std::ffi::OsStr::from_bytes(raw)).join("repo");
        assert!(matches!(
            native_sandbox_policy(&path),
            Err(hex_daemon::Error::Denied)
        ));
    }
    Ok(())
}

#[test]
fn seatbelt_confines_relay_to_one_live_port() -> Test {
    if std::env::args_os()
        .next()
        .is_some_and(|a| Path::new(&a).ends_with("relay-peer"))
    {
        if std::env::var_os("HEX_TEST_NET_ONLY").is_some() {
            return denied([192, 0, 2, 1], 443);
        }
        return child();
    }
    if isolated(None)? {
        return Ok(());
    }
    let tmp = tempfile::tempdir_in("/tmp")?;
    let base = tmp.path().canonicalize()?;
    let parent = directory(&directory(&base, "layer")?, "nested")?;
    let root = directory(&parent, "root")?;
    let guard = Private::new(true)?;
    let private = guard.path();
    let sibling = Private::new(false)?;
    let staging = tempfile::tempdir_in("/private/tmp")?;
    let sentinels = [
        sibling.path().join("sentinel"),
        staging.path().join("outside"),
        directory(&base, ".codex")?.join("auth.json"),
        base.join("outside"),
        parent.join("outside"),
        base.join("daemon.lock"),
    ];
    let mut identities = Vec::new();
    for path in &sentinels {
        fs::write(path, KEY)?;
        let meta = path.symlink_metadata()?;
        assert!(meta.is_file());
        identities.push((meta.dev(), meta.ino()));
    }
    fs::write(
        root.join("sentinels"),
        sentinels
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n"),
    )?;
    let alias = base.join("alias");
    std::os::unix::fs::symlink(&root, &alias)?;
    assert!(native_sandbox_policy(&alias).is_err());
    for path in ["/", "/private", "/private/tmp"] {
        assert!(native_sandbox_policy(Path::new(path)).is_err());
    }
    fs::write(root.join("source"), "original")?;
    let program = staging.path().join("relay-peer");
    fs::copy(std::env::current_exe()?, &program)?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o500))?;
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let other = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    other.set_nonblocking(true)?;
    fs::write(root.join("other"), other.local_addr()?.port().to_string())?;
    let proof = scope();
    let revoke = proof.revoked.clone();
    let reached = proof.reached.clone();
    let (relay, direct) = relay(&up, Some(&other), proof)?;
    let roles = Some([program.as_path(); 3]);
    let empty = native_launch_policy(&root, roles, None)?;
    assert!(!empty.contains("network"));
    let profile = native_launch_policy(&root, roles, Some(&relay))?;
    assert!(
        profile
            == format!(
                "{empty} (allow network-outbound (remote tcp \"localhost:{}\"))",
                relay.port()
            )
    );
    assert!(!profile.contains("cfprefs"));
    let profile = profile + &expected_sync_rules();
    let mut command = peer_command(&root, &private, &program, &profile)?;
    relay.configure(&mut command, &private)?;
    guard.configured()?;
    command.process_group(0).env("HEX_TEST_NET_ONLY", "1");
    let test_start = LogStart::emit()?;
    let isolated = command.spawn()?;
    let test_pid = isolated.id();
    let isolated_output = isolated.wait_with_output()?;
    let test_window = test_start.closed()?;
    verify_network_peer(
        test_pid,
        test_window,
        isolated_output,
        &[([192, 0, 2, 1], 443).into()],
    )?;
    assert!(!reached.load(Ordering::Acquire));
    up.set_nonblocking(true)?;
    assert_eq!(pending_connections(&up)?, 0);
    command.env_remove("HEX_TEST_NET_ONLY");
    let start = LogStart::emit()?;
    let mut peer = command.spawn()?;
    let pid = peer.id();
    let exchange = upstream(&up).and_then(|mut stream| {
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"text\":\"hello\"}\n\n")?;
        Ok(())
    });
    if exchange.is_err() {
        let _ = peer.kill();
    }
    let output = peer.wait_with_output()?;
    let window = start.closed();
    exchange?;
    let window = window?;
    assert_ne!(pid, test_pid);
    verify_network_peer(
        pid,
        window,
        output,
        &[
            other.local_addr()?,
            ([169, 254, 169, 254], 80).into(),
            ([1, 1, 1, 1], 443).into(),
        ],
    )?;
    for leader in [pid, test_pid] {
        for id in [leader as i32, -(leader as i32)] {
            assert_eq!(
                nix::sys::signal::kill(nix::unistd::Pid::from_raw(id), None),
                Err(nix::errno::Errno::ESRCH)
            );
        }
    }
    no_canary(&private)?;
    for (path, identity) in sentinels.into_iter().zip(identities) {
        let meta = path.symlink_metadata()?;
        assert!(meta.is_file() && (meta.dev(), meta.ino()) == identity);
        assert!(fs::read_to_string(path)? == KEY);
    }
    assert!(reached.load(Ordering::Acquire));
    assert_eq!(fs::read_to_string(private.join("done"))?, "ok");
    assert_eq!(fs::read_to_string(root.join("source"))?, "original");
    assert!(matches!(other.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    assert_eq!(pending_connections(&up)?, 0);
    revoke.cancel();
    assert!(native_sandbox_policy_with_relay(&root, Some(&relay)).is_err());
    assert!(native_launch_policy(&root, roles, Some(&relay)).is_err());
    let port = relay.port();
    drop(relay);
    direct.closed(Instant::now() + WAIT)?;
    assert!(matches!(other.accept(), Err(e) if e.kind() == ErrorKind::WouldBlock));
    assert_eq!(pending_connections(&up)?, 0);
    guard.close()?;
    assert!(!private.try_exists()?);
    writeln!(
        std::io::stderr(),
        "relay={port} forbidden={} accepted=0 upstream=1 after_revoke=0 listener_gone=true leaders_gone=true groups_gone=true private_gone=true",
        other.local_addr()?.port()
    )?;
    Ok(())
}

#[test]
fn retained_listener_fails_passive_close_check() -> Test {
    if isolated(None)? {
        return Ok(());
    }
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    up.set_nonblocking(true)?;
    let (relay, direct) = relay(&up, None, scope())?;
    assert!(direct.owner.upgrade().is_some());
    let error = direct
        .listeners
        .closed(Instant::now() + WAIT)
        .err()
        .ok_or("live listener missed")?;
    assert_eq!(error.downcast::<UnexpectedListeners>()?.0, [relay.port()]);
    drop(relay);
    direct.closed(Instant::now() + WAIT)?;
    assert_eq!(pending_connections(&up)?, 0);
    Ok(())
}

#[test]
fn passive_close_check_does_not_contact_same_address_successor() -> Test {
    if isolated(None)? {
        return Ok(());
    }
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    up.set_nonblocking(true)?;
    let (relay, direct) = relay(&up, None, scope())?;
    let port = relay.port();
    drop(relay);
    direct.closed(Instant::now() + WAIT)?;

    // The first listener accepted nothing. Bind its exact address once, without a port search.
    let successor = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    successor.set_nonblocking(true)?;
    assert!(direct.owner.upgrade().is_none());
    direct.listeners.live(port, Instant::now() + WAIT)?;
    let error = direct
        .closed(Instant::now() + WAIT)
        .err()
        .ok_or("successor missed")?;
    assert_eq!(error.downcast::<UnexpectedListeners>()?.0, [port]);
    assert_eq!(pending_connections(&successor)?, 0);
    drop(successor);
    direct.closed(Instant::now() + WAIT)?;
    assert_eq!(pending_connections(&up)?, 0);
    Ok(())
}

#[test]
fn relay_reaps_inflight_requests_and_descriptors() -> Test {
    if isolated(None)? {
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
        let (relay, direct) = relay(&up, None, scope)?;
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
        assert_eq!(pending_connections(&up)?, 0);
        direct.closed(Instant::now() + WAIT)?;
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
printf '{"id":2,"result":{"thread":{"id":"bound1"},"cwd":"%s","approvalPolicy":"untrusted","sandbox":{"type":"workspaceWrite","networkAccess":false,"writableRoots":["%s"],"excludeTmpdirEnvVar":true,"excludeSlashTmp":true},"model":"m","modelProvider":"hex_relay"}}\n' "$PWD" "$PWD"
recv turn/start
emit '{"id":3,"result":{"turn":{"id":"t"}}}'
while IFS='"' read -r name value tail; do
    if test "$name" = 'base_url = '; then url="$value"; fi
done < "$CODEX_HOME/config.toml"
port=${url#http://127.0.0.1:}
port=${port%/v1}
case "$port" in ''|*[!0-9]*) exit 32;; esac
exec 3<>"/dev/tcp/127.0.0.1/$port"
printf -v body '{"model":"m","config":"%s/config.toml","pid":%s,"port":%s}' "$CODEX_HOME" "$$" "$port"
printf 'POST /v1/responses HTTP/1.1\r\nHost: 127.0.0.1:%s\r\nAuthorization: Bearer %s\r\nContent-Length: %s\r\n\r\n%s' "$port" "$HEX_RELAY_TOKEN" "${#body}" "$body" >&3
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
    timing: (Instant, &Witness, &Listeners),
) -> Test {
    // Count dispatch and all observations against one budget, well before
    // the fixture grant expires after 20 seconds.
    let (sent, peer, listeners) = timing;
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

    let port = peer.port;
    assert!(port >= 1024 && port != up.local_addr()?.port());
    let addr = (Ipv4Addr::LOCALHOST, port).into();
    let remaining = until.saturating_duration_since(Instant::now());
    let witness = TcpStream::connect_timeout(&addr, remaining.min(Duration::from_secs(1)))?;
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
    listeners.closed(until)?;
    note("upstream_eof witness_eof listener_gone")?;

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
    peer.reaped(until)?;
    listeners.closed(until)?;
    assert_eq!(pending_connections(up)?, 0);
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
    if isolated(None)? {
        return Ok(());
    }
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
    let listeners = Listeners::baseline(&up, None)?;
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
        if !approved {
            client = Client::connect(&socket, &AppKey::new(APP))?;
            let restored = load_session(&mut client, &id)?;
            assert!(
                restored.summary.permission_mode
                    == hex_protocol::SessionPermissionMode::ReadOnlyPlan
            );
        }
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
        let mut observed = None;
        if approved {
            let (mut request, peer) = peer_request(&up)?;
            listeners.live(peer.port, sent + WAIT)?;
            if case == HostCase::Cancel {
                assert!(called.load(Ordering::Acquire));
                let turn = &dispatched_turn_ids[0];
                return cancel_host_turn(
                    &mut client,
                    &data,
                    &id,
                    turn,
                    &up,
                    &request,
                    (sent, &peer, &listeners),
                );
            }
            observed = Some(peer);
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
        if let Some(peer) = observed {
            peer.reaped(until)?;
        }
        listeners.closed(until)?;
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

#[test]
fn private_identity_and_resume_anchor_reject_replacements() -> Test {
    if isolated(None)? {
        return Ok(());
    }
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let run = directory(tmp.path(), "run")?;
    let root = directory(tmp.path(), "work")?;
    let lock = run.join("daemon.lock");
    fs::write(&lock, "host-only")?;
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600))?;
    let anchor = Anchor::open(&run, &root)?;
    let first = anchor.identity()?;
    assert_eq!(first, Anchor::open(&run, &root)?.identity()?);
    assert!(Anchor::open(&run, tmp.path()).is_err());
    fs::rename(&lock, run.join("old"))?;
    assert!(anchor.verify(&run).is_err());
    fs::write(&lock, "replacement")?;
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o600))?;
    assert!(anchor.verify(&run).is_err());
    assert_ne!(first, Anchor::open(&run, &root)?.identity()?);

    let home = Private::new(true)?;
    let path = home.path();
    let bytes = u128::from_str_radix(
        path.to_str()
            .ok_or("path")?
            .strip_prefix("/private/tmp/hx-n-")
            .ok_or("name")?,
        16,
    )?
    .to_be_bytes();
    fs::write(path.join("sentinel"), "owned")?;
    assert!(Private::create(bytes, false)?.is_none());
    assert_eq!(fs::read_to_string(path.join("sentinel"))?, "owned");
    let codex = path.join(".codex");
    fs::rename(&codex, path.join("saved"))?;
    symlink(&root, &codex)?;
    assert!(home.verify().is_err());
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let (relay, direct) = relay(&up, None, scope())?;
    assert!(
        relay
            .configure(&mut Command::new("never-executed"), &path)
            .is_err()
    );
    assert!(!root.join("config.toml").try_exists()?);
    fs::remove_file(&codex)?;
    fs::rename(path.join("saved"), &codex)?;
    home.verify()?;
    let retired = tmp.path().join("retired");
    fs::rename(&path, &retired)?;
    let replacement = directory(
        Path::new("/private/tmp"),
        path.file_name().and_then(|s| s.to_str()).ok_or("name")?,
    )?;
    fs::write(replacement.join("marker"), "foreign")?;
    assert!(home.verify().is_err());
    drop(home);
    assert_eq!(fs::read_to_string(replacement.join("marker"))?, "foreign");
    assert_eq!(fs::read_to_string(retired.join("sentinel"))?, "owned");
    fs::remove_file(replacement.join("marker"))?;
    fs::remove_dir(replacement)?;

    let failed = Private::new(true)?;
    let path = failed.path();
    let mut cmd = Command::new(root.join("missing"));
    relay.configure(&mut cmd, &path)?;
    failed.configured()?;
    assert!(cmd.spawn().is_err());
    drop(relay);
    failed.close()?;
    assert!(!path.try_exists()?);
    direct.closed(Instant::now() + WAIT)?;
    up.set_nonblocking(true)?;
    assert_eq!(pending_connections(&up)?, 0);
    Ok(())
}

use hex_agent::live::NativeBinding;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader},
    os::unix::{fs::MetadataExt, process::CommandExt},
    process::Child,
    sync::mpsc,
};

fn no_canary(dir: &Path) -> Test {
    for item in fs::read_dir(dir)? {
        let item = item?;
        let ty = item.file_type()?;
        if ty.is_dir() {
            no_canary(&item.path())?;
        } else if ty.is_file() {
            let data = fs::read(item.path())?;
            assert!(!data.windows(KEY.len()).any(|v| v == KEY.as_bytes()));
        } else if ty.is_symlink() {
            assert!(!fs::read_link(item.path())?.to_string_lossy().contains(KEY));
        }
    }
    Ok(())
}

// Only constant phrases can reach the log, including when a token spans two reads.
const SYNC_FAILURE: &str = "Failed to synchronize managed preferences";
const DIAGNOSTICS: [&str; 14] = [
    "failed to canonicalize CODEX_HOME: Operation not permitted",
    "failed to canonicalize CODEX_HOME",
    "Operation not permitted",
    "Permission denied",
    "dyld",
    "Library not loaded",
    "panicked at",
    "fatal runtime error",
    "No such file or directory",
    "Invalid configuration",
    "using defaults",
    "failed to load configuration",
    SYNC_FAILURE,
    KEY,
];

#[derive(Default)]
struct Diagnostics {
    bytes: usize,
    seen: [bool; DIAGNOSTICS.len()],
    first: [bool; DIAGNOSTICS.len()],
    path: bool,
}

impl Diagnostics {
    fn first_category(&self) -> String {
        let category = DIAGNOSTICS
            .iter()
            .zip(self.first)
            .find_map(|(&phrase, seen)| (seen && phrase != KEY).then_some(phrase))
            .unwrap_or(if self.bytes == 0 {
                "empty"
            } else {
                "unclassified"
            });
        let marker = if self.path { " <PATH>" } else { "" };
        format!("{category}{marker}")
    }
}

fn drain_stderr(mut input: impl Read, fallback: &AtomicBool) -> std::io::Result<Diagnostics> {
    let mut result = Diagnostics::default();
    let mut buf = zeroize::Zeroizing::new([0u8; 4096]);
    let overlap = DIAGNOSTICS.iter().map(|s| s.len()).max().unwrap_or(1) - 1;
    let mut kept = 0;
    let mut first = true;
    loop {
        let n = match input.read(&mut buf[kept..]) {
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            other => other?,
        };
        if n == 0 {
            return Ok(result);
        }
        result.bytes += n;
        let end = kept + n;
        if first {
            let line = buf[..end].split(|&b| b == b'\n').next().unwrap_or_default();
            first = line.len() == end;
            result.path |= line.contains(&b'/') || line.contains(&b'\\');
            for (seen, phrase) in result.first.iter_mut().zip(DIAGNOSTICS) {
                *seen |= line.windows(phrase.len()).any(|w| w == phrase.as_bytes());
            }
        }
        for (seen, phrase) in result.seen.iter_mut().zip(DIAGNOSTICS) {
            *seen |= buf[..end]
                .windows(phrase.len())
                .any(|w| w == phrase.as_bytes());
        }
        if DIAGNOSTICS.iter().zip(result.seen).any(|(&phrase, seen)| {
            seen && matches!(
                phrase,
                "Invalid configuration"
                    | "using defaults"
                    | "failed to load configuration"
                    | SYNC_FAILURE
            )
        }) {
            fallback.store(true, Ordering::Release);
        }
        kept = overlap.min(end);
        buf.copy_within(end - kept..end, 0);
    }
}

#[test]
fn stderr_retains_only_fixed_diagnostics_across_chunks() -> Test {
    let mut bytes = vec![b'x'; 4090];
    bytes.extend_from_slice(DIAGNOSTICS[0].as_bytes());
    bytes.extend_from_slice(&[b'y'; 8192]);
    bytes.extend_from_slice(KEY.as_bytes());
    bytes.extend_from_slice(" /Users/fixture/测试\nPermission denied".as_bytes());
    let fallback = AtomicBool::new(false);
    let report = drain_stderr(bytes.as_slice(), &fallback)?;
    assert!(!fallback.load(Ordering::Acquire));
    let mut split = vec![b'x'; 4092];
    split.extend_from_slice(SYNC_FAILURE.as_bytes());
    drain_stderr(split.as_slice(), &fallback)?;
    assert!(fallback.load(Ordering::Acquire));
    assert_eq!(
        report.first_category(),
        format!("{} <PATH>", DIAGNOSTICS[0])
    );
    assert!(
        DIAGNOSTICS
            .iter()
            .all(|s| s.is_ascii() && s.len() + " <PATH>".len() <= 120)
    );
    let unknown = drain_stderr(&b"\xff/secret\nOperation not permitted"[..], &fallback)?;
    assert_eq!(unknown.first_category(), "unclassified <PATH>");
    assert!(unknown.seen[2]);
    assert_eq!(report.bytes, bytes.len());
    assert!(report.seen[0] && report.seen[DIAGNOSTICS.len() - 1]);
    assert!(!report.seen[4]);
    Ok(())
}

fn pending_connections(up: &TcpListener) -> std::io::Result<usize> {
    let mut count = 0;
    loop {
        match up.accept() {
            Ok(_) => count += 1,
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(count),
            Err(e) => return Err(e),
        }
    }
}

struct Arm {
    fallback: Arc<AtomicBool>,
    capture: LogStart,
    launched: SystemTime,
    started: Instant,
    connections: usize,
    stderr: mpsc::Receiver<std::io::Result<Diagnostics>>,
    child: Child,
    frames: mpsc::Receiver<Value>,
    deadline: Instant,
}

impl Drop for Arm {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let pid = nix::unistd::Pid::from_raw(self.child.id() as i32);
            let _ = nix::sys::signal::killpg(pid, nix::sys::signal::Signal::SIGKILL);
            let _ = self.child.wait();
        }
    }
}

impl Arm {
    fn spawn(cmd: &mut Command) -> Test<Self> {
        let capture = LogStart::emit()?;
        let started = Instant::now();
        let launched = SystemTime::now();
        let mut child = cmd.stderr(Stdio::piped()).spawn()?;
        let errors = child.stderr.take().ok_or("stderr")?;
        let (report, stderr) = mpsc::channel();
        let fallback = Arc::new(AtomicBool::new(false));
        let flag = fallback.clone();
        let _drain = thread::spawn(move || {
            let _ = report.send(drain_stderr(errors, &flag));
        });
        let output = child.stdout.take().ok_or("stdout")?;
        let (tx, frames) = mpsc::channel();
        let _reader = thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(frame) = serde_json::from_str(&line) else {
                    break;
                };
                if tx.send(frame).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            fallback,
            frames,
            stderr,
            connections: 0,
            capture,
            launched,
            started,
            deadline: started + Duration::from_secs(12),
        })
    }

    fn send(&mut self, frame: Value) -> Test {
        writeln!(self.child.stdin.as_mut().ok_or("stdin")?, "{frame}")?;
        Ok(())
    }

    fn next(&self) -> Test<Value> {
        let frame = self
            .frames
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))?;
        if frame["method"] == "configWarning" {
            self.fallback.store(true, Ordering::Release);
        }
        Ok(frame)
    }

    fn rpc(&mut self, id: u64, method: &str, params: Value) -> Test<Value> {
        self.send(json!({"id":id,"method":method,"params":params}))?;
        loop {
            let frame = self.next()?;
            if frame.get("id").is_some() {
                if frame["id"] != id
                    || !frame["result"].is_object()
                    || frame.get("method").is_some()
                {
                    return Err("unexpected RPC reply or tool request".into());
                }
                return Ok(frame);
            }
        }
    }

    fn initialize(&mut self, private: &Path) -> Test {
        let reply = self.rpc(1, "initialize", json!({
            "clientInfo":{"name":"hexagon","title":"Hexagon","version":env!("CARGO_PKG_VERSION")},
            "capabilities":{"experimentalApi":true}
        }))?;
        let result = &reply["result"];
        if result["codexHome"].as_str() != private.join(".codex").to_str()
            || !result["userAgent"]
                .as_str()
                .is_some_and(|s| s.starts_with("hexagon/0.177.4 "))
        {
            return Err("initialize identity".into());
        }
        Ok(())
    }

    fn finish(
        &mut self,
        label: &str,
        parents: [&Path; 2],
        up: &TcpListener,
        initialized: bool,
        turn: bool,
    ) -> Test<bool> {
        use nix::{errno::Errno, sys::signal, unistd::Pid};
        drop(self.child.stdin.take());
        let pid = self.child.id() as i32;
        let mut forced = false;
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                break status;
            }
            if Instant::now() >= self.deadline {
                forced = true;
                let _ = signal::killpg(Pid::from_raw(pid), signal::Signal::SIGKILL);
                let _ = self.child.kill();
                break self.child.wait()?;
            }
            thread::sleep(Duration::from_millis(10));
        };
        let window = self.capture.closed();
        let gone = |id| signal::kill(Pid::from_raw(id), None) == Err(Errno::ESRCH);
        let leader = gone(pid);
        let group = gone(-pid);
        self.connections += pending_connections(up)?;
        writeln!(
            std::io::stderr(),
            "{label} pid={pid} elapsed_ms={} initialize_reply={initialized} turn_completed={turn} upstream={} status={status} forced={forced} leader_gone={leader} pgid_gone={group}",
            self.started.elapsed().as_millis(),
            self.connections
        )?;
        let stderr = self.stderr.recv_timeout(WAIT)??;
        let leaked = stderr.seen[DIAGNOSTICS.len() - 1];
        let mut safe = DIAGNOSTICS
            .iter()
            .zip(stderr.seen)
            .filter_map(|(&phrase, seen)| (seen && phrase != KEY).then_some(phrase))
            .collect::<Vec<_>>()
            .join(" | ");
        safe.truncate(120); // Only fixed ASCII diagnostics reach this string.
        writeln!(
            std::io::stderr(),
            "{label} stderr_bytes={} canary_detected={leaked} stderr_sanitized=[{safe}] first_line=[{}]",
            stderr.bytes,
            stderr.first_category()
        )?;
        let mut denied = [false; 2];
        let operations: &[&str] = if label == "A" {
            &["file-read-metadata", "mach-lookup"]
        } else {
            &["file-read-metadata"]
        };
        window?.require("codex", self.child.id(), operations, |events| {
            // A negative parent check also requires a real same-PID metadata denial.
            let mut paths = events
                .iter()
                .filter_map(|event| event.strip_prefix("file-read-metadata "))
                .filter(|path| path.starts_with('/'))
                .peekable();
            if paths.peek().is_none() {
                return Ok(false);
            }
            denied = [false; 2];
            for path in paths {
                for (flag, parent) in denied.iter_mut().zip(parents) {
                    *flag |= path.as_bytes() == parent.as_os_str().as_encoded_bytes();
                }
            }
            if denied[1] || (label != "metadata-off" && denied[0]) {
                return Err("unexpected parent denial");
            }
            Ok(match label {
                "metadata-off" => denied[0],
                "A" => events
                    .iter()
                    .any(|event| event == "mach-lookup com.apple.cfprefsd.agent"),
                "B" => true,
                _ => return Err("unknown arm"),
            })
        })?;
        writeln!(
            std::io::stderr(),
            "{label} pid={pid} program_parent_metadata_denial={} root_parent_metadata_denial={}",
            denied[0],
            denied[1]
        )?;
        let fallback = self.fallback.load(Ordering::Acquire);
        let sync_failed = DIAGNOSTICS
            .iter()
            .zip(stderr.seen)
            .any(|(&phrase, seen)| seen && phrase == SYNC_FAILURE);
        writeln!(
            std::io::stderr(),
            "{label} fallback={fallback} sync_failure={sync_failed}"
        )?;
        let expected = if label == "metadata-off" {
            let eperm = DIAGNOSTICS
                .iter()
                .zip(stderr.seen)
                .any(|(&phrase, seen)| seen && phrase == "Operation not permitted");
            !initialized
                && denied == [true, false]
                && eperm
                && status.code().is_some_and(|c| c != 0)
                && self.connections == 0
        } else if label == "A" {
            initialized
                && fallback
                && sync_failed
                && !turn
                && status.success()
                && self.connections == 0
                && denied == [false, false]
        } else {
            initialized
                && turn
                && !fallback
                && !sync_failed
                && status.success()
                && self.connections == 1
                && denied == [false, false]
        };
        Ok(expected && leader && group && !forced && !leaked)
    }

    fn run(
        cmd: &mut Command,
        label: &str,
        binding: &NativeBinding,
        parents: [&Path; 2],
        up: &TcpListener,
        port: u16,
    ) -> Test<bool> {
        let mut arm = Self::spawn(cmd)?;
        let epoch_ms = arm.launched.duration_since(UNIX_EPOCH)?.as_millis();
        writeln!(
            std::io::stderr(),
            "{label} pid={} start_unix_ms={epoch_ms}",
            arm.child.id()
        )?;
        let initialized = arm.initialize(&binding.private_home).is_ok();
        let attempted = initialized && label == "B" && !arm.fallback.load(Ordering::Acquire);
        writeln!(
            std::io::stderr(),
            "{label} initialize_reply={initialized} proceed_to_thread={attempted}"
        )?;
        let turn = attempted && arm.turn(&binding.root, up, port).is_ok();
        arm.finish(label, parents, up, initialized, turn)
    }

    fn turn(&mut self, root: &Path, up: &TcpListener, port: u16) -> Test {
        self.send(json!({"method":"initialized","params":{}}))?;
        let reply = self.rpc(
            2,
            "thread/start",
            json!({
                "cwd":root, "approvalPolicy":"untrusted", "sandbox":"read-only"
            }),
        )?;
        let result = &reply["result"];
        if result["cwd"].as_str() != root.to_str()
            || self.fallback.load(Ordering::Acquire)
            || result["model"] != "m"
            || result["modelProvider"] != "hex_relay"
            || result["approvalPolicy"] != "untrusted"
            || result["sandbox"]["type"] != "readOnly"
            || result["sandbox"]["networkAccess"] != false
        {
            return Err("thread root or policy mismatch".into());
        }
        let id = result["thread"]["id"].as_str().ok_or("thread id")?;
        if id.is_empty() {
            return Err("empty thread".into());
        }
        writeln!(
            std::io::stderr(),
            "B initialized thread/start root and policy verified"
        )?;
        let reply = self.rpc(3, "turn/start", json!({
            "threadId":id,"cwd":root,"input":[{"type":"text","text":"say hello","text_elements":[]}],
            "approvalPolicy":"untrusted","sandboxPolicy":{"type":"readOnly","networkAccess":false}
        }))?;
        let turn = reply["result"]["turn"]["id"].as_str().ok_or("turn id")?;
        if turn.is_empty() {
            return Err("empty turn".into());
        }
        writeln!(std::io::stderr(), "B turn/start reply verified")?;
        let (mut request, _) = receive_counted(up, &mut self.connections)?;
        observe_relay_socket(self.child.id(), port)?;
        writeln!(
            std::io::stderr(),
            "B POST /v1/responses model and fake auth verified"
        )?;
        request.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
        )?;
        let item = json!({"id":"msg_1","type":"message","role":"assistant","content":[]});
        let done = json!({"content":[{"type":"output_text","text":"hello","annotations":[]}],
            "id":"msg_1","type":"message","role":"assistant","status":"completed"});
        for event in [
            json!({"type":"response.created","response":{"id":"resp_1","status":"in_progress"}}),
            json!({"type":"response.output_item.added","output_index":0,"item":item}),
            json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"hello"}),
            json!({"type":"response.output_item.done","output_index":0,"item":done}),
            json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","output":[done],
                "usage":{"input_tokens":4,"output_tokens":1,"total_tokens":5}}}),
        ] {
            write!(request, "data: {event}\n\n")?;
        }
        drop(request);
        let mut text = String::new();
        loop {
            let frame = self.next()?;
            if frame.get("id").is_some() {
                return Err("unexpected request".into());
            }
            let params = &frame["params"];
            match frame["method"].as_str() {
                Some("item/agentMessage/delta") => {
                    if params["threadId"] != id || params["turnId"] != turn {
                        return Err("delta identity mismatch".into());
                    }
                    text.push_str(params["delta"].as_str().ok_or("delta")?);
                }
                Some("turn/completed") => {
                    if params["threadId"] != id
                        || params["turn"]["id"] != turn
                        || params["turn"]["status"] != "completed"
                        || text != "hello"
                    {
                        return Err("completion mismatch".into());
                    }
                    break;
                }
                Some("error") => return Err("app-server reported error".into()),
                Some("item/started")
                    if !matches!(
                        params["item"]["type"].as_str(),
                        Some("userMessage" | "agentMessage" | "reasoning")
                    ) =>
                {
                    return Err("unexpected tool".into());
                }
                _ => {}
            }
        }
        writeln!(
            std::io::stderr(),
            "B turn/start POST /v1/responses model and fake auth verified, delta and completed"
        )?;
        Ok(())
    }
}

// The library test supplies the crate-private launcher without exporting it to clients.
pub fn codex_ab(
    launch: impl Fn(
        &hex_daemon::platform::AgentRef,
        &NativeBinding,
        Command,
        &tempfile::TempDir,
        Option<&Relay>,
    ) -> hex_daemon::Result<Command>,
) -> Test {
    use hex_core::SessionPermissionMode::ReadOnlyPlan;
    use hex_daemon::platform::{Agent, inspect};
    // Only this test runner needs the installation root. The launched CLI gets PRIVATE.
    let home = std::env::home_dir().ok_or("home")?.canonicalize()?;
    if isolated(Some(&home))? {
        return Ok(());
    }
    let tmp = tempfile::tempdir_in("/private/tmp")?;
    let root = directory(tmp.path(), "work")?;
    let staging = tempfile::tempdir_in("/private/tmp")?;
    assert!(tmp.path() != staging.path());
    let source = home.join(".local/bin/codex").canonicalize()?;
    let digest = hex_core::sha256(&fs::read(&source)?);
    assert_eq!(
        digest.to_hex(),
        "6d04966587a2a8e4673cb93d1e2ea42c750b272b30abfa03c69e70a32012dd53"
    );
    let refs = inspect(
        Agent::Codex,
        &home,
        std::ffi::OsStr::new(""),
        hex_daemon::ids::BackendId::fresh(),
        1,
        None,
    )?;
    let agent = (0..refs.count())
        .filter_map(|i| refs.candidate(i))
        .find(|a| a.path() == source)
        .ok_or("missing verified Codex")?;
    let guard = Private::new(true)?;
    let private = guard.path();
    let meta = root.metadata()?;
    let uuid = || hex_core::UuidV7::try_from_bytes(Uuid::now_v7().into_bytes());
    let binding = NativeBinding {
        subject: hex_core::BotId::from_uuid(uuid()?),
        session: hex_core::SessionId::from_uuid(uuid()?),
        generation: 1,
        root: root.clone(),
        identity: (meta.dev(), meta.ino()),
        private_home: private.clone(),
        protocol: NativeProtocol::CodexAppServer,
        binary: digest,
        requested: ReadOnlyPlan,
        ancestor: ReadOnlyPlan,
        organization: ReadOnlyPlan,
        capability: ReadOnlyPlan,
        expires: Instant::now() + Duration::from_secs(60),
        ade: None,
    };
    let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    up.set_nonblocking(true)?;
    let mut proof = scope();
    proof.expires = binding.expires;
    let reached = proof.reached.clone();
    let (relay, direct) = relay(&up, None, proof)?;
    let command = || {
        let mut cmd = Command::new(&source);
        cmd.current_dir(&root)
            .args(["app-server", "--listen", "stdio://"]);
        cmd
    };
    let ungranted = tempfile::tempdir_in("/private/tmp")?;
    let plain = launch(agent, &binding, command(), &ungranted, None)?;
    let plain_policy = plain
        .get_args()
        .skip_while(|s| *s != "-p")
        .nth(1)
        .and_then(|s| s.to_str())
        .ok_or("ungranted policy")?;
    assert!(!plain_policy.contains("cfprefs") && !plain_policy.contains("network-outbound"));
    assert!(!plain.get_envs().any(|(k, _)| k == "HEX_RELAY_TOKEN"));
    assert_eq!(pending_connections(&up)?, 0);
    let mut b = launch(agent, &binding, command(), &staging, Some(&relay))?;
    let program = staging.path().join("codex");
    assert!(program.canonicalize()?.as_os_str() == program.as_os_str());
    assert!(b.get_args().skip_while(|arg| *arg != "-p").nth(2) == Some(program.as_os_str()));
    for role in ["PROGRAM", "SCRIPT", "INTERPRETER"] {
        let binding = format!("{role}={}", program.display());
        assert_eq!(
            b.get_args().filter(|arg| *arg == binding.as_str()).count(),
            1
        );
    }
    guard.configured()?;
    let parents = [
        program.parent().ok_or("program parent")?,
        root.parent().ok_or("root parent")?,
    ];
    assert!(parents[0] != parents[1]);
    for (role, path) in ["program_parent", "root_parent"].into_iter().zip(parents) {
        assert!(path.parent() == Some(Path::new("/private/tmp")));
        assert!(path.canonicalize()?.as_os_str() == path.as_os_str());
        let hash = hex_core::sha256(path.as_os_str().as_encoded_bytes());
        writeln!(std::io::stderr(), "{role}_sha256={}", hash.to_hex())?;
    }
    let base = native_launch_policy(&root, Some([program.as_path(); 3]), Some(&relay))?;
    assert!(!base.contains("cfprefs"));
    let profile = b
        .get_args()
        .skip_while(|arg| *arg != "-p")
        .nth(1)
        .and_then(|arg| arg.to_str())
        .ok_or("missing product profile")?
        .to_owned();
    assert!(profile == format!("{base}{}", expected_sync_rules()));
    for forbidden in [
        "user-preference-",
        "ipc-posix-shm-write",
        "ipc-posix-name-prefix",
        "ipc-posix-shm-read*",
        "SecurityServer",
        "opendirectoryd.libinfo",
        "/private/etc",
        "/Users/",
    ] {
        assert!(!profile.contains(forbidden));
    }
    assert_eq!(profile.matches("ipc-posix-shm-read-data").count(), 2);
    assert_eq!(profile.matches("(global-name ").count(), 2);
    let agent_rule = r#" (global-name "com.apple.cfprefsd.agent")"#;
    assert_eq!(profile.matches(agent_rule).count(), 1);
    let off_profile = profile.replacen(agent_rule, "", 1);
    let [rule, root_rule] = parents.map(|dir| {
        format!(
            r#" (allow file-read-metadata (literal "{}"))"#,
            dir.display()
        )
    });
    assert_eq!(profile.matches(&rule).count(), 1);
    let metadata_off = base.replacen(&rule, "", 1);
    assert!(metadata_off == native_sandbox_policy_with_relay(&root, Some(&relay))?);
    assert!(!metadata_off.contains(parents[0].to_str().ok_or("program parent")?));
    assert_eq!(off_profile.matches(&rule).count(), 1);
    for policy in [&profile, &off_profile] {
        for common in [
            root_rule.as_str(),
            r#"(allow file-read-data (literal "/"))"#,
            r#"(allow file-read-metadata (literal "/") (subpath (param "ROOT")))"#,
            r#"(allow file-read-metadata (literal "/private") (literal "/private/tmp"))"#,
        ] {
            assert_eq!(policy.matches(common).count(), 1);
        }
    }
    let mut metadata = Command::new(b.get_program());
    let mut a = Command::new(b.get_program());
    let mut version = Command::new(b.get_program());
    for copy in [&mut metadata, &mut a, &mut version] {
        copy.current_dir(&root)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0);
        for (k, v) in b.get_envs() {
            let v = v.ok_or("unset variable")?;
            assert!(!v.to_string_lossy().contains(KEY));
            copy.env(k, v);
        }
    }
    let mut replaced = 0;
    for arg in b.get_args() {
        if arg == profile.as_str() {
            metadata.arg(&metadata_off);
            a.arg(&off_profile);
            replaced += 1;
        } else {
            metadata.arg(arg);
            a.arg(arg);
        }
        if arg != "app-server" && arg != "--listen" && arg != "stdio://" {
            version.arg(arg);
        }
    }
    assert_eq!(replaced, 1);
    assert!(a.get_args().eq(b.get_args().map(|arg| {
        if arg == profile.as_str() {
            std::ffi::OsStr::new(&off_profile)
        } else {
            arg
        }
    })));
    assert!(a.get_envs().eq(b.get_envs()));
    assert!(a.get_current_dir() == b.get_current_dir());
    assert!(b.get_args().any(|arg| arg == "app-server"));
    assert!(metadata.get_envs().eq(b.get_envs()));
    let env = b.get_envs().collect::<std::collections::HashMap<_, _>>();
    assert!(!env.contains_key(std::ffi::OsStr::new("RUST_BACKTRACE")));
    for (name, path) in [
        ("HOME", private.clone()),
        ("TMPDIR", private.clone()),
        ("CODEX_HOME", private.join(".codex")),
    ] {
        assert!(env.get(std::ffi::OsStr::new(name)) == Some(&Some(path.as_os_str())));
    }
    let port = relay.port();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Test {
        guard.configured()?;
        let legacy = Arm::run(&mut metadata, "metadata-off", &binding, parents, &up, port)?;
        guard.configured()?;
        no_canary(&private)?;
        let negative = Arm::run(&mut a, "A", &binding, parents, &up, port)?;
        guard.configured()?;
        no_canary(&private)?;
        if !legacy || !negative || reached.load(Ordering::Acquire) || pending_connections(&up)? != 0
        {
            return Err("negative controls or upstream isolation failed".into());
        }
        let positive = Arm::run(&mut b, "B", &binding, parents, &up, port)?;
        guard.configured()?;
        no_canary(&private)?;
        if !positive || !reached.load(Ordering::Acquire) {
            return Err("metadata A/B failed".into());
        }
        let version = version.arg("--version").stderr(Stdio::null()).output()?;
        if !version.status.success() || version.stdout.trim_ascii() != b"codex-cli 0.177.4" {
            return Err("Codex version mismatch".into());
        }
        guard.configured()?;
        no_canary(&private)?;
        Ok(())
    }));
    drop(relay);
    let closed = guard.close();
    let removed = matches!(private.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound);
    let listener = direct.closed(binding.expires.min(Instant::now() + WAIT));
    let extra = pending_connections(&up)?;
    writeln!(
        std::io::stderr(),
        "A/B shared sha256={} late_upstream={extra} listener_gone={} private_close={} private_gone={removed}",
        digest.to_hex(),
        listener.is_ok(),
        closed.is_ok()
    )?;
    closed?;
    listener?;
    if !removed || extra != 0 {
        return Err("shared cleanup or upstream count failed".into());
    }
    match outcome {
        Ok(result) => result,
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

// Exercise Installation::serve_blocking, including group teardown, with an
// independently supplied thread reply. No configuration is read for expectations.
mod thread_contract {
    use super::*;
    use hex_agent::{
        AgentError::{Denied, Stale},
        Result as AgentResult,
        live::{
            Cleanup, GroupExit, Installation, NativeCall, NativeHost, NativeReceipt, NativeTurn,
            native_mailbox,
        },
    };
    use hex_core::{ContentDigest, SecretRedactor, SessionPermissionMode as Mode, ToolRiskClass};

    struct Peer {
        binding: NativeBinding,
        model: &'static str,
        relay: Relay,
        active: Arc<AtomicBool>,
        begun: AtomicBool,
        clean: AtomicBool,
        guard: SecretRedactor,
    }

    impl NativeHost for Peer {
        fn binding(&self) -> AgentResult<NativeBinding> {
            Ok(self.binding.clone())
        }
        fn codex_relay_model(&self) -> AgentResult<Option<&str>> {
            Ok(Some(self.model))
        }
        fn redactor(&self) -> &SecretRedactor {
            &self.guard
        }
        fn register(&self, binding: &NativeBinding, _: &TurnCancel) -> AgentResult<()> {
            if binding != &self.binding {
                return Err(Stale);
            }
            Ok(())
        }
        fn launch(&self, binding: &NativeBinding, cmd: Command) -> AgentResult<Child> {
            let script = Path::new(cmd.get_program());
            let shell = Path::new("/bin/bash");
            let profile = native_launch_policy(
                &binding.root,
                Some([script, script, shell]),
                Some(&self.relay),
            )
            .map_err(|_| Denied)?;
            let mut peer = Command::new("/usr/bin/sandbox-exec");
            for (name, path) in [
                ("ROOT", binding.root.as_path()),
                ("PRIVATE", binding.private_home.as_path()),
                ("PROGRAM", script),
                ("SCRIPT", script),
                ("INTERPRETER", shell),
            ] {
                peer.arg("-D").arg(format!("{name}={}", path.display()));
            }
            peer.arg("-p")
                .arg(profile)
                .arg(script)
                .args(cmd.get_args())
                .current_dir(&binding.root)
                .env_clear()
                .env("HOME", &binding.private_home)
                .env("TMPDIR", &binding.private_home)
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            self.relay.configure(&mut peer, &binding.private_home)?;
            peer.spawn().map_err(|_| Denied)
        }
        fn resume(&self, binding: &NativeBinding, id: &str) -> AgentResult<()> {
            if binding != &self.binding || id != "bound1" {
                return Err(Stale);
            }
            Ok(())
        }
        fn begin_turn(&self, _: &NativeBinding, turn: u64, _: ContentDigest) -> AgentResult<()> {
            assert_eq!(turn, 1);
            assert!(!self.begun.swap(true, Ordering::AcqRel));
            self.active.store(true, Ordering::Release);
            Ok(())
        }
        fn quiesce(&self, _: &NativeBinding, _: u64) -> AgentResult<()> {
            self.active.store(false, Ordering::Release);
            Ok(())
        }
        fn classify(&self, _: &Value) -> AgentResult<(ToolRiskClass, bool)> {
            Err(Denied)
        }
        async fn review(&self, _: &NativeCall, _: &Value) -> AgentResult<Option<NativeReceipt>> {
            Err(Denied)
        }
        fn consume(&self, _: NativeReceipt) -> AgentResult<()> {
            Err(Denied)
        }
        fn finish(&self, _: &NativeBinding, exit: Option<GroupExit>, unresolved: bool) {
            self.relay.cancel();
            self.clean.store(
                !unresolved
                    && exit.is_some_and(|e| e.leader_reaped && e.group == Cleanup::Confirmed),
                Ordering::Release,
            );
        }
    }

    fn extra_prefix(stream: &TcpStream) -> &'static str {
        const LINE: &[u8] = b"POST /v1/responses HTTP/1.1\r\n";
        if stream.set_nonblocking(true).is_err() {
            return "nonblocking_error";
        }
        let mut prefix = [0; LINE.len()];
        match stream.peek(&mut prefix) {
            Ok(0) => "eof",
            Ok(n) if n == LINE.len() && prefix == LINE => "post_line",
            Ok(n) if LINE.starts_with(&prefix[..n]) => "short_prefix",
            Ok(_) => "other",
            Err(e) if e.kind() == ErrorKind::WouldBlock => "would_block",
            Err(_) => "peek_error",
        }
    }

    fn run_trial(
        serial: usize,
        root: &Path,
        mode: Mode,
        resume: bool,
        model: &'static str,
        reply: &Value,
        accept: bool,
    ) -> Test {
        let temp = tempfile::tempdir_in("/private/tmp")?;
        let home = temp.path();
        let bin = directory(&directory(home, ".local")?, "bin")?.join("codex");
        let method = if resume {
            "thread/resume"
        } else {
            "thread/start"
        };
        let (head, _) = CODEX
            .split_once("recv thread/start")
            .ok_or("fixture header")?;
        let (_, tail) = CODEX.split_once("recv turn/start").ok_or("fixture tail")?;
        let program = format!(
            r#"{head}recv {method}
printf '%s' "$$" > "$HOME/opened"
while IFS= read -r reply; do emit "$reply"; done < "$HOME/reply"
recv turn/start
printf x > "$HOME/turned"
{tail}"#
        );
        fs::write(&bin, &program)?;
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700))?;
        let binary = hex_core::sha256(program.as_bytes());
        let install = Installation::from_verified_path_with_home(
            "codex",
            home.to_owned(),
            bin,
            binary,
            None,
        )?;
        let guard = Private::new(true)?;
        let private = guard.path();
        let mut frames = String::new();
        for frame in reply
            .as_array()
            .map_or(std::slice::from_ref(reply), Vec::as_slice)
        {
            frames.push_str(&frame.to_string());
            frames.push('\n');
        }
        fs::write(private.join("reply"), frames)?;
        let up = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        up.set_nonblocking(true)?;
        let proof = scope();
        let reached = proof.reached.clone();
        let active = proof.active.clone();
        active.store(false, Ordering::Release);
        let meta = root.metadata()?;
        let uuid = || hex_core::UuidV7::try_from_bytes(Uuid::now_v7().into_bytes());
        let binding = NativeBinding {
            subject: hex_core::BotId::from_uuid(uuid()?),
            session: hex_core::SessionId::from_uuid(uuid()?),
            generation: 1,
            root: root.to_owned(),
            identity: (meta.dev(), meta.ino()),
            private_home: private.clone(),
            protocol: NativeProtocol::CodexAppServer,
            binary,
            requested: mode,
            ancestor: Mode::ControlledApproval,
            organization: Mode::ControlledApproval,
            capability: Mode::ControlledApproval,
            expires: proof.expires,
            ade: None,
        };
        let (relay, direct) = relay(&up, None, proof)?;
        let peer = Peer {
            binding,
            model,
            relay,
            active,
            begun: AtomicBool::new(false),
            clean: AtomicBool::new(false),
            guard: SecretRedactor::new(),
        };
        let port = peer.relay.port();
        let (tx, rx) = native_mailbox();
        let (turn, _steer, mut done) = NativeTurn::prepare("hello".into());
        tx.try_send(turn).map_err(|_| "queue")?;
        drop(tx);
        let cancel = TurnCancel::default();
        let result = thread::scope(|scope| -> Test<AgentResult<()>> {
            let worker = scope.spawn(|| {
                install.serve_blocking(&peer, resume.then_some("bound1"), rx, cancel.clone())
            });
            if accept {
                let exchange = peer_request(&up).and_then(|(mut stream, witness)| {
                    assert!(witness.home == private && witness.port == port);
                    stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"text\":\"hello\"}\n\n")?;
                    Ok(())
                });
                if exchange.is_err() {
                    cancel.cancel();
                }
                exchange?;
            }
            worker.join().map_err(|_| "runtime thread".into())
        })?;
        guard.configured()?;
        let pid = fs::read_to_string(private.join("opened"))?.parse::<i32>()?;
        let clean = peer.clean.load(Ordering::Acquire);
        assert!(pid > 1 && clean);
        let begun = peer.begun.load(Ordering::Acquire);
        assert_eq!(begun, accept);
        let turned = private.join("turned").try_exists()?;
        assert_eq!(turned, accept);
        let reached = reached.load(Ordering::Acquire);
        assert_eq!(reached, accept);
        let active = peer.active.load(Ordering::Acquire);
        assert!(!active);
        if accept {
            result?;
            let reply = done.try_recv()?;
            assert!(reply.native_id == "bound1" && reply.text == "hello");
        } else {
            assert!(matches!(
                result,
                Err(Stale
                    | hex_agent::AgentError::InvalidFrame
                    | hex_agent::AgentError::Incompatible)
            ));
            assert!(done.try_recv().is_err());
        }
        drop(peer);
        guard.close()?;
        let until = Instant::now() + WAIT;
        Witness {
            home: private,
            pid,
            port,
        }
        .reaped(until)?;
        let listener = direct.closed(until);
        let mut extra = 0usize;
        loop {
            match up.accept() {
                Ok((stream, addr)) => {
                    extra += 1;
                    let prefix = extra_prefix(&stream);
                    let upstream = up.local_addr().map_or(0, |addr| addr.port());
                    let _ = writeln!(
                        std::io::stderr().lock(),
                        "extra={extra} trial={serial} method={method} expected={accept} \
                         test_pid={} fixture_pid={pid} upstream={upstream} relay={port} \
                         peer={} begun={begun} turned={turned} reached={reached} \
                         active={active} clean={clean} prefix={prefix}",
                        std::process::id(),
                        addr.port()
                    );
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.into()),
            }
        }
        assert_eq!(extra, 0);
        listener?;
        Ok(())
    }

    #[test]
    fn relay_start_and_resume_validate_before_begin_turn() -> Test {
        if isolated(None)? {
            return Ok(());
        }
        let tmp = tempfile::tempdir_in("/private/tmp")?;
        let root = directory(tmp.path(), "work")?;
        let good = json!({"id":2,"result":{"thread":{"id":"bound1"},"cwd":root,
            "model":"m","modelProvider":"hex_relay","approvalPolicy":"untrusted",
            "sandbox":{"type":"workspaceWrite","writableRoots":[root],"networkAccess":false,
                "excludeTmpdirEnvVar":true,"excludeSlashTmp":true}}});
        let mut serial = 0;
        let mut trial = |root: &Path, mode, resume, model, reply: &Value, accept| {
            serial += 1;
            run_trial(serial, root, mode, resume, model, reply, accept)
        };
        for resume in [false, true] {
            trial(&root, Mode::ControlledApproval, resume, "m", &good, true)?;
            trial(&root, Mode::ControlledApproval, resume, "", &good, false)?;
            trial(
                &root,
                Mode::ControlledApproval,
                resume,
                "m",
                &json!({"id":2,"error":{"code":-32600}}),
                false,
            )?;
            let warning = json!([{"method":"configWarning","params":{"message":"fixture"}},good]);
            trial(
                &root,
                Mode::ControlledApproval,
                resume,
                "m",
                &warning,
                false,
            )?;
            let mut read = good.clone();
            read["result"]["sandbox"] = json!({"type":"readOnly","networkAccess":false});
            trial(&root, Mode::ReadOnlyPlan, resume, "m", &read, true)?;
            trial(&root, Mode::ReadOnlyPlan, resume, "m", &good, false)?;
            read["result"]["sandbox"]["writableRoots"] = json!([root]);
            trial(&root, Mode::ReadOnlyPlan, resume, "m", &read, false)?;
            for (parent, key, mismatch) in [
                ("/result", "cwd", json!("/")),
                ("/result", "model", json!("default")),
                ("/result", "modelProvider", json!("openai")),
                ("/result", "approvalPolicy", json!("never")),
                ("/result", "sandbox", json!({"type":"dangerFullAccess"})),
                ("/result/sandbox", "type", json!("dangerFullAccess")),
                ("/result/sandbox", "networkAccess", json!(true)),
                ("/result/sandbox", "writableRoots", json!([root, "/"])),
                ("/result/sandbox", "excludeTmpdirEnvVar", json!(false)),
                ("/result/sandbox", "excludeSlashTmp", json!(false)),
                ("/result/thread", "id", json!("-invalid")),
            ] {
                for replacement in [
                    None,
                    Some(Value::Null),
                    Some(json!("")),
                    Some(json!(1)),
                    Some(mismatch),
                ] {
                    let mut bad = good.clone();
                    let object = bad
                        .pointer_mut(parent)
                        .and_then(Value::as_object_mut)
                        .ok_or("fixture")?;
                    if let Some(value) = replacement {
                        object.insert(key.into(), value);
                    } else {
                        object.remove(key);
                    }
                    trial(&root, Mode::ControlledApproval, resume, "m", &bad, false)?;
                }
            }
        }
        let mut changed = good;
        changed["result"]["thread"]["id"] = json!("other");
        trial(&root, Mode::ControlledApproval, true, "m", &changed, false)
    }
}

#[cfg(test)]
mod private_lifecycle {
    use super::{Private, Test, private_dir::HOOK};
    use ring::rand::{SecureRandom, SystemRandom};
    use std::{
        cell::RefCell,
        fs,
        io::{self, ErrorKind},
        os::unix::fs::{DirBuilderExt, MetadataExt},
        path::{Path, PathBuf},
        rc::Rc,
    };

    type Entry = (&'static str, Option<ErrorKind>);
    struct Trace(Rc<RefCell<Vec<Entry>>>);

    impl Trace {
        fn install(mut fault: impl FnMut(&str) -> io::Result<()> + 'static) -> Self {
            let trace = Self(Rc::default());
            let log = trace.0.clone();
            let old = HOOK.replace(Some(Box::new(move |step, error| {
                log.borrow_mut().push((step, error));
                if error.is_none() {
                    fault(step)?;
                }
                Ok(())
            })));
            assert!(old.is_none());
            trace
        }

        fn attempts(&self, step: &str) -> usize {
            self.0
                .borrow()
                .iter()
                .filter(|(name, kind)| *name == step && kind.is_none())
                .count()
        }

        fn reported(&self, step: &'static str, kind: ErrorKind) -> bool {
            self.0.borrow().contains(&(step, Some(kind)))
        }
    }

    impl Drop for Trace {
        fn drop(&mut self) {
            HOOK.set(None);
        }
    }

    fn fresh() -> Test<([u8; 16], PathBuf)> {
        let mut bytes = [0; 16];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| "random unavailable")?;
        let name = format!("hx-n-{:032x}", u128::from_be_bytes(bytes));
        let path = Path::new("/private/tmp").join(name);
        assert!(!path.try_exists()?);
        Ok((bytes, path))
    }

    fn fail_nth(step: &'static str, mut n: usize) -> Trace {
        Trace::install(move |at| {
            if at == step && n > 0 {
                n -= 1;
                if n == 0 {
                    return Err(io::Error::from_raw_os_error(nix::libc::EMFILE));
                }
            }
            Ok(())
        })
    }

    #[test]
    fn unopened_home_and_codex_are_removed_without_reopening() -> Test {
        for n in [1, 2] {
            let (bytes, path) = fresh()?;
            let trace = fail_nth("open", n);
            let error = Private::create(bytes, true)
                .err()
                .ok_or("expected failure")?;
            assert_eq!(error.raw_os_error(), Some(nix::libc::EMFILE));
            assert_eq!(trace.attempts("open"), n);
            assert_eq!(trace.attempts("codex-retry"), n - 1);
            assert_eq!(trace.attempts("home-retry"), 1);
            assert!(!path.try_exists()?);
        }
        Ok(())
    }

    #[test]
    fn unopened_codex_never_recurses_into_unverified_content() -> Test {
        let (bytes, path) = fresh()?;
        let codex = path.join(".codex");
        let marker = codex.join("marker");
        let injected = marker.clone();
        let mut opens = 0;
        let trace = Trace::install(move |step| {
            if step == "open" {
                opens += 1;
                if opens == 2 {
                    fs::write(&injected, b"foreign")?;
                    return Err(io::Error::from_raw_os_error(nix::libc::EMFILE));
                }
            }
            Ok(())
        });
        let error = Private::create(bytes, true)
            .err()
            .ok_or("expected failure")?;
        assert_eq!(error.raw_os_error(), Some(nix::libc::EMFILE));
        assert_eq!(trace.attempts("codex-retry"), 2);
        assert_eq!(trace.attempts("home-retry"), 0);
        assert!(trace.reported("codex-remove", ErrorKind::DirectoryNotEmpty));
        assert_eq!(fs::read(&marker)?, b"foreign");
        fs::remove_file(marker)?;
        fs::remove_dir(codex)?;
        fs::remove_dir(&path)?;
        assert!(!path.try_exists()?);
        Ok(())
    }

    #[test]
    fn unknown_initial_identity_is_reported_and_preserved() -> Test {
        for (n, step) in [(1, "home-identity"), (2, "codex-identity")] {
            let (bytes, path) = fresh()?;
            let trace = fail_nth("capture", n);
            let error = Private::create(bytes, true)
                .err()
                .ok_or("expected failure")?;
            assert_eq!(error.raw_os_error(), Some(nix::libc::EMFILE));
            assert!(trace.reported(step, error.kind()));
            assert_eq!(trace.attempts("home-retry"), 0);
            assert_eq!(trace.attempts("codex-retry"), 0);
            if n == 2 {
                fs::remove_dir(path.join(".codex"))?;
            }
            fs::remove_dir(&path)?;
            assert!(!path.try_exists()?);
        }
        Ok(())
    }

    #[test]
    fn replaced_before_open_is_never_adopted_or_cleared() -> Test {
        for n in [1, 2] {
            let (bytes, path) = fresh()?;
            let held = tempfile::tempdir_in("/private/tmp")?;
            let saved = held.path().join("saved");
            let target = if n == 1 {
                path.clone()
            } else {
                path.join(".codex")
            };
            let original = saved.clone();
            let substitute = target.clone();
            let mut opens = 0;
            let trace = Trace::install(move |step| {
                if step == "open" {
                    opens += 1;
                    if opens == n {
                        fs::rename(&substitute, &original)?;
                        fs::DirBuilder::new().mode(0o700).create(&substitute)?;
                        fs::write(substitute.join("marker"), b"foreign")?;
                    }
                }
                Ok(())
            });
            let error = Private::create(bytes, true)
                .err()
                .ok_or("expected failure")?;
            assert_eq!(error.kind(), ErrorKind::PermissionDenied);
            assert!(trace.reported("open-identity", error.kind()));
            assert_ne!(fs::metadata(&saved)?.ino(), fs::metadata(&target)?.ino());
            assert_eq!(fs::metadata(&target)?.mode() & 0o7777, 0o700);
            assert_eq!(fs::read(target.join("marker"))?, b"foreign");
            fs::remove_file(target.join("marker"))?;
            fs::remove_dir(&target)?;
            if n == 2 {
                fs::remove_dir(&path)?;
            }
            held.close()?;
            assert!(!path.try_exists()? && !saved.try_exists()?);
        }
        Ok(())
    }

    fn persistent_failure() -> Trace {
        Trace::install(|step| {
            if step == "home-retry" {
                return Err(ErrorKind::Interrupted.into());
            }
            Ok(())
        })
    }

    #[test]
    fn cleanup_failure_preserves_business_error_and_rejects_success() -> Test {
        for success in [false, true] {
            let home = Private::new(true)?;
            let path = home.path();
            let trace = persistent_failure();
            let result = if success {
                Ok(())
            } else {
                Err(io::Error::from(ErrorKind::TimedOut))
            };
            let error = home.finish(result).err().ok_or("cleanup must fail")?;
            assert_eq!(
                error.kind(),
                if success {
                    ErrorKind::Interrupted
                } else {
                    ErrorKind::TimedOut
                }
            );
            assert!(trace.reported("home-remove", ErrorKind::Interrupted));
            assert_eq!(trace.attempts("home-retry"), 2);
            assert_eq!(trace.attempts("codex-retry"), 1);
            fs::remove_dir(&path)?;
            assert!(!path.try_exists()?);
        }
        Ok(())
    }

    #[test]
    fn drop_reports_failure_and_stops_after_one_retry() -> Test {
        let home = Private::new(false)?;
        let path = home.path();
        let trace = persistent_failure();
        drop(home);
        assert_eq!(trace.attempts("home-retry"), 2);
        assert!(trace.reported("home-remove", ErrorKind::Interrupted));
        fs::remove_dir(&path)?;
        assert!(!path.try_exists()?);
        Ok(())
    }

    #[test]
    fn retry_only_removes_the_pending_directory() -> Test {
        for step in ["codex-retry", "home-retry"] {
            let home = Private::new(true)?;
            let path = home.path();
            fs::write(path.join(".codex/payload"), b"owned")?;
            let trace = fail_nth(step, 1);
            home.close()?;
            assert_eq!(trace.attempts(step), 2);
            assert_eq!(
                trace.attempts("home-retry") + trace.attempts("codex-retry"),
                3
            );
            let kind = io::Error::from_raw_os_error(nix::libc::EMFILE).kind();
            assert!(trace.reported(step, kind));
            assert!(!path.try_exists()?);
        }
        Ok(())
    }

    #[test]
    fn retry_preserves_recreated_codex_and_home() -> Test {
        for inner in [true, false] {
            let home = Private::new(true)?;
            let path = home.path();
            let held = tempfile::tempdir_in("/private/tmp")?;
            let saved = held.path().join("saved");
            let dest = saved.clone();
            let root = path.clone();
            let mut first = true;
            let trace = Trace::install(move |step| {
                if step == "home-retry" && first {
                    first = false;
                    let target = if inner {
                        root.join(".codex")
                    } else {
                        fs::rename(&root, &dest)?;
                        root.clone()
                    };
                    fs::DirBuilder::new().mode(0o700).create(target)?;
                    return Err(ErrorKind::Interrupted.into());
                }
                Ok(())
            });
            assert!(home.close().is_err());
            assert_eq!(trace.attempts("codex-retry"), 1);
            assert_eq!(trace.attempts("home-retry"), 1);
            assert!(trace.reported("home-remove", ErrorKind::PermissionDenied));
            if inner {
                fs::remove_dir(path.join(".codex"))?;
            } else {
                assert_ne!(fs::metadata(&saved)?.ino(), fs::metadata(&path)?.ino());
            }
            fs::remove_dir(&path)?;
            held.close()?;
            assert!(!path.try_exists()? && !saved.try_exists()?);
        }
        Ok(())
    }

    #[test]
    fn postcheck_failure_never_reclaims_recreated_home() -> Test {
        let home = Private::new(true)?;
        let path = home.path();
        let root = path.clone();
        let trace = Trace::install(move |step| {
            if step == "postcheck" {
                fs::DirBuilder::new().mode(0o700).create(&root)?;
            }
            Ok(())
        });
        assert!(home.close().is_err());
        assert!(trace.reported("home-postcheck", ErrorKind::PermissionDenied));
        assert_eq!(trace.attempts("home-retry"), 1);
        fs::remove_dir(&path)?;
        assert!(!path.try_exists()?);
        Ok(())
    }
}
