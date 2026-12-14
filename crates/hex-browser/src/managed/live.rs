//! Explicit opt-in only. No remote fixture, UI automation or page scripts.
use super::*;
use crate::{ConsoleSource, ImagePoint, Viewport};
use hex_core::{ContentTrust, DeterministicIdGen};
use serde_json::json;
use std::{
    error::Error as StdError,
    fs::OpenOptions,
    io::Cursor,
    net::TcpListener,
    sync::atomic::{AtomicBool, Ordering},
};

type Test<T = ()> = std::result::Result<T, Box<dyn StdError>>;

fn id() -> SessionId {
    SessionId::generate(&mut DeterministicIdGen::new(1700000000000, 1))
}

struct Fixture {
    url: String,
    stop: Arc<AtomicBool>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
fn fixture() -> Test<Fixture> {
    let server = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/fixture", server.local_addr()?);
    server.set_nonblocking(true)?;
    let stop = Arc::new(AtomicBool::new(false));
    let signal = stop.clone();
    thread::spawn(move || {
        let body = format!(
            "<!doctype html><title>Fixture</title><button aria-label='Mark'>Mark</button><img src='/blocked.png'><input type=text autocomplete=off>{}<button>End</button>",
            "<p>Content</p>".repeat(60)
        );
        while !signal.load(Ordering::Acquire) {
            let Ok((mut stream, _)) = server.accept() else {
                thread::sleep(Duration::from_millis(1));
                continue;
            };
            if stream.set_nonblocking(false).is_err() {
                continue;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
            let mut header = [0u8; 8192];
            let mut read = 0;
            while read < header.len() && !header[..read].ends_with(b"\r\n\r\n") {
                match stream.read(&mut header[read..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => read += n,
                }
            }
            if header[..read].ends_with(b"\r\n\r\n") {
                let redirect = if header.starts_with(b"GET /fixture/start ") {
                    Some(("302 Found", "/fixture/middle"))
                } else if header.starts_with(b"GET /fixture/middle ") {
                    Some(("307 Temporary Redirect", "/fixture"))
                } else {
                    None
                };
                if let Some((status, next)) = redirect {
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status}\r\nLocation: {next}\r\nContent-Type: text/html\r\nContent-Security-Policy: default-src 'none'; script-src 'none'\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    );
                    continue;
                }
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: default-src 'none'; script-src 'none'\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
            }
        }
    });
    Ok(Fixture { url, stop })
}

fn setup() -> Test<(BrowserDriver, TempDir, PathBuf, u128)> {
    if std::env::var("HEX_BROWSER_LIVE")? != "1" {
        return Err("opt in required".into());
    }
    let root = PathBuf::from(std::env::var("HEX_BROWSER_LAB")?);
    let profiles = tempfile::tempdir_in(&root)?;
    let start = Instant::now();
    let driver = BrowserDriver::verify(
        &root.join("chrome-mac-arm64/Google Chrome for Testing.app"),
        profiles.path(),
    )?;
    Ok((
        driver,
        profiles,
        root.join("metrics.jsonl"),
        start.elapsed().as_millis(),
    ))
}

fn record(path: &Path, row: Value) -> Test {
    writeln!(
        OpenOptions::new().create(true).append(true).open(path)?,
        "{row}"
    )?;
    Ok(())
}

// Only numerical IDs are inspected. Never collect another process's arguments.
fn process_table() -> Test<Vec<[i32; 3]>> {
    let out = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid=,pgid="])
        .output()?;
    assert!(out.status.success());
    Ok(std::str::from_utf8(&out.stdout)?
        .lines()
        .filter_map(|s| {
            let mut values = s.split_whitespace().map(str::parse::<i32>);
            Some([
                values.next()?.ok()?,
                values.next()?.ok()?,
                values.next()?.ok()?,
            ])
        })
        .collect())
}

fn members(group: i32) -> Test<Vec<i32>> {
    let table = process_table()?;
    let pids: Vec<i32> = table
        .iter()
        .filter(|row| row[2] == group)
        .map(|row| row[0])
        .collect();
    assert!(
        table
            .iter()
            .all(|row| !pids.contains(&row[1]) || row[2] == group)
    );
    Ok(pids)
}

fn own_group() -> Test<i32> {
    let groups: Vec<_> = process_table()?
        .into_iter()
        .filter(|[pid, parent, group]| *parent == std::process::id() as i32 && pid == group)
        .collect();
    assert_eq!(groups.len(), 1);
    Ok(groups[0][0])
}

fn tcp(pids: &[i32]) -> Test {
    let ids = pids
        .iter()
        .map(i32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let scan = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", &ids, "-iTCP", "-sTCP:LISTEN"])
        .output()?;
    assert!(scan.status.code() == Some(1) && scan.stdout.is_empty() && scan.stderr.is_empty());
    Ok(())
}

fn footprint(pids: &[i32]) -> Test<(Vec<Value>, u64)> {
    let mut command = Command::new("/usr/bin/footprint");
    command.args(["--noCategories", "-f", "bytes"]);
    for pid in pids {
        command.arg("-p").arg(pid.to_string());
    }
    let out = command.output()?;
    if !out.status.success() {
        return Err("physical footprint unavailable".into());
    }
    let mut memory = Vec::new();
    let mut total = 0;
    let mut current = None;
    let mut remaining = pids.to_vec();
    for line in std::str::from_utf8(&out.stdout)?.lines() {
        if let Some((prefix, _)) = line.split_once("]:")
            && let Some((_, id)) = prefix.rsplit_once('[')
        {
            current = Some(id.parse::<i32>()?);
        } else if let Some(bytes) = line.trim().strip_prefix("phys_footprint:") {
            let pid = current.take().ok_or("missing footprint PID")?;
            let size = bytes
                .split_whitespace()
                .next()
                .ok_or("missing physical footprint")?
                .parse::<u64>()?;
            if !remaining.contains(&pid) || size == 0 {
                return Err("unexpected sample".into());
            }
            remaining.retain(|p| *p != pid);
            memory.push(json!({"pid":pid,"bytes":size}));
            total += size;
        }
    }
    if !remaining.is_empty() {
        return Err("incomplete sample".into());
    }
    Ok((memory, total))
}

fn idle(root: &Path, group: i32, pids: &[i32]) -> Test {
    assert!(members(group)?.is_empty());
    assert_eq!(killpg(Pid::from_raw(group), None), Err(Errno::ESRCH));
    assert!(process_table()?.iter().all(|row| !pids.contains(&row[0])));
    assert!(root.read_dir()?.next().is_none());
    Ok(())
}

fn point(dpr: f64) -> ImagePoint {
    ImagePoint {
        x: 17.0 * dpr,
        y: 16.0 * dpr,
        width: 800.0 * dpr,
        height: 600.0 * dpr,
    }
}

fn nonblank(bytes: &[u8]) -> Test<bool> {
    let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info()?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or("invalid PNG")?];
    let info = reader.next_frame(&mut buf)?;
    let channels = info.color_type.samples();
    if channels < 3 {
        return Err("unexpected PNG color format".into());
    }
    // Require visible dark text in the button and in the synthetic paragraphs.
    let mut dark = [0; 2];
    for (i, pixel) in buf[..info.buffer_size()].chunks_exact(channels).enumerate() {
        let x = (i % (info.width as usize)) * 800 / info.width as usize;
        let y = (i / (info.width as usize)) * 600 / info.height as usize;
        if x < 60 && pixel[..3].iter().all(|v| *v < 160) {
            if y < 32 {
                dark[0] += 1;
            }
            if y > 40 {
                dark[1] += 1;
            }
        }
    }
    Ok(dark[0] > 10 && dark[1] > 100)
}

#[test]
#[ignore = "needs pinned macOS Chrome for Testing and explicit opt-in"]
fn pair() -> Test {
    let (driver, profiles, report, verify_ms) = setup()?;
    let fixture = fixture()?;
    let mut prior = None;
    for mode in ["cold", "warm"] {
        let start = Instant::now();
        let mut browser = driver.open(id(), SecretRedactor::new(), &OpenCancel::default())?;
        let open_ms = start.elapsed().as_millis();
        browser.navigate(&fixture.url)?;
        let loaded_ms = start.elapsed().as_millis();
        let (frame, elapsed) = loop {
            let snapshot = browser.capture()?;
            let elapsed = start.elapsed().as_micros();
            if nonblank(snapshot.host_png())? {
                break (snapshot, elapsed);
            }
            if start.elapsed() > Duration::from_secs(10) {
                return Err("blank content".into());
            }
        };
        if let Some(old) = prior {
            assert_eq!(
                browser.annotate(old, point(1.0), "").err(),
                Some(Error::StaleFrame)
            );
        }
        let marker = browser.annotate(frame.id, point(1.0), "Check label")?;
        assert_eq!(marker.tag, "button");
        assert_eq!(marker.name.as_deref(), Some("Mark"));
        assert_eq!(marker.role.as_deref(), Some("button"));
        assert_eq!(marker.core.trust(), ContentTrust::UntrustedWebContent);
        assert!(!marker.core.auto_send_allowed());
        let diagnostics = browser.diagnostics()?;
        let log = diagnostics
            .console
            .iter()
            .filter(|e| e.source == ConsoleSource::BrowserLog)
            .count();
        assert!(log > 0);
        let security = diagnostics
            .console
            .iter()
            .filter(|e| e.category.as_deref() == Some("security"))
            .count();
        assert!(security > 0);
        assert!(diagnostics.network.iter().any(|e| e.status == Some(200)
            && e.method == "GET"
            && e.mime.as_deref() == Some("text/html")
            && e.elapsed_ms.is_some()));
        let group = own_group()?;
        // Sample a stable process group outside the first-frame interval.
        let mut all = Vec::new();
        let mut samples = 0;
        let (memory, total) = loop {
            samples += 1;
            assert!(samples <= 6);
            let pids = members(group)?;
            assert!(pids.len() > 1);
            all.extend_from_slice(&pids);
            tcp(&pids)?;
            let measured = footprint(&pids);
            if pids == members(group)? {
                break measured?;
            }
        };
        let pids = all;
        assert_eq!(profiles.path().read_dir()?.count(), 1);
        let owned = profiles
            .path()
            .read_dir()?
            .next()
            .ok_or("missing profile")??;
        assert_eq!(owned.metadata()?.mode() & 0o077, 0);
        assert!(!owned.path().join("DevToolsActivePort").exists());
        prior = Some(frame.id);
        let end = Instant::now();
        browser.close()?;
        let close_ms = end.elapsed().as_millis();
        driver.wait_for_cleanup()?;
        idle(profiles.path(), group, &pids)?;
        record(
            &report,
            json!({"mode":mode,"verify_ms":verify_ms,"open_ms":open_ms,"loaded_ms":loaded_ms,
            "first_us":elapsed,"close_ms":close_ms,"png_bytes":frame.host_png().len(),
            "log":log,"security_log":security,"console_api":diagnostics.console.len()-log,"network":diagnostics.network.len(),
            "group":group,"samples":samples,"physical":memory,"total_bytes":total,"listeners":0,"idle_processes":0,"profiles_left":0,"no_tcp":true}),
        )?;
    }
    Ok(())
}

struct Interruption {
    pipe: Pipe,
    cancel: Option<OpenCancel>,
    spawned: std::sync::mpsc::SyncSender<(i32, Vec<i32>)>,
}
impl CdpTransport for Interruption {
    fn send(&mut self, packet: Value) -> Result<()> {
        let first = packet["method"] == "Target.getTargets";
        let capture = packet["method"] == "Page.captureScreenshot";
        self.pipe.send(packet)?;
        if first {
            let group = self.pipe.owner.group.as_raw();
            let observed = members(group).map_err(|_| Error::Protocol)?;
            if !observed.contains(&group) {
                return Err(Error::Protocol);
            }
            if self.cancel.is_some() {
                tcp(&observed).map_err(|_| Error::Protocol)?;
            }
            self.spawned
                .send((group, observed))
                .map_err(|_| Error::Disconnected)?;
            if let Some(signal) = &self.cancel {
                signal.cancel();
            }
        }
        if capture {
            self.pipe
                .owner
                .child
                .kill()
                .map_err(|_| Error::Disconnected)?;
        }
        Ok(())
    }
    fn receive(&mut self) -> Result<Option<Value>> {
        self.pipe.receive()
    }
    fn shutdown(&mut self) -> Result<()> {
        self.pipe.shutdown()
    }
}

#[test]
#[ignore = "needs pinned macOS Chrome for Testing and explicit opt-in"]
fn lifecycle() -> Test {
    let (driver, profiles, report, _) = setup()?;
    let fixture = fixture()?;
    for cancel in [true, false] {
        let signal = OpenCancel::default();
        let copy = driver.clone();
        let trigger = cancel.then(|| signal.clone());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let link = Link::start(
            move |opening| {
                Ok(Interruption {
                    pipe: Pipe::launch(&copy, opening)?,
                    cancel: trigger,
                    spawned: tx,
                })
            },
            Filter(SecretRedactor::new()),
            Opening::new(&signal),
            driver.gate.clone(),
        )?;
        let start = Instant::now();
        let session = BrowserSession::attach(link, id());
        let (group, observed) = rx.recv_timeout(Duration::from_secs(1))?;
        let pids = if cancel {
            assert_eq!(session.err(), Some(Error::Cancelled));
            observed
        } else {
            let mut browser = session?;
            browser.navigate(&fixture.url)?;
            let pids = members(group)?;
            tcp(&pids)?;
            assert!(browser.capture().is_err());
            browser.close()?;
            let mut pids = pids;
            pids.extend(observed);
            pids.sort_unstable();
            pids.dedup();
            pids
        };
        driver.wait_for_cleanup()?;
        idle(profiles.path(), group, &pids)?;
        record(
            &report,
            json!({"case":if cancel {"cancel_after_first_write"} else {"leader_exit"},"group":group,"pids":pids,"elapsed_ms":start.elapsed().as_millis(),"idle_processes":0,"profiles_left":0,"no_tcp":true}),
        )?;
    }
    let mut browser = driver.open(id(), SecretRedactor::new(), &OpenCancel::default())?;
    browser.navigate(&format!("{}/start", fixture.url))?;
    let diagnostics = browser.diagnostics()?;
    let redirects = diagnostics
        .network
        .iter()
        .filter(|e| matches!(e.status, Some(302 | 307)))
        .collect::<Vec<_>>();
    assert_eq!(redirects.len(), 2);
    assert!(
        redirects
            .iter()
            .all(|e| e.elapsed_ms.is_some() && e.mime.as_deref() == Some("text/html"))
    );
    let redirect_statuses = redirects.iter().map(|e| e.status).collect::<Vec<_>>();
    assert_eq!(redirect_statuses, [Some(302), Some(307)]);
    assert!(diagnostics.network.iter().any(|e| e.status == Some(200)));
    browser.set_viewport(Viewport {
        dpr_milli: 2000,
        ..Viewport::default()
    })?;
    let initial = browser.capture().map_err(|e| format!("DPR capture {e}"))?;
    let mark = browser
        .annotate(initial.id, point(2.0), "")
        .map_err(|e| format!("DPR mark {e}"))?;
    assert_eq!(mark.tag, "button");
    assert_eq!((mark.page_x, mark.page_y), (17, 16));
    let text_point = ImagePoint {
        x: 220.0,
        ..point(2.0)
    };
    assert_eq!(browser.annotate(initial.id, text_point, "")?.tag, "input");
    browser.click(initial.id, text_point)?;
    let focused = browser.capture()?;
    assert_eq!(
        browser.insert_text(focused.id, crate::TextInput::new("Bearer fixture".into())),
        Err(Error::Denied)
    );
    browser
        .insert_text(focused.id, crate::TextInput::new("fixture".into()))
        .map_err(|e| format!("input {e}"))?;
    let typed = browser.capture()?;
    assert!(
        focused.host_png() != typed.host_png(),
        "input produced no visible change"
    );
    browser.scroll(typed.id, point(2.0), 0, 204)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let scrolled = loop {
        let frame = match browser.capture() {
            Err(Error::StaleFrame) if Instant::now() < deadline => continue,
            result => result.map_err(|e| format!("after scroll {e}"))?,
        };
        let mark = browser
            .annotate(
                frame.id,
                ImagePoint {
                    x: 800.0,
                    ..point(2.0)
                },
                "",
            )
            .map_err(|e| format!("after scroll hit {e}"))?;
        if mark.page_y > 16 {
            break mark;
        }
        if Instant::now() >= deadline {
            return Err("scroll did not settle".into());
        }
    };
    browser.navigate(&format!("{}/two", fixture.url))?;
    assert_eq!(
        browser.annotate(scrolled.frame, point(2.0), "").err(),
        Some(Error::StaleFrame)
    );
    browser.back().map_err(|e| format!("back {e}"))?;
    browser.forward().map_err(|e| format!("forward {e}"))?;
    let before_reload = browser.capture()?;
    browser.reload().map_err(|e| format!("reload {e}"))?;
    let refreshed = browser.capture()?;
    assert!(refreshed.id.document_epoch() > before_reload.id.document_epoch());
    assert!(nonblank(refreshed.host_png())?);
    assert_eq!(
        browser.annotate(before_reload.id, point(2.0), "").err(),
        Some(Error::StaleFrame)
    );
    let group = own_group()?;
    let pids = members(group)?;
    tcp(&pids)?;
    drop(browser);
    driver.wait_for_cleanup()?;
    idle(profiles.path(), group, &pids)?;
    record(
        &report,
        json!({"case":"drop","group":group,"pids":pids,"idle_processes":0,"profiles_left":0,"no_tcp":true,"dpr":2,"hit_y":mark.page_y,"scroll_y":scrolled.page_y,"stale_rejected":true,"history":true,"input_ack":true,"plain_rejected":true,"redirects":redirect_statuses,"reload_new_frame":true}),
    )?;
    Ok(())
}
