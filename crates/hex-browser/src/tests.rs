use super::*;
use crate::{
    diagnostics::{CAPACITY, Filter, Rings},
    transport::{CdpTransport, Gate, Link, Opening},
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
    next_tree_event: Mutex<Option<&'static str>>,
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
    SameDocument,
    OldLoader,
    EarlyLoad,
    ChildLoad,
    WrongLoad,
    HistoryFragment,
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
    refreshed: bool,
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
fn launch(fake: Fake, gate: Arc<Gate>) -> Result<BrowserSession> {
    let cancel = fake.token.clone();
    let link = Link::start(move |_| Ok(fake), filter(), Opening::new(&cancel), gate)?;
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
                // Deliver the event before this reply, without racing the pump.
                let event = self
                    .trace
                    .next_tree_event
                    .lock()
                    .map_err(|_| Error::Protocol)?
                    .take();
                if let Some(method) = event {
                    self.event(method, json!({"frameId":"main"}));
                }
                json!({"frameTree":{"frame":{"id":"main","loaderId":if self.refreshed {"new"} else {"L"},"url":"https://example.test/hidden?q=1"}}})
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
                if mode == Mode::SameDocument || mode == Mode::HistoryFragment {
                    self.event("Page.navigatedWithinDocument", json!({"frameId":"main"}));
                } else {
                    self.refreshed = method == "Page.reload" && mode != Mode::OldLoader;
                    let loader = if self.refreshed { "new" } else { "L" };
                    let load = json!({"name":"load","loaderId":if mode==Mode::WrongLoad {"L"}else{loader},"frameId":if mode==Mode::ChildLoad {"child"} else {"main"}});
                    if mode == Mode::EarlyLoad {
                        self.event("Page.lifecycleEvent", load.clone());
                    }
                    self.event(
                        "Page.frameNavigated",
                        json!({"frame":{"id":"main","loaderId":loader}}),
                    );
                    if mode != Mode::EarlyLoad {
                        self.event("Page.lifecycleEvent", load);
                    }
                }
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

const OBSERVE: &[&str] = &["Page.getFrameTree", "Page.getLayoutMetrics"];

impl Trace {
    fn assert_validation(
        &self,
        session: &mut BrowserSession,
        frame: FrameId,
        expected: Result<()>,
        methods: &[&str],
    ) -> Result<()> {
        self.methods.lock().map_err(|_| Error::Protocol)?.clear();
        assert_eq!(session.validate_frame(frame), expected);
        assert_eq!(*self.methods.lock().map_err(|_| Error::Protocol)?, methods);
        Ok(())
    }
}

#[test]
fn validate_frame_observes_each_read_and_invalidates_on_scroll() -> Result<()> {
    let (mut b, trace) = open(Mode::Normal)?;
    let frame = b.capture()?.id;
    trace.assert_validation(&mut b, frame, Ok(()), OBSERVE)?;
    trace.assert_validation(&mut b, frame, Ok(()), OBSERVE)?;
    trace.scroll.store(1, Ordering::Release);
    trace.assert_validation(&mut b, frame, Err(Error::StaleFrame), OBSERVE)?;
    trace.scroll.store(0, Ordering::Release);
    trace.assert_validation(&mut b, frame, Err(Error::StaleFrame), &[])
}

#[test]
fn validate_frame_rejects_other_targets_old_ids_and_explicit_navigation() -> Result<()> {
    let (mut b, trace) = open(Mode::Normal)?;
    let first = b.capture()?.id;
    let wrong_session = FrameId {
        session: id(2),
        ..first
    };
    trace.assert_validation(&mut b, wrong_session, Err(Error::StaleFrame), &[])?;
    let (mut other, _) = open(Mode::Normal)?;
    let foreign = other.capture()?.id;
    assert_ne!(foreign.target_generation(), first.target_generation());
    assert_eq!(foreign.session(), first.session());
    assert_eq!(foreign.document_epoch(), first.document_epoch());
    assert_eq!(foreign.sequence(), first.sequence());
    trace.assert_validation(&mut b, foreign, Err(Error::StaleFrame), &[])?;
    trace.assert_validation(&mut b, first, Ok(()), OBSERVE)?;
    let latest = b.capture()?.id;
    trace.assert_validation(&mut b, first, Err(Error::StaleFrame), &[])?;
    trace.assert_validation(&mut b, latest, Ok(()), OBSERVE)?;
    b.navigate("https://example.test/page")?;
    trace.assert_validation(&mut b, latest, Err(Error::StaleFrame), &[])
}

#[test]
fn validate_frame_detects_same_document_navigation_during_read() -> Result<()> {
    let (mut b, trace) = open(Mode::Normal)?;
    let old = b.capture()?.id;
    *trace.next_tree_event.lock().map_err(|_| Error::Protocol)? =
        Some("Page.navigatedWithinDocument");
    trace.assert_validation(&mut b, old, Err(Error::StaleFrame), &["Page.getFrameTree"])?;
    trace.assert_validation(&mut b, old, Err(Error::StaleFrame), &[])?;
    let new = b.capture()?.id;
    assert_eq!(new.target_generation(), old.target_generation());
    assert_eq!(new.document_epoch(), old.document_epoch() + 1);
    trace.assert_validation(&mut b, new, Ok(()), OBSERVE)
}

#[test]
fn validate_frame_rejects_navigation_in_progress() -> Result<()> {
    let (mut b, trace) = open(Mode::Normal)?;
    let frame = b.capture()?.id;
    *trace.next_tree_event.lock().map_err(|_| Error::Protocol)? =
        Some("Page.frameStartedNavigating");
    trace.assert_validation(
        &mut b,
        frame,
        Err(Error::StaleFrame),
        &["Page.getFrameTree"],
    )?;
    assert_eq!(b.capture().err(), Some(Error::StaleFrame));
    Ok(())
}

#[test]
fn validate_frame_reports_disconnect_during_observation_and_afterwards() -> Result<()> {
    let (mut b, trace) = open(Mode::Normal)?;
    let frame = b.capture()?.id;
    *trace.next_tree_event.lock().map_err(|_| Error::Protocol)? = Some("Inspector.detached");
    trace.assert_validation(
        &mut b,
        frame,
        Err(Error::Disconnected),
        &["Page.getFrameTree"],
    )?;
    trace.assert_validation(&mut b, frame, Err(Error::Disconnected), &[])
}

#[test]
fn validate_frame_checks_closed_link_before_missing_frame() -> Result<()> {
    let (mut b, trace) = open(Mode::Normal)?;
    let frame = b.capture()?.id;
    b.close()?;
    trace.assert_validation(&mut b, frame, Err(Error::Disconnected), &[])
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
    assert!(
        view.network
            .iter()
            .all(|e| { e.url == "https://example.test/private?token=[REDACTED]" })
    );
    let printed = format!("{:?}{:?}", view.console, view.network);
    for blocked in ["marker", "Cookie", "Bearer", "Authorization", "token=a"] {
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
    assert_eq!(
        launch(Fake::default(), gate).err(),
        Some(Error::CleanupUnconfirmed)
    );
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

#[test]
fn regression_reload_requires_a_new_commit_and_matching_load() -> Result<()> {
    for mode in [
        Mode::SameDocument,
        Mode::OldLoader,
        Mode::EarlyLoad,
        Mode::ChildLoad,
        Mode::WrongLoad,
    ] {
        let (mut b, trace) = open(mode)?;
        assert_eq!(b.reload(), Err(Error::OutcomeUnknown));
        assert_eq!(b.reload(), Err(Error::Disconnected));
        assert_eq!(
            trace
                .methods
                .lock()
                .map_err(|_| Error::Protocol)?
                .iter()
                .filter(|s| s.as_str() == "Page.reload")
                .count(),
            1
        );
    }
    let (mut b, _) = open(Mode::HistoryFragment)?;
    b.forward()?;
    b.back()?;
    Ok(())
}

#[test]
fn regression_redirects_close_each_hop_before_reusing_id() {
    let f = filter();
    let mut rings = Rings::default();
    let mut event = |method: &str, p: Value| rings.collect(&f, method, &p);
    let send = "Network.requestWillBeSent";
    event(
        send,
        json!({"requestId":"A","timestamp":1,"request":{"url":"https://one.test/path","method":"POST"}}),
    );
    for (time, status, mime) in [(2, 302, "text/html"), (3, 307, "fixture-marker")] {
        event(
            send,
            json!({"requestId":"A","timestamp":time,"redirectResponse":{"status":status,"mimeType":mime,"headers":{"Authorization":"fixture-marker"}},"request":{"url":"https://two.test/?token=x","method":"GET"}}),
        );
    }
    event(
        "Network.responseReceived",
        json!({"requestId":"A","timestamp":2.5,"response":{"status":222}}),
    );
    event(
        "Network.loadingFailed",
        json!({"requestId":"A","timestamp":3.5,"errorText":"aborted"}),
    );
    event(
        "Network.responseReceived",
        json!({"requestId":"A","timestamp":4,"response":{"status":200}}),
    );
    let entries = rings.export(&Filter(SecretRedactor::new())).network;
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].status, Some(302));
    assert_eq!(entries[0].mime.as_deref(), Some("text/html"));
    assert_eq!(entries[0].elapsed_ms, Some(1000));
    assert_eq!(entries[1].status, Some(307));
    assert_eq!(entries[1].mime, None);
    assert_eq!(entries[1].elapsed_ms, Some(1000));
    assert_eq!(entries[2].status, None);
    assert_eq!(entries[2].failed_error.as_deref(), Some("aborted"));
    assert_eq!(entries[2].elapsed_ms, Some(500));
    assert_eq!(entries[2].url, "https://two.test/?token=[REDACTED]");
}

#[test]
fn regression_console_primitives_and_split_secrets() {
    let f = filter();
    let mut rings = Rings::default();
    for args in [
        json!([{"type":"string","value":"items"},{"type":"number","value":4},{"type":"boolean","value":true},{"type":"object","subtype":"null","value":null},{"type":"undefined"}]),
        json!([{"type":"string","value":"fixture-"},{"type":"string","value":"marker"}]),
        json!([{"type":"string","value":"Bea"},{"type":"string","value":"rer abc"}]),
        json!([{"type":"object","description":"fixture-marker","value":{"other":"fixture-marker"}}]),
    ] {
        rings.collect(
            &f,
            "Runtime.consoleAPICalled",
            &json!({"timestamp":42,"type":"log","args":args}),
        );
    }
    let entries = rings.export(&Filter(SecretRedactor::new())).console;
    assert_eq!(
        entries.front().map(|e| e.text.as_str()),
        Some("items 4 true null undefined")
    );
    assert!(entries.iter().skip(1).all(|e| e.text == "Message omitted"));
}

#[test]
fn regression_deadline_does_not_wait_on_blocked_preparation() -> Result<()> {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    let (resume, wait) = mpsc::channel();
    let (late, seen) = mpsc::channel();
    let gate = Arc::<Gate>::default();
    let mut opening = Opening::new(&OpenCancel::default());
    let start = Instant::now();
    opening.until = start + Duration::from_millis(250);
    let answer = Link::start(
        move |budget| {
            wait.recv().map_err(|_| Error::Disconnected)?;
            budget.spawn(|| {
                let _ = late.send(());
                Ok(Fake::default())
            })
        },
        filter(),
        opening,
        gate.clone(),
    );
    let elapsed = start.elapsed();
    assert_eq!(answer.err(), Some(Error::Timeout));
    assert!(
        elapsed < Duration::from_secs(1),
        "drain extended open deadline"
    );
    assert_eq!(
        launch(Fake::default(), gate.clone()).err(),
        Some(Error::Busy)
    );
    resume.send(()).map_err(|_| Error::Disconnected)?;
    gate.confirm()?;
    assert!(seen.try_recv().is_err(), "spawn after timeout");
    launch(Fake::default(), gate)?.close()?;
    Ok(())
}

#[test]
fn regression_plain_text_box_rejects_sensitive_text() -> Result<()> {
    let (mut browser, trace) = open(Mode::Normal)?;
    let frame = browser.capture()?;
    for secret in [
        "fixture-marker",
        "Bearer abc",
        "password=foo",
        "123456",
        "api_key=foo",
        "Cookie: sid",
    ] {
        assert_eq!(
            browser.insert_text(frame.id, TextInput::new(secret.to_owned())),
            Err(Error::Denied)
        );
    }
    browser.insert_text(frame.id, TextInput::new("ordinary".into()))?;
    assert_eq!(
        trace
            .methods
            .lock()
            .map_err(|_| Error::Protocol)?
            .iter()
            .filter(|s| s.as_str() == "Input.insertText")
            .count(),
        1
    );
    Ok(())
}

#[test]
fn regression_redirect_eviction_duplicate_and_unsafe_next_request() {
    let filter = filter();
    let mut r = Rings::default();
    let start = "Network.requestWillBeSent";
    let first = json!({"requestId":"chain","timestamp":0,"request":{"method":"GET","url":"https://one.test/"}});
    r.collect(&filter, start, &first);
    for i in 0..CAPACITY {
        r.collect(
            &filter,
            start,
            &json!({"requestId":i.to_string(),"timestamp":0,"request":{"method":"GET"}}),
        );
    }
    r.collect(
        &filter,
        "Network.loadingFailed",
        &json!({"requestId":"chain","timestamp":1,"errorText":"orphan"}),
    );
    let next = json!({"requestId":"chain","timestamp":2,"request":{"method":"GET","url":"https://two.test/"},
        "redirectResponse":{"status":301,"mimeType":"text/html"}});
    r.collect(&filter, start, &next);
    r.collect(&filter, start, &next);
    r.collect(&filter,start,&json!({"requestId":"chain","timestamp":1,"redirectResponse":{"status":303},"request":{"method":"POST"}}));
    r.collect(&filter,start,&json!({"requestId":"chain","timestamp":3,"redirectResponse":{"status":308},"request":{"method":"fixture-marker"}}));
    r.collect(
        &filter,
        "Network.loadingFailed",
        &json!({"requestId":"chain","timestamp":4,"errorText":"late"}),
    );
    let entries = r.export(&Filter(SecretRedactor::new())).network;
    assert_eq!(entries.len(), CAPACITY);
    let last = &entries[CAPACITY - 1];
    assert_eq!(last.request_id, format!("r{}", CAPACITY + 2));
    assert_eq!(last.status, Some(308));
    assert_eq!(last.elapsed_ms, Some(1000));
    assert!(entries.iter().all(|e| e.failed_error.is_none()));
    assert!(
        entries
            .iter()
            .take(CAPACITY - 1)
            .all(|e| e.status.is_none())
    );
}

#[test]
fn regression_claim_timeout_retains_worker_until_shutdown_is_confirmed() -> Result<()> {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    struct Stalled {
        request: mpsc::Sender<()>,
        finish: mpsc::Receiver<Result<()>>,
    }
    impl CdpTransport for Stalled {
        fn send(&mut self, _packet: Value) -> Result<()> {
            self.request.send(()).map_err(|_| Error::Disconnected)
        }
        fn receive(&mut self) -> Result<Option<Value>> {
            thread::sleep(Duration::from_millis(1));
            Ok(None)
        }
        fn shutdown(&mut self) -> Result<()> {
            self.finish.recv().map_err(|_| Error::CleanupUnconfirmed)?
        }
    }
    for outcome in [Ok(()), Err(Error::CleanupUnconfirmed)] {
        let gate = Arc::<Gate>::default();
        let (tx, rx) = mpsc::channel();
        let (release, finish) = mpsc::channel();
        let mut opening = Opening::new(&OpenCancel::default());
        let start = Instant::now();
        opening.until = start + Duration::from_millis(250);
        let link = Link::start(
            move |_| {
                Ok(Stalled {
                    request: tx,
                    finish,
                })
            },
            filter(),
            opening,
            gate.clone(),
        )?;
        assert_eq!(
            BrowserSession::attach(link, id(1)).err(),
            Some(Error::Timeout)
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(rx.try_recv().is_ok());
        assert_eq!(
            launch(Fake::default(), gate.clone()).err(),
            Some(Error::Busy)
        );
        release.send(outcome).map_err(|_| Error::Disconnected)?;
        assert_eq!(gate.confirm(), outcome);
        assert_eq!(launch(Fake::default(), gate).err(), outcome.err());
    }
    Ok(())
}

#[test]
fn regression_cancel_while_preparing_prevents_spawn() -> Result<()> {
    use std::sync::mpsc;
    let signal = OpenCancel::default();
    let opening = Opening::new(&signal);
    let (begun, started) = mpsc::channel();
    let (resume, waiting) = mpsc::channel();
    let (attempt, seen) = mpsc::channel();
    let gate = Arc::<Gate>::default();
    let controller = gate.clone();
    let handle = thread::spawn(move || {
        Link::start(
            move |budget| {
                begun.send(()).map_err(|_| Error::Disconnected)?;
                waiting.recv().map_err(|_| Error::Disconnected)?;
                budget.spawn(|| {
                    let _ = attempt.send(());
                    Ok(Fake::default())
                })
            },
            filter(),
            opening,
            controller,
        )
        .err()
    });
    started.recv().map_err(|_| Error::Disconnected)?;
    signal.cancel();
    resume.send(()).map_err(|_| Error::Disconnected)?;
    assert_eq!(
        handle.join().map_err(|_| Error::Disconnected)?,
        Some(Error::Cancelled)
    );
    assert!(seen.try_recv().is_err());
    gate.confirm()
}

#[test]
fn diagnostics_keep_actionable_evidence_only() {
    let f = filter();
    let mut rings = Rings::default();
    for text in [
        "React missing key in private list",
        "SyntaxError: Unexpected token <",
        "before Authorization: Bearer abcd | after",
        "before cOOkie: a=bc; b=d | after",
        "before Set-Cookie: value=abc | after",
        "before X-aPI-KEY: value123 after",
        "before keychain:prod op://vault/field env:TOP SecretRef:reference after",
        "before fix\u{1b}[31mture-marker after",
        "before /api/todos?token=secret123 after",
    ] {
        rings.collect(
            &f,
            "Runtime.consoleAPICalled",
            &json!({
                "type":"warn","args":[{"type":"string","value":text}],"timestamp":1
            }),
        );
    }
    for split in 1.."fixture-marker".len() {
        let (a, b) = "fixture-marker".split_at(split);
        rings.collect(
            &f,
            "Runtime.consoleAPICalled",
            &json!({
                "type":"error", "timestamp":1, "args":[
                    {"type":"string","value":format!("before {a}")},
                    {"type":"string","value":format!("{b} after")}
                ]
            }),
        );
    }
    rings.collect(&f, "Runtime.exceptionThrown", &json!({
        "timestamp":3,"exceptionDetails":{
            "exception":{"className":"SyntaxError","description":format!("Unexpected token {}", "界".repeat(500))},
            "stackTrace":{"callFrames":[
                {"url":"http://u:p@localhost:3000/src/main.tsx?x=a#hidden","lineNumber":8,"columnNumber":2},
                {"url":"second","lineNumber":999,"columnNumber":999}
            ]}
        }
    }));
    for status in [404, 500] {
        rings.collect(&f, "Network.requestWillBeSent", &json!({
            "timestamp":1,"requestId":status.to_string(),"request":{
                "method":"GET","url":"http://u:p@localhost:3000/api/todos?token=secret123&token=two&lang=en#hidden"
            }
        }));
        rings.collect(
            &f,
            "Network.responseReceived",
            &json!({
                "timestamp":2,"requestId":status.to_string(),"response":{"status":status}
            }),
        );
    }
    let view = rings.export(&f);
    assert_eq!(view.console[0].text, "React missing key in private list");
    assert_eq!(view.console[1].text, "SyntaxError: Unexpected token <");
    for e in view.console.iter().skip(2).take(view.console.len() - 3) {
        assert!(
            e.text.contains("before") && e.text.contains("after") && e.text.contains("[REDACTED]")
        );
    }
    assert_eq!(
        view.console[8].text,
        "before /api/todos?token=[REDACTED] after"
    );
    let last = &view.console[view.console.len() - 1];
    assert!(last.text.starts_with("SyntaxError: Unexpected token"));
    assert!(
        last.text
            .ends_with("http://localhost:3000/src/main.tsx?x=[REDACTED]:9:3")
    );
    assert!(last.text.len() <= 1024);
    assert_eq!(view.network.len(), 2);
    for (e, code) in view.network.iter().zip([404, 500]) {
        assert_eq!(e.status, Some(code));
        assert_eq!(
            e.url,
            "http://localhost:3000/api/todos?token=[REDACTED]&token=[REDACTED]&lang=[REDACTED]"
        );
    }
    let exported = format!("{:?}{:?}", view.console, view.network);
    for secret in [
        "secret123",
        "fixture-",
        "marker",
        "abcd",
        "a=bc",
        "b=d",
        "value123",
        "value=abc",
        "vault",
        "TOP",
        "prod",
        "reference",
        "u:p@",
        "hidden",
        "second",
        "lang=en",
        "token=two",
    ] {
        assert!(!exported.contains(secret));
    }
}

#[test]
fn dev_traffic_is_pinned_for_each_hop_and_revocation_closes_streams() -> Result<()> {
    use std::{
        cell::{Cell, RefCell},
        net::{IpAddr, SocketAddr},
        rc::Rc,
    };
    #[derive(Default)]
    struct Registry {
        evidence: Cell<Option<DevGrant>>,
        addresses: RefCell<Vec<IpAddr>>,
        proxy: Cell<bool>,
        opens: Cell<usize>,
        live: Cell<usize>,
        bytes: Cell<usize>,
    }
    struct TestSocket(SocketAddr, Rc<Registry>);
    impl Drop for TestSocket {
        fn drop(&mut self) {
            self.1.live.set(self.1.live.get() - 1);
        }
    }
    impl DevSocket for TestSocket {
        fn direct_peer(&self) -> Option<SocketAddr> {
            (!self.1.proxy.get()).then_some(self.0)
        }
        fn submit(&mut self, _: DevHop, url: &str) -> Result<()> {
            self.1.bytes.set(self.1.bytes.get() + url.len());
            Ok(())
        }
    }
    impl DevConnector for Rc<Registry> {
        type Socket = TestSocket;
        fn grant(&self, _: SessionId, _: &str) -> Option<DevGrant> {
            self.evidence.get()
        }
        fn resolve_all(&self, _: &str) -> Result<Vec<IpAddr>> {
            Ok(self.addresses.borrow().clone())
        }
        fn connect_direct(&mut self, address: SocketAddr) -> Result<Self::Socket> {
            self.opens.set(self.opens.get() + 1);
            self.live.set(self.live.get() + 1);
            Ok(TestSocket(address, self.clone()))
        }
    }
    let owner = id(9);
    let registry = Rc::new(Registry::default());
    let mut net = DevEgress::new(owner, registry.clone());
    let origin = "http://localhost:3000";
    for grant in [
        None,
        Some(DevGrant::Control),
        Some(DevGrant::Owned(id(2), 1)),
    ] {
        registry.evidence.set(grant);
        assert_eq!(net.register(origin), Err(Error::Denied));
    }
    registry.evidence.set(Some(DevGrant::Human(owner, 1)));
    for raw in [
        "http://localhost",
        "http://127.1:3000",
        "http://localhost:0",
        "file:///tmp/a",
        "http://10.0.0.1:3000",
        "http://169.254.169.254:80",
        "http://localhost:3000@evil.test",
    ] {
        assert_eq!(net.register(raw), Err(Error::Denied));
    }
    net.register(origin)?;
    net.register("ws://127.0.0.1:3000")?;
    net.register("https://[::1]:3000")?;
    let ip = |s: &str| s.parse::<IpAddr>().map_err(|_| Error::Protocol);
    let v4 = ip("127.0.0.1")?;
    for hop in [
        DevHop::Navigation,
        DevHop::Redirect,
        DevHop::Subresource,
        DevHop::Retry,
        DevHop::WebSocket,
    ] {
        let raw = if hop == DevHop::WebSocket {
            "ws://127.0.0.1:3000"
        } else {
            origin
        };
        for bad in [
            "169.254.169.254",
            "10.0.0.1",
            "::ffff:192.168.1.1",
            "::2",
            "127.0.0.2",
        ] {
            registry.addresses.replace(vec![v4, ip(bad)?]);
            assert_eq!(net.dispatch(owner, hop, raw), Err(Error::Denied));
        }
        registry.addresses.replace(vec![v4]);
        for other in [
            "http://localhost:9222",
            "https://localhost:3000",
            "http://localhost:3001",
            "http://169.254.169.254:80",
            "http://localhost:3000.evil",
        ] {
            assert_eq!(net.dispatch(owner, hop, other), Err(Error::Denied));
        }
        assert_eq!(net.dispatch(id(2), hop, raw), Err(Error::Denied));
    }
    assert_eq!(registry.opens.get(), 0);
    registry.proxy.set(true);
    assert_eq!(
        net.dispatch(owner, DevHop::Navigation, origin),
        Err(Error::Denied)
    );
    assert_eq!((registry.bytes.get(), registry.live.get()), (0, 0));
    registry.proxy.set(false);
    net.dispatch(owner, DevHop::Navigation, origin)?;
    registry.addresses.replace(vec![ip("::1")?]);
    net.dispatch(owner, DevHop::Subresource, "https://[::1]:3000/style.css")?;
    registry.addresses.replace(vec![ip("::ffff:127.0.0.1")?]);
    net.dispatch(owner, DevHop::WebSocket, "ws://127.0.0.1:3000/hmr")?;
    assert_eq!(registry.live.get(), 1);
    let bytes = registry.bytes.get();
    assert!(bytes > 0);
    registry.addresses.replace(vec![ip("10.1.1.1")?]);
    assert_eq!(
        net.dispatch(owner, DevHop::Retry, origin),
        Err(Error::Denied)
    );
    registry.evidence.set(Some(DevGrant::Human(owner, 2)));
    assert_eq!(
        net.dispatch(owner, DevHop::Redirect, origin),
        Err(Error::Denied)
    );
    net.revoke();
    assert_eq!((registry.live.get(), registry.bytes.get()), (0, bytes));
    assert_eq!(net.register(origin), Err(Error::Denied));
    Ok(())
}
