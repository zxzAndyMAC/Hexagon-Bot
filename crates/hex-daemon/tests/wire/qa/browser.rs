use super::*;

fn capture(d: &Daemon, id: &SessionId) -> Test<BrowserFrameSummary> {
    let A::BrowserFrameCaptured { frame } = d.client()?.cmd(C::CaptureBrowserFrame {
        session_id: id.clone(),
    })?
    else {
        return Err("capture".into());
    };
    Ok(frame)
}

fn chunk(id: &SessionId, sequence: SafeU64, offset: u64, n: u64) -> Test<Q> {
    Ok(Q::ReadBrowserFrameChunk {
        session_id: id.clone(),
        sequence,
        offset: SafeU64::new(offset)?,
        max_bytes: SafeU64::new(n)?,
    })
}

fn open(d: &Daemon, id: &SessionId, v: BrowserViewport) -> Test {
    let mut c = d.client()?;
    c.0.set_read_timeout(Some(Duration::from_secs(20)))?;
    assert!(
        matches!(c.cmd(C::OpenBrowserSession{session_id:id.clone(),viewport:Some(v)})?,A::BrowserSessionOpened{viewport,state:BrowserSessionLifecycleState::Ready,..} if viewport==v)
    );
    Ok(())
}
// Chromium can preconnect or fragment header fields. Never reply to
// a prefix. Bound both the header bytes and the entire read deadline.
fn request_path(io: &mut std::net::TcpStream, until: Instant) -> Option<String> {
    let mut data = [0; 8192];
    let mut n = 0;
    while n < data.len() {
        let remaining = until.checked_duration_since(Instant::now())?;
        io.set_read_timeout(Some(remaining)).ok()?;
        let more = io.read(&mut data[n..]).ok()?;
        if more == 0 {
            return None;
        }
        n += more;
        if data[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            return std::str::from_utf8(&data[..n])
                .ok()?
                .lines()
                .next()?
                .strip_prefix("GET ")?
                .strip_suffix(" HTTP/1.1")
                .map(str::to_owned);
        }
    }
    None
}
fn page(d: &Daemon, id: &SessionId) -> Test {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("http://{}/demo-app", listener.local_addr()?);
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            if let Ok((mut io, _)) = listener.accept() {
                io.set_nonblocking(false)?;
                let cutoff = (start + Duration::from_secs(4))
                    .min(Instant::now() + Duration::from_millis(300));
                if request_path(&mut io, cutoff).as_deref() == Some("/demo-app") {
                    let mut body="<!doctype html><title>Offline QA</title><button>Review local draft</button><button>Inspect draft</button><h1>Release review</h1>".to_owned();
                    for n in 0..130 {
                        body.push_str(&format!("Review line {n} | ABC xyz {} ", n * n));
                    }
                    write!(
                        io,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: default-src 'none'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )?;
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(std::io::ErrorKind::TimedOut.into())
    });
    let result = d.client()?.call(C::NavigateBrowser {
        session_id: id.clone(),
        action: BrowserNavigationAction::Navigate { url },
    });
    server.join().map_err(|_| "http")??;
    assert!(matches!(
        result?,
        Ok(A::BrowserNavigated {
            outcome_unknown: false,
            ..
        })
    ));
    Ok(())
}

fn install_bundle(h: &TempDir, app: &std::ffi::OsStr) -> Test<PathBuf> {
    let data = h.path().join(".hexagon/v2");
    fs::create_dir_all(&data)?;
    assert!(
        Command::new("/bin/cp")
            .arg("-cR")
            .arg(app)
            .arg(&data)
            .status()?
            .success()
    );
    Ok(data)
}

// Admission precedes fixture setup. Within a case all original deadlines and races still apply.
fn cold_browser_slot() -> Test<std::sync::MutexGuard<'static, ()>> {
    use std::sync::Mutex;
    static SLOTS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
    Ok(SLOTS[0]
        .try_lock()
        .or_else(|_| SLOTS[1].lock())
        .map_err(|_| "browser admission")?)
}
#[test]
fn qa_browser_open() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    // Keep a real, independent, pre-installed bundle on the same
    // volume as the approved download. No link or service injection.
    let h = tempfile::tempdir()?;
    let data = install_bundle(&h, &app)?;
    let start = Instant::now();
    let d = desktop(h.path())?;
    d.client()?.epoch()?;
    writeln!(std::io::stderr(), "desktop auth {:?}", start.elapsed())?;
    assert!(start.elapsed() < Duration::from_secs(3));
    for bound in [false, true] {
        let w = if bound {
            pick(&d, &project(&h)?)?
        } else {
            WorkspaceScope::Unbound
        };
        let id = session(&d, w.clone())?;
        let mut watch = d.client()?;
        watch.sub(
            "frames",
            StreamTopic::BrowserStatus {
                session_id: id.clone(),
            },
            None,
        )?;
        assert!(
            matches!(watch.event("frames",1)?,StreamPayload::BrowserStatus{event} if event.state==BrowserSessionLifecycleState::Closed)
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/demo-app", listener.local_addr()?);
        let mut c = d.client()?;
        let req = RequestId::from(uuid::Uuid::now_v7().to_string());
        c.send(&ClientFrame::Command {
            request_id: req.clone(),
            command: C::OpenBrowserSession {
                session_id: id.clone(),
                viewport: Some(BrowserViewport {
                    width: 1280,
                    height: 800,
                    dpr_milli: 2000,
                }),
            },
        })?;
        let failure: ServerFrame = c.read()?;
        writeln!(std::io::stderr(), "{}", serde_json::to_string(&failure)?)?;
        assert!(
            matches!(failure,ServerFrame::Error{request_id:Some(r),error,..} if r==req&&error.code==ErrorCode::ValidationFailed&&error.message.contains("4,000,000"))
        );
        assert_eq!(
            d.client()?.call(C::NavigateBrowser {
                session_id: id.clone(),
                action: BrowserNavigationAction::Navigate { url }
            })?,
            Err(ErrorCode::BrowserUnavailable)
        );
        assert!(matches!(
            d.client()?.query(Q::GetBrowserFrameSummary {
                session_id: id.clone()
            })?,
            R::BrowserFrameSummary {
                state: BrowserSessionLifecycleState::Closed,
                frame: None,
                ..
            }
        ));
        assert!(listener.accept().is_err());
        assert!(children(d.0.id())?.is_empty());
        gone(&[], &data.join("run"))?;
        let v = BrowserViewport {
            width: 1280,
            height: 750,
            dpr_milli: 2000,
        };
        // The rejected Open must not spend a dispatch reservation.
        // Reuse even its request ID on a different authenticated socket.
        let mut retry = d.client()?;
        retry.0.set_read_timeout(Some(Duration::from_secs(20)))?;
        retry.send(&ClientFrame::Command {
            request_id: req.clone(),
            command: C::OpenBrowserSession {
                session_id: id.clone(),
                viewport: Some(v),
            },
        })?;
        assert!(
            matches!(retry.read()?,ServerFrame::CommandAck{request_id,result:A::BrowserSessionOpened{session_id,viewport,state:BrowserSessionLifecycleState::Ready}} if request_id==req && session_id==id && viewport==v)
        );
        drop(retry);
        let mut meta = d.client()?;
        let mut diag = d.client()?;
        let summary = Q::GetBrowserFrameSummary {
            session_id: id.clone(),
        };
        let diagnostics = Q::GetBrowserDiagnostics {
            session_id: id.clone(),
            limit: Some(128),
        };
        meta.send(&ClientFrame::Query {
            request_id: "summary".into(),
            query: summary,
        })?;
        diag.send(&ClientFrame::Query {
            request_id: "diagnostics".into(),
            query: diagnostics,
        })?;
        assert!(matches!(
            meta.read()?,
            ServerFrame::QueryResult {
                result: R::BrowserFrameSummary {
                    frame: None,
                    state: BrowserSessionLifecycleState::Ready,
                    ..
                },
                ..
            }
        ));
        assert!(matches!(
            diag.read()?,
            ServerFrame::QueryResult {
                result: R::BrowserDiagnostics { .. },
                ..
            }
        ));
        let initial = capture(&d, &id)?;
        page(&d, &id)?;
        refused(
            &d,
            chunk(&id, initial.frame_id.sequence, 0, 1)?,
            ErrorCode::NotFound,
        )?;
        let frame = capture(&d, &id)?;
        assert_eq!(frame.viewport, v);
        let old = chunk(&id, frame.frame_id.sequence, 0, 1)?;
        let close = C::CloseBrowserSession {
            session_id: id.clone(),
        };
        d.client()?.cmd(close.clone())?;
        open(&d, &id, v)?;
        capture(&d, &id)?;
        let fresh = capture(&d, &id)?;
        writeln!(
            std::io::stderr(),
            "before={} after={}",
            frame.frame_id.sequence.get(),
            fresh.frame_id.sequence.get()
        )?;
        refused(&d, old, ErrorCode::NotFound)?;
        assert_ne!(fresh.frame_id.sequence, frame.frame_id.sequence);
        page(&d, &id)?;
        refused(
            &d,
            chunk(&id, fresh.frame_id.sequence, 0, 1)?,
            ErrorCode::NotFound,
        )?;
        let frame = capture(&d, &id)?;
        check_frame(&d, &frame)?;
        let last = chunk(&id, frame.frame_id.sequence, 0, 1)?;
        if let Some(scope) = w.scope_id() {
            d.client()?.cmd(C::UnbindWorkspace {
                workspace_scope_id: scope.clone(),
            })?;
            refused(&d, last, ErrorCode::Unauthorized)?;
        } else {
            d.client()?.cmd(close)?;
            refused(&d, last, ErrorCode::NotFound)?;
            for v in [
                BrowserViewport {
                    width: 1250,
                    height: 800,
                    dpr_milli: 2000,
                },
                BrowserViewport {
                    width: 1280,
                    height: 800,
                    dpr_milli: 1000,
                },
            ] {
                open(&d, &id, v)?;
                page(&d, &id)?;
                let frame = capture(&d, &id)?;
                assert_eq!(frame.viewport, v);
                check_frame(&d, &frame)?;
                d.client()?.cmd(C::CloseBrowserSession {
                    session_id: id.clone(),
                })?;
            }
        }
        gone(&[], &data.join("run"))?;
    }
    d.stop()
}
fn check_frame(d: &Daemon, frame: &BrowserFrameSummary) -> Test {
    check_pixels(d, frame, None)?;
    check_annotation(d, frame)
}
fn check_pixels(d: &Daemon, frame: &BrowserFrameSummary, background: Option<[u8; 3]>) -> Test {
    let id = &frame.frame_id.session_id;
    let seq = frame.frame_id.sequence;
    let total = frame.png_byte_len.get();
    let mut cursor = 0;
    let mut largest = 0;
    let mut pieces = vec![];
    loop {
        let reply = query_frame(d, chunk(id, seq, cursor, 32768)?)?;
        largest = largest.max(serde_json::to_vec(&reply)?.len());
        let ServerFrame::QueryResult {
            result:
                R::BrowserFrameChunk {
                    session_id,
                    sequence,
                    mime_type,
                    total_bytes,
                    offset,
                    data_base64,
                    next_offset,
                    done,
                },
            ..
        } = reply
        else {
            return Err("chunk".into());
        };
        assert_eq!(
            (&session_id, sequence, mime_type.as_str()),
            (id, seq, "image/png")
        );
        assert_eq!((offset.get(), total_bytes.get()), (cursor, total));
        let n = 32768.min(total - cursor);
        pieces.push((n, data_base64));
        cursor += n;
        assert_eq!(done, cursor == total);
        assert_eq!(next_offset.map(SafeU64::get), (!done).then_some(cursor));
        if done {
            break;
        }
    }
    let v = frame.viewport;
    let width = v.width * v.dpr_milli / 1000;
    let height = v.height * v.dpr_milli / 1000;
    writeln!(
        std::io::stderr(),
        "{width}x{height} png={total} chunks={} JSON={largest}",
        pieces.len()
    )?;
    assert!(pieces.len() > 1 && largest <= 52 * 1024);
    use proptest::{
        strategy::{Strategy, ValueTree},
        test_runner::{Config, RngSeed, TestRunner},
    };
    let mut rng = TestRunner::new(Config {
        rng_seed: RngSeed::Fixed(0x3276_8b1c),
        ..Default::default()
    });
    let mut slices = vec![];
    for _ in 0..32 {
        let (off, max) = (0u64..=total, 1u64..=32768)
            .new_tree(&mut rng)
            .map_err(|e| e.to_string())?
            .current();
        let reply = query_frame(d, chunk(id, seq, off, max)?)?;
        assert!(serde_json::to_vec(&reply)?.len() <= 52 * 1024);
        let ServerFrame::QueryResult {
            result:
                R::BrowserFrameChunk {
                    offset,
                    data_base64,
                    next_offset,
                    done,
                    ..
                },
            ..
        } = reply
        else {
            return Err("range".into());
        };
        let end = total.min(off + max);
        assert_eq!(
            (offset.get(), next_offset.map(SafeU64::get), done),
            (off, (end < total).then_some(end), end == total)
        );
        slices.push((off, end, data_base64));
    }
    // Use an independent standard-library decoder and verify every actual
    // PNG chunk CRC plus the decompressed scanlines, entirely through pipes.
    let mut check = Command::new("/usr/bin/python3")
        .args([
            "-I",
            "-c",
            r#"
import base64,json,sys,struct,zlib
w,h,parts,slices,background=json.load(sys.stdin)
raw=bytearray()
for n,b64 in parts:
    data=base64.b64decode(b64,validate=True)
    assert len(data)==n and 0<n<=32768
    raw.extend(data)
for start,end,b64 in slices:
    assert base64.b64decode(b64,validate=True)==raw[start:end]
assert raw[:8]==b'\x89PNG\r\n\x1a\n'
assert struct.unpack('>II',raw[16:24])==(w,h)
p=8
pixels=bytearray()
while p<len(raw):
    n=int.from_bytes(raw[p:p+4],'big')
    end=p+8+n
    assert zlib.crc32(raw[p+4:end])==int.from_bytes(raw[end:end+4],'big')
    if raw[p+4:p+8]==b'IDAT':pixels.extend(raw[p+8:end])
    p=end+4
assert p==len(raw) and raw[-8:-4]==b'IEND'
scan=zlib.decompress(pixels)
assert len(scan)==h*(1+w*{2:3,6:4}[raw[25]])
# For the first pixel on row zero every PNG filter predicts zero.
if background is not None:
    assert scan[0]<=4 and list(scan[1:4])==background,(list(scan[:4]),background)
"#,
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    serde_json::to_writer(
        check.stdin.take().ok_or("checker")?,
        &(width, height, pieces, slices, background),
    )?;
    assert!(check.wait()?.success());
    for (off, max) in [(0, 0), (0, 32769), (total + 1, 1)] {
        refused(d, chunk(id, seq, off, max)?, ErrorCode::ValidationFailed)?;
    }
    for (off, len) in [(total, 0), (total - 1, 4)] {
        assert!(
            matches!(d.client()?.query(chunk(id,seq,off,1)?)?,R::BrowserFrameChunk{next_offset:None,done:true,data_base64,..} if data_base64.len()==len)
        );
    }
    refused(
        d,
        chunk(&d.client()?.direct()?, seq, 0, 1)?,
        ErrorCode::NotFound,
    )?;
    Ok(())
}
fn check_annotation(d: &Daemon, frame: &BrowserFrameSummary) -> Test {
    let id = &frame.frame_id.session_id;
    let v = frame.viewport;
    let A::BrowserElementAnnotated { draft } = d.client()?.cmd(C::AnnotateBrowserElement {
        session_id: id.clone(),
        frame_id: frame.frame_id.clone(),
        point: ImagePoint {
            x: 160.,
            y: 18.,
            width: v.width.into(),
            height: v.height.into(),
        },
        user_note: "review".into(),
    })?
    else {
        return Err("annotation".into());
    };
    let a = draft.annotation;
    writeln!(
        std::io::stderr(),
        "selector={} snippet={} bbox={:?}",
        a.css_selector,
        a.dom_snippet,
        a.bbox
    )?;
    assert!(draft.requires_human_confirmation);
    assert_eq!(draft.trust, ContentTrust::UntrustedWebContent);
    assert_eq!(a.trust, draft.trust);
    assert!(
        a.css_selector.eq_ignore_ascii_case("button") && a.dom_snippet.contains("Inspect draft")
    );
    assert_eq!((draft.page_x, draft.page_y), (160, 18));
    assert!(a.bbox.x > 80. && a.bbox.x + a.bbox.width < 320.);
    assert!(
        a.bbox.x <= 160.
            && a.bbox.y <= 18.
            && a.bbox.x + a.bbox.width > 160.
            && a.bbox.y + a.bbox.height > 18.
    );
    let A::BrowserElementAnnotated { draft: center } =
        d.client()?.cmd(C::AnnotateBrowserElement {
            session_id: id.clone(),
            frame_id: frame.frame_id.clone(),
            point: ImagePoint {
                x: 160.5,
                y: 27.5,
                width: v.width.into(),
                height: v.height.into(),
            },
            user_note: String::new(),
        })?
    else {
        return Err("pixel center".into());
    };
    assert_eq!((center.page_x, center.page_y), (160, 27));
    assert_eq!(a.bbox, center.annotation.bbox);
    assert_eq!(a.dom_snippet, center.annotation.dom_snippet);
    assert_eq!(a.css_selector, center.annotation.css_selector);
    assert_eq!(d.client()?.load(id)?.summary.last_seq, SafeU64::ZERO);
    Ok(())
}

#[test]
fn qa_browser_placeholder_is_not_a_session() -> Test {
    let h = home()?;
    let d = desktop(h.path())?;
    let mut c = d.client()?;
    let known = d.client()?.direct()?;
    refused(
        &d,
        chunk(&known, SafeU64::ZERO, 0, 1)?,
        ErrorCode::BrowserUnavailable,
    )?;
    let session_id = SessionId::from("sess-browser-default");
    c.sub(
        "placeholder",
        StreamTopic::BrowserStatus {
            session_id: session_id.clone(),
        },
        None,
    )?;
    assert!(
        matches!(c.read()?,ServerFrame::Error{subscription_id:Some(id),error,..} if id.as_str()=="placeholder" && error.code==ErrorCode::ValidationFailed)
    );
    assert_eq!(
        d.client()?.call(C::OpenBrowserSession {
            session_id,
            viewport: Some(BrowserViewport {
                width: 1280,
                height: 750,
                dpr_milli: 2000
            })
        })?,
        Err(ErrorCode::ValidationFailed)
    );
    d.stop()
}

// A real HTTP request with no response is an uncertain write. Even a new
// engine and a second authenticated connection must not repeat it.
#[test]
fn qa_browser_lost_navigation_receipt() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = home()?;
    let root = h.path().join(".hexagon/v2");
    fs::create_dir_all(&root)?;
    std::os::unix::fs::symlink(app, root.join("Google Chrome for Testing.app"))?;
    let mut host = Host::start(
        &root.join("run"),
        HostServices::default().with_review(|_| false),
    )?;
    let id = host.client()?.direct()?;
    let open = || -> Test {
        let mut client = host.client()?;
        client.0.set_read_timeout(Some(Duration::from_secs(20)))?;
        client.cmd(C::OpenBrowserSession {
            session_id: id.clone(),
            viewport: Some(BrowserViewport {
                width: 1280,
                height: 750,
                dpr_milli: 2000,
            }),
        })?;
        Ok(())
    };
    open()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("http://{}/hang", listener.local_addr()?);
    let req = ClientFrame::Command {
        request_id: "lost-navigation".into(),
        command: C::NavigateBrowser {
            session_id: id.clone(),
            action: BrowserNavigationAction::Navigate { url },
        },
    };
    let mut c = host.client()?;
    c.0.set_read_timeout(Some(Duration::from_secs(10)))?;
    c.send(&req)?;
    let start = Instant::now();
    let mut streams = Vec::new();
    loop {
        assert!(start.elapsed() < Duration::from_secs(2));
        if let Ok((mut io, _)) = listener.accept() {
            io.set_nonblocking(false)?;
            let cutoff =
                (start + Duration::from_secs(2)).min(Instant::now() + Duration::from_millis(200));
            let got = request_path(&mut io, cutoff).as_deref() == Some("/hang");
            streams.push(io);
            if got {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let reply: ServerFrame = c.read()?;
    writeln!(
        std::io::stderr(),
        "after GET {}",
        serde_json::to_string(&reply)?
    )?;
    assert!(
        matches!(reply,ServerFrame::Error{error,..} if error.code==ErrorCode::UnknownSideEffectInFlight&&!error.retryable)
    );
    open()?;
    let mut c = host.client()?;
    c.send(&req)?;
    assert!(
        matches!(c.read()?,ServerFrame::Error{error,..} if error.code==ErrorCode::Conflict&&!error.retryable)
    );
    c.cmd(C::CloseBrowserSession { session_id: id })?;
    host.stop()
}

// Keep the original document in place until after the capture. The second
// document acknowledges its own load over HTTP, without a daemon command.
fn self_navigate(d: &Daemon, id: &SessionId, late_route: bool) -> Test<BrowserFrameSummary> {
    use std::sync::mpsc;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let url = format!("http://{}/first", listener.local_addr()?);
    let (release, ready) = mpsc::channel();
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let end = Instant::now() + Duration::from_secs(8);
        let mut second = false;
        let mut loaded = false;
        while Instant::now() < end {
            let Ok((mut io, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            io.set_nonblocking(false)?;
            let Some(path) = request_path(
                &mut io,
                end.min(Instant::now() + Duration::from_millis(300)),
            ) else {
                continue;
            };
            let body = match path.as_str() {
                "/first" => {
                    r#"<!doctype html><button>First</button><script nonce="qa">window.onload=()=>fetch('/release').then(()=>location.replace('/second'))</script>"#
                }
                "/release" => {
                    ready
                        .recv_timeout(Duration::from_secs(4))
                        .map_err(|_| std::io::ErrorKind::TimedOut)?;
                    "go"
                }
                "/second" => {
                    second = true;
                    // Starting a fetch inside onload proves arrival, not a
                    // stable capture. Wait for the response and a frame
                    // boundary. The extra case exercises a real async route
                    // change and acknowledges only after its hashchange.
                    r#"<!doctype html><button>Second</button><script nonce="qa">
                    const settled = () => requestAnimationFrame(() => fetch('/settled'));
                    window.onload = async () => {
                        const mode = await (await fetch('/loaded')).text();
                        requestAnimationFrame(() => requestAnimationFrame(() => {
                            if (mode === 'route') {
                                window.onhashchange = settled;
                                location.hash = 'ready';
                            } else {
                                settled();
                            }
                        }));
                    };
                    </script>"#
                }
                "/loaded" if second => {
                    loaded = true;
                    if late_route { "route" } else { "ack" }
                }
                "/settled" if loaded => "ack",
                _ => continue,
            };
            write!(
                io,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Security-Policy: default-src 'none'; script-src 'nonce-qa'; connect-src 'self'\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )?;
            if path == "/settled" {
                return Ok(());
            }
        }
        Err(std::io::ErrorKind::TimedOut.into())
    });
    let shot = (|| -> Test<BrowserFrameSummary> {
        d.client()?
            .cmd(C::NavigateBrowser {
                session_id: id.clone(),
                action: BrowserNavigationAction::Navigate { url },
            })
            .map_err(|e| format!("navigate to first document: {e}"))?;
        let shot = capture(d, id).map_err(|e| format!("capture first document: {e}"))?;
        d.client()?
            .query(chunk(id, shot.frame_id.sequence, 0, 1)?)
            .map_err(|e| {
                format!(
                    "read first document seq={}: {e}",
                    shot.frame_id.sequence.get()
                )
            })?;
        release.send(())?;
        Ok(shot)
    })();
    let loaded = server.join().map_err(|_| "navigation server")?;
    let frame = shot?;
    loaded.map_err(|e| {
        format!(
            "second document load seq={}: {e}",
            frame.frame_id.sequence.get()
        )
    })?;
    Ok(frame)
}
#[test]
fn qa_autonomous_navigation() -> Test {
    let Some(app) = std::env::var_os("HEX_WAVE_BROWSER") else {
        return Ok(());
    };
    let _slot = cold_browser_slot()?;
    let h = home()?;
    let root = h.path().join(".hexagon/v2");
    fs::create_dir_all(&root)?;
    std::os::unix::fs::symlink(app, root.join("Google Chrome for Testing.app"))?;
    let d = desktop(h.path())?;
    let id = d.client()?.direct()?;
    let v = BrowserViewport::default();
    open(&d, &id, v).map_err(|e| format!("initial open: {e}"))?;
    let mut direct_reads = vec![];
    for (first, late_route) in [
        ("chunk", false),
        ("annotation", false),
        ("summary", false),
        ("chunk", true),
    ] {
        let frame = self_navigate(&d, &id, late_route)
            .map_err(|e| format!("first={first} late_route={late_route} {e}"))?;
        let context = |step: &str, e: Box<dyn std::error::Error>| {
            format!(
                "first={first} late_route={late_route} old_seq={} {step}: {e}",
                frame.frame_id.sequence.get()
            )
        };
        let seq = frame.frame_id.sequence.get();
        let old = chunk(&id, frame.frame_id.sequence, 0, 1)?;
        let annotate = C::AnnotateBrowserElement {
            session_id: id.clone(),
            frame_id: frame.frame_id.clone(),
            point: ImagePoint {
                x: 12.,
                y: 12.,
                width: v.width.into(),
                height: v.height.into(),
            },
            user_note: String::new(),
        };
        let status = || -> Test<bool> {
            Ok(matches!(
                d.client()?.query(Q::GetBrowserFrameSummary {
                    session_id: id.clone()
                })?,
                R::BrowserFrameSummary {
                    frame: None,
                    state: BrowserSessionLifecycleState::Ready,
                    ..
                }
            ))
        };
        let blocked = || -> Test<bool> {
            match query_frame(&d, old.clone())? {
                ServerFrame::Error { error, .. }
                    if error.code == ErrorCode::NotFound && !error.retryable =>
                {
                    Ok(true)
                }
                ServerFrame::QueryResult {
                    result:
                        R::BrowserFrameChunk {
                            sequence,
                            data_base64,
                            ..
                        },
                    ..
                } if sequence == frame.frame_id.sequence && !data_base64.is_empty() => Ok(false),
                _ => Err("unexpected frame response".into()),
            }
        };
        let direct = match first {
            "chunk" => blocked().map_err(|e| context("direct read", e))?,
            "summary" => status().map_err(|e| context("direct summary", e))?,
            _ => true,
        };
        let stale = d
            .client()?
            .call(annotate.clone())
            .map_err(|e| context("stale annotation", e))?
            .err();
        let empty = status().map_err(|e| context("post-annotation summary", e))?;
        let denied = blocked().map_err(|e| context("post-annotation read", e))?;
        writeln!(
            std::io::stderr(),
            "GET /second + /loaded + /settled first={first} late_route={late_route} old_seq={seq} stale_read_blocked_or_summary_empty={direct} annotate={stale:?} after_empty={empty} after_denied={denied}"
        )?;
        assert_eq!(stale, Some(ErrorCode::Conflict));
        assert!(empty && denied);
        direct_reads.push((first, direct));
        let fresh = capture(&d, &id).map_err(|e| context("recapture second document", e))?;
        writeln!(
            std::io::stderr(),
            "first={first} late_route={late_route} old_seq={seq} fresh_seq={} epoch={}->{}",
            fresh.frame_id.sequence.get(),
            frame.frame_id.document_epoch.get(),
            fresh.frame_id.document_epoch.get()
        )?;
        assert_ne!(fresh.frame_id.document_epoch, frame.frame_id.document_epoch);
        assert_eq!(d.client()?.call(annotate)?, Err(ErrorCode::Conflict));
        refused(&d, old, ErrorCode::NotFound)
            .map_err(|e| context("read old after recapture", e))?;
        d.client()?
            .query(chunk(&id, fresh.frame_id.sequence, 0, 1)?)
            .map_err(|e| {
                format!(
                    "first={first} read fresh seq={}: {e}",
                    fresh.frame_id.sequence.get()
                )
            })?;
    }
    let final_frame = capture(&d, &id).map_err(|e| format!("last pre-restart capture: {e}"))?;
    d.stop().map_err(|e| format!("stop before restart: {e}"))?;
    let d = desktop(h.path())?;
    open(&d, &id, v).map_err(|e| format!("restart open: {e}"))?;
    let fresh = capture(&d, &id).map_err(|e| format!("post-restart capture: {e}"))?;
    assert!(fresh.frame_id.sequence > final_frame.frame_id.sequence);
    refused(
        &d,
        chunk(&id, final_frame.frame_id.sequence, 0, 1)?,
        ErrorCode::NotFound,
    )?;
    d.client()?
        .query(chunk(&id, fresh.frame_id.sequence, 0, 1)?)?;
    d.stop()?;
    assert!(direct_reads.iter().all(|(_, ok)| *ok), "{direct_reads:?}");
    Ok(())
}

mod r2;
