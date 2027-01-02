#![forbid(unsafe_code)]
use hex_daemon::{
    auth::AppKey,
    transport::{Client, HostServices, Request, serve_host},
};
use hex_protocol::ServerFrame;
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Daemon(Client, Option<thread::JoinHandle<hex_daemon::Result<()>>>);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.request(&Request::Shutdown);
        if let Some(task) = self.1.take() {
            let _ = task.join();
        }
    }
}
fn daemon(home: &Path, controls: Vec<u16>) -> Test<Daemon> {
    let run = home.join("v2/run");
    for d in [home, &home.join("v2"), &run] {
        fs::create_dir_all(d)?;
        fs::set_permissions(d, fs::Permissions::from_mode(0o700))?;
    }
    let sock = run.join("daemon.sock");
    let key = [49; 32];
    let task = thread::spawn(move || {
        serve_host(
            &run,
            key,
            HostServices::default().with_dev_browser_control_ports(controls),
        )
    });
    let start = Instant::now();
    loop {
        match Client::connect(&sock, &AppKey::new(key)) {
            Ok(c) => return Ok(Daemon(c, Some(task))),
            Err(_) if start.elapsed() < Duration::from_secs(10) => {
                thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e.into()),
        }
    }
}
fn rpc(c: &mut Client, kind: &str, body: Value) -> Test<Value> {
    let frame = json!({"type":kind,"request_id":uuid::Uuid::now_v7().to_string(),(kind):body});
    match c.ping(serde_json::from_value(frame)?)? {
        ServerFrame::CommandAck { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::QueryResult { result, .. } => Ok(serde_json::to_value(result)?),
        ServerFrame::Error { error, .. } => Err(format!("{error:?}").into()),
        _ => Err("wrong frame".into()),
    }
}
fn session(c: &mut Client, root: &Path) -> Test<(Value, Value)> {
    fs::create_dir_all(root)?;
    let scope = rpc(
        c,
        "command",
        json!({"op":"bind_workspace_path","raw_path":root}),
    )?["scope"]
        .take();
    let bot = rpc(c, "query", json!({"op":"list_bots"}))?["bots"][0]["bot_id"].take();
    let sid=rpc(c,"command",json!({"op":"create_session","target":{"kind":"direct_bot","bot_id":bot},"workspace":scope,"title":"Isolated"}))?["session"]["session_id"].take();
    Ok((scope["scope_id"].clone(), sid))
}
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
struct Page {
    port: u16,
    hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    task: Option<thread::JoinHandle<()>>,
}
impl Page {
    fn start(blocked: u16) -> Test<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (count, signal) = (hits.clone(), stop.clone());
        let task = thread::spawn(move || {
            while !signal.load(Ordering::Acquire) {
                let Ok((mut s, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let _ = s.set_nonblocking(false);
                let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
                let mut head = [0; 8192];
                let Ok(n) = s.read(&mut head) else { continue };
                let request = String::from_utf8_lossy(&head[..n]);
                let (status, body) = if request.starts_with("GET / ") {
                    count.fetch_add(1, Ordering::AcqRel);
                    (
                        "200 OK".to_string(),
                        format!(
                            "<!doctype html><title>Isolated</title><style>button{{width:200px;height:100px;background:teal;color:white}}</style><button>Mark</button><img src='/missing.png'><img src='http://127.0.0.1:{blocked}/forbidden'>"
                        ),
                    )
                } else if request.starts_with("GET /redirect ") {
                    (
                        format!("302 Found\r\nLocation: http://127.0.0.1:{blocked}/redirected"),
                        String::new(),
                    )
                } else {
                    ("404 Not Found".to_string(), String::new())
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Security-Policy: script-src 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Ok(Self {
            port,
            stop,
            hits,
            task: Some(task),
        })
    }
}
impl Drop for Page {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.task.take() {
            let _ = t.join();
        }
    }
}
fn profiles(home: &Path) -> Test<Vec<PathBuf>> {
    Ok(fs::read_dir(home.join("v2/run"))?
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with("hex-cdp-"))
        .map(|e| e.path())
        .collect())
}
use std::{collections::BTreeMap, process::Output};
type Members = BTreeMap<i32, (i32, String)>;

fn members(leader: i32) -> Test<Members> {
    let ps = std::process::Command::new("/bin/ps")
        .env("LC_ALL", "C")
        .args(["-axo", "pid=,ppid=,pgid=,lstart="])
        .output()?;
    assert!(ps.status.success() && ps.stderr.is_empty());
    let mut group = Members::new();
    let mut outside_parents = Vec::new();
    for line in std::str::from_utf8(&ps.stdout)?.lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        if fields.len() != 8 {
            return Err("invalid ps row".into());
        }
        let parent = fields[1].parse()?;
        if fields[2].parse::<i32>()? == leader {
            let pid = fields[0].parse()?;
            assert!(group.insert(pid, (parent, fields[3..].join(" "))).is_none());
        } else {
            outside_parents.push(parent);
        }
    }
    assert_eq!(
        group.get(&leader).map(|m| m.0),
        Some(std::process::id() as i32)
    );
    assert!(group.len() > 1);
    assert!(outside_parents.iter().all(|p| !group.contains_key(p)));
    Ok(group)
}

fn inspect_files(
    path: &Path,
    leader: i32,
    before: &Members,
    after: &Members,
    files: &Output,
) -> Test<Option<usize>> {
    if !files.stderr.is_empty() || !matches!(files.status.code(), Some(0 | 1)) {
        return Err(format!("lsof failed: {}", files.status).into());
    }
    let mut missing = before.clone();
    let mut private = 0;
    let mut has_file = false;
    for row in std::str::from_utf8(&files.stdout)?.lines() {
        let fields: Vec<_> = row
            .strip_suffix('\0')
            .ok_or("truncated lsof row")?
            .split('\0')
            .collect();
        match fields.as_slice() {
            [pid, pgid] if pid.starts_with('p') && pgid.starts_with('g') => {
                if pgid[1..].parse::<i32>()? != leader
                    || (!has_file && missing.len() < before.len())
                {
                    return Err("wrong group or empty process".into());
                }
                missing
                    .remove(&pid[1..].parse::<i32>()?)
                    .ok_or("unexpected lsof PID")?;
                has_file = false;
            }
            // A closed vnode is not a socket and cannot establish PID coverage.
            [fd, "a ", "nvnode: FD unavailable"]
                if has_file
                    && fd
                        .strip_prefix('f')
                        .is_some_and(|n| n.parse::<u32>().is_ok()) => {}
            [fd, access, kind, rest @ ..]
                if fd.starts_with('f')
                    && fd.len() > 1
                    && kind.starts_with('t')
                    && missing.len() < before.len() =>
            {
                has_file = true;
                let write = match *access {
                    "aw" | "au" => true,
                    "ar" | "a " => false,
                    _ => return Err("unknown lsof access".into()),
                };
                if matches!(*kind, "tIPv4" | "tIPv6") {
                    let ["PTCP", name, state, queues @ ..] = rest else {
                        return Err("unexpected network descriptor".into());
                    };
                    let (local, remote) = name
                        .strip_prefix('n')
                        .and_then(|n| n.split_once("->"))
                        .ok_or("unconnected socket")?;
                    if !state.starts_with("TST=")
                        || *state == "TST=LISTEN"
                        || !queues
                            .iter()
                            .all(|q| q.starts_with("TQR=") || q.starts_with("TQS="))
                        || !local.parse::<std::net::SocketAddr>()?.ip().is_loopback()
                        || !remote.parse::<std::net::SocketAddr>()?.ip().is_loopback()
                    {
                        return Err("unexpected Chrome socket".into());
                    }
                    continue;
                }
                let name = match rest {
                    [name] if name.starts_with('n') => &name[1..],
                    [] if !matches!(*kind, "tREG" | "tDIR") => continue,
                    _ => return Err(format!("invalid lsof descriptor {kind}").into()),
                };
                if Path::new(name).starts_with(path) {
                    private += usize::from(write);
                } else if name.contains("/Library/Application Support/Google/Chrome")
                    || name.contains("/Library/Keychains/")
                    || name.contains("/.hexagon/")
                    || (write && name.starts_with("/Users/"))
                {
                    return Err("unexpected Chrome file".into());
                }
            }
            _ => return Err("unrecognized lsof record".into()),
        }
    }
    if !has_file
        || private == 0
        || before.iter().any(|(pid, id)| {
            after
                .get(pid)
                .is_some_and(|seen| seen != id || missing.contains_key(pid))
        })
    {
        return Err(format!("incomplete Chrome coverage or changed PID identity: {before:?} -> {after:?}, missing={missing:?}, private={private}").into());
    }
    if files.status.success() != missing.is_empty() {
        return Err("unexplained lsof status".into());
    }
    Ok((before == after).then_some(private))
}

fn check_samples() -> Test {
    use std::os::unix::process::ExitStatusExt;
    let path = Path::new("/private/test");
    let active = Members::from([(11, (1, "A".into())), (12, (11, "B".into()))]);
    let mut initial = active.clone();
    initial.insert(13, (11, "C".into()));
    let mut files = Output {
        status: std::process::ExitStatus::from_raw(1 << 8),
        stdout: b"p11\0g11\0\nf3\0aw\0tREG\0n/private/test/file\0\np12\0g11\0\nf0\0ar\0tCHR\0n/dev/null\0\n".to_vec(),
        stderr: vec![],
    };
    let inspect = |after, files: &Output| inspect_files(path, 11, &initial, after, files);
    assert_eq!(inspect(&active, &files)?, None);
    assert!(inspect(&initial, &files).is_err());
    assert!(inspect_files(path, 11, &active, &active, &files).is_err());
    let mut reused = active.clone();
    reused.insert(12, (11, "later".into()));
    assert!(inspect(&reused, &files).is_err());
    files.stderr = b"permission denied".to_vec();
    assert!(inspect(&active, &files).is_err());
    files.stderr.clear();
    files.status = std::process::ExitStatus::from_raw(2 << 8);
    assert!(inspect(&active, &files).is_err());
    files.status = std::process::ExitStatus::from_raw(0);
    assert_eq!(inspect_files(path, 11, &active, &active, &files)?, Some(1));
    assert_eq!(inspect_files(path, 11, &active, &initial, &files)?, None);
    assert!(inspect(&active, &files).is_err());
    files.status = std::process::ExitStatus::from_raw(1 << 8);
    let good = files.stdout.len();
    for bad in [
        "f4\0au\0tIPv4\0PTCP\0n127.0.0.1:80\0TST=LISTEN\0\n",
        "f4\0au\0tIPv4\0PTCP\0n127.0.0.1:80->192.0.2.1:90\0TST=ESTABLISHED\0\n",
        "f4\0a \0nsocket: FD unavailable\0\n",
        "f4\0a \0nvnode: Permission denied\0\n",
        "unparsed\0\n",
    ] {
        files.stdout.truncate(good);
        files.stdout.extend_from_slice(bad.as_bytes());
        assert!(inspect(&active, &files).is_err());
    }
    files.stdout.clear();
    assert!(inspect(&active, &files).is_err());
    Ok(())
}

fn isolated(home: &Path) -> Test<(PathBuf, i32)> {
    let paths = profiles(home)?;
    assert_eq!(paths.len(), 1);
    let path = paths[0].clone();
    for p in [&path, &path.join("cache")] {
        assert_eq!(p.symlink_metadata()?.permissions().mode() & 0o777, 0o700);
    }
    assert!(fs::read_link(path.join("SingletonSocket"))?.starts_with(&path));
    let lock = fs::read_link(path.join("SingletonLock"))?;
    let leader = lock
        .to_str()
        .and_then(|p| p.rsplit('-').next())
        .ok_or("leader")?
        .parse::<i32>()?;
    let pid = nix::unistd::Pid::from_raw(leader);
    assert_eq!(nix::unistd::getpgid(Some(pid))?, pid);
    let mut before = members(leader)?;
    for attempt in 0..8 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(50));
        }
        // Intersect PGID and PID selectors so reused PIDs outside this group are never scanned.
        let list = before
            .keys()
            .map(i32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let files = std::process::Command::new("/usr/sbin/lsof")
            .args([
                "-nP",
                "-a",
                "-g",
                &leader.to_string(),
                "-p",
                &list,
                "-F0pgfatnPT",
            ])
            .output()?;
        let after = members(leader)?;
        for &old in before.keys().filter(|pid| !after.contains_key(pid)) {
            assert_eq!(
                nix::unistd::getpgid(Some(nix::unistd::Pid::from_raw(old))),
                Err(nix::errno::Errno::ESRCH)
            );
        }
        if let Some(private) = inspect_files(&path, leader, &before, &after, &files)? {
            writeln!(
                std::io::stderr(),
                "Chrome process group {leader} members={} profile=0700 cache=0700 SingletonSocket=private writable_private_descriptors={private}",
                after.len()
            )?;
            return Ok((path, leader));
        }
        before = after;
    }
    Err("Chrome group did not stabilize".into())
}
fn retired((path, pgid): (PathBuf, i32)) {
    assert!(!path.exists());
    assert_eq!(
        nix::sys::signal::killpg(nix::unistd::Pid::from_raw(pgid), None),
        Err(nix::errno::Errno::ESRCH)
    );
}
#[test]
fn real_chrome_pipe_wire_loopback_and_cleanup() -> Test {
    check_samples()?;
    let temp = tempfile::Builder::new().prefix("v").tempdir()?;
    let home = temp.path().canonicalize()?;
    let sentinel = TcpListener::bind("127.0.0.1:0")?;
    sentinel.set_nonblocking(true)?;
    let forbidden = sentinel.local_addr()?.port();
    let control = TcpListener::bind("127.0.0.1:0")?;
    control.set_nonblocking(true)?;
    let port = control.local_addr()?.port();
    let page = Page::start(forbidden)?;
    let mut d = daemon(&home, vec![port])?;
    let c = &mut d.0;
    let (_, sid) = session(c, &home.join("web"))?;
    let open = json!({"op":"open_browser_session","session_id":sid});
    let nav = |url: &str| json!({"op":"navigate_browser","session_id":sid,"action":{"kind":"navigate","url":url}});
    let capture = json!({"op":"capture_browser_frame","session_id":sid});
    let close = json!({"op":"close_browser_session","session_id":sid});
    let opened = rpc(c, "command", open.clone()).map_err(|e| format!("open: {e}"))?;
    assert_eq!(opened["state"], "ready");
    let public = isolated(&home)?;
    for url in [
        "http://192.168.10.5:8111/",
        "http://169.254.169.254/",
        &format!("http://127.0.0.1:{port}/"),
    ] {
        assert!(rpc(c, "command", nav(url)).is_err());
    }
    let base = format!("http://127.0.0.1:{}/", page.port);
    let moved = rpc(c, "command", nav(&base)).map_err(|e| format!("navigate: {e}"))?;
    assert_eq!(moved["outcome_unknown"], false);
    assert!(page.hits.load(Ordering::Acquire) > 0);
    retired(public);
    let dev = isolated(&home)?;
    let attached = rpc(c, "command", open.clone())?;
    assert_eq!(attached["session_id"], sid);
    assert_eq!(attached["state"], "ready");
    assert_eq!(isolated(&home)?, dev);
    let status = rpc(
        c,
        "query",
        json!({"op":"get_browser_frame_summary","session_id":sid}),
    )?;
    assert_eq!(status["state"], "ready");
    assert!(
        status["frame"]["png_byte_len"]
            .as_u64()
            .is_some_and(|n| n > 0)
    );
    let frame = rpc(c, "command", capture.clone())?["frame"].take();
    let key = &frame["frame_id"];
    let point = json!({"x":40.0,"y":40.0,"width":800.0,"height":600.0});
    let chunk = rpc(
        c,
        "query",
        json!({"op":"read_browser_frame_chunk","session_id":sid,"sequence":key["sequence"],"offset":0,"max_bytes":32768}),
    )?;
    assert!(
        chunk["data_base64"]
            .as_str()
            .is_some_and(|s| s.starts_with("iVBORw0KGgo"))
    );
    let draft=rpc(c,"command",json!({"op":"annotate_browser_element","session_id":sid,"frame_id":key,"point":point,"user_note":"Mark"}))?["draft"].take();
    assert_eq!(draft["tag"], "button");
    assert_eq!(draft["requires_human_confirmation"], true);
    let picked = rpc(
        c,
        "command",
        json!({"op":"pick_browser_element","session_id":sid,"frame_id":key,"point":point}),
    )?;
    assert_eq!(picked["element"]["requires_human_confirmation"], true);
    let diag = rpc(
        c,
        "query",
        json!({"op":"get_browser_diagnostics","session_id":sid}),
    )?["diagnostics"]
        .take();
    let network = diag["network"].as_array().ok_or("network")?;
    let console = diag["console"].as_array().ok_or("console")?;
    assert!(network.iter().any(|e| e["status"] == 200));
    assert!(network.iter().any(|e| e["status"] == 404));
    assert!(!console.is_empty());
    writeln!(
        std::io::stderr(),
        "PNG bytes={} annotation=button console={} network={} service=local",
        frame["png_byte_len"],
        console.len(),
        network.len()
    )?;
    rpc(
        c,
        "command",
        json!({"op":"dispatch_browser_input","session_id":sid,"action":{"kind":"click","point":point,"frame_id":key}}),
    )?;
    assert!(rpc(c, "command", nav("https://example.com/")).is_err());
    assert!(rpc(c, "command", nav(&format!("http://localhost:{port}/"))).is_err());
    assert!(matches!(sentinel.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    assert!(matches!(control.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    assert_eq!(rpc(c, "command", close.clone())?["cleanup"], "confirmed");
    retired(dev);
    assert!(profiles(&home)?.is_empty());
    assert!(rpc(c, "command", capture).is_err());
    rpc(c, "command", open)?;
    let next_public = isolated(&home)?;
    rpc(c, "command", nav(&base))?;
    retired(next_public);
    let last = isolated(&home)?;
    assert!(rpc(c, "command", nav(&format!("{base}redirect"))).is_err());
    assert!(matches!(sentinel.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock));
    drop(d);
    retired(last);
    assert!(profiles(&home)?.is_empty());
    Ok(())
}
