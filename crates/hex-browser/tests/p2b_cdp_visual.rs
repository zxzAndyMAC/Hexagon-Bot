//! Offline CDP text frames through the real DevCdpTransport -> Link -> Pump.
//! The fixture has no page runtime. Only the explicitly listed commands work.
#![forbid(unsafe_code)]

use base64::prelude::*;
use hex_browser::*;
use hex_core::{
    BrushKind, BrushStroke, ContentTrust, CursorKind, CursorSample, DeterministicIdGen,
    KeyframeReason, SecretRedactor, SemanticKeyframe, SessionId, sha256,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

type Result<T = ()> = std::result::Result<T, BrowserError>;
use BrowserError as Error;
const ORIGIN: &str = "http://127.0.0.1:3456";
const CSP: &str = "default-src 'none'; script-src 'none'; style-src 'self'";
const SECRET: &str = "fixture-marker";
const SHEET: &str = "/* 💬 */ .item1 {\n color: red; padding: 2px } .item2 {color: blue;}";
const INLINE: &str = "opacity: 0.7;";
const BLOCKED: &[&str] = &[
    "Runtime.evaluate",
    "Runtime.callFunctionOn",
    "Page.setBypassCSP",
    "Page.addScript",
    "DOM.setAttribute",
    "DOM.setOuterHTML",
    "DOM.setNode",
    "DOM.copyTo",
    "DOM.moveTo",
    "CSS.addRule",
    "CSS.createStyleSheet",
    "CSS.setStyleSheetText",
];

#[test]
fn source_has_no_page_execution_or_injection() -> std::io::Result<()> {
    fn scan(dir: &Path) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.is_dir() {
                scan(&path)?;
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("tests.rs") {
                let source = fs::read_to_string(&path)?;
                for method in BLOCKED {
                    assert!(!source.contains(method), "{path:?} uses {method}");
                }
            }
        }
        Ok(())
    }
    scan(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))
}

struct Local(SessionId);
struct NoSocket;
impl DevSocket for NoSocket {
    fn direct_peer(&self) -> Option<SocketAddr> {
        None
    }
    fn submit(&mut self, _: DevHop, _: &str) -> Result {
        Err(Error::Denied)
    }
}
impl DevConnector for Local {
    type Socket = NoSocket;
    fn grant(&self, s: SessionId, origin: &str) -> Option<DevGrant> {
        (s == self.0 && origin == ORIGIN).then_some(DevGrant::Owned(s, 1))
    }
    fn resolve_all(&self, h: &str) -> Result<Vec<IpAddr>> {
        (h == "127.0.0.1")
            .then_some(vec![IpAddr::from([127, 0, 0, 1])])
            .ok_or(Error::Denied)
    }
    fn connect_direct(&mut self, _: SocketAddr) -> Result<NoSocket> {
        Err(Error::Denied)
    }
}

// Complete, unfragmented mock WebSocket text frames in memory. Both directions
// cross the JSON boundary. No listener, external browser or production WS client.
fn frame(value: &Value, masked: bool) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(value).map_err(|_| Error::Protocol)?;
    let n = u16::try_from(body.len()).map_err(|_| Error::Protocol)?;
    let bit = if masked { 128 } else { 0 };
    let mut out = vec![0x81];
    if n < 126 {
        out.push(bit | n as u8);
    } else {
        out.push(bit | 126);
        out.extend(n.to_be_bytes());
    }
    let key = [12, 39, 64, 120];
    if masked {
        out.extend(key);
    }
    out.extend(
        body.into_iter()
            .enumerate()
            .map(|(i, b)| if masked { b ^ key[i % 4] } else { b }),
    );
    Ok(out)
}
fn decode(bytes: &[u8], masked: bool) -> Result<Value> {
    assert_eq!(bytes[0], 0x81);
    assert_eq!(bytes[1] & 128 != 0, masked);
    let (n, p) = match bytes[1] & 127 {
        126 => (u16::from_be_bytes([bytes[2], bytes[3]]) as usize, 4),
        n => (n as usize, 2),
    };
    let mut data = bytes[p + if masked { 4 } else { 0 }..].to_vec();
    assert_eq!(data.len(), n);
    if masked {
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= bytes[p + i % 4];
        }
    }
    serde_json::from_slice(&data).map_err(|_| Error::Protocol)
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Fault {
    #[default]
    None,
    NavigateOnRead,
    NavigateOnWrite,
    NavigateOnPick,
    FailRead,
    FailWrite,
    BadReply,
    BadRange,
    WrongFrame,
}
#[derive(Default)]
struct State {
    methods: Vec<String>,
    blocks: [String; 2],
    fault: Fault,
    closes: usize,
    loaded: bool,
}
impl State {
    fn count(&self, method: &str) -> usize {
        self.methods.iter().filter(|s| *s == method).count()
    }
    fn rule(&self, n: usize) -> Value {
        let (sheet, text, offset) = if n == 3 {
            ("inline", &self.blocks[1], 0)
        } else {
            let offset = if n == 1 {
                self.blocks[0].find('{')
            } else {
                self.blocks[0].rfind('{')
            }
            .unwrap_or_default()
                + 1;
            ("main", &self.blocks[0], offset)
        };
        let end = text[offset..].find('}').map_or(text.len(), |n| n + offset);
        let pos = |i| {
            let s: &str = &text[..i];
            (
                s.matches('\n').count(),
                s.rsplit('\n')
                    .next()
                    .unwrap_or_default()
                    .encode_utf16()
                    .count(),
            )
        };
        let (sl, sc) = pos(offset);
        let (el, ec) = pos(end);
        let body = &text[offset..end];
        let props: Vec<_> = body
            .split(';')
            .filter_map(|p| p.split_once(':'))
            .map(|(name, value)| json!({"name":name.trim(),"value":value.trim()}))
            .collect();
        json!({"styleSheetId":sheet,"cssText":body,"range":{"startLine":sl,"startColumn":sc,"endLine":el,"endColumn":ec},"cssProperties":props})
    }
    fn write(&mut self, edit: &Value) -> Result<Value> {
        let n = (1..=3)
            .find(|&n| {
                let style = self.rule(n);
                style["styleSheetId"] == edit["styleSheetId"] && style["range"] == edit["range"]
            })
            .ok_or(Error::StaleFrame)?;
        let value = edit["text"].as_str().ok_or(Error::Protocol)?;
        assert!(!value.contains(SECRET));
        if n == 3 {
            self.blocks[1] = value.to_owned();
        } else {
            let s = &mut self.blocks[0];
            let start = if n == 1 { s.find('{') } else { s.rfind('{') }.ok_or(Error::Protocol)? + 1;
            let end = start + s[start..].find('}').ok_or(Error::Protocol)?;
            s.replace_range(start..end, value);
        }
        Ok(self.rule(n))
    }
}

struct MockWebSocket {
    state: Arc<Mutex<State>>,
    queue: VecDeque<Vec<u8>>,
    hit: u64,
    sequence: u64,
}
impl MockWebSocket {
    fn event(&mut self, method: &str, params: Value) -> Result {
        self.queue.push_back(frame(
            &json!({"sessionId":"s","method":method,"params":params}),
            false,
        )?);
        Ok(())
    }
    fn navigation(&mut self) -> Result {
        self.event("Page.frameStartedNavigating", json!({"frameId":"f"}))?;
        self.event(
            "Page.frameNavigated",
            json!({"frame":{"id":"f","loaderId":"page"}}),
        )?;
        self.event("Network.responseReceived",json!({"requestId":"doc","response":{"url":ORIGIN,"status":200,"headers":{"Content-Security-Policy":CSP}}}))?;
        self.event(
            "Page.lifecycleEvent",
            json!({"name":"load","frameId":"f","loaderId":"page"}),
        )
    }
}
impl DevCdpTransport for MockWebSocket {
    fn send(&mut self, packet: Value) -> Result {
        let msg = decode(&frame(&packet, true)?, true)?;
        let method = msg["method"].as_str().ok_or(Error::Protocol)?;
        let p = &msg["params"];
        self.sequence += 1;
        assert_eq!(msg["id"], self.sequence);
        assert_eq!(self.sequence == 1, method == "Browser.setDownloadBehavior");
        assert_eq!(
            msg.get("sessionId").is_some(),
            !method.starts_with("Target.") && method != "Browser.setDownloadBehavior"
        );
        if self.sequence > 3 {
            assert_eq!(msg["sessionId"], "s");
        }
        let state = Arc::clone(&self.state);
        let mut st = state.lock().map_err(|_| Error::Protocol)?;
        st.methods.push(method.to_owned());
        assert!(!BLOCKED.iter().any(|bad| method.starts_with(bad)));
        let mut fail = false;
        let result = match method {
            "Browser.setDownloadBehavior" if p == &json!({"behavior":"deny"}) => json!({}),
            "Target.getTargets" => {
                json!({"targetInfos":[{"targetId":"t","url":"about:blank","attached":false,"type":"page"}]})
            }
            "Target.attachToTarget" => json!({"sessionId":"s"}),
            "Page.enable"
            | "DOM.enable"
            | "Runtime.enable"
            | "Log.enable"
            | "Network.enable"
            | "Page.setLifecycleEventsEnabled"
            | "Emulation.setDeviceMetricsOverride" => json!({}),
            "Network.setBypassServiceWorker" => {
                assert_eq!(p["bypass"], true);
                json!({})
            }
            "Page.navigate" => {
                assert!(p["url"].as_str().is_some_and(|u| u.starts_with(ORIGIN)));
                self.navigation()?;
                st.loaded = true;
                json!({"frameId":"f","loaderId":"page"})
            }
            "Page.getFrameTree" => {
                json!({"frameTree":{"frame":{"id":"f","loaderId":if st.loaded{"page"}else{"blank"},"url":if st.loaded{"http://127.0.0.1:3456/design?key=fixture-marker"}else{"about:blank"}}}})
            }
            "Page.getLayoutMetrics" => {
                json!({"cssVisualViewport":{"scale":1,"offsetX":0,"offsetY":0},"cssLayoutViewport":{"pageX":0,"pageY":0}})
            }
            "Page.captureScreenshot" => {
                let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
                bytes.extend(800u32.to_be_bytes());
                bytes.extend(600u32.to_be_bytes());
                bytes.extend(b"IEND\xaeB`\x82");
                json!({"data":BASE64_STANDARD.encode(bytes)})
            }
            "CSS.enable" => {
                assert!(st.loaded);
                self.event("CSS.styleSheetAdded",json!({"header":{"styleSheetId":"main","sourceMapURL":"/src/app.css.map?x=fixture-marker#more"}}))?;
                self.event("CSS.styleSheetAdded",json!({"header":{"styleSheetId":"inline","sourceMapURL":"/src/fixture-marker.css.map"}}))?;
                json!({})
            }
            "DOM.getDocument" => json!({"root":{"nodeId":1}}),
            "DOM.getNodeForLocation" => {
                self.hit = p["x"].as_u64().ok_or(Error::Protocol)? / 80 + 1;
                json!({"frameId":if st.fault==Fault::WrongFrame{"other"}else{"f"},"backendNodeId":self.hit,"nodeId":self.hit+100})
            }
            "DOM.describeNode" => {
                assert_eq!(p["backendNodeId"], self.hit);
                let n = self.hit;
                let id = if n == 4 {
                    SECRET.to_owned()
                } else {
                    format!("item{n}")
                };
                json!({"node":{"backendNodeId":n,"nodeType":1,"localName":"button",
                    "attributes":["id",id,"class","clean fixture-marker","data-testid","save","value",SECRET,
                        "aria-label","Bearer fixture-marker","data-hex-src","app.tsx","role","button"],
                    "children":[{"nodeType":3,"nodeValue":if n==1{"Save"}else{SECRET}}]}})
            }
            "DOM.getBoxModel" => {
                let x = (p["backendNodeId"].as_u64().ok_or(Error::Protocol)? - 1) * 80;
                json!({"model":{"border":[x,0,x+70,0,x+70,60,x,60]}})
            }
            "CSS.getMatchedStylesForNode" => {
                assert_eq!(p["nodeId"], self.hit + 100);
                let n = self.hit as usize;
                match n {
                    1 | 2 => {
                        json!({"matchedCSSRules":[{"rule":{"origin":"regular","selectorList":{"text":format!(".item{n}")},"style":st.rule(n)}}]})
                    }
                    3 => json!({"inlineStyle":st.rule(3)}),
                    _ => {
                        json!({"matchedCSSRules":[{"rule":{"origin":"regular","style":{"cssText":"color:red","styleSheetId":"no-range"}}}]})
                    }
                }
            }
            "CSS.getComputedStyleForNode" => {
                if st.fault == Fault::NavigateOnPick {
                    self.navigation()?;
                }
                json!({"computedStyle":[{"name":"font-size","value":"16px"},{"name":"color","value":"#112233"},{"name":"width","value":SECRET},{"name":"content","value":SECRET}]})
            }
            "CSS.getStyleSheetText" => {
                if st.fault == Fault::NavigateOnRead {
                    self.navigation()?;
                }
                fail = st.fault == Fault::FailRead;
                json!({"text":st.blocks[usize::from(p["styleSheetId"]=="inline")]})
            }
            "CSS.setStyleTexts" => {
                let mut styles = Vec::new();
                fail = st.fault == Fault::FailWrite;
                if st.fault == Fault::NavigateOnWrite {
                    self.navigation()?;
                } else if !fail && st.fault != Fault::BadReply {
                    for edit in p["edits"].as_array().ok_or(Error::Protocol)? {
                        styles.push(st.write(edit)?);
                    }
                }
                if st.fault == Fault::BadRange {
                    styles[0]["range"]["endColumn"] = json!(9999);
                }
                json!({"styles":styles})
            }
            _ => return Err(Error::Denied),
        };
        let mut reply = if fail {
            json!({"id":msg["id"],"error":{"code":-1,"message":SECRET}})
        } else {
            json!({"id":msg["id"],"result":result})
        };
        if self.sequence > 3 {
            reply["sessionId"] = json!("s");
        }
        self.queue.push_back(frame(&reply, false)?);
        Ok(())
    }
    fn receive(&mut self) -> Result<Option<Value>> {
        if self.queue.is_empty() {
            thread::sleep(Duration::from_micros(100));
        }
        self.queue
            .pop_front()
            .map(|bytes| decode(&bytes, false))
            .transpose()
    }
    fn shutdown(&mut self) -> Result {
        self.state.lock().map_err(|_| Error::Protocol)?.closes += 1;
        Ok(())
    }
}

struct Fixture {
    session: BrowserSession,
    frame: FrameId,
    state: Arc<Mutex<State>>,
}
impl Fixture {
    fn open() -> Result<Self> {
        let state = Arc::new(Mutex::new(State {
            blocks: [SHEET.into(), INLINE.into()],
            ..State::default()
        }));
        let owner = SessionId::generate(&mut DeterministicIdGen::new(1_700_000_000_000, 88));
        let proxy = DevProxy::start(owner, Local(owner))?;
        proxy.register_origin(ORIGIN)?;
        let mut redactor = SecretRedactor::new();
        redactor.register_canary(SECRET);
        let mut session = BrowserSession::open_dev_with_transport(
            owner,
            proxy,
            Box::new(MockWebSocket {
                state: state.clone(),
                queue: VecDeque::new(),
                hit: 0,
                sequence: 0,
            }),
            redactor,
            &OpenCancel::default(),
        )?;
        session.check_ready(&owner)?;
        session.navigate_dev(&format!("{ORIGIN}/design"))?;
        let frame = session.capture()?.id;
        Ok(Self {
            session,
            state,
            frame,
        })
    }
    fn state(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        self.state.lock().map_err(|_| Error::Protocol)
    }
    fn pick(&mut self, n: u8) -> Result<PickedElement> {
        self.session.pick_element_at(point(n))
    }
    fn close(mut self) -> Result {
        self.session.close()?;
        assert_eq!(self.state()?.closes, 1);
        assert!(
            self.state()?
                .methods
                .iter()
                .all(|s| !BLOCKED.iter().any(|bad| s.starts_with(bad)))
        );
        Ok(())
    }
}
fn point(n: u8) -> ImagePoint {
    ImagePoint {
        x: 160. * f64::from(n - 1) + 24.,
        y: 42.,
        width: 1600.,
        height: 1200.,
    }
}
fn edit<'a>(target: StyleTarget, property: &'a str, value: &'a str) -> CssStyleMutation<'a> {
    CssStyleMutation {
        target,
        property,
        value,
    }
}
fn one(target: StyleTarget, property: &str) -> CssRevertTarget<'_> {
    CssRevertTarget::One { target, property }
}

#[test]
fn strict_csp_pick_eight_redacted_manual_only() -> Result {
    let mut f = Fixture::open()?;
    let ep = f.frame.document_epoch();
    for x in [-1., 1600., f64::NAN, f64::INFINITY] {
        assert_eq!(
            f.session
                .pick_element_at(ImagePoint { x, ..point(1) })
                .err(),
            Some(Error::InvalidInput)
        );
    }
    f.session.revert_css_edits(ep, CssRevertTarget::All)?;
    assert_eq!(f.state()?.count("CSS.enable"), 0);
    let first = f.pick(1)?;
    assert_eq!(first.element.annotation.css_selector, "#item1");
    assert_eq!(
        first.element.annotation.fallback_locator.as_deref(),
        Some("button")
    );
    assert_eq!(first.element.annotation.dom_snippet, "Save");
    assert_eq!(first.element.annotation.bbox.width_milli_px, 70_000);
    assert_eq!(first.element.annotation.url, format!("{ORIGIN}/design"));
    assert_eq!(first.styles[0].style_sheet_id, "main");
    assert_eq!(first.styles[0].selector.as_deref(), Some(".item1"));
    assert_eq!(first.styles[0].range.end.0, 1);
    assert_eq!(
        first.element.source_hint.as_deref(),
        Some("/src/app.css.map:1")
    );
    assert_eq!(first.computed.len(), 2);
    assert_eq!(first.computed[1].1, "#112233");
    for n in 1..=8 {
        let picked = f.pick(n)?;
        assert_eq!(picked.ref_index, n);
        assert_eq!(picked.element.document_epoch, ep);
        assert!(!format!("{picked:?}").contains(SECRET));
        if n > 3 {
            assert!(picked.styles.is_empty());
        }
        if n == 4 {
            assert_eq!(
                picked.element.annotation.css_selector,
                "[data-testid=\"save\"]"
            );
        }
    }
    assert_eq!(f.pick(9).err(), Some(Error::InvalidInput));
    assert_eq!(f.state()?.count("CSS.enable"), 1);
    let draft = f.session.visual_draft(f.frame, None, None)?;
    let bundle = draft.bundle();
    assert_eq!(bundle.elements().len(), 8);
    assert!(bundle.element(0).is_none() && bundle.element(8).is_some());
    assert_eq!(bundle.trust(), ContentTrust::UntrustedWebContent);
    assert!(bundle.requires_human_confirmation());
    assert!(!bundle.auto_send_allowed() && !bundle.auto_authorize_allowed());
    assert!(!draft.to_json_string()?.contains(SECRET));
    assert_eq!(f.state()?.count("CSS.setStyleTexts"), 0);
    f.close()
}

#[test]
fn repeated_batch_shifts_utf16_ranges_and_restores_exact_bytes() -> Result {
    let mut f = Fixture::open()?;
    let ep = f.frame.document_epoch();
    let a = f.pick(1)?.styles[0].target;
    let b = f.pick(2)?.styles[0].target;
    let c = f.pick(3)?.styles[0].target;
    let patch = f.session.preview_css_edits(
        ep,
        &[
            edit(a, "color", "rgb(123, 45, 67)"),
            edit(a, "padding", "10%"),
            edit(b, "color", "green"),
            edit(c, "opacity", "0.25"),
        ],
    )?;
    assert_eq!(patch.entries().len(), 4);
    assert_eq!(patch.entries()[0].before, "red");
    assert_eq!(patch.entries()[1].before, "2px");
    assert_eq!(patch.entries()[2].before, "blue");
    assert_eq!(patch.entries()[3].before, "0.7");
    assert!(patch.requires_human_confirmation() && !patch.auto_send_allowed());
    assert_eq!(f.state()?.count("CSS.setStyleTexts"), 1);
    assert_eq!(f.session.clear_visual_selection(ep), Err(Error::Busy));
    let second = f
        .session
        .preview_css_edits(ep, &[edit(a, "color", "#fff")])?;
    assert_eq!(second.entries()[0].before, "red");
    assert_eq!(second.entries()[0].after, "#fff");
    f.session
        .preview_css_edits(ep, &[edit(b, "width", "123.5px")])?;
    assert!(!f.state()?.blocks[0].contains("rgb("));
    f.session.revert_css_edits(ep, one(a, "color"))?;
    assert_eq!(
        f.state()?.blocks[0],
        SHEET
            .replace("2px }", "2px ;padding:10%;}")
            .replace("blue;}", "blue;color:green;width:123.5px;}")
    );
    f.session.revert_css_edits(ep, one(b, "width"))?;
    f.session.revert_css_edits(ep, one(c, "opacity"))?;
    assert_eq!(f.state()?.blocks[1], INLINE);
    f.session.revert_css_edits(ep, CssRevertTarget::All)?;
    assert_eq!(f.state()?.blocks, [SHEET, INLINE]);
    let writes = f.state()?.count("CSS.setStyleTexts");
    f.session.revert_css_edits(ep, CssRevertTarget::All)?;
    assert_eq!(f.state()?.count("CSS.setStyleTexts"), writes);
    f.session.clear_visual_selection(ep)?;
    f.session.capture()?;
    f.pick(1)?;
    assert_eq!(
        f.session
            .preview_css_edits(ep, &[edit(a, "color", "red")])
            .err(),
        Some(Error::StaleFrame)
    );
    f.close()
}

#[test]
fn reject_injection_sensitive_fields_cross_session_and_stale_sources() -> Result {
    let mut f = Fixture::open()?;
    let ep = f.frame.document_epoch();
    let a = f.pick(1)?.styles[0].target;
    let mut other = Fixture::open()?;
    let foreign = other.pick(1)?.styles[0].target;
    assert_eq!(
        f.session
            .preview_css_edits(ep, &[edit(foreign, "color", "red")])
            .err(),
        Some(Error::StaleFrame)
    );
    other.close()?;
    for (key, value) in [
        ("color", ""),
        ("color", "   "),
        ("color", SECRET),
        ("color", "red;display:none"),
        ("width", "url(javascript:foo)"),
        ("background-color", "UrL(https://example.test)"),
        ("color", "image-set(foo)"),
        ("display", "expression(1)"),
        ("opacity", "u\\72l(x)"),
        ("width", "var(--x)"),
        ("width", "@import"),
        ("color", "red\n"),
        ("color", "Bearer abc"),
        ("behavior", "normal"),
        ("color;--x", "normal"),
        ("--var", "10px"),
        ("background", "red"),
    ] {
        assert_eq!(
            f.session
                .preview_css_edits(ep, &[edit(a, "height", "42px"), edit(a, key, value)])
                .err(),
            Some(Error::Denied),
            "{key}={value}"
        );
    }
    assert_eq!(f.state()?.count("CSS.getStyleSheetText"), 0);
    f.state()?.blocks[0] = SHEET.replace("red", "tan");
    assert_eq!(
        f.session
            .preview_css_edits(ep, &[edit(a, "color", "blue")])
            .err(),
        Some(Error::StaleFrame)
    );
    assert_eq!(f.state()?.count("CSS.setStyleTexts"), 0);
    f.close()
}

#[test]
fn navigation_before_during_and_after_write_never_replays_an_old_rule() -> Result {
    for fault in [Fault::NavigateOnPick, Fault::WrongFrame] {
        let mut f = Fixture::open()?;
        f.state()?.fault = fault;
        assert_eq!(f.pick(1).err(), Some(Error::StaleFrame));
        assert_eq!(f.state()?.count("CSS.setStyleTexts"), 0);
        f.close()?;
    }
    for fault in [Fault::None, Fault::NavigateOnRead, Fault::NavigateOnWrite] {
        let mut f = Fixture::open()?;
        let ep = f.frame.document_epoch();
        let a = f.pick(1)?.styles[0].target;
        let edits = [edit(a, "color", "green")];
        f.session.preview_css_edits(ep, &edits)?;
        f.state()?.fault = fault;
        if fault == Fault::None {
            f.session.navigate_dev(&format!("{ORIGIN}/next"))?;
        }
        assert_eq!(
            f.session.revert_css_edits(ep, one(a, "color")),
            Err(Error::StaleFrame)
        );
        assert_eq!(
            f.session.preview_css_edits(ep, &edits).err(),
            Some(Error::StaleFrame)
        );
        assert_eq!(
            f.session.revert_css_edits(ep, CssRevertTarget::All),
            Err(Error::StaleFrame)
        );
        assert_eq!(
            f.session.visual_draft(f.frame, None, None).err(),
            Some(Error::StaleFrame)
        );
        let new = f.session.capture()?.id.document_epoch();
        assert_ne!(ep, new);
        f.session.revert_css_edits(new, CssRevertTarget::All)?;
        assert_eq!(f.pick(2)?.ref_index, 1);
        assert_eq!(f.state()?.count("CSS.enable"), 2);
        assert_eq!(
            f.session.preview_css_edits(new, &edits).err(),
            Some(Error::StaleFrame)
        );
        assert_eq!(
            f.state()?.count("CSS.setStyleTexts"),
            1 + usize::from(fault == Fault::NavigateOnWrite)
        );
        f.close()?;
    }
    Ok(())
}

#[test]
fn preflight_failure_preserves_ledger_uncertain_writes_retire_owner() -> Result {
    for fault in [
        Fault::FailRead,
        Fault::FailWrite,
        Fault::BadReply,
        Fault::BadRange,
    ] {
        let mut f = Fixture::open()?;
        let ep = f.frame.document_epoch();
        let a = f.pick(1)?.styles[0].target;
        f.session
            .preview_css_edits(ep, &[edit(a, "color", "white")])?;
        f.state()?.fault = fault;
        let result = f.session.revert_css_edits(ep, CssRevertTarget::All);
        if fault == Fault::FailRead {
            assert_eq!(result, Err(Error::Protocol));
            f.state()?.fault = Fault::None;
            f.session.revert_css_edits(ep, CssRevertTarget::All)?;
            assert_eq!(f.state()?.blocks[0], SHEET);
        } else {
            assert_eq!(result, Err(Error::OutcomeUnknown));
            assert_eq!(
                f.session.revert_css_edits(ep, CssRevertTarget::All),
                Err(Error::Disconnected)
            );
        }
        assert_eq!(f.state()?.count("CSS.setStyleTexts"), 2);
        f.close()?;
    }
    Ok(())
}

#[test]
fn host_brush_and_semantic_frames_join_real_picks_and_compact_diffs() -> Result {
    let mut f = Fixture::open()?;
    let ep = f.frame.document_epoch();
    let target = f.pick(1)?.styles[0].target;
    f.pick(2)?;
    f.session
        .preview_css_edits(ep, &[edit(target, "color", "#abcdef")])?;
    let samples: Vec<_> = (0..10_000)
        .map(|t_ms| CursorSample {
            t_ms,
            x_permille: 1000,
            y_permille: 1000,
            kind: match (t_ms / 50) % 4 {
                0 => CursorKind::Click,
                1 => CursorKind::Hover,
                2 => CursorKind::Scroll,
                _ => CursorKind::Move,
            },
            target_ref_idx: Some(2),
        })
        .collect();
    let mut frames = Vec::new();
    for (i, reason) in [
        KeyframeReason::Click,
        KeyframeReason::ConsoleError,
        KeyframeReason::NetworkError,
        KeyframeReason::DomChange,
        KeyframeReason::RouteChange,
        KeyframeReason::Click,
    ]
    .into_iter()
    .enumerate()
    {
        let snap = f.session.capture()?;
        frames.push((
            snap.id,
            SemanticKeyframe {
                t_ms: i as u32 * 1500,
                reason,
                asset_ref: sha256(snap.host_png()),
            },
        ));
    }
    let id = frames[5].0;
    assert_eq!(point(2).permille()?, (115, 35));
    assert_eq!(
        (ImagePoint {
            x: 1600.,
            y: 1200.,
            ..point(1)
        })
        .permille()?,
        (1000, 1000)
    );
    assert_eq!(
        (ImagePoint {
            height: 0.,
            ..point(1)
        })
        .permille(),
        Err(Error::InvalidInput)
    );
    let image = sha256(b"trusted composite");
    let stroke = |kind, points, anchored_element_indices| BrushStroke {
        kind,
        points,
        anchored_element_indices,
    };
    let brush = BrushInput {
        frame: id,
        screenshot_ref: image,
        strokes: vec![
            stroke(
                BrushKind::Arrow,
                vec![(1000, 1000), point(1).permille()?],
                vec![],
            ),
            stroke(
                BrushKind::Rectangle,
                vec![(0, 0), point(2).permille()?],
                vec![1, 2],
            ),
            stroke(BrushKind::Freehand, vec![point(2).permille()?], vec![]),
            stroke(BrushKind::Text("Align".into()), vec![(10, 10)], vec![1]),
        ],
    };
    let trace = |n: usize| TraceInput {
        samples: &samples,
        frames: frames[..n].to_vec(),
    };
    let draft = f.session.visual_draft(id, Some(brush), Some(trace(6)))?;
    assert_eq!(draft.frame(), id);
    let bundle = draft.bundle();
    let layer = bundle.brush().ok_or(Error::Protocol)?;
    let path = bundle.trace().ok_or(Error::Protocol)?;
    assert_eq!(layer.screenshot_ref(), image);
    assert_eq!(layer.strokes()[0].anchored_element_indices, [1]);
    assert_eq!(layer.strokes()[2].anchored_element_indices, [2]);
    assert_eq!(path.samples().len(), 200);
    assert!(
        path.samples()
            .windows(2)
            .all(|s| s[1].t_ms - s[0].t_ms == 50)
    );
    assert_eq!(path.frames().len(), 6);
    assert!(path.requires_human_confirmation() && !path.auto_send_allowed());
    assert!(layer.requires_human_confirmation() && !layer.auto_send_allowed());
    assert_eq!(layer.trust(), ContentTrust::UntrustedWebContent);
    assert_eq!(path.trust(), ContentTrust::UntrustedWebContent);
    let encoded = draft.to_json_string()?;
    assert!(!encoded.contains(SECRET));
    let v: Value = serde_json::from_str(&encoded).map_err(|_| Error::Protocol)?;
    assert_eq!(v["trust"], "UntrustedWebContent");
    assert_eq!(v["requires_human_confirmation"], true);
    assert_eq!(v["auto_send_allowed"], false);
    assert_eq!(v["brush"]["screenshot_ref"], image.to_hex());
    assert_eq!(v["brush"]["strokes"][0]["refs"], json!([1]));
    assert_eq!(v["css_diffs"][0]["selector"], v["elements"][0]["selector"]);
    assert_eq!(v["css_diffs"][0]["ref_index"], 1);
    assert_eq!(v["css_diffs"][0]["before"], "red");
    assert_eq!(v["css_diffs"][0]["after"], "#abcdef");
    assert_eq!(
        v["trace"]["samples"]
            .as_array()
            .ok_or(Error::Protocol)?
            .len(),
        200
    );
    assert_eq!(
        v["trace"]["frames"]
            .as_array()
            .ok_or(Error::Protocol)?
            .len(),
        6
    );
    let bytes = v["trace"].to_string().len();
    let diff_bytes = v["css_diffs"][0].to_string().len();
    assert!(bytes < 8192, "10s / 200 samples / 6 anchors = {bytes} B");
    assert!(diff_bytes <= 200, "CSS diff = {diff_bytes} B");
    assert!(
        f.session
            .visual_draft(id, None, Some(trace(3)))?
            .bundle()
            .trace()
            .is_some()
    );
    assert_eq!(
        f.session.visual_draft(id, None, Some(trace(2))).err(),
        Some(Error::InvalidInput)
    );
    for bad in [
        stroke(BrushKind::Freehand, vec![(1001, 0)], vec![1]),
        stroke(BrushKind::Arrow, vec![(1, 1), (2, 2)], vec![3]),
        stroke(BrushKind::Text(SECRET.into()), vec![(2, 2)], vec![1]),
    ] {
        assert!(
            f.session
                .visual_draft(
                    id,
                    Some(BrushInput {
                        frame: id,
                        screenshot_ref: image,
                        strokes: vec![bad]
                    }),
                    None
                )
                .is_err()
        );
    }
    assert_eq!(f.state()?.count("CSS.setStyleTexts"), 1);
    f.close()
}

#[test]
fn repick_preserves_first_value_and_single_revert_across_capture() -> Result {
    let mut f = Fixture::open()?;
    let ep = f.frame.document_epoch();
    let first = f.pick(1)?.styles.remove(0);
    f.session
        .preview_css_edits(ep, &[edit(first.target, "color", "orange")])?;
    f.session.capture()?;
    let again = f.pick(1)?.styles.remove(0);
    assert_ne!(again.range, first.range);
    assert_eq!(again.target, first.target);
    let diff = f
        .session
        .preview_css_edits(ep, &[edit(again.target, "color", "indigo")])?;
    assert_eq!(diff.entries()[0].before, "red");
    f.session.revert_css_edits(ep, one(first.target, "color"))?;
    assert_eq!(f.state()?.blocks[0], SHEET);
    f.close()
}

#[test]
fn in_flight_preview_is_stale_and_close_revokes_reads_and_writes() -> Result {
    for fault in [Fault::NavigateOnRead, Fault::NavigateOnWrite] {
        let mut f = Fixture::open()?;
        let ep = f.frame.document_epoch();
        let target = f.pick(1)?.styles[0].target;
        f.state()?.fault = fault;
        let edits = [edit(target, "color", "black")];
        assert_eq!(
            f.session.preview_css_edits(ep, &edits).err(),
            Some(Error::StaleFrame)
        );
        let new = f.session.capture()?.id;
        f.session
            .revert_css_edits(new.document_epoch(), CssRevertTarget::All)?;
        assert_eq!(
            f.state()?.count("CSS.setStyleTexts"),
            usize::from(fault == Fault::NavigateOnWrite)
        );
        assert_eq!(f.state()?.blocks[0], SHEET);
        f.session.close()?;
        assert_eq!(f.pick(1).err(), Some(Error::Disconnected));
        assert_eq!(
            f.session.preview_css_edits(ep, &edits).err(),
            Some(Error::Disconnected)
        );
        f.close()?;
    }
    Ok(())
}

#[test]
fn screenshot_and_trace_anchors_cannot_cross_owners() -> Result {
    let mut f = Fixture::open()?;
    let other = Fixture::open()?;
    f.pick(1)?;
    let digest = sha256(b"other");
    let brush = BrushInput {
        frame: other.frame,
        screenshot_ref: digest,
        strokes: vec![],
    };
    assert_eq!(
        f.session.visual_draft(f.frame, Some(brush), None).err(),
        Some(Error::StaleFrame)
    );
    let trace = TraceInput {
        samples: &[],
        frames: vec![(
            other.frame,
            SemanticKeyframe {
                asset_ref: digest,
                reason: KeyframeReason::Click,
                t_ms: 0,
            },
        )],
    };
    assert_eq!(
        f.session.visual_draft(f.frame, None, Some(trace)).err(),
        Some(Error::StaleFrame)
    );
    other.close()?;
    f.close()
}
