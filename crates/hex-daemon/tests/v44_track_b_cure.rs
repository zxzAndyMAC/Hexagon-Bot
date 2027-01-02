//! INV-V44-08/09. Drive the real pump and engine without a browser installation.
use hex_browser::{
    BrowserError as Error, BrowserSession, DevCdpTransport, DevConnector, DevGrant, DevHop,
    DevProxy, DevSocket, FrameFormat, ImagePoint, NavKey, OpenCancel, TextInput,
};
use hex_core::{DeterministicIdGen, SecretRedactor, SessionId};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Io<T> = Result<T, Error>;
const WAIT: Duration = Duration::from_secs(2);

struct Offline;
impl DevSocket for Offline {
    fn direct_peer(&self) -> Option<SocketAddr> {
        None
    }
    fn submit(&mut self, _: DevHop, _: &str) -> Io<()> {
        Err(Error::Denied)
    }
}
impl DevConnector for Offline {
    type Socket = Self;
    fn grant(&self, _: SessionId, _: &str) -> Option<DevGrant> {
        None
    }
    fn resolve_all(&self, _: &str) -> Io<Vec<IpAddr>> {
        Err(Error::Denied)
    }
    fn connect_direct(&mut self, _: SocketAddr) -> Io<Self> {
        Err(Error::Denied)
    }
}

#[derive(Default)]
struct Trace {
    packets: Vec<Value>,
    sensitive: bool,
    change_focus: bool,
    wrong_size: bool,
    resize: bool,
    lost_up: bool,
    closed: bool,
}

struct Fake {
    trace: Arc<Mutex<Trace>>,
    replies: VecDeque<Value>,
    damage: mpsc::Receiver<Value>,
}

fn frame(n: u32, data: &str) -> Value {
    json!({"sessionId":"tab","method":"Page.screencastFrame","params":{"sessionId":n,"data":data,"metadata":{"scrollOffsetX":0,"scrollOffsetY":0}}})
}

impl DevCdpTransport for Fake {
    fn send(&mut self, packet: Value) -> Io<()> {
        let mut trace = self.trace.lock().map_err(|_| Error::Protocol)?;
        trace.packets.push(packet.clone());
        let params = &packet["params"];
        let method = packet["method"].as_str().ok_or(Error::Protocol)?;
        let mut reply = json!({"id":packet["id"]});
        if packet.get("sessionId").is_some() {
            reply["sessionId"] = json!("tab");
        }
        reply["result"] = match method {
            "Target.getTargets" => {
                json!({"targetInfos":[{"targetId":"p","type":"page","url":"about:blank","attached":false}]})
            }
            "Target.attachToTarget" => json!({"sessionId":"tab"}),
            "Page.getFrameTree" => {
                json!({"frameTree":{"frame":{"id":"root","url":"about:blank","loaderId":"L"}}})
            }
            "Page.getLayoutMetrics" => {
                json!({"cssLayoutViewport":{"pageX":0,"pageY":0},"cssVisualViewport":{"offsetX":0,"offsetY":0,"scale":1}})
            }
            "Page.captureScreenshot" => {
                assert_eq!(params["captureBeyondViewport"], false);
                if trace.resize {
                    self.replies.push_back(
                        json!({"sessionId":"tab","method":"Page.frameResized","params":{}}),
                    );
                }
                if params.get("clip").is_some() {
                    assert_eq!(params["clip"]["scale"], 2.0);
                }
                if params.get("clip").is_some() && !trace.wrong_size {
                    json!({"data":"iVBORw0KGgoAAAANSUhEUgAABkAAAASwSUVORK5CYII="})
                } else {
                    json!({"data":"iVBORw0KGgoAAAANSUhEUgAAAyAAAAJYSUVORK5CYII="})
                }
            }
            "Page.startScreencast" => {
                assert_eq!(
                    params,
                    &json!({"format":"jpeg","quality":80,"everyNthFrame":3,"maxWidth":800,"maxHeight":600})
                );
                self.replies.push_back(frame(11, "/9j//9k="));
                self.replies.push_back(frame(12, "/9j/Af/Z"));
                json!({})
            }
            "Page.screencastFrameAck" => {
                // Reply before the outstanding start RPC, including for corrupt frames.
                reply["result"] = json!({});
                self.replies.push_front(reply);
                return Ok(());
            }
            "DOM.getDocument" => json!({"root":{"nodeId":1}}),
            "DOM.getNodeForLocation" => json!({"backendNodeId":77,"frameId":"root"}),
            "DOM.describeNode" if trace.sensitive => {
                json!({"node":{"localName":"input","attributes":["type","password"]}})
            }
            "DOM.describeNode" => {
                json!({"node":{"backendNodeId":77,"localName":"select","attributes":["name","city"]}})
            }
            "DOM.querySelector" => {
                let id = if trace.change_focus {
                    trace.change_focus = false;
                    3
                } else {
                    2
                };
                json!({"nodeId":id})
            }
            "Input.dispatchKeyEvent" if trace.lost_up && params["type"] == "keyUp" => {
                return Err(Error::Disconnected);
            }
            "Browser.setDownloadBehavior"
            | "Page.enable"
            | "DOM.enable"
            | "Runtime.enable"
            | "Log.enable"
            | "Network.enable"
            | "Network.setBypassServiceWorker"
            | "Page.setLifecycleEventsEnabled"
            | "Emulation.setDeviceMetricsOverride"
            | "Page.bringToFront"
            | "DOM.focus"
            | "Input.dispatchKeyEvent"
            | "Page.stopScreencast" => json!({}),
            _ => return Err(Error::Denied),
        };
        self.replies.push_back(reply);
        Ok(())
    }

    fn receive(&mut self) -> Io<Option<Value>> {
        Ok(self
            .replies
            .pop_front()
            .or_else(|| self.damage.recv_timeout(Duration::from_millis(1)).ok()))
    }

    fn shutdown(&mut self) -> Io<()> {
        self.trace.lock().map_err(|_| Error::Protocol)?.closed = true;
        Ok(())
    }
}

struct Fixture {
    browser: BrowserSession,
    trace: Arc<Mutex<Trace>>,
    damage: mpsc::Sender<Value>,
}

fn open() -> Test<Fixture> {
    let id = SessionId::generate(&mut DeterministicIdGen::new(1_700_000_000_000, 44));
    let trace = Arc::new(Mutex::new(Trace::default()));
    let (damage, rx) = mpsc::channel();
    let io = Fake {
        trace: trace.clone(),
        replies: VecDeque::new(),
        damage: rx,
    };
    let browser = BrowserSession::open_dev_with_transport(
        id,
        DevProxy::start(id, Offline)?,
        Box::new(io),
        SecretRedactor::new(),
        &OpenCancel::default(),
    )?;
    Ok(Fixture {
        browser,
        trace,
        damage,
    })
}

#[test]
fn independent_acks_bounded_jpeg_and_lossless_freeze() -> Test {
    let Fixture {
        mut browser,
        trace,
        damage,
    } = open()?;
    let (wake, ready) = mpsc::channel();
    browser.start_screencast(move || {
        let _ = wake.send(());
    })?;
    ready.recv_timeout(WAIT)?;
    let shot = browser.take_latest_screencast()?.ok_or("missing JPEG")?;
    assert_eq!(shot.mime_type(), "image/jpeg");
    assert_eq!(shot.format, FrameFormat::Jpeg);
    assert_eq!(shot.host_bytes(), &[255, 216, 255, 1, 255, 217]);
    assert!(browser.take_latest_screencast()?.is_none());
    let count = trace.lock().map_err(|_| "trace")?.packets.len();
    for _ in 0..16 {
        browser.validate_frame_epoch(shot.id)?;
    }
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(trace.lock().map_err(|_| "trace")?.packets.len(), count);
    while ready.try_recv().is_ok() {}
    for (n, data) in [(13, "!"), (14, "AAAA/9k="), (15, "/9j/AAAA")] {
        damage.send(frame(n, data))?;
    }
    damage.send(frame(16, &format!("/9j/{}Af/Z", "AAAA".repeat(174_762))))?;
    assert!(ready.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(browser.take_latest_screencast()?.is_none());
    let frozen = browser.freeze_frame(shot.id)?;
    assert_eq!(frozen.mime_type(), "image/png");
    assert_eq!(frozen.viewport.dpr_milli, 2000);
    assert!(frozen.host_bytes().starts_with(b"\x89PNG"));
    assert_eq!(browser.validate_frame(shot.id), Err(Error::StaleFrame));
    damage.send(frame(17, "/9j//9k="))?;
    assert!(ready.recv_timeout(Duration::from_millis(100)).is_err());
    assert!(browser.take_latest_screencast()?.is_none());
    browser.close()?;
    let log = trace.lock().map_err(|_| "trace")?;
    assert!(log.closed);
    let acks = log
        .packets
        .iter()
        .filter(|p| p["method"] == "Page.screencastFrameAck")
        .map(|p| p["params"]["sessionId"].as_u64())
        .collect::<Option<Vec<_>>>()
        .ok_or("ack")?;
    assert_eq!(acks, [11, 12, 13, 14, 15, 16, 17]);
    assert!(
        log.packets
            .windows(2)
            .all(|p| p[0]["id"].as_u64() < p[1]["id"].as_u64())
    );
    assert_eq!(
        log.packets
            .iter()
            .filter(|p| p["method"] == "Page.stopScreencast")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn frozen_scale_is_scoped_to_the_png_and_real_resizes_still_invalidate() -> Test {
    let Fixture {
        mut browser, trace, ..
    } = open()?;
    let live = browser.capture()?;
    let frozen = browser.freeze_frame(live.id)?;
    assert_eq!(frozen.viewport.dpr_milli, 2000);
    assert_eq!(browser.capture()?.viewport, live.viewport);
    trace.lock().map_err(|_| "trace")?.wrong_size = true;
    assert_eq!(browser.capture_frozen().err(), Some(Error::Protocol));
    trace.lock().map_err(|_| "trace")?.wrong_size = false;
    let restored = browser.capture()?;
    assert_eq!(restored.viewport, live.viewport);
    trace.lock().map_err(|_| "trace")?.resize = true;
    assert_eq!(
        browser.freeze_frame(restored.id).err(),
        Some(Error::StaleFrame)
    );
    assert_eq!(
        browser.validate_frame_epoch(restored.id),
        Err(Error::StaleFrame)
    );
    trace.lock().map_err(|_| "trace")?.resize = false;
    assert_eq!(browser.capture()?.viewport, live.viewport);
    let (wake, ready) = mpsc::channel();
    browser.start_screencast(move || {
        let _ = wake.send(());
    })?;
    ready.recv_timeout(WAIT)?;
    let resumed = browser.take_latest_screencast()?.ok_or("missing JPEG")?;
    assert_eq!(resumed.viewport, live.viewport);
    browser.close()?;
    Ok(())
}

#[test]
fn frozen_png_respects_four_megapixel_limit() {
    let mut edge = hex_browser::Viewport {
        width: 1250,
        height: 800,
        dpr_milli: 1000,
    };
    assert_eq!(edge.frozen().dpr_milli, 2000);
    edge.width += 1;
    assert_eq!(edge.frozen(), edge);
}

#[test]
fn select_focus_and_guarded_navigation() -> Test {
    let Fixture {
        mut browser, trace, ..
    } = open()?;
    let point = ImagePoint {
        x: 10.,
        y: 12.,
        width: 800.,
        height: 600.,
    };
    let id = browser.capture()?.id;
    browser.click(id, point)?;
    assert_eq!(browser.key_press(id, NavKey::Enter), Err(Error::StaleFrame));
    for key in [NavKey::ArrowDown, NavKey::Enter] {
        let id = browser.capture()?.id;
        browser.key_press(id, key)?;
    }
    let id = browser.capture()?.id;
    assert_eq!(
        browser.insert_text(id, TextInput::new("hello".into())),
        Err(Error::Denied)
    );
    trace.lock().map_err(|_| "trace")?.sensitive = true;
    assert_eq!(browser.key_press(id, NavKey::Backspace), Err(Error::Denied));
    trace.lock().map_err(|_| "trace")?.sensitive = false;
    trace.lock().map_err(|_| "trace")?.change_focus = true;
    assert_eq!(browser.key_press(id, NavKey::Space), Err(Error::Denied));
    browser.close()?;
    let log = trace.lock().map_err(|_| "trace")?;
    assert!(
        log.packets
            .iter()
            .any(|p| p["method"] == "DOM.focus" && p["params"] == json!({"backendNodeId":77}))
    );
    let keys = log
        .packets
        .iter()
        .filter(|p| p["method"] == "Input.dispatchKeyEvent")
        .map(|p| &p["params"])
        .collect::<Vec<_>>();
    assert_eq!(keys.len(), 4);
    for (event, (kind, key)) in keys.iter().zip([
        ("rawKeyDown", "ArrowDown"),
        ("keyUp", "ArrowDown"),
        ("rawKeyDown", "Enter"),
        ("keyUp", "Enter"),
    ]) {
        assert_eq!(event["type"], kind);
        assert_eq!(event["key"], key);
        assert!(event.get("modifiers").is_none());
    }
    Ok(())
}

#[test]
fn lost_key_up_is_terminal() -> Test {
    let Fixture {
        mut browser, trace, ..
    } = open()?;
    trace.lock().map_err(|_| "trace")?.lost_up = true;
    let id = browser.capture()?.id;
    assert_eq!(
        browser.key_press(id, NavKey::Tab),
        Err(Error::OutcomeUnknown)
    );
    assert!(trace.lock().map_err(|_| "trace")?.closed);
    assert_eq!(browser.key_press(id, NavKey::Tab), Err(Error::Disconnected));
    Ok(())
}

#[test]
fn fix15_coalesced_scroll_and_missing_metadata_invalidate_input() -> Test {
    let mut f = open()?;
    // Both startup frames can notify before start returns. Coalesce pending wakes.
    let (wake, ready) = mpsc::sync_channel(1);
    f.browser.start_screencast(move || {
        let _ = wake.try_send(());
    })?;
    ready.recv_timeout(WAIT)?;
    let a = f.browser.take_latest_screencast()?.ok_or("start")?;
    let mut b = frame(31, "/9j//9k=");
    b["params"]["metadata"]["scrollOffsetX"] = json!(2.5);
    f.damage.send(b)?;
    f.damage.send(frame(32, "/9j/Af/Z"))?;
    ready.recv_timeout(WAIT)?;
    let latest = f.browser.take_latest_screencast()?.ok_or("latest")?;
    assert_eq!(a.scroll_offset, latest.scroll_offset);
    assert_ne!(a.id.scroll_revision(), latest.id.scroll_revision());
    let mut missing = frame(33, "/9j//9k=");
    missing["params"]["metadata"] = Value::Null;
    f.damage.send(missing)?;
    assert!(ready.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(f.browser.take_latest_screencast()?.is_none());
    assert_eq!(f.browser.validate_frame(latest.id), Err(Error::StaleFrame));
    f.browser.close()?;
    Ok(())
}

#[test]
fn exact_jpeg_limit_epoch_fence_and_close() -> Test {
    let Fixture {
        mut browser,
        trace,
        damage,
    } = open()?;
    let (wake, ready) = mpsc::channel();
    browser.start_screencast(move || {
        let _ = wake.send(());
    })?;
    ready.recv_timeout(WAIT)?;
    let initial = browser.take_latest_screencast()?.ok_or("start")?;
    std::thread::sleep(Duration::from_millis(100));
    while ready.try_recv().is_ok() {}
    let zeros = "AAAA".repeat(174_761);
    damage.send(frame(21, &format!("/9j/{zeros}/9k=")))?;
    ready.recv_timeout(WAIT)?;
    let limit = browser.take_latest_screencast()?.ok_or("512 KiB")?;
    assert_eq!(limit.host_bytes().len(), 512 * 1024);
    assert_eq!(browser.validate_frame(initial.id), Err(Error::StaleFrame));
    browser.validate_frame_epoch(initial.id)?;
    // One extra decoded byte fits in the same number of base64 characters.
    damage.send(frame(22, &format!("/9j/{zeros}Af/Z")))?;
    assert!(ready.recv_timeout(Duration::from_millis(200)).is_err());
    assert!(browser.take_latest_screencast()?.is_none());
    damage.send(json!({"sessionId":"tab","method":"DOM.documentUpdated","params":{}}))?;
    damage.send(frame(23, "/9j//9k="))?;
    ready.recv_timeout(Duration::from_millis(200))?;
    let next = browser.take_latest_screencast()?.ok_or("new epoch")?;
    assert_eq!(next.host_bytes(), &[255, 216, 255, 255, 217]);
    assert_eq!(next.id.document_epoch(), limit.id.document_epoch() + 1);
    assert_eq!(
        browser.validate_frame_epoch(limit.id),
        Err(Error::StaleFrame)
    );
    assert!(browser.take_latest_screencast()?.is_none());
    browser.close()?;
    let log = trace.lock().map_err(|_| "trace")?;
    assert!(log.closed);
    assert!(
        log.packets
            .iter()
            .any(|p| p["method"] == "Page.stopScreencast")
    );
    Ok(())
}
