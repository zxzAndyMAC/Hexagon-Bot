use super::*;
use BrowserSessionLifecycleState as State;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};

const VIEW: BrowserViewport = BrowserViewport {
    width: 1280,
    height: 750,
    dpr_milli: 2000,
};

fn installed(h: &TempDir, app: &std::ffi::OsStr) -> Test<Daemon> {
    if Path::new(app) != Path::new("/Applications/Google Chrome.app") {
        install_bundle(h, app)?;
    }
    desktop(h.path())
}

// Detached helpers can outlive the group. For a shared signed binary, require
// both the trusted bundle and this fixture's private profile in the command.
fn leader_name(name: &str) -> bool {
    matches!(name, "Google Chrome for Testing" | "Google Chrome")
}

fn bundle_processes(data: &Path) -> Test<Vec<(i32, String)>> {
    let private = data.join("Google Chrome for Testing.app");
    let mut scoped = vec![];
    let app = if private.is_dir() {
        private
    } else {
        let prefix = data.join("run/hex-cdp-");
        let ids = Command::new("/usr/bin/pgrep")
            .arg("-f")
            .arg(prefix.to_str().ok_or("profile")?.replace('.', "[.]"))
            .output()?;
        assert!(matches!(ids.status.code(), Some(0 | 1)));
        scoped = std::str::from_utf8(&ids.stdout)?
            .lines()
            .map(str::parse::<i32>)
            .collect::<Result<Vec<_>, _>>()?;
        if scoped.is_empty() {
            return Ok(vec![]);
        }
        PathBuf::from("/Applications/Google Chrome.app")
    };
    let out = Command::new("/bin/ps")
        .args(["-axww", "-o", "pid=,comm="])
        .output()?;
    assert!(out.status.success());
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|s| {
            let (pid, path) = s.trim().split_once(' ')?;
            let path = Path::new(path.trim());
            let pid = pid.parse().ok()?;
            if !scoped.is_empty() && !scoped.contains(&pid) {
                return None;
            }
            Some((
                pid,
                path.strip_prefix(&app)
                    .ok()?
                    .file_name()?
                    .to_str()?
                    .to_owned(),
            ))
        })
        .collect())
}

#[test]
fn r2_cancel_opening() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = tempfile::tempdir()?;
    let d = installed(&h, &app)?;
    let data = h.path().canonicalize()?.join(".hexagon/v2");
    let run = data.join("run");
    let epoch = d.client()?.epoch()?;
    let id = session(&d, WorkspaceScope::Unbound)?;
    let empty = d.client()?.call(C::CloseBrowserSession {
        session_id: id.clone(),
    })?;
    writeln!(std::io::stderr(), "empty Close={empty:?}")?;
    assert_eq!(empty, Err(ErrorCode::BrowserUnavailable));
    // First launch includes verification. Closing an already registered
    // attempt must also interrupt the wait for that same verifier.
    let cold = session(&d, WorkspaceScope::Unbound)?;
    let mut cold_status = d.client()?;
    cold_status.sub(
        "cold",
        StreamTopic::BrowserStatus {
            session_id: cold.clone(),
        },
        None,
    )?;
    cold_status.event("cold", 1)?;
    let mut start = d.client()?;
    let cold_req = ClientFrame::Command {
        request_id: "cold".into(),
        command: C::OpenBrowserSession {
            session_id: cold.clone(),
            viewport: Some(VIEW),
        },
    };
    start.send(&cold_req)?;
    assert!(
        matches!(cold_status.event("cold",2)?,StreamPayload::BrowserStatus{event} if event.state==State::Opening)
    );
    let t = Instant::now();
    assert!(matches!(
        d.client()?
            .cmd(C::CloseBrowserSession { session_id: cold })?,
        A::BrowserSessionClosed {
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        }
    ));
    writeln!(std::io::stderr(), "cold cancel {:?}", t.elapsed())?;
    assert!(t.elapsed() < Duration::from_secs(3));
    assert!(
        matches!(start.read()?,ServerFrame::Error{error,..} if error.code==ErrorCode::UserCancelled)
    );
    gone(&[], &run)?;
    open(&d, &id, VIEW)?;
    let initial = capture(&d, &id)?;
    d.client()?.cmd(C::CloseBrowserSession {
        session_id: id.clone(),
    })?;
    let mut replay = d.client()?;
    replay.send(&cold_req)?;
    let old_response = replay.read::<ServerFrame>()?;
    if let ServerFrame::CommandAck {
        result: A::BrowserSessionOpened { session_id, .. },
        ..
    } = &old_response
    {
        replay.cmd(C::CloseBrowserSession {
            session_id: session_id.clone(),
        })?;
    }
    assert!(
        matches!(&old_response,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict),
        "{old_response:?}"
    );
    let mut status = d.client()?;
    status.sub(
        "opening",
        StreamTopic::BrowserStatus {
            session_id: id.clone(),
        },
        None,
    )?;
    assert!(
        matches!(status.event("opening",6)?,StreamPayload::BrowserStatus{event} if event.state==State::Closed)
    );
    let mut pending = d.client()?;
    let mut closer = d.client()?;
    closer.0.set_read_timeout(Some(Duration::from_secs(3)))?;
    let req = ClientFrame::Command {
        request_id: "opening".into(),
        command: C::OpenBrowserSession {
            session_id: id.clone(),
            viewport: Some(VIEW),
        },
    };
    pending.send(&req)?;
    assert!(
        matches!(status.event("opening",7)?,StreamPayload::BrowserStatus{event} if event.state==State::Opening)
    );
    let stopped = freeze(&d, &data)?;
    let leader = stopped.pids[0];
    let other = session(&d, WorkspaceScope::Unbound)?;
    // A fixed seed varies independent socket order while the same actual
    // child is stopped. No observer or other session owns this opening.
    use proptest::{
        strategy::{Strategy, ValueTree},
        test_runner::{Config, RngSeed, TestRunner},
    };
    let mut rng = TestRunner::new(Config {
        rng_seed: RngSeed::Fixed(0x0209_0013),
        ..Default::default()
    });
    let mut seen = [false; 4];
    for _ in 0..32 {
        let action = (0usize..4)
            .new_tree(&mut rng)
            .map_err(|e| e.to_string())?
            .current();
        seen[action] = true;
        let mut peer = d.client()?;
        match action {
            0 => assert_eq!(
                peer.call(C::CloseBrowserSession {
                    session_id: other.clone()
                })?,
                Err(ErrorCode::Unauthorized)
            ),
            1 => {
                peer.send(&req)?;
                assert!(
                    matches!(peer.read()?,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict)
                );
            }
            2 => assert!(matches!(
                peer.query(Q::GetBrowserFrameSummary {
                    session_id: id.clone()
                })?,
                R::BrowserFrameSummary {
                    state: State::Opening,
                    frame: None,
                    ..
                }
            )),
            _ => assert_eq!(peer.epoch()?, epoch),
        }
    }
    assert!(seen.into_iter().all(|v| v));
    let close = C::CloseBrowserSession {
        session_id: id.clone(),
    };
    let start = Instant::now();
    let cancel = ClientFrame::Command {
        request_id: "cancel-opening".into(),
        command: close.clone(),
    };
    closer.send(&cancel)?;
    let result = closer.read::<ServerFrame>();
    let elapsed = start.elapsed();
    let after = bundle_processes(&data)?;
    writeln!(
        std::io::stderr(),
        "Close during Opening pid={leader} {elapsed:?} {result:?} remaining={after:?}"
    )?;
    if !after.is_empty() {
        if after.iter().any(|p| p.0 == leader) {
            let _ = kill(Pid::from_raw(leader), Signal::SIGCONT);
        }
        let old = pending.read::<ServerFrame>();
        writeln!(std::io::stderr(), "late Open {old:?}")?;
        let _ = closer.call(close);
        d.stop()?;
        return Err("owned processes survived Close".into());
    }
    assert!(
        matches!(result?,ServerFrame::CommandAck{request_id,result:A::BrowserSessionClosed{session_id,state:State::Closed,cleanup:ProcessCleanupStatus::Confirmed}} if session_id==id && request_id.as_str()=="cancel-opening")
    );
    assert!(elapsed < Duration::from_secs(3));
    gone(&stopped.pids, &run)?;
    drop(stopped);
    let next = status.read::<ServerFrame>()?;
    let closed = if matches!(&next,ServerFrame::StreamEvent{payload:StreamPayload::BrowserStatus{event},..} if event.state==State::Closing)
    {
        status.read()?
    } else {
        next
    };
    assert!(
        matches!(closed,ServerFrame::StreamEvent{seq,payload:StreamPayload::BrowserStatus{event},..} if seq.get()==9 && event.state==State::Closed && event.cleanup==Some(ProcessCleanupStatus::Confirmed))
    );
    assert!(matches!(
        d.client()?.query(Q::GetBrowserFrameSummary {
            session_id: id.clone()
        })?,
        R::BrowserFrameSummary {
            state: State::Closed,
            frame: None,
            ..
        }
    ));
    assert_eq!(d.client()?.epoch()?, epoch);
    open(&d, &id, VIEW)?;
    assert!(
        matches!(pending.read()?,ServerFrame::Error{request_id:Some(key),error,..} if key.as_str()=="opening" && error.code==ErrorCode::UserCancelled && !error.retryable)
    );
    // A delayed duplicate Close belongs to the old request, even if
    // the owner has already reopened the very same session.
    let mut duplicate = d.client()?;
    duplicate.send(&cancel)?;
    let replay = duplicate.read::<ServerFrame>()?;
    assert!(
        matches!(&replay,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict && !error.retryable),
        "{replay:?}"
    );
    let frame = capture(&d, &id)?;
    assert_ne!(
        initial.frame_id.target_generation,
        frame.frame_id.target_generation
    );
    assert!(frame.frame_id.sequence > initial.frame_id.sequence);
    refused(
        &d,
        chunk(&id, initial.frame_id.sequence, 0, 1)?,
        ErrorCode::NotFound,
    )?;
    duplicate.send(&req)?;
    assert!(
        matches!(duplicate.read()?,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict)
    );
    assert!(
        matches!(d.client()?.query(chunk(&id,frame.frame_id.sequence,0,32768)?)?,R::BrowserFrameChunk{data_base64,..} if data_base64.starts_with("iVBOR"))
    );
    let live = bundle_processes(&data)?;
    writeln!(std::io::stderr(), "live {live:?}")?;
    assert!(!live.is_empty());
    assert!(matches!(
        closer.cmd(close)?,
        A::BrowserSessionClosed {
            state: State::Closed,
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        }
    ));
    assert!(bundle_processes(&data)?.is_empty());
    gone(&live.iter().map(|p| p.0).collect::<Vec<_>>(), &run)?;
    // Separate from the process inventory assertions: after Confirmed,
    // send one Open on an already authenticated socket with no other I/O.
    let mut old = d.client()?;
    let mut fresh = d.client()?;
    let opening = |key: &str| ClientFrame::Command {
        request_id: key.into(),
        command: C::OpenBrowserSession {
            session_id: id.clone(),
            viewport: Some(VIEW),
        },
    };
    old.send(&opening("pending"))?;
    let stopped = freeze(&d, &data)?;
    let next = opening("immediate");
    let start = Instant::now();
    assert!(matches!(
        closer.cmd(C::CloseBrowserSession {
            session_id: id.clone()
        })?,
        A::BrowserSessionClosed {
            state: State::Closed,
            cleanup: ProcessCleanupStatus::Confirmed,
            ..
        }
    ));
    fresh.send(&next)?;
    let sent = start.elapsed();
    assert!(
        matches!(fresh.read()?,ServerFrame::CommandAck{request_id,result:A::BrowserSessionOpened{session_id,state:State::Ready,viewport:VIEW}} if request_id.as_str()=="immediate" && session_id==id)
    );
    assert!(
        matches!(old.read()?,ServerFrame::Error{request_id:Some(key),error,..} if key.as_str()=="pending" && error.code==ErrorCode::UserCancelled)
    );
    let latest = capture(&d, &id)?;
    assert_ne!(
        latest.frame_id.target_generation,
        frame.frame_id.target_generation
    );
    assert!(
        matches!(fresh.query(chunk(&id,latest.frame_id.sequence,0,32768)?)?,R::BrowserFrameChunk{data_base64,..} if data_base64.starts_with("iVBOR"))
    );
    writeln!(
        std::io::stderr(),
        "Close to immediate Open sent={sent:?} new_seq={}",
        latest.frame_id.sequence.get()
    )?;
    assert_eq!(fresh.epoch()?, epoch);
    fresh.cmd(C::CloseBrowserSession {
        session_id: id.clone(),
    })?;
    gone(&stopped.pids, &run)?;
    drop(stopped);
    let w = pick(&d, &project(&h)?)?;
    let bound = session(&d, w.clone())?;
    let stopped = start_frozen(&d, &data, &bound)?;
    d.client()?.cmd(C::UnbindWorkspace {
        workspace_scope_id: w.scope_id().ok_or("scope")?.clone(),
    })?;
    gone(&stopped.pids, &run)?;
    assert!(bundle_processes(&data)?.is_empty());
    drop(stopped);
    refused(
        &d,
        Q::GetBrowserFrameSummary { session_id: bound },
        ErrorCode::Unauthorized,
    )?;
    let stopped = start_frozen(&d, &data, &id)?;
    d.stop()?;
    gone(&stopped.pids, &run)?;
    assert!(bundle_processes(&data)?.is_empty());
    Ok(())
}

fn start_frozen(d: &Daemon, data: &Path, id: &SessionId) -> Test<Stopped> {
    let mut client = d.client()?;
    client.send(&ClientFrame::Command {
        request_id: uuid::Uuid::now_v7().to_string().into(),
        command: C::OpenBrowserSession {
            session_id: id.clone(),
            viewport: Some(VIEW),
        },
    })?;
    let stopped = freeze(d, data)?;
    // A socket disappearing must not change who owns cleanup.
    drop(client);
    Ok(stopped)
}

struct Stopped {
    data: PathBuf,
    pids: Vec<i32>,
}
impl Drop for Stopped {
    fn drop(&mut self) {
        // Keep assertion failures from stranding a stopped private child.
        let leader = self.pids[0];
        if bundle_processes(&self.data).is_ok_and(|all| {
            all.iter()
                .any(|(pid, name)| *pid == leader && leader_name(name))
        }) {
            let _ = kill(Pid::from_raw(leader), Signal::SIGCONT);
        }
    }
}

fn freeze(d: &Daemon, data: &Path) -> Test<Stopped> {
    // Stop only this launch's own group leader. It cannot finish the CDP
    // handshake before Close, even on a fast warm launch.
    let start = Instant::now();
    // Signed Chrome launches one crash reporter, the private CfT fixture launches two.
    let reporters = if data.join("Google Chrome for Testing.app").is_dir() {
        2
    } else {
        1
    };
    let leader = loop {
        assert!(start.elapsed() < Duration::from_secs(10), "no owned Chrome");
        let owned = bundle_processes(data)?;
        if owned
            .iter()
            .filter(|(_, name)| name == "chrome_crashpad_handler")
            .count()
            < reporters
        {
            continue;
        }
        let group = children(d.0.id())?;
        if let Some((pid, _)) = owned.iter().find(|(p, name)| {
            leader_name(name)
                && group.contains(p)
                && nix::unistd::getpgid(Some(Pid::from_raw(*p))) == Ok(Pid::from_raw(*p))
        }) {
            break Pid::from_raw(*pid);
        }
    };
    kill(leader, Signal::SIGSTOP)?;

    let mut stopped = Stopped {
        data: data.to_owned(),
        pids: vec![leader.as_raw()],
    };
    stopped.pids.extend(
        bundle_processes(data)?
            .into_iter()
            .filter_map(|(p, _)| (p != leader.as_raw()).then_some(p)),
    );
    writeln!(
        std::io::stderr(),
        "stopped Chrome + crashpad {:?}",
        stopped.pids
    )?;
    Ok(stopped)
}

// This fixture serves only static documents. No injected script, ready
// callback, CaptureBrowserFrame or network retry can advance a navigation.
fn serve(listener: std::net::TcpListener, stop: UnixStream) -> std::io::Result<Vec<String>> {
    use nix::poll::{PollFd, PollFlags, poll};
    use std::os::fd::AsFd;
    let mut requests = vec![];
    loop {
        let mut fds = [
            PollFd::new(listener.as_fd(), PollFlags::POLLIN),
            PollFd::new(stop.as_fd(), PollFlags::POLLIN),
        ];
        poll(&mut fds, None::<u16>)?;
        if fds[1].any() == Some(true) {
            return Ok(requests);
        }
        let (mut io, _) = listener.accept()?;
        let Some(path) = request_path(&mut io, Instant::now() + Duration::from_millis(300)) else {
            continue;
        };
        const STRICT: &str = "default-src 'none'";
        const CSS: &str = concat!(
            "@media (width:1280px) and (height:750px) and ",
            "(resolution:2dppx){body{background-color:#a0b0c0}}"
        );
        let (mime, csp, body) = match path.as_str() {
            "/motion" | "/select" => {
                let motion = if path == "/motion" {
                    "animation:move 1s linear infinite"
                } else {
                    ""
                };
                let body = format!(
                    r#"<!doctype html><style nonce="damage">
                    body {{ background:#123456 }}
                    body:has(option:nth-child(2):checked) {{ background:#654321 }}
                    select {{ width:200px;height:96px;padding-top:28px }}
                    @keyframes move {{ to {{ transform:translateX(500px) }} }}
                    div {{ width:100px;height:100px;background:white;{motion} }}
                    </style><select size=3><option selected>First</option><option>Second</option><option>Third</option></select>
                    <div></div><p>{}</p>"#,
                    "review line ".repeat(200)
                );
                (
                    "text/html",
                    "default-src 'none'; style-src 'nonce-damage'",
                    body,
                )
            }
            "/scroll" => ("text/html","default-src 'none'; script-src 'nonce-draw'; style-src 'nonce-draw'",r#"<!doctype html>
<style nonce="draw">body{height:2000px}canvas{position:fixed;top:0;left:0}</style>
<canvas role="img" aria-label="untouched" width="400" height="100"></canvas>
<script nonce="draw">
const c=document.querySelector("canvas"), p=c.getContext("2d");
document.onpointerdown=()=>c.setAttribute("aria-label","dispatched");
function tick(t){
 scrollTo(0,t%1000<800?0:300);
 p.fillStyle="hsl("+(t%360)+" 100% 50%)";p.fillRect(0,0,400,100);requestAnimationFrame(tick)
}
requestAnimationFrame(tick);
</script>"#.to_owned()),
            "/sliders" => ("text/html","default-src 'none'; script-src 'nonce-draw'; style-src 'nonce-draw'",r#"<!doctype html>
<style nonce="draw">body{margin:0}input{display:block;width:416px;height:40px;margin:0;appearance:auto}
#custom{appearance:none}#custom::-webkit-slider-thumb{appearance:none;background:blue;width:16px;height:30px}</style>
<input type=range min=1000 max=1200 step=20 value=1000>
<input id=custom type=range min=1000 max=1200 step=20 value=1000>
<canvas role="img" width="400" height="100"></canvas>
<script nonce="draw">
const c=document.querySelector("canvas"), p=c.getContext("2d");
const histories=[];
for(const el of document.querySelectorAll("input")){
 const values=[el.value]; histories.push(values);
 el.onpointerdown=e=>el.setPointerCapture(e.pointerId);
 el.onchange=()=>{values.push(el.value);c.setAttribute("aria-label", histories.map(a=>a.join("-")).join("/"))};
}
function tick(t){p.fillStyle="hsl("+(t%360)+" 100% 50%)";p.fillRect(0,0,400,100);requestAnimationFrame(tick)}
requestAnimationFrame(tick);
</script>"#.to_owned()),
            "/drag" => ("text/html","default-src 'none'; script-src 'nonce-draw'",r#"<!doctype html><canvas role="img" aria-label="blank" width="400" height="400"></canvas>
<script nonce="draw">
const c=document.querySelector("canvas"), p=c.getContext("2d");
let down=false;
c.onmousedown=e=>{down=e.buttons===1;p.beginPath();p.moveTo(e.offsetX,e.offsetY)};
c.onmousemove=e=>{if(down&&e.buttons===1){p.lineWidth=5;p.lineTo(e.offsetX,e.offsetY);p.stroke()}};
c.onmouseup=e=>{
 down=false;
 const ink=(x,y)=>p.getImageData(x,y,1,1).data[3]>0;
 if(e.buttons===0 && ink(100,32) && ink(192,100) && !ink(100,100)) c.setAttribute("aria-label","drawn");
};
</script>"#.to_owned()),
            "/size.css" => ("text/css", STRICT, CSS.to_owned()),
            "/review" | "/demo-app" | "/viewport" | "/capture-fault" => {
                let (csp, style, color) = match path.as_str() {
                    "/review" | "/capture-fault" => (STRICT, "", "#123456"),
                    "/demo-app" => (STRICT, "", "#654321"),
                    _ => (
                        "default-src 'none'; style-src 'self'",
                        "<link rel=stylesheet href=/size.css>",
                        "#ffffff",
                    ),
                };
                let mut body = format!(
                    "<!doctype html><title>{path}</title>{style}<body bgcolor={color}><h1>{path}</h1>"
                );
                for i in 0..80 {
                    body.push_str(&format!("{path} review line {i} "));
                }
                ("text/html", csp, body)
            }
            _ => {
                write!(
                    io,
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )?;
                continue;
            }
        };
        writeln!(std::io::stderr(), "GET {path} {csp}")?;
        requests.push(path);
        write!(
            io,
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Security-Policy: {csp}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )?;
    }
}

#[test]
fn r2_navigation() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = tempfile::tempdir()?;
    desktop(h.path())?.stop()?;
    // Fault just the fourth automatic capture's high-water write on
    // this disposable HOME. Neither navigation nor its receipt is faulted.
    rusqlite::Connection::open(h.path().join(".hexagon/v2/db/main.sqlite"))?.execute_batch(
        "CREATE TRIGGER deny_fourth_frame BEFORE UPDATE ON wire_records
        WHEN old.kind='BrowserFrameCounter' AND CAST(old.body AS INTEGER)=4
        BEGIN SELECT RAISE(ABORT,'fixture'); END",
    )?;
    let d = installed(&h, &app)?;
    let id = session(&d, WorkspaceScope::Unbound)?;
    let summary = Q::GetBrowserFrameSummary {
        session_id: id.clone(),
    };
    let diagnostics = Q::GetBrowserDiagnostics {
        session_id: id.clone(),
        limit: Some(128),
    };
    let mut watch = d.client()?;
    watch.sub(
        "frames",
        StreamTopic::BrowserStatus {
            session_id: id.clone(),
        },
        None,
    )?;
    watch.event("frames", 1)?;
    let start = Instant::now();
    open(&d, &id, VIEW)
        .map_err(|e| format!("navigation fixture Open after {:?}: {e}", start.elapsed()))?;
    writeln!(
        std::io::stderr(),
        "navigation fixture Ready {:?}",
        start.elapsed()
    )?;
    assert!(matches!(
        d.client()?.query(summary.clone())?,
        R::BrowserFrameSummary {
            state: State::Ready,
            frame: None,
            ..
        }
    ));
    d.client()?.query(diagnostics.clone())?;
    let start = Instant::now();
    let mut old = capture(&d, &id)
        .map_err(|e| format!("initial capture after {:?}: {e}", start.elapsed()))?;
    writeln!(
        std::io::stderr(),
        "navigation fixture initial frame {:?}",
        start.elapsed()
    )?;
    loop {
        let ServerFrame::StreamEvent {
            payload: StreamPayload::BrowserStatus { event },
            ..
        } = watch.read()?
        else {
            return Err("initial event".into());
        };
        if event.latest_frame.is_some() {
            assert_eq!(event.latest_frame.as_ref(), Some(&old));
            break;
        }
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (done, stop) = UnixStream::pair()?;
    let server = std::thread::spawn(move || serve(listener, stop));
    let check = (|| -> Test {
        for (i, (path, rgb)) in [
            ("/review", [0x12, 0x34, 0x56]),
            ("/demo-app", [0x65, 0x43, 0x21]),
            ("/viewport", [0xa0, 0xb0, 0xc0]),
        ]
        .into_iter()
        .enumerate()
        {
            let mut c = d.client()?;
            c.0.set_read_timeout(Some(Duration::from_secs(10)))?;
            let request_id = RequestId::from(uuid::Uuid::now_v7().to_string());
            let request = ClientFrame::Command {
                request_id: request_id.clone(),
                command: C::NavigateBrowser {
                    session_id: id.clone(),
                    action: BrowserNavigationAction::Navigate {
                        url: format!("http://{addr}{path}"),
                    },
                },
            };
            let start = Instant::now();
            c.send(&request)?;
            let ack: ServerFrame = c.read()?;
            writeln!(std::io::stderr(), "{path} {:?} {ack:?}", start.elapsed())?;
            assert!(
                matches!(ack,ServerFrame::CommandAck{request_id:r,result:A::BrowserNavigated{session_id,viewport:VIEW,outcome_unknown:false}} if r==request_id && session_id==id)
            );
            let event = watch.event("frames", 5 + i as u64)?;
            let mut image = d.client()?;
            let mut meta = d.client()?;
            let mut diag = d.client()?;
            meta.send(&ClientFrame::Query {
                request_id: "meta".into(),
                query: summary.clone(),
            })?;
            diag.send(&ClientFrame::Query {
                request_id: "diag".into(),
                query: diagnostics.clone(),
            })?;
            if let StreamPayload::BrowserStatus { event } = &event
                && let Some(frame) = &event.latest_frame
            {
                image.send(&ClientFrame::Query {
                    request_id: "status-chunk".into(),
                    query: chunk(&id, frame.frame_id.sequence, 0, 32768)?,
                })?;
            }
            let snapshot = meta.read::<ServerFrame>()?;
            assert!(
                matches!(diag.read()?,ServerFrame::QueryResult{result:R::BrowserDiagnostics{diagnostics},..} if diagnostics.network.iter().any(|e|e.status==Some(200)))
            );
            let ServerFrame::QueryResult {
                result:
                    R::BrowserFrameSummary {
                        session_id,
                        state: State::Ready,
                        frame: Some(frame),
                    },
                ..
            } = snapshot
            else {
                return Err(format!("first query {snapshot:?} status {event:?}").into());
            };
            assert!(
                matches!(image.read()?,ServerFrame::QueryResult{result:R::BrowserFrameChunk{sequence,data_base64,..},..} if sequence==frame.frame_id.sequence && data_base64.starts_with("iVBOR"))
            );
            assert_eq!(session_id, id);
            assert_eq!(frame.viewport, VIEW);
            assert_eq!(frame.frame_id.session_id, id);
            // The first human loopback navigation must replace the public renderer.
            if i == 0 {
                assert!(frame.frame_id.target_generation > old.frame_id.target_generation);
            } else {
                assert_eq!(
                    frame.frame_id.target_generation,
                    old.frame_id.target_generation
                );
            }
            assert!(frame.frame_id.document_epoch > old.frame_id.document_epoch);
            assert_eq!(
                frame.frame_id.sequence.get(),
                old.frame_id.sequence.get() + 1
            );
            writeln!(
                std::io::stderr(),
                "{path} seq={} epoch={} rgb={rgb:?}",
                frame.frame_id.sequence.get(),
                frame.frame_id.document_epoch.get()
            )?;
            assert!(
                matches!(event,StreamPayload::BrowserStatus{event} if event.session_id==id && event.state==State::Ready && event.latest_frame.as_ref()==Some(&frame) && event.reason.is_none())
            );
            refused(
                &d,
                chunk(&id, old.frame_id.sequence, 0, 1)?,
                ErrorCode::NotFound,
            )?;
            check_pixels(&d, &frame, Some(rgb))?;
            let mut duplicate = d.client()?;
            duplicate.send(&request)?;
            assert!(
                matches!(duplicate.read()?,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict && !error.retryable)
            );
            old = frame;
        }
        let fault = ClientFrame::Command {
            request_id: "capture-fault".into(),
            command: C::NavigateBrowser {
                session_id: id.clone(),
                action: BrowserNavigationAction::Navigate {
                    url: format!("http://{addr}/capture-fault"),
                },
            },
        };
        let mut c = d.client()?;
        c.send(&fault)?;
        let reply = c.read::<ServerFrame>()?;
        writeln!(std::io::stderr(), "capture fault {reply:?}")?;
        assert!(matches!(
            reply,
            ServerFrame::CommandAck {
                result: A::BrowserNavigated {
                    outcome_unknown: false,
                    ..
                },
                ..
            }
        ));
        assert!(
            matches!(watch.event("frames",8)?,StreamPayload::BrowserStatus{event} if event.state==State::Ready && event.latest_frame.is_none() && event.reason.as_deref()==Some("capture_failed"))
        );
        assert!(matches!(
            d.client()?.query(summary)?,
            R::BrowserFrameSummary {
                state: State::Ready,
                frame: None,
                ..
            }
        ));
        refused(
            &d,
            chunk(&id, old.frame_id.sequence, 0, 1)?,
            ErrorCode::NotFound,
        )?;
        let mut duplicate = d.client()?;
        duplicate.send(&fault)?;
        assert!(
            matches!(duplicate.read()?,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict && !error.retryable)
        );
        Ok(())
    })();
    drop(done);
    // Preserve the first failing RPC even if it already drained the engine.
    let requests = server.join();
    let close = d
        .client()
        .and_then(|mut c| c.cmd(C::CloseBrowserSession { session_id: id }));
    let stop = d.stop();
    check?;
    let requests = requests.map_err(|_| "http")??;
    close?;
    stop?;
    assert_eq!(
        requests,
        [
            "/review",
            "/demo-app",
            "/viewport",
            "/size.css",
            "/capture-fault"
        ]
    );
    Ok(())
}

#[test]
fn r2_default_viewport_freezes_without_replacing_the_picked_png() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = tempfile::tempdir()?;
    let d = installed(&h, &app)?;
    let id = session(&d, WorkspaceScope::Unbound)?;
    let live = BrowserViewport::default();
    open(&d, &id, live)?;
    page(&d, &id)?;
    let summary = Q::GetBrowserFrameSummary {
        session_id: id.clone(),
    };
    let R::BrowserFrameSummary {
        frame: Some(first), ..
    } = d.client()?.query(summary.clone())?
    else {
        return Err("missing settled PNG".into());
    };
    assert_eq!(
        first.viewport,
        BrowserViewport {
            dpr_milli: 2000,
            ..live
        }
    );
    let point = ImagePoint {
        x: 160.,
        y: 18.,
        width: 800.,
        height: 600.,
    };
    d.client()?.cmd(C::PickBrowserElement {
        session_id: id.clone(),
        frame_id: first.frame_id.clone(),
        point,
    })?;
    let A::BrowserElementAnnotated { draft } = d.client()?.cmd(C::AnnotateBrowserElement {
        session_id: id.clone(),
        frame_id: first.frame_id.clone(),
        point,
        user_note: String::new(),
    })?
    else {
        return Err("missing annotation".into());
    };
    assert_eq!(draft.annotation.viewport_dpr, 2.);
    assert_eq!((draft.page_x, draft.page_y), (160, 18));
    assert_eq!(draft.tag, "button");
    assert!(
        matches!(d.client()?.query(summary)?, R::BrowserFrameSummary { frame: Some(f), .. } if f == first)
    );
    let next = capture(&d, &id)?;
    assert_eq!(next.frame_id.document_epoch, first.frame_id.document_epoch);
    assert!(next.frame_id.sequence > first.frame_id.sequence);
    assert_eq!(next.viewport, first.viewport);
    check_pixels(&d, &next, None)?;
    d.stop()
}

#[test]
fn r2_damage_select_and_stale_input_recovery() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = tempfile::tempdir()?;
    let d = installed(&h, &app)?;
    let id = session(&d, WorkspaceScope::Unbound)?;
    open(&d, &id, VIEW)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (done, stop) = UnixStream::pair()?;
    let server = std::thread::spawn(move || serve(listener, stop));
    let check = (|| -> Test {
        let navigate = |path: &str| -> Test {
            d.client()?.cmd(C::NavigateBrowser {
                session_id: id.clone(),
                action: BrowserNavigationAction::Navigate {
                    url: format!("http://{addr}/{path}"),
                },
            })?;
            Ok(())
        };
        let mut watch = d.client()?;
        watch.0.set_read_timeout(Some(Duration::from_secs(4)))?;
        watch.sub(
            "damage",
            StreamTopic::BrowserStatus {
                session_id: id.clone(),
            },
            None,
        )?;
        navigate("motion")?;
        let mut jpeg = vec![];
        let mut image = d.client()?;
        let mut delivered = Vec::new();
        let mut queued = None;
        for _ in 0..96 {
            let read = match queued.take() {
                Some(frame) => frame,
                None => watch.read()?,
            };
            let ServerFrame::StreamEvent {
                payload: StreamPayload::BrowserStatus { event },
                ..
            } = read
            else {
                return Err("browser status".into());
            };
            let Some(frame) = event.latest_frame else {
                continue;
            };
            let begin = Instant::now();
            let seq = frame.frame_id.sequence;
            let mut offset = 0;
            loop {
                let R::BrowserFrameChunk {
                    mime_type,
                    data_base64,
                    total_bytes,
                    next_offset,
                    done,
                    ..
                } = image
                    .query(chunk(&id, seq, offset, MAX_BROWSER_FRAME_CHUNK_BYTES)?)
                    .map_err(|e| {
                        format!(
                            "frame {} offset {offset}, delivered {}: {e}",
                            seq.get(),
                            jpeg.len()
                        )
                    })?
                else {
                    return Err("missing chunk".into());
                };
                if jpeg.len() == 4 {
                    if offset == 0 {
                        // Hold a real transfer across one publication, then finish from previous.
                        assert!(!done);
                        let next = watch.read::<ServerFrame>()?;
                        assert!(matches!(&next, ServerFrame::StreamEvent {
                            payload: StreamPayload::BrowserStatus { event }, ..
                        } if event.latest_frame.as_ref().is_some_and(|f| f.frame_id.sequence.get() == seq.get() + 1)));
                        queued = Some(next);
                    }
                    writeln!(
                        std::io::stderr(),
                        "V44 seq={} {mime_type} offset={offset} elapsed={:?}",
                        seq.get(),
                        begin.elapsed()
                    )?;
                }
                if mime_type == "image/png" && offset == 0 {
                    break;
                }
                assert_eq!(mime_type, "image/jpeg");
                assert!(total_bytes.get() <= 512 * 1024);
                assert_eq!(total_bytes, frame.png_byte_len);
                assert!(!data_base64.is_empty());
                if offset == 0 {
                    assert!(data_base64.starts_with("/9j/"));
                }
                if done {
                    assert!(next_offset.is_none());
                    jpeg.push(seq);
                    delivered.push(Instant::now());
                    break;
                }
                offset = next_offset.ok_or("truncated frame")?.get();
            }
            if delivered.len() == 3 {
                assert!(
                    matches!(image.query(chunk(&id, jpeg[1], 0, 3)?).map_err(|e| format!("previous: {e}"))?,
                    R::BrowserFrameChunk { mime_type, .. } if mime_type == "image/jpeg")
                );
            }
            // Since v4.6 the transfer window is latest plus seven previous frames.
            if delivered.len() == 8 {
                assert_eq!(jpeg[7].get() - jpeg[0].get(), 7);
                assert!(matches!(image.query(chunk(&id,jpeg[0],0,3)?)?,
                    R::BrowserFrameChunk{mime_type,..} if mime_type=="image/jpeg"));
            }
            if delivered.len() == 9 {
                refused(&d, chunk(&id, jpeg[0], 0, 3)?, ErrorCode::NotFound)?;
            }
            if delivered
                .first()
                .is_some_and(|start| start.elapsed() >= Duration::from_secs(4))
            {
                break;
            }
        }
        assert!(jpeg.len() >= 9 && jpeg.windows(2).all(|s| s[1] > s[0]));
        refused(&d, chunk(&id, jpeg[4], 32768, 1)?, ErrorCode::NotFound)?;
        let elapsed = delivered[delivered.len() - 1]
            .duration_since(delivered[0])
            .as_secs_f64();
        writeln!(
            std::io::stderr(),
            "V44 full JPEG frames={} seconds={elapsed:.3} FPS={:.2}",
            jpeg.len(),
            (jpeg.len() - 1) as f64 / elapsed
        )?;
        assert!((10.0..=15.0).contains(&((jpeg.len() - 1) as f64 / elapsed)));
        let frozen = capture(&d, &id)?;
        assert!(frozen.frame_id.sequence > *jpeg.last().ok_or("JPEG")?);
        let summary = || -> Test<BrowserFrameSummary> {
            match d.client()?.query(Q::GetBrowserFrameSummary {
                session_id: id.clone(),
            })? {
                R::BrowserFrameSummary {
                    frame: Some(frame), ..
                } => Ok(frame),
                _ => Err("no frame".into()),
            }
        };
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(summary()?, frozen);
        check_pixels(&d, &frozen, Some([0x12, 0x34, 0x56]))?;
        let point = ImagePoint {
            x: 25.,
            y: 25.,
            width: 1280.,
            height: 750.,
        };
        let A::BrowserElementAnnotated { draft } = d.client()?.cmd(C::AnnotateBrowserElement {
            session_id: id.clone(),
            frame_id: frozen.frame_id.clone(),
            point,
            user_note: "inspect selection".into(),
        })?
        else {
            return Err("annotation".into());
        };
        assert_eq!(draft.tag, "select");
        assert_eq!(draft.annotation.viewport_dpr, 2.);
        assert_eq!(draft.annotation.trust, ContentTrust::UntrustedWebContent);
        assert!(draft.requires_human_confirmation);
        assert_eq!(summary()?, frozen);
        navigate("select")?;
        std::thread::sleep(Duration::from_secs(2));
        let idle = summary()?;
        let data = h.path().canonicalize()?.join(".hexagon/v2");
        let mut pids = bundle_processes(&data)?
            .into_iter()
            .map(|(pid, _)| pid.to_string())
            .collect::<Vec<_>>();
        assert!(!pids.is_empty());
        pids.insert(0, d.0.id().to_string());
        let start = Instant::now();
        for sample in 0..=5 {
            if sample != 0 {
                std::thread::sleep(Duration::from_secs(2));
            }
            let out = Command::new("/bin/ps")
                .args(["-p", &pids.join(","), "-o", "pid=,time="])
                .output()?;
            assert!(out.status.success());
            assert_eq!(
                std::str::from_utf8(&out.stdout)?.lines().count(),
                pids.len()
            );
            writeln!(
                std::io::stderr(),
                "V44 idle sample={sample} t={:.3} daemon={}\n{}",
                start.elapsed().as_secs_f64(),
                d.0.id(),
                String::from_utf8(out.stdout)?
            )?;
        }
        assert_eq!(summary()?, idle);
        let clicked = capture(&d, &id)?;
        let input = |action| C::DispatchBrowserInput {
            session_id: id.clone(),
            action,
        };
        d.client()?.cmd(input(BrowserInputAction::Click {
            frame_id: clicked.frame_id.clone(),
            point,
        }))?;
        let before = capture(&d, &id)?;
        let stale = input(BrowserInputAction::KeyPress {
            frame_id: clicked.frame_id,
            key: BrowserNavKey::ArrowDown,
        });
        assert_eq!(d.client()?.call(stale)?, Err(ErrorCode::Conflict));
        let recovered = summary()?;
        assert!(recovered.frame_id.sequence > before.frame_id.sequence);
        check_pixels(&d, &capture(&d, &id)?, Some([0x12, 0x34, 0x56]))?;
        for key in [BrowserNavKey::ArrowDown, BrowserNavKey::Enter] {
            let frame_id = capture(&d, &id)?.frame_id;
            assert!(matches!(
                d.client()?
                    .cmd(input(BrowserInputAction::KeyPress { frame_id, key }))?,
                A::BrowserInputDispatched {
                    dispatched: true,
                    outcome_unknown: false,
                    ..
                }
            ));
        }
        check_pixels(&d, &capture(&d, &id)?, Some([0x65, 0x43, 0x21]))?;
        Ok(())
    })();
    drop(done);
    let served = server.join();
    let close = d
        .client()
        .and_then(|mut c| c.cmd(C::CloseBrowserSession { session_id: id }));
    let stop = d.stop();
    check?;
    assert_eq!(served.map_err(|_| "http")??, ["/motion", "/select"]);
    close?;
    stop
}

#[test]
fn inv_v410_sec3_signed_canvas_refresh() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = tempfile::tempdir()?;
    let d = installed(&h, &app)?;
    let id = session(&d, WorkspaceScope::Unbound)?;
    open(&d, &id, VIEW)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (done, stop) = UnixStream::pair()?;
    let server = std::thread::spawn(move || serve(listener, stop));
    let check = (|| -> Test {
        d.client()?.cmd(C::NavigateBrowser {
            session_id: id.clone(),
            action: BrowserNavigationAction::Navigate {
                url: format!("http://{addr}/drag"),
            },
        })?;
        let before = capture(&d, &id)?.frame_id;
        let point = |x, y| ImagePoint {
            x,
            y,
            width: 1280.,
            height: 750.,
        };
        let label = |frame_id| -> Test<String> {
            let A::BrowserElementAnnotated { draft } =
                d.client()?.cmd(C::AnnotateBrowserElement {
                    session_id: id.clone(),
                    frame_id,
                    point: point(40., 40.),
                    user_note: "canvas".into(),
                })?
            else {
                return Err("annotation".into());
            };
            assert_eq!(draft.tag, "canvas");
            assert!(draft.requires_human_confirmation);
            draft.name.ok_or_else(|| "name".into())
        };
        assert_eq!(label(before.clone())?, "blank");
        let action = BrowserInputAction::Drag {
            frame_id: before.clone(),
            points: vec![point(40., 40.), point(200., 40.), point(200., 200.)],
        };
        assert!(matches!(
            d.client()?.cmd(C::DispatchBrowserInput {
                session_id: id.clone(),
                action
            })?,
            A::BrowserInputDispatched {
                dispatched: true,
                outcome_unknown: false,
                ..
            }
        ));
        let R::BrowserFrameSummary {
            frame: Some(after), ..
        } = d.client()?.query(Q::GetBrowserFrameSummary {
            session_id: id.clone(),
        })?
        else {
            return Err("refresh".into());
        };
        assert!(after.frame_id.sequence > before.sequence);
        assert_eq!(label(after.frame_id)?, "drawn");
        Ok(())
    })();
    drop(done);
    let served = server.join();
    d.client()?.cmd(C::CloseBrowserSession { session_id: id })?;
    d.stop()?;
    check?;
    assert_eq!(served.map_err(|_| "http")??, ["/drag"]);
    Ok(())
}

#[test]
fn inv_v418_sec4_01_to_03_live_sliders() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = tempfile::tempdir()?;
    let d = installed(&h, &app)?;
    let id = session(&d, WorkspaceScope::Unbound)?;
    open(&d, &id, VIEW)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (done, stop) = UnixStream::pair()?;
    let server = std::thread::spawn(move || serve(listener, stop));
    let check = (|| -> Test {
        d.client()?.cmd(C::NavigateBrowser {
            session_id: id.clone(),
            action: BrowserNavigationAction::Navigate {
                url: format!("http://{addr}/sliders"),
            },
        })?;
        d.client()?.cmd(C::SetDebugLogging { enabled: true })?;
        let mut client = d.client()?;
        let latest = |client: &mut Peer| -> Test<FrameId> {
            let R::BrowserFrameSummary { frame: Some(f), .. } =
                client.query(Q::GetBrowserFrameSummary {
                    session_id: id.clone(),
                })?
            else {
                return Err("frame".into());
            };
            Ok(f.frame_id)
        };
        let point = |x, y| ImagePoint {
            x,
            y,
            width: 1280.,
            height: 750.,
        };
        let mut next = || -> Test<FrameId> {
            let until = Instant::now() + Duration::from_secs(4);
            let mut previous = None;
            while Instant::now() < until {
                let frame = latest(&mut client)?;
                if previous.as_ref().is_some_and(|p| p != &frame) {
                    return previous.ok_or_else(|| "missing previous".into());
                }
                if matches!(client.query(chunk(&id,frame.sequence,0,1)?)?,R::BrowserFrameChunk{mime_type,..} if mime_type=="image/jpeg")
                {
                    previous = Some(frame);
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err("no live JPEG pair".into())
        };
        for y in [20., 60.] {
            for (x, to) in [(8., 208.), (208., 368.)] {
                let frame_id = next()?;
                let action = BrowserInputAction::Drag {
                    frame_id,
                    points: vec![point(x, y), point(to, y)],
                };
                assert!(matches!(
                    d.client()?.cmd(C::DispatchBrowserInput {
                        session_id: id.clone(),
                        action
                    })?,
                    A::BrowserInputDispatched {
                        dispatched: true,
                        outcome_unknown: false,
                        ..
                    }
                ));
            }
        }
        let stale = next()?;
        let click = BrowserInputAction::Click {
            frame_id: stale,
            point: point(600., 60.),
        };
        d.client()?.cmd(C::DispatchBrowserInput {
            session_id: id.clone(),
            action: click,
        })?;
        let previous = next()?;
        assert_eq!(
            d.client()?.call(C::AnnotateBrowserElement {
                session_id: id.clone(),
                frame_id: previous,
                point: point(40., 120.),
                user_note: "stale".into(),
            })?,
            Err(ErrorCode::Conflict)
        );
        let old = next()?;
        let frame_id = capture(&d, &id)?.frame_id;
        let A::BrowserElementAnnotated { draft } = d.client()?.cmd(C::AnnotateBrowserElement {
            session_id: id.clone(),
            frame_id,
            point: point(40., 120.),
            user_note: "sliders".into(),
        })?
        else {
            return Err("label".into());
        };
        writeln!(std::io::stderr(), "V418 headless sliders {:?}", draft.name)?;
        assert_eq!(draft.name.as_deref(), Some("1000-1100-1180/1000-1100-1180"));
        let action = BrowserInputAction::InsertText {
            frame_id: old,
            text: "private-password-v418".into(),
        };
        assert_eq!(
            d.client()?.call(C::DispatchBrowserInput {
                session_id: id.clone(),
                action
            })?,
            Err(ErrorCode::Conflict)
        );
        let A::DebugBundleExported { archive_path, .. } =
            d.client()?.cmd(C::ExportDebugBundle {
                workspace_scope_id: None,
            })?
        else {
            return Err("export".into());
        };
        let events = std::fs::read_to_string(archive_path)?;
        assert!(events.contains("insert_text") && !events.contains("private-password-v418"));
        assert_eq!(events.matches("resolved_live").count(), 5);
        Ok(())
    })();
    drop(done);
    let served = server.join();
    d.client()?.cmd(C::CloseBrowserSession { session_id: id })?;
    d.stop()?;
    check?;
    assert_eq!(served.map_err(|_| "http")??, ["/sliders"]);
    Ok(())
}

#[test]
fn fix15_live_scroll_history() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = tempfile::tempdir()?;
    let d = installed(&h, &app)?;
    let id = session(&d, WorkspaceScope::Unbound)?;
    open(&d, &id, VIEW)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let (done, stop) = UnixStream::pair()?;
    let server = std::thread::spawn(move || serve(listener, stop));
    let check = (|| -> Test {
        d.client()?.cmd(C::NavigateBrowser {
            session_id: id.clone(),
            action: BrowserNavigationAction::Navigate {
                url: format!("http://{addr}/scroll"),
            },
        })?;

        let mut client = d.client()?;
        let point = ImagePoint {
            x: 40.,
            y: 40.,
            width: 1280.,
            height: 750.,
        };
        for request_b in [false, true] {
            // Annotation freezes the previous trial. Start a fresh live history.
            client.cmd(C::SetBrowserScreencast {
                session_id: id.clone(),
                active: true,
            })?;
            let until = Instant::now() + Duration::from_secs(5);
            let (mut a, mut b) = (None, None);
            let old = loop {
                assert!(Instant::now() < until, "no A-B-A JPEG sequence");
                std::thread::sleep(Duration::from_millis(15));
                let R::BrowserFrameSummary { frame: Some(f), .. } =
                    client.query(Q::GetBrowserFrameSummary {
                        session_id: id.clone(),
                    })?
                else {
                    continue;
                };
                let key = f.frame_id;
                if !matches!(client.query(chunk(&id,key.sequence,0,1)?)?, R::BrowserFrameChunk{mime_type,..} if mime_type=="image/jpeg")
                {
                    continue;
                }
                match f.viewport_box.y {
                    300. if a.is_some() => b = Some(key),
                    0. if b.is_some() => {
                        let a: FrameId = a.ok_or("missing A")?;
                        let b: FrameId = b.ok_or("missing B")?;
                        writeln!(
                            std::io::stderr(),
                            "JPEG 0/300/0 sequence {} {} {} request_b={request_b}",
                            a.sequence.get(),
                            b.sequence.get(),
                            key.sequence.get()
                        )?;
                        assert_eq!(a.document_epoch, key.document_epoch);
                        assert!(
                            a.sequence < b.sequence
                                && b.sequence < key.sequence
                                && key.sequence.get() - a.sequence.get() <= 7
                        );
                        break if request_b { b } else { a };
                    }
                    0. => a = Some(key),
                    _ => {}
                }
            };
            assert_eq!(
                client.call(C::DispatchBrowserInput {
                    session_id: id.clone(),
                    action: BrowserInputAction::Click {
                        frame_id: old,
                        point
                    }
                })?,
                Err(ErrorCode::Conflict)
            );
            let frame_id = capture(&d, &id)?.frame_id;
            let A::BrowserElementAnnotated { draft } = client.cmd(C::AnnotateBrowserElement {
                session_id: id.clone(),
                frame_id,
                point,
                user_note: "scroll".into(),
            })?
            else {
                return Err("label".into());
            };
            assert_eq!(draft.name.as_deref(), Some("untouched"));
        }
        Ok(())
    })();
    drop(done);
    let served = server.join();
    d.client()?.cmd(C::CloseBrowserSession { session_id: id })?;
    d.stop()?;
    check?;
    assert_eq!(served.map_err(|_| "http")??, ["/scroll"]);
    Ok(())
}
