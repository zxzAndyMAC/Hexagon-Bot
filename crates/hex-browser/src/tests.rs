use super::*;
use crate::{
    diagnostics::{CAPACITY, Filter, Rings},
    transport::{CdpTransport, Link},
};
use BrowserError as Error;
use base64::prelude::*;
use hex_core::{ContentTrust, DeterministicIdGen, SecretRedactor};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{Mutex, atomic::AtomicUsize},
    thread,
};

static_assertions::assert_not_impl_any!(TextInput: std::fmt::Debug, std::fmt::Display, serde::Serialize, Clone);
static_assertions::assert_not_impl_any!(Snapshot: std::fmt::Debug, std::fmt::Display, serde::Serialize);
static_assertions::assert_not_impl_any!(BrowserSession: std::fmt::Debug, std::fmt::Display, serde::Serialize, Clone);

#[derive(Default)]
struct Trace {
    methods: Mutex<Vec<String>>,
    closes: AtomicUsize,
    scroll: AtomicUsize,
    hits: Mutex<Vec<(i64, i64)>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Normal,
    WrongReply,
    Dialog,
    DisconnectWrite,
    Cancel,
    Password,
    Changed,
    WrongFrame,
    Duplicate,
    Crash,
    AfterPress,
    Timeout,
    Dirty,
    FailedCleanup,
    DeniedProtocol,
}

#[derive(Default)]
struct Fake {
    mode: Mode,
    queue: VecDeque<Value>,
    trace: Arc<Trace>,
    token: OpenCancel,
    width: u32,
    height: u32,
    lost: bool,
    history: usize,
}

fn filter() -> Filter {
    let mut redactor = SecretRedactor::new();
    redactor.register_canary("fixture-marker");
    Filter(redactor)
}
fn id(seed: u64) -> SessionId {
    SessionId::generate(&mut DeterministicIdGen::new(1_700_000_000_000, seed))
}
fn point() -> ImagePoint {
    ImagePoint {
        x: 41.0,
        y: 63.0,
        width: 1600.0,
        height: 1200.0,
    }
}
fn launch(fake: Fake, gate: Arc<AtomicBool>) -> Result<BrowserSession> {
    let cancel = fake.token.clone();
    let link = Link::start(move || Ok(fake), filter(), &cancel, gate)?;
    BrowserSession::attach(link, id(1))
}
fn open(mode: Mode) -> Result<(BrowserSession, Arc<Trace>)> {
    let fake = Fake {
        mode,
        ..Fake::default()
    };
    let trace = fake.trace.clone();
    Ok((launch(fake, Arc::default())?, trace))
}

impl Fake {
    fn event(&mut self, method: &str, params: Value) {
        self.queue
            .push_back(json!({"sessionId":"own","method":method,"params":params}));
    }
    fn png(&self) -> Result<String> {
        let mut bytes = Vec::new();
        {
            let encoder = png::Encoder::new(&mut bytes, self.width, self.height);
            let mut writer = encoder.write_header().map_err(|_| Error::Protocol)?;
            writer
                .write_image_data(&vec![1; (self.width * self.height) as usize])
                .map_err(|_| Error::Protocol)?;
        }
        Ok(BASE64_STANDARD.encode(bytes))
    }
}
impl CdpTransport for Fake {
    fn send(&mut self, mut packet: Value) -> Result<()> {
        let method = packet["method"].as_str().ok_or(Error::Protocol)?.to_owned();
        self.trace
            .methods
            .lock()
            .map_err(|_| Error::Protocol)?
            .push(method.clone());
        let params = &packet["params"];
        let mode = self.mode;
        if method.starts_with("Target.") {
            assert!(packet.get("sessionId").is_none());
        } else {
            assert_eq!(packet["sessionId"], "own");
        }
        // Closed allowlist. A new operation requires an explicit review here.
        let result = match method.as_str() {
            "Target.getTargets" => {
                if mode == Mode::Cancel {
                    self.token.cancel();
                    return Ok(());
                }
                let target =
                    json!({"type":"page","targetId":"mine","attached":false,"url":"about:blank"});
                if mode == Mode::Duplicate {
                    json!({"targetInfos":[target,target]})
                } else {
                    json!({"targetInfos":[target]})
                }
            }
            "Target.attachToTarget" => {
                assert_eq!(params["targetId"], "mine");
                json!({"sessionId":"own"})
            }
            "Page.enable"
            | "DOM.enable"
            | "Log.enable"
            | "Page.setLifecycleEventsEnabled"
            | "Network.enable" => json!({}),
            "Runtime.enable" => {
                self.queue
                    .push_back(json!({"sessionId":"foreign","method":"Inspector.targetCrashed"}));
                if mode == Mode::Dialog {
                    self.event(
                        "Page.javascriptDialogOpening",
                        json!({"message":"fixture-marker"}),
                    );
                }
                json!({})
            }
            "Page.handleJavaScriptDialog" => {
                assert_eq!(params["accept"], false);
                json!({})
            }
            "Emulation.setDeviceMetricsOverride" => {
                let scale = params["deviceScaleFactor"]
                    .as_f64()
                    .ok_or(Error::Protocol)?;
                self.width = (params["width"].as_f64().ok_or(Error::Protocol)? * scale) as u32;
                self.height = (params["height"].as_f64().ok_or(Error::Protocol)? * scale) as u32;
                json!({})
            }
            "Page.getFrameTree" => {
                json!({"frameTree":{"frame":{"id":"main","loaderId":"L","url":"https://example.test/hidden?q=1"}}})
            }
            "Page.getLayoutMetrics" => {
                json!({"cssVisualViewport":{"offsetX":0,"offsetY":0,"scale":1},"cssLayoutViewport":{"pageX":4,"pageY":self.trace.scroll.load(Ordering::Acquire)}})
            }
            "Page.captureScreenshot" => {
                assert_eq!(params["format"], "png");
                if mode == Mode::Crash {
                    self.event("Inspector.targetCrashed", json!({}));
                }
                if mode == Mode::Changed {
                    self.event("Page.navigatedWithinDocument", json!({}));
                }
                json!({"data":self.png()?})
            }
            "DOM.getNodeForLocation" => {
                self.trace.hits.lock().map_err(|_| Error::Protocol)?.push((
                    params["x"].as_i64().ok_or(Error::Protocol)?,
                    params["y"].as_i64().ok_or(Error::Protocol)?,
                ));
                json!({"backendNodeId":12,"frameId":if mode==Mode::WrongFrame {"other"}else{"main"}})
            }
            "DOM.getBoxModel" => json!({"model":{"border":[10,10,120,10,120,45,10,45]}}),
            "DOM.describeNode" if params.get("nodeId").is_some() => {
                json!({"node":{"localName":"input","attributes":["type",if mode==Mode::Password {"password"}else{"text"}]}})
            }
            "DOM.describeNode" => {
                json!({"node":{"localName":"button","nodeType":1,"backendNodeId":12,"attributes":["type","button","value","fixture-marker","role","fixture-marker"]}})
            }
            "Accessibility.getPartialAXTree" => {
                json!({"nodes":[{"backendDOMNodeId":12,"ignored":false,"role":{"value":"button"},"name":{"value":if mode==Mode::Dirty {"fixture-marker"}else{"Save"}}}]})
            }
            "DOM.getDocument" => json!({"root":{"nodeId":1}}),
            "DOM.querySelector" => {
                assert_eq!(params["selector"], ":focus");
                json!({"nodeId":2})
            }
            "Input.insertText" => json!({}),
            "Input.dispatchMouseEvent" => {
                if mode == Mode::AfterPress {
                    self.event(
                        "Page.frameNavigated",
                        json!({"frame":{"id":"main","loaderId":"L"}}),
                    );
                }
                json!({})
            }
            "Page.getNavigationHistory" => {
                json!({"currentIndex":self.history,"entries":[{"id":1,"url":"https://example.test/1"},{"id":2,"url":"https://example.test/2"}]})
            }
            "Page.navigate" | "Page.navigateToHistoryEntry" | "Page.reload" => {
                if method == "Page.navigateToHistoryEntry" {
                    self.history = usize::from(params["entryId"] == 2);
                } else if method == "Page.navigate" {
                    assert_eq!(params["frameId"], "main");
                    self.history = 1;
                }
                if mode == Mode::DisconnectWrite {
                    self.lost = true;
                    return Ok(());
                }
                if mode == Mode::Timeout {
                    return Ok(());
                }
                self.event(
                    "Page.frameNavigated",
                    json!({"frame":{"id":"main","loaderId":"L"}}),
                );
                self.event(
                    "Page.lifecycleEvent",
                    json!({"name":"load","loaderId":"L","frameId":"main"}),
                );
                json!({"loaderId":"L","frameId":"main"})
            }
            _ => return Err(Error::Denied),
        };
        let mut reply = json!({"id":packet["id"].take(),"result":result});
        if packet.get("sessionId").is_some() {
            reply["sessionId"] = json!("own");
        }
        if mode == Mode::DeniedProtocol && method == "Page.getLayoutMetrics" {
            reply["error"] = json!({"message":"fixture-marker"});
        }
        if mode == Mode::WrongReply {
            reply["id"] = json!(999);
        }
        if method == "Page.handleJavaScriptDialog" {
            self.queue.push_front(reply);
        } else {
            self.queue.push_back(reply);
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Option<Value>> {
        if self.lost {
            return Err(Error::Disconnected);
        }
        if self.queue.is_empty() {
            thread::sleep(std::time::Duration::from_micros(100));
        }
        Ok(self.queue.pop_front())
    }
    fn shutdown(&mut self) -> Result<()> {
        self.trace.closes.fetch_add(1, Ordering::AcqRel);
        if self.mode == Mode::FailedCleanup {
            return Err(Error::CleanupUnconfirmed);
        }
        Ok(())
    }
}

#[test]
fn css_overlay_is_observation_only() -> Result<()> {
    let (mut b, trace) = open(Mode::Normal)?;
    assert_eq!(b.check_ready(&id(2)), Err(Error::Denied));
    b.set_viewport(Viewport {
        dpr_milli: 2000,
        ..Viewport::default()
    })?;
    trace.scroll.store(80, Ordering::Release);
    let frame = b.capture()?;
    let a = b.annotate(frame.id, point(), "Check this")?;
    assert_eq!(a.core.trust(), ContentTrust::UntrustedWebContent);
    assert!(!a.core.auto_send_allowed() && !a.core.auto_authorize_allowed());
    assert_eq!(a.core.bbox.x_milli_px, 10000);
    assert_eq!(a.core.viewport_dpr_milli, 2000);
    assert_eq!((a.page_x, a.page_y), (24, 111));
    assert_eq!(a.core.url, "https://example.test");
    assert_eq!(a.core.user_note, "Check this");
    assert_eq!(a.role.as_deref(), Some("button"));
    assert_eq!(a.name.as_deref(), Some("Save"));
    assert_eq!(a.attributes, vec![("type".into(), "button".into())]);
    assert!(!format!("{a:?}").contains("fixture-marker"));
    assert!(a.timestamp_ms > 0);
    assert_eq!(
        *trace.hits.lock().map_err(|_| Error::Protocol)?,
        [(24, 111)]
    );
    for x in [-1.0, 1600.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            b.annotate(frame.id, ImagePoint { x, ..point() }, "").err(),
            Some(Error::InvalidInput)
        );
    }
    assert_eq!(
        b.annotate(frame.id, point(), "fixture-marker").err(),
        Some(Error::Denied)
    );
    trace.scroll.store(90, Ordering::Release);
    assert_eq!(
        b.annotate(frame.id, point(), "").err(),
        Some(Error::StaleFrame)
    );
    assert!(
        trace
            .methods
            .lock()
            .map_err(|_| Error::Protocol)?
            .iter()
            .all(|s| !s.starts_with("Input."))
    );
    Ok(())
}

#[test]
fn replay_dialog_out_of_order_and_navigation() -> Result<()> {
    let (mut b, trace) = open(Mode::Dialog)?;
    let first = b.capture()?;
    let second = b.capture()?;
    assert_eq!(b.click(first.id, point()), Err(Error::StaleFrame));
    b.navigate("https://example.test/page")?;
    assert_eq!(
        b.annotate(second.id, point(), "").err(),
        Some(Error::StaleFrame)
    );
    b.back()?;
    b.forward()?;
    b.reload()?;
    let frame = b.capture()?;
    b.click(frame.id, point())?;
    assert_eq!(b.click(frame.id, point()), Err(Error::StaleFrame));
    let frame = b.capture()?;
    b.insert_text(frame.id, TextInput::new("hello".into()))?;
    let frame = b.capture()?;
    b.scroll(frame.id, point(), 0, 44)?;
    b.close()?;
    b.close()?;
    assert_eq!(b.check_ready(&id(1)), Err(Error::Disconnected));
    assert_eq!(trace.closes.load(Ordering::Acquire), 1);
    let methods = trace.methods.lock().map_err(|_| Error::Protocol)?;
    assert_eq!(
        methods
            .iter()
            .filter(|s| s.as_str() == "Page.handleJavaScriptDialog")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn reject_stale_frames_and_cross_target_reuse() -> Result<()> {
    let (mut b, _) = open(Mode::WrongFrame)?;
    let frame = b.capture()?;
    assert_eq!(
        b.annotate(frame.id, point(), "").err(),
        Some(Error::StaleFrame)
    );
    let (mut other, _) = open(Mode::Normal)?;
    let _ = other.capture()?;
    assert_eq!(other.click(frame.id, point()), Err(Error::StaleFrame));
    let (mut changed, _) = open(Mode::Changed)?;
    assert_eq!(changed.capture().err(), Some(Error::StaleFrame));
    Ok(())
}

#[test]
fn invalid_or_sensitive_input_never_dispatched() -> Result<()> {
    let (mut b, trace) = open(Mode::Password)?;
    for u in [
        "file:///tmp",
        "data:,hi",
        "about:blank",
        "http://a:b@example.test",
        "https://host/?token=x",
        "https://host/%74oken",
        "https://example.test/%256bey",
        "https://example.test/fixture-marker",
        "https://host:0",
        "https://bad\nhost",
    ] {
        assert!(b.navigate(u).is_err());
    }
    assert!(
        b.set_viewport(Viewport {
            width: 0,
            ..Viewport::default()
        })
        .is_err()
    );
    let f = b.capture()?;
    for raw in [
        "fixture-marker",
        "Bearer short",
        "abc",
        "secret",
        "cookie",
        "password",
        "",
    ] {
        assert_eq!(
            b.insert_text(f.id, TextInput::new(raw.into())),
            Err(Error::Denied)
        );
    }
    assert_eq!(
        b.scroll(f.id, point(), i32::MIN, 0),
        Err(Error::InvalidInput)
    );
    assert!(
        trace
            .methods
            .lock()
            .map_err(|_| Error::Protocol)?
            .iter()
            .all(|s| !s.starts_with("Input.") && s != "Page.navigate")
    );
    let (mut dirty, _) = open(Mode::Dirty)?;
    let f = dirty.capture()?;
    let a = dirty.annotate(f.id, point(), "")?;
    assert!(a.name.is_none());
    assert!(!format!("{a:?}").contains("fixture-marker"));
    Ok(())
}

#[test]
fn cancellation_ambiguity_malformed_reply_disconnect_and_drop_reap_once() -> Result<()> {
    for (mode, expected) in [
        (Mode::Cancel, Error::Cancelled),
        (Mode::WrongReply, Error::Disconnected),
        (Mode::Duplicate, Error::Denied),
    ] {
        let fake = Fake {
            mode,
            ..Fake::default()
        };
        let trace = fake.trace.clone();
        assert_eq!(launch(fake, Arc::default()).err(), Some(expected));
        assert_eq!(trace.closes.load(Ordering::Acquire), 1);
    }
    let (b, trace) = open(Mode::Normal)?;
    drop(b);
    assert_eq!(trace.closes.load(Ordering::Acquire), 1);
    let (mut b, trace) = open(Mode::Crash)?;
    assert_eq!(b.capture().err(), Some(Error::Disconnected));
    b.close()?;
    assert_eq!(trace.closes.load(Ordering::Acquire), 1);
    Ok(())
}

#[test]
fn uncertain_writes_are_terminal() -> Result<()> {
    for mode in [Mode::DisconnectWrite, Mode::Timeout] {
        let (mut b, trace) = open(mode)?;
        assert_eq!(
            b.navigate("https://example.test"),
            Err(Error::OutcomeUnknown)
        );
        assert_eq!(b.navigate("https://example.test"), Err(Error::Disconnected));
        assert_eq!(
            trace
                .methods
                .lock()
                .map_err(|_| Error::Protocol)?
                .iter()
                .filter(|s| s.as_str() == "Page.navigate")
                .count(),
            1
        );
        assert_eq!(trace.closes.load(Ordering::Acquire), 1);
    }
    let (mut b, _) = open(Mode::AfterPress)?;
    let f = b.capture()?;
    assert_eq!(b.click(f.id, point()), Err(Error::OutcomeUnknown));
    Ok(())
}

#[test]
fn rings_redact_at_ingress_and_on_export() {
    let f = filter();
    let mut rings = Rings::default();
    for i in 0..CAPACITY + 2 {
        rings.collect(
            &f,
            "Runtime.consoleAPICalled",
            &json!({"timestamp":i,"type":"debug","args":[{"type":"string","value":"ok"}]}),
        );
        rings.collect(&f,"Network.requestWillBeSent",&json!({"requestId":i.to_string(),"timestamp":0,
            "request":{"method":"GET","url":"https://example.test/private?token=a","headers":{"Authorization":"Bearer fixture-marker"}}}));
    }
    rings.collect(
        &f,
        "Log.entryAdded",
        &json!({"entry":{"level":"error","text":"fixture-marker","timestamp":42}}),
    );
    rings.collect(&f,"Network.loadingFailed",&json!({"requestId":(CAPACITY+1).to_string(),"timestamp":0.5,"errorText":"Cookie: fixture-marker"}));
    rings.collect(&f,"Network.responseReceived",&json!({"requestId":CAPACITY.to_string(),"timestamp":0.2,
        "response":{"status":200,"mimeType":"text/plain","headers":{"Set-Cookie":"fixture-marker"}}}));
    let view = rings.export(&Filter(SecretRedactor::new()));
    assert_eq!(view.console.len(), CAPACITY);
    assert_eq!(view.console[0].timestamp_ms, 3);
    assert_eq!(view.network.len(), CAPACITY);
    assert_eq!(view.network[CAPACITY - 1].elapsed_ms, Some(500));
    assert_eq!(view.network[CAPACITY - 2].status, Some(200));
    assert!(view.network.iter().all(|e| e.url.is_empty()));
    let printed = format!("{:?}{:?}", view.console, view.network);
    for blocked in ["marker", "Cookie", "Bearer", "Authorization", "token"] {
        assert!(!printed.contains(blocked));
    }
    let mut changed = filter();
    changed.0.register_canary("ok");
    assert_eq!(rings.export(&changed).console.len(), 1);
}

#[test]
fn cleanup_failure_keeps_driver_quarantined() -> Result<()> {
    let gate = Arc::default();
    let mut live = launch(
        Fake {
            mode: Mode::FailedCleanup,
            ..Fake::default()
        },
        Arc::clone(&gate),
    )?;
    assert_eq!(
        launch(Fake::default(), gate.clone()).err(),
        Some(Error::Busy)
    );
    assert_eq!(live.close(), Err(Error::CleanupUnconfirmed));
    assert_eq!(launch(Fake::default(), gate).err(), Some(Error::Busy));
    Ok(())
}

#[test]
fn precancel_and_protocol_errors_are_opaque() -> Result<()> {
    let fake = Fake::default();
    fake.token.cancel();
    let trace = fake.trace.clone();
    assert_eq!(launch(fake, Arc::default()).err(), Some(Error::Cancelled));
    assert_eq!(trace.closes.load(Ordering::Acquire), 0);
    let (mut b, _) = open(Mode::DeniedProtocol)?;
    assert_eq!(b.capture().err(), Some(Error::Protocol));
    Ok(())
}
