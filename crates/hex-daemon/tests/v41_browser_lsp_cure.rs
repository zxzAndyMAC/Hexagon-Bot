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
    let ps = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid=,pgid="])
        .output()?;
    let rows = String::from_utf8(ps.stdout)?;
    let pids: Vec<Vec<i32>> = rows
        .lines()
        .map(|line| {
            line.split_whitespace()
                .filter_map(|s| s.parse().ok())
                .collect()
        })
        .filter(|v: &Vec<i32>| v.len() == 3)
        .collect();
    assert!(
        pids.iter()
            .any(|p| p[0] == leader && p[1] == std::process::id() as i32)
    );
    let members: Vec<_> = pids
        .iter()
        .filter(|p| p[2] == leader)
        .map(|p| p[0])
        .collect();
    assert!(members.len() > 1);
    assert!(
        pids.iter()
            .all(|p| !members.contains(&p[1]) || p[2] == leader)
    );
    // Inspect just this test's child group, never browser processes selected by name.
    let list = members
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let files = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-p", &list, "-Ffan"])
        .output()?;
    assert!(files.status.success());
    let mut write = false;
    let mut private = 0;
    for field in String::from_utf8(files.stdout)?.lines() {
        if field.starts_with('f') {
            write = false;
        }
        if field == "aw" || field == "au" {
            write = true;
        }
        if let Some(name) = field.strip_prefix('n')
            && name.starts_with('/')
        {
            if Path::new(name).starts_with(&path) {
                if write {
                    private += 1;
                }
            } else {
                assert!(
                    !name.contains("/Library/Application Support/Google/Chrome")
                        && !name.contains("/Library/Keychains/")
                        && !name.contains("/.hexagon/")
                );
                assert!(!write || !name.starts_with("/Users/"));
            }
        }
    }
    assert!(private > 0);
    writeln!(
        std::io::stderr(),
        "Chrome process group {leader} members={} profile=0700 cache=0700 SingletonSocket=private writable_private_descriptors={private}",
        members.len()
    )?;
    Ok((path, leader))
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
