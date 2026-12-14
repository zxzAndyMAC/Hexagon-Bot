use crate::{
    Annotation, BrowserBackend, BrowserError as Error, Diagnostics, FrameId, ImagePoint, Result,
    Snapshot, TextInput, Viewport,
    diagnostics::Filter,
    transport::{ACTION, Commit, Events, Link},
};
use base64::prelude::*;
use hex_core::{CssBoundingBox, ElementAnnotation, ElementAnnotationInput, SessionId};
use serde_json::{Value, json};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, PartialEq)]
struct Document {
    frame: String,
    loader: String,
    origin: String,
}

#[derive(Clone, PartialEq)]
struct Observation {
    document: Document,
    epoch: u64,
    x: i64,
    y: i64,
}

enum Navigation<'a> {
    Navigate(Option<&'a str>),
    Reload(&'a Document),
    History,
}

impl Navigation<'_> {
    fn ready(&self, events: &Events, prior: u64) -> bool {
        if events.committed <= prior || events.navigating || !events.loaded {
            return false;
        }
        let Some(loader) = events.loader.as_deref() else {
            return false;
        };
        match self {
            Self::Reload(old) => {
                events.kind == Commit::Document
                    && events.main.as_deref() == Some(&old.frame)
                    && loader != old.loader
            }
            Self::Navigate(Some(expected)) => {
                loader == *expected && events.kind == Commit::Document
            }
            Self::Navigate(None) => events.kind == Commit::SameDocument,
            // Fragment and BFCache history moves need not emit load. The
            // destination entry ID is independently checked after this wait.
            Self::History => matches!(
                events.kind,
                Commit::Document | Commit::Restored | Commit::SameDocument
            ),
        }
    }
}

pub struct BrowserSession {
    link: Link,
    id: SessionId,
    generation: u64,
    viewport: Viewport,
    sequence: u64,
    current: Option<(FrameId, Observation)>,
}

impl BrowserBackend for BrowserSession {
    fn backend_name(&self) -> &'static str {
        "chromium-pipe"
    }
    fn check_ready(&self, session_id: &SessionId) -> Result<()> {
        if self.id != *session_id {
            return Err(Error::Denied);
        }
        self.link.check()
    }
}

impl BrowserSession {
    pub(super) fn attach(mut link: Link, id: SessionId) -> Result<Self> {
        let targets = link.call("Target.getTargets", json!({}), None)?;
        let mut pages = targets["targetInfos"]
            .as_array()
            .ok_or(Error::Protocol)?
            .iter()
            .filter(|t| t["type"] == "page");
        let page = pages.next().ok_or(Error::Protocol)?;
        if pages.next().is_some() || page["url"] != "about:blank" || page["attached"] != false {
            return Err(Error::Denied);
        }
        let target = field(&page["targetId"])?;
        link.call(
            "Target.attachToTarget",
            json!({"targetId":target,"flatten":true}),
            None,
        )?;
        for method in ["Page.enable", "DOM.enable", "Runtime.enable", "Log.enable"] {
            link.call(method, json!({}), None)?;
        }
        link.call("Network.enable", json!({"maxPostDataSize":0}), None)?;
        link.call(
            "Page.setLifecycleEventsEnabled",
            json!({"enabled":true}),
            None,
        )?;
        let mut session = Self {
            link,
            id,
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
            viewport: Viewport::default(),
            sequence: 0,
            current: None,
        };
        session.link.call(
            "Emulation.setDeviceMetricsOverride",
            session.viewport.parameters()?,
            None,
        )?;
        let initial = session.document()?;
        {
            let mut events = session.link.shared.events()?;
            if events.main.is_none() {
                events.main = Some(initial.frame);
                events.loader = Some(initial.loader);
                events.loaded = true;
            }
        }
        session.link.ready()?;
        Ok(session)
    }

    pub fn close(&mut self) -> Result<()> {
        self.current = None;
        self.link.close()
    }

    pub fn diagnostics(&self) -> Result<Diagnostics> {
        self.link.check()?;
        Ok(self
            .link
            .shared
            .events()?
            .rings
            .export(&self.link.shared.filter))
    }

    fn write(&mut self, method: &'static str, params: Value, guard: Option<u64>) -> Result<Value> {
        self.link.check()?;
        self.current = None;
        match self.link.call(method, params, guard) {
            Ok(result) => Ok(result),
            Err(Error::StaleFrame) => Err(Error::StaleFrame),
            Err(_) => self.unknown(),
        }
    }

    fn unknown<T>(&mut self) -> Result<T> {
        let _ = self.close();
        Err(Error::OutcomeUnknown)
    }

    pub fn set_viewport(&mut self, viewport: Viewport) -> Result<()> {
        self.write(
            "Emulation.setDeviceMetricsOverride",
            viewport.parameters()?,
            None,
        )?;
        self.viewport = viewport;
        Ok(())
    }
}

impl Viewport {
    fn parameters(self) -> Result<Value> {
        let Viewport {
            width,
            height,
            dpr_milli,
        } = self;
        let scale = f64::from(dpr_milli) / 1000.0;
        if !(1..=4096).contains(&width)
            || !(1..=4096).contains(&height)
            || !(1000..=4000).contains(&dpr_milli)
            || f64::from(width * height) * scale * scale > 4_000_000.0
        {
            return Err(Error::InvalidInput);
        }
        Ok(json!({"width":width,"height":height,"deviceScaleFactor":scale,"mobile":false}))
    }
}

impl BrowserSession {
    pub fn navigate(&mut self, url: &str) -> Result<()> {
        let url = self.link.shared.filter.destination(url)?;
        let epoch = self.link.shared.events()?.epoch;
        let main = self
            .link
            .shared
            .events()?
            .main
            .clone()
            .ok_or(Error::StaleFrame)?;
        let result = self.write(
            "Page.navigate",
            json!({"url":url.as_str(),"frameId":main}),
            Some(epoch),
        )?;
        if result["frameId"] != main
            || result.get("errorText").is_some()
            || result["isDownload"] == true
        {
            return self.unknown();
        }
        self.wait_navigation(epoch, Navigation::Navigate(result["loaderId"].as_str()))
    }

    pub fn reload(&mut self) -> Result<()> {
        let epoch = self.link.shared.events()?.epoch;
        let doc = self.document()?;
        self.write("Page.reload", json!({"loaderId":doc.loader}), Some(epoch))?;
        self.wait_navigation(epoch, Navigation::Reload(&doc))
    }

    pub fn back(&mut self) -> Result<()> {
        self.history(-1)
    }
    pub fn forward(&mut self) -> Result<()> {
        self.history(1)
    }

    fn history(&mut self, delta: i64) -> Result<()> {
        let epoch = self.link.shared.events()?.epoch;
        let history = self
            .link
            .call("Page.getNavigationHistory", json!({}), None)?;
        let index = history["currentIndex"]
            .as_i64()
            .and_then(|n| n.checked_add(delta))
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(Error::InvalidInput)?;
        let entry = &history["entries"][index];
        let id = entry["id"].as_i64().ok_or(Error::InvalidInput)?;
        self.link.shared.filter.destination(field(&entry["url"])?)?;
        self.write(
            "Page.navigateToHistoryEntry",
            json!({"entryId":id}),
            Some(epoch),
        )?;
        self.wait_navigation(epoch, Navigation::History)?;
        // History IDs, unlike URLs, distinguish repeated visits to one page.
        if let Ok(now) = self.link.call("Page.getNavigationHistory", json!({}), None)
            && now["currentIndex"].as_u64() == Some(index as u64)
            && now["entries"][index]["id"] == id
        {
            return Ok(());
        }
        self.unknown()
    }

    fn wait_navigation(&mut self, prior: u64, navigation: Navigation<'_>) -> Result<()> {
        let end = Instant::now() + ACTION;
        while Instant::now() < end && self.link.check().is_ok() {
            let expected = match self.link.shared.events() {
                Ok(events) => navigation.ready(&events, prior).then_some(events.committed),
                Err(_) => break,
            };
            if let Some(epoch) = expected {
                let Ok(doc) = self.document() else {
                    break;
                };
                let Ok(events) = self.link.shared.events() else {
                    break;
                };
                if Instant::now() < end
                    && events.committed == epoch
                    && navigation.ready(&events, prior)
                    && events.main.as_deref() == Some(&doc.frame)
                    && events.loader.as_deref() == Some(&doc.loader)
                {
                    return Ok(());
                }
                break;
            }
            thread::sleep(Duration::from_millis(4));
        }
        self.unknown()
    }

    fn document(&mut self) -> Result<Document> {
        let tree = self.link.call("Page.getFrameTree", json!({}), None)?;
        let frame = &tree["frameTree"]["frame"];
        Ok(Document {
            frame: field(&frame["id"])?.to_owned(),
            loader: field(&frame["loaderId"])?.to_owned(),
            origin: self.link.shared.filter.origin(field(&frame["url"])?),
        })
    }

    fn observe(&mut self) -> Result<Observation> {
        let epoch = {
            let events = self.link.shared.events()?;
            if events.navigating {
                return Err(Error::StaleFrame);
            }
            events.epoch
        };
        let document = self.document()?;
        if self.link.shared.events()?.main.as_deref() != Some(&document.frame) {
            return Err(Error::StaleFrame);
        }
        let metrics = self
            .link
            .call("Page.getLayoutMetrics", json!({}), Some(epoch))?;
        let visual = &metrics["cssVisualViewport"];
        let layout = &metrics["cssLayoutViewport"];
        if visual["scale"].as_f64() != Some(1.0)
            || visual["offsetX"].as_f64() != Some(0.0)
            || visual["offsetY"].as_f64() != Some(0.0)
            || self.link.shared.events()?.epoch != epoch
        {
            return Err(Error::StaleFrame);
        }
        let x = layout["pageX"].as_i64().ok_or(Error::Protocol)?;
        let y = layout["pageY"].as_i64().ok_or(Error::Protocol)?;
        Ok(Observation {
            document,
            epoch,
            x,
            y,
        })
    }

    /// Capture atomically with respect to observed document and scroll changes.
    pub fn capture(&mut self) -> Result<Snapshot> {
        self.current = None;
        let before = self.observe()?;
        let png = self.link.call(
            "Page.captureScreenshot",
            json!({"format":"png","fromSurface":true,"captureBeyondViewport":false}),
            Some(before.epoch),
        )?;
        let pixels = BASE64_STANDARD
            .decode(field(&png["data"])?)
            .map_err(|_| Error::Protocol)?;
        let dimension =
            |value: u32| (f64::from(value * self.viewport.dpr_milli) / 1000.0).round() as u32;
        if !pixels.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
            || pixels.get(16..20) != Some(&dimension(self.viewport.width).to_be_bytes())
            || pixels.get(20..24) != Some(&dimension(self.viewport.height).to_be_bytes())
            || !pixels.ends_with(b"IEND\xaeB\x60\x82")
        {
            return Err(Error::Protocol);
        }
        if before != self.observe()? {
            return Err(Error::StaleFrame);
        }
        self.sequence = self.sequence.checked_add(1).ok_or(Error::Protocol)?;
        let id = FrameId {
            session: self.id,
            target_generation: self.generation,
            document_epoch: before.epoch,
            sequence: self.sequence,
        };
        self.current = Some((id, before));
        Ok(Snapshot {
            id,
            viewport: self.viewport,
            pixels,
        })
    }

    /// Recheck a captured frame before each host read without capturing pixels.
    /// Success applies only to this observation. The page may navigate again.
    pub fn validate_frame(&mut self, id: FrameId) -> Result<()> {
        self.validate(id).map(|_| ())
    }

    fn validate(&mut self, id: FrameId) -> Result<Observation> {
        self.link.check()?;
        let (expected, before) = self.current.as_ref().ok_or(Error::StaleFrame)?;
        if id != *expected || self.link.shared.events()?.epoch != id.document_epoch {
            return Err(Error::StaleFrame);
        }
        let before = before.clone();
        if self.observe()? != before {
            self.current = None;
            return Err(Error::StaleFrame);
        }
        Ok(before)
    }

    /// Host overlay hit test. Never dispatches input, changes focus, or injects
    /// markup. Reject cross-frame hits instead of mixing coordinate spaces.
    pub fn annotate(&mut self, id: FrameId, point: ImagePoint, note: &str) -> Result<Annotation> {
        let (x, y) = point.css(self.viewport)?;
        let note = self.link.shared.filter.text(note).ok_or(Error::Denied)?;
        let obs = self.validate(id)?;
        let epoch = Some(obs.epoch);
        // Blink converts document coordinates to frame coordinates internally.
        // Input events and DOM box quads instead use viewport CSS pixels.
        let page_x = obs.x.checked_add(x).ok_or(Error::Protocol)?;
        let page_y = obs.y.checked_add(y).ok_or(Error::Protocol)?;
        let hit = self.link.call(
            "DOM.getNodeForLocation",
            json!({"x":page_x,"y":page_y}),
            epoch,
        )?;
        if hit["frameId"] != obs.document.frame {
            return Err(Error::StaleFrame);
        }
        let backend = hit["backendNodeId"].as_u64().ok_or(Error::Protocol)?;
        let node = json!({"backendNodeId":backend});
        let model = self.link.call("DOM.getBoxModel", node.clone(), epoch)?;
        let bbox = bounds(&model["model"]["border"], x, y)?;
        let desc = self.link.call("DOM.describeNode", node, epoch)?;
        let ax = self.link.call(
            "Accessibility.getPartialAXTree",
            json!({"backendNodeId":backend,"fetchRelatives":false}),
            epoch,
        )?;
        self.validate(id)?;
        let filter = &self.link.shared.filter;
        let el = &desc["node"];
        if el["backendNodeId"] != backend || el["nodeType"] != 1 {
            return Err(Error::StaleFrame);
        }
        let tag = filter
            .text(field(&el["localName"])?)
            .filter(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
            .ok_or(Error::Denied)?;
        let mut attributes = Vec::new();
        for pair in if el.get("attributes").is_some() {
            attrs(el)?
        } else {
            Vec::new()
        } {
            if matches!(pair.0, "type" | "role" | "lang" | "dir")
                && filter.safe(pair.0)
                && let Some(value) = filter.text(pair.1)
            {
                attributes.push((pair.0.to_owned(), value));
            }
        }
        let ax_node = ax["nodes"].as_array().and_then(|nodes| {
            nodes
                .iter()
                .find(|node| node["backendDOMNodeId"] == backend && node["ignored"] == false)
        });
        let summary = |key: &str| {
            ax_node
                .and_then(|n| n[key]["value"].as_str())
                .and_then(|s| filter.text(s))
        };
        let role = summary("role");
        let name = summary("name");
        let snippet = format!("{} {}", tag, name.as_deref().unwrap_or_default());
        let core = ElementAnnotation::new(ElementAnnotationInput {
            url: filter.origin(&obs.document.origin),
            css_selector: tag.clone(),
            fallback_locator: None,
            dom_snippet: filter.text(&snippet).unwrap_or_default(),
            bbox,
            viewport_dpr_milli: self.viewport.dpr_milli,
            cropped_png_ref: String::new(),
            user_note: note,
        });
        Ok(Annotation {
            core,
            frame: id,
            tag,
            attributes,
            role,
            name,
            timestamp_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| Error::Protocol)?
                .as_millis() as u64,
            page_x,
            page_y,
        })
    }

    pub fn click(&mut self, id: FrameId, point: ImagePoint) -> Result<()> {
        let (x, y) = point.css(self.viewport)?;
        self.validate(id)?;
        let event = |kind: &str| json!({"type":kind,"x":x,"y":y,"button":"left","clickCount":1});
        self.write(
            "Input.dispatchMouseEvent",
            event("mousePressed"),
            Some(id.document_epoch),
        )?;
        if self
            .write(
                "Input.dispatchMouseEvent",
                event("mouseReleased"),
                Some(id.document_epoch),
            )
            .is_err()
        {
            return self.unknown();
        }
        Ok(())
    }

    pub fn scroll(&mut self, id: FrameId, point: ImagePoint, dx: i32, dy: i32) -> Result<()> {
        let (x, y) = point.css(self.viewport)?;
        if dx.unsigned_abs() > 4096 || dy.unsigned_abs() > 4096 || (dx == 0 && dy == 0) {
            return Err(Error::InvalidInput);
        }
        self.validate(id)?;
        self.write(
            "Input.dispatchMouseEvent",
            json!({"type":"mouseWheel","x":x,"y":y,"deltaX":dx,"deltaY":dy}),
            Some(id.document_epoch),
        )?;
        Ok(())
    }

    /// Only plain, focused, non-sensitive text controls in the main document.
    pub fn insert_text(&mut self, id: FrameId, input: TextInput) -> Result<()> {
        if input.0.is_empty()
            || !self.link.shared.filter.safe(&input.0)
            || (input.0.bytes().filter(u8::is_ascii_digit).count() >= 4
                && input
                    .0
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-' || c.is_whitespace()))
        {
            return Err(Error::Denied);
        }
        self.validate(id)?;
        let epoch = Some(id.document_epoch);
        let doc = self
            .link
            .call("DOM.getDocument", json!({"depth":0}), epoch)?;
        let root = doc["root"]["nodeId"].as_u64().ok_or(Error::Protocol)?;
        let focused = self.link.call(
            "DOM.querySelector",
            json!({"nodeId":root,"selector":":focus"}),
            epoch,
        )?;
        let node = focused["nodeId"]
            .as_u64()
            .filter(|n| *n != 0)
            .ok_or(Error::Denied)?;
        let desc = self
            .link
            .call("DOM.describeNode", json!({"nodeId":node}), epoch)?;
        check_control(&self.link.shared.filter, &desc["node"])?;
        self.validate(id)?;
        let now = self.link.call(
            "DOM.querySelector",
            json!({"nodeId":root,"selector":":focus"}),
            epoch,
        )?;
        if now["nodeId"] != node {
            return Err(Error::Denied);
        }
        self.write("Input.insertText", json!({"text":input.0}), epoch)?;
        Ok(())
    }
}

fn check_control(f: &Filter, node: &Value) -> Result<()> {
    if !matches!(node["localName"].as_str(), Some("input" | "textarea")) {
        return Err(Error::Denied);
    }
    for (key, value) in attrs(node)? {
        if !f.safe(key)
            || !f.safe(value)
            || [
                "pin",
                "cvv",
                "cvc",
                "card",
                "auth",
                "pass",
                "otp",
                "pwd",
                "ssn",
                "验证码",
                "密码",
            ]
            .iter()
            .any(|s| value.to_lowercase().contains(s))
            || matches!(key, "readonly" | "disabled" | "hidden" | "inputmode")
            || (key == "type" && !matches!(value, "text" | "search"))
            || (key == "autocomplete" && value != "off")
        {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

fn attrs(node: &Value) -> Result<Vec<(&str, &str)>> {
    let values = node["attributes"].as_array().ok_or(Error::Protocol)?;
    if !values.len().is_multiple_of(2) || values.len() > 512 {
        return Err(Error::Denied);
    }
    values
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok((field(&pair[0])?, pair[1].as_str().ok_or(Error::Protocol)?)))
        .collect()
}

fn field(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(Error::Protocol)
}

impl ImagePoint {
    fn css(self, viewport: Viewport) -> Result<(i64, i64)> {
        fn axis(value: f64, extent: f64, size: u32) -> Result<i64> {
            if !extent.is_finite() || !(0.0..extent).contains(&value) {
                return Err(Error::InvalidInput);
            }
            let css = (value / extent * f64::from(size)).floor() as i64;
            if css >= i64::from(size) {
                return Err(Error::InvalidInput);
            }
            Ok(css)
        }
        Ok((
            axis(self.x, self.width, viewport.width)?,
            axis(self.y, self.height, viewport.height)?,
        ))
    }
}

fn bounds(quad: &Value, x: i64, y: i64) -> Result<CssBoundingBox> {
    let coords = quad
        .as_array()
        .filter(|a| a.len() == 8)
        .ok_or(Error::Protocol)?;
    let axis = |i: usize, point: i64| -> Result<(i64, u64)> {
        let mut min = i64::MAX;
        let mut max = i64::MIN;
        for v in coords.iter().skip(i).step_by(2) {
            let n = v
                .as_f64()
                .filter(|n| n.abs() <= 1e9)
                .ok_or(Error::Protocol)?;
            let px = (n * 1000.0).round() as i64;
            min = min.min(px);
            max = max.max(px);
        }
        if !(min..max).contains(&(point * 1000)) {
            return Err(Error::StaleFrame);
        }
        Ok((min, (max - min) as u64))
    };
    let (x_milli_px, width_milli_px) = axis(0, x)?;
    let (y_milli_px, height_milli_px) = axis(1, y)?;
    Ok(CssBoundingBox {
        x_milli_px,
        y_milli_px,
        width_milli_px,
        height_milli_px,
    })
}
