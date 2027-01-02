mod css_edit;
mod dom;
mod input;
mod pick;
mod style;
mod visual;

pub use css_edit::{CssRevertTarget, CssStyleMutation};
pub(crate) use pick::StyleLedger;
pub use pick::{MatchedStyle, PickedElement, StyleTarget};
pub use style::StyleRange;
pub use visual::{BrushInput, TraceInput, VisualDraft};

pub use dom::MAX_DOM_SNAPSHOT_BYTES;

use crate::{
    Annotation, BrowserBackend, BrowserError as Error, Diagnostics, FrameFormat, FrameId,
    ImagePoint, OpenCancel, Result, Snapshot, TextInput, Viewport,
    dev_proxy::DevProxy,
    diagnostics::Filter,
    egress::DevHop,
    transport::{ACTION, Commit, DevCdpTransport, Events, Gate, Link, Opening},
};
use base64::prelude::*;
use hex_core::{
    CssBoundingBox, ElementAnnotation, ElementAnnotationInput, SecretRedactor, SessionId,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

static GENERATION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, PartialEq)]
struct Document {
    frame: String,
    loader: String,
    origin: String,
    route: String,
}

#[derive(Clone, PartialEq)]
struct Observation {
    document: Document,
    epoch: u64,
    x: i64,
    y: i64,
    scroll: (f64, f64),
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

pub(super) struct DevState {
    pub(super) proxy: DevProxy,
    pub(super) refs: std::collections::HashMap<String, (u64, u64)>,
    pub(super) next_ref_seq: u64,
    style_ledger: Arc<Mutex<StyleLedger>>,
}

impl DevState {
    fn new(proxy: DevProxy) -> Self {
        Self {
            proxy,
            refs: std::collections::HashMap::new(),
            next_ref_seq: 1,
            style_ledger: Arc::default(),
        }
    }
    fn revoke(&mut self) {
        self.refs.clear();
        *self.style_ledger.lock().unwrap_or_else(|p| p.into_inner()) = StyleLedger::default();
        self.proxy.revoke();
    }
}

pub struct BrowserSession {
    link: Link,
    id: SessionId,
    generation: u64,
    // CDP stays at the requested DPR. Hit tests describe the displayed raster.
    live_viewport: Viewport,
    viewport: Viewport,
    sequence: u64,
    current: Option<(FrameId, Observation)>,
    dev: Option<DevState>,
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
    pub(super) fn attach(link: Link, id: SessionId) -> Result<Self> {
        Self::attach_inner(link, id, None)
    }

    pub(super) fn attach_dev(link: Link, id: SessionId, proxy: DevProxy) -> Result<Self> {
        Self::attach_inner(link, id, Some(proxy))
    }

    /// Opens a dev-egress `BrowserSession` backed by a controlled `DevCdpTransport`
    /// and a live per-session `DevProxy`. Never exposes raw CDP commands on the session.
    pub fn open_dev_with_transport(
        session: SessionId,
        proxy: DevProxy,
        transport: Box<dyn DevCdpTransport>,
        redactor: SecretRedactor,
        cancel: &OpenCancel,
    ) -> Result<Self> {
        if proxy.port() == 0 || proxy.is_revoked() {
            return Err(Error::Denied);
        }
        let link = Link::start(
            move |_| Ok(transport),
            Filter(redactor),
            Opening::new(cancel),
            Arc::<Gate>::default(),
        )?;
        Self::attach_dev(link, session, proxy)
    }

    fn attach_inner(mut link: Link, id: SessionId, dev_proxy: Option<DevProxy>) -> Result<Self> {
        link.call(
            "Browser.setDownloadBehavior",
            json!({"behavior":"deny"}),
            None,
        )?;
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
        // Runtime.enable also delivers exceptionThrown to the existing event pump.
        for method in ["Page.enable", "DOM.enable", "Runtime.enable", "Log.enable"] {
            link.call(method, json!({}), None)?;
        }
        link.call("Network.enable", json!({"maxPostDataSize":0}), None)?;
        link.call(
            "Network.setBypassServiceWorker",
            json!({"bypass":true}),
            None,
        )?;
        link.call(
            "Page.setLifecycleEventsEnabled",
            json!({"enabled":true}),
            None,
        )?;
        let mut session = Self {
            link,
            id,
            generation: GENERATION.fetch_add(1, Ordering::Relaxed),
            live_viewport: Viewport::default(),
            viewport: Viewport::default(),
            sequence: 0,
            current: None,
            dev: dev_proxy.map(DevState::new),
        };
        session.link.call(
            "Emulation.setDeviceMetricsOverride",
            session.live_viewport.parameters()?,
            None,
        )?;
        let initial = session.document()?;
        {
            let mut events = session.link.shared.events()?;
            if let Some(dev) = &session.dev {
                events.styles = Arc::downgrade(&dev.style_ledger);
            }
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
        if let Some(dev) = self.dev.as_mut() {
            dev.revoke();
        }
        let _ = self.stop_screencast();
        self.link.close()
    }

    pub fn dev_proxy_port(&self) -> Option<u16> {
        self.dev.as_ref().map(|d| d.proxy.port())
    }

    pub fn register_dev_origin(&self, origin: &str) -> Result<()> {
        self.dev
            .as_ref()
            .ok_or(Error::Denied)?
            .proxy
            .register_origin(origin)
    }

    fn send_navigation(&mut self, url: &str) -> Result<(u64, String, Value)> {
        let (ep, main) = {
            let events = self.link.shared.events()?;
            (events.epoch, events.main.clone().ok_or(Error::StaleFrame)?)
        };
        self.navigate_at(url, ep, main)
    }

    fn navigate_at(
        &mut self,
        url: &str,
        mut ep: u64,
        main: String,
    ) -> Result<(u64, String, Value)> {
        let params = json!({"url":url,"frameId":main});
        // Only Pump's epoch guard can return StaleFrame, before sending any bytes.
        let reply = match self.write("Page.navigate", params.clone(), Some(ep)) {
            Err(Error::StaleFrame) => {
                let events = self.link.shared.events()?;
                if !(events.resize_epoch == Some(ep)
                    && !events.navigating
                    && events.main.as_ref() == Some(&main))
                {
                    return Err(Error::StaleFrame);
                }
                ep = events.epoch;
                drop(events);
                self.write("Page.navigate", params, Some(ep))?
            }
            other => other?,
        };
        Ok((ep, main, reply))
    }

    pub fn navigate_dev(&mut self, url: &str) -> Result<()> {
        self.link.check()?;
        self.validate_dev_url(DevHop::Navigation, url)?;
        let (ep, main, res) = self.send_navigation(url)?;
        if res.get("errorText").is_some() {
            return Err(Error::Denied);
        }
        if res["frameId"] != main || res["isDownload"] == true {
            return self.unknown();
        }
        self.wait_navigation(ep, Navigation::Navigate(res["loaderId"].as_str()))
    }

    fn validate_dev_url(&self, hop: DevHop, raw: &str) -> Result<()> {
        let proxy = &self.dev.as_ref().ok_or(Error::Denied)?.proxy;
        let u = url::Url::parse(raw).map_err(|_| Error::Denied)?;
        let h = u.host_str().ok_or(Error::Denied)?;
        let p = u
            .port_or_known_default()
            .filter(|&p| p > 0)
            .ok_or(Error::Denied)?;
        let orig = format!("{}://{h}:{p}", u.scheme());
        let sch = matches!(
            (hop, u.scheme()),
            (DevHop::WebSocket, "ws" | "wss") | (_, "http" | "https")
        );
        if raw.len() <= 4096
            && !raw.contains(['@', '\\', '#'])
            && !raw.chars().any(|c| c.is_whitespace() || c.is_control())
            && sch
            && raw
                .strip_prefix(&orig)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(['/', '?']))
            && proxy.allows_origin(&orig)
        {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }

    pub fn go_back(&mut self) -> Result<()> {
        self.back()
    }

    pub fn go_forward(&mut self) -> Result<()> {
        self.forward()
    }

    pub fn export_since(&self, seq: u64) -> Result<(u64, Diagnostics)> {
        self.link.check()?;
        Ok(self
            .link
            .shared
            .events()?
            .rings
            .export_since(&self.link.shared.filter, seq))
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
        self.live_viewport = viewport;
        self.viewport = viewport;
        Ok(())
    }
}

impl Viewport {
    // Preserve the four-megapixel ceiling without changing page layout or DPR.
    pub fn frozen(self) -> Self {
        if self.width.saturating_mul(self.height) <= 1_000_000 {
            Self {
                dpr_milli: 2000,
                ..self
            }
        } else {
            self
        }
    }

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
    // Legacy human browsing only. A renderer controlled by CDP cannot attest
    // actual peers. Never use this route for ADE or developer services.
    fn browser_destination(&self, raw: &str) -> Result<url::Url> {
        let url = self.link.shared.filter.destination(raw)?;
        if !crate::dev_proxy::public_host(&url) {
            return Err(Error::Denied);
        }
        Ok(url)
    }

    pub fn navigate(&mut self, url: &str) -> Result<()> {
        if self.dev.is_some() {
            return self.navigate_dev(url);
        }
        let url = self.browser_destination(url)?;
        let (epoch, main, result) = self.send_navigation(url.as_str())?;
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
        let entry_url = field(&entry["url"])?;
        if entry_url != "about:blank" {
            if self.dev.is_some() {
                self.validate_dev_url(DevHop::Navigation, entry_url)?;
            } else {
                self.browser_destination(entry_url)?;
            }
        }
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
            let expected = {
                let shared = &self.link.shared;
                let Ok(mut events) = shared.events() else {
                    break;
                };
                if !events.dead && !navigation.ready(&events, prior) {
                    events.waiting_for_navigation = true;
                    shared.wake();
                }
                let left = end.saturating_duration_since(Instant::now());
                let Ok((mut events, _)) = shared.events_cv.wait_timeout_while(events, left, |ev| {
                    !ev.dead && !navigation.ready(ev, prior)
                }) else {
                    break;
                };
                events.waiting_for_navigation = false;
                if events.dead || Instant::now() >= end {
                    break;
                }
                navigation.ready(&events, prior).then_some(events.committed)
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
        }
        self.unknown()
    }

    fn document(&mut self) -> Result<Document> {
        let tree = self.link.call("Page.getFrameTree", json!({}), None)?;
        let frame = &tree["frameTree"]["frame"];
        let raw = field(&frame["url"])?;
        if raw != "about:blank" {
            if self.dev.is_some() {
                self.validate_dev_url(DevHop::Navigation, raw)?;
            } else {
                self.browser_destination(raw)?;
            }
        }
        Ok(Document {
            frame: field(&frame["id"])?.to_owned(),
            loader: field(&frame["loaderId"])?.to_owned(),
            origin: if raw == "about:blank" {
                raw.to_owned()
            } else {
                let origin = url::Url::parse(raw)
                    .map_err(|_| Error::Denied)?
                    .origin()
                    .ascii_serialization();
                let safe = self.link.shared.filter.origin(&origin);
                if safe.is_empty() {
                    "null".to_owned()
                } else {
                    safe
                }
            },
            route: if self.dev.is_some() {
                self.link.shared.filter.diagnostic_url(
                    field(&frame["url"])?
                        .split(['?', '#'])
                        .next()
                        .unwrap_or_default(),
                )
            } else {
                String::new()
            },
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
            scroll: (
                visual["pageX"].as_f64().unwrap_or(x as f64),
                visual["pageY"].as_f64().unwrap_or(y as f64),
            ),
        })
    }

    #[must_use]
    pub fn is_screencast_active(&self) -> bool {
        self.link.shared.events().is_ok_and(|e| {
            !e.navigating && e.cast.as_ref().is_some_and(|cast| cast.epoch == e.epoch)
        })
    }

    /// A capture may lend a read-only observation without keeping the renderer alive.
    pub fn screencast_probe(
        &self,
        session: &SessionId,
    ) -> Result<Box<dyn Fn() -> Result<bool> + Send>> {
        self.check_ready(session)?;
        let shared = Arc::downgrade(&self.link.shared);
        Ok(Box::new(move || {
            let shared = shared.upgrade().ok_or(Error::Disconnected)?;
            let events = shared.live_events()?;
            if events.navigating
                || events
                    .cast
                    .as_ref()
                    .is_some_and(|c| c.epoch != events.epoch)
            {
                return Err(Error::StaleFrame);
            }
            Ok(events
                .cast
                .as_ref()
                .is_some_and(|cast| cast.epoch == events.epoch))
        }))
    }

    pub fn start_screencast(
        &mut self,
        on_screencast_frame: impl Fn() + Send + Sync + 'static,
    ) -> Result<()> {
        self.stop_screencast()?;
        let epoch = self.epoch()?;
        self.link.shared.events()?.cast = Some(crate::transport::Screencast {
            epoch,
            on_screencast_frame: Arc::new(on_screencast_frame),
            next_delivery: Instant::now(),
            frame: None,
            scroll: None,
        });
        let result = self.link.call(
            "Page.startScreencast",
            json!({
                "format":"jpeg","quality":80,"everyNthFrame":3,
                "maxWidth":self.live_viewport.width,"maxHeight":self.live_viewport.height
            }),
            Some(epoch),
        );
        if result.is_err() {
            self.link.shared.events()?.cast = None;
        }
        result.map(|_| ())
    }

    pub fn stop_screencast(&mut self) -> Result<()> {
        if self.link.shared.events()?.cast.take().is_some() {
            self.link.call("Page.stopScreencast", json!({}), None)?;
        }
        Ok(())
    }

    pub fn take_latest_screencast(&mut self) -> Result<Option<Snapshot>> {
        self.link.check()?;
        let (epoch, pixels, scroll, revision) = {
            let mut events = self.link.shared.events()?;
            let Some(cast) = events.cast.as_mut() else {
                return Ok(None);
            };
            // Other subscriptions can wake the daemon too. Pace actual consumption,
            // not the notification, so a delayed reader never drains a burst.
            if Instant::now() < cast.next_delivery {
                return Ok(None);
            }
            let Some(bytes) = cast.frame.take() else {
                return Ok(None);
            };
            cast.next_delivery = Instant::now() + Duration::from_millis(72);
            (
                cast.epoch,
                bytes,
                cast.scroll.ok_or(Error::StaleFrame)?,
                events.scroll_revision,
            )
        };
        let mut observation = match &self.current {
            Some((_, obs)) if obs.epoch == epoch => obs.clone(),
            _ => self.observe()?,
        };
        if observation.epoch != epoch || self.epoch()? != epoch {
            return Err(Error::StaleFrame);
        }
        observation.scroll = scroll;
        observation.x = scroll.0.round() as i64;
        observation.y = scroll.1.round() as i64;
        self.snapshot(
            observation,
            FrameFormat::Jpeg,
            pixels,
            self.live_viewport,
            Some(revision),
        )
        .map(Some)
    }

    /// Immutable host reads only. Mutations still require validate() on the latest ID.
    pub fn validate_frame_epoch(&self, id: FrameId) -> Result<()> {
        self.link.check()?;
        if id.session != self.id
            || id.target_generation != self.generation
            || self.epoch()? != id.document_epoch
        {
            return Err(Error::StaleFrame);
        }
        Ok(())
    }

    /// Capture atomically with respect to observed document and scroll changes.
    pub fn capture(&mut self) -> Result<Snapshot> {
        self.capture_png(self.live_viewport)
    }

    pub fn freeze_frame(&mut self, id: FrameId) -> Result<Snapshot> {
        let expected = self.validate(id)?;
        let frozen = self.capture_frozen()?;
        if self
            .current
            .as_ref()
            .is_none_or(|(_, obs)| obs != &expected)
        {
            self.current = None;
            return Err(Error::StaleFrame);
        }
        Ok(frozen)
    }

    pub fn capture_frozen(&mut self) -> Result<Snapshot> {
        self.stop_screencast()?;
        self.capture_png(self.live_viewport.frozen())
    }

    fn capture_png(&mut self, output: Viewport) -> Result<Snapshot> {
        self.current = None;
        let before = self.observe()?;
        let mut params = json!({"format":"png","fromSurface":true,"captureBeyondViewport":false});
        // Beyond-viewport capture resizes Chromium twice and invalidates the document epoch.
        if output != self.live_viewport {
            params["clip"] = json!({
                "x":before.x,"y":before.y,"width":output.width,"height":output.height,
                "scale":f64::from(output.dpr_milli) / f64::from(self.live_viewport.dpr_milli)
            });
        }
        let png = self
            .link
            .call("Page.captureScreenshot", params, Some(before.epoch))?;
        let pixels = BASE64_STANDARD
            .decode(field(&png["data"])?)
            .map_err(|_| Error::Protocol)?;
        let dimension = |value: u32| (f64::from(value * output.dpr_milli) / 1000.0).round() as u32;
        if !pixels.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
            || pixels.get(16..20) != Some(&dimension(output.width).to_be_bytes())
            || pixels.get(20..24) != Some(&dimension(output.height).to_be_bytes())
            || !pixels.ends_with(b"IEND\xaeB\x60\x82")
        {
            return Err(Error::Protocol);
        }
        if before != self.observe()? {
            return Err(Error::StaleFrame);
        }
        self.snapshot(before, FrameFormat::Png, pixels, output, None)
    }

    fn snapshot(
        &mut self,
        before: Observation,
        format: FrameFormat,
        pixels: Vec<u8>,
        viewport: Viewport,
        scroll_revision: Option<u64>,
    ) -> Result<Snapshot> {
        self.sequence = self.sequence.checked_add(1).ok_or(Error::Protocol)?;
        let id = FrameId {
            session: self.id,
            target_generation: self.generation,
            document_epoch: before.epoch,
            sequence: self.sequence,
            scroll_revision,
        };
        self.viewport = viewport;
        let origin = before.document.origin.clone();
        let scroll_offset = before.scroll;
        self.current = Some((id, before));
        Ok(Snapshot {
            scroll_offset,
            origin,
            id,
            viewport,
            format,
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
        if self.observe()? != before
            || matches!(id.scroll_revision, Some(r) if r != self.link.shared.events()?.scroll_revision)
        {
            self.current = None;
            return Err(Error::StaleFrame);
        }
        Ok(before)
    }
}

fn field(value: &Value) -> Result<&str> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(Error::Protocol)
}

#[test]
fn inv_v46_sec4b_resize_retries_only_unsent_navigation() -> Result<()> {
    use crate::tests::{Mode, open};
    for (resize, navigating, changed) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let (mut browser, trace) = open(Mode::Normal)?;
        browser.set_viewport(Viewport::default())?;
        let (old, main) = {
            let mut events = browser.link.shared.events()?;
            let old = events.epoch;
            let main = events.main.clone().ok_or(Error::Protocol)?;
            events.epoch += 1;
            events.resize_epoch = resize.then_some(old);
            events.navigating = navigating;
            if changed {
                events.main = Some("replaced".into());
            }
            (old, main)
        };
        let result = browser.navigate_at("https://example.test/page", old, main);
        let retry = resize && !navigating && !changed;
        if retry {
            result?;
        } else {
            assert!(matches!(result, Err(Error::StaleFrame)));
        }
        let sent = trace.methods.lock().map_err(|_| Error::Protocol)?;
        assert_eq!(
            sent.iter().filter(|s| *s == "Page.navigate").count(),
            usize::from(retry)
        );
    }
    Ok(())
}
