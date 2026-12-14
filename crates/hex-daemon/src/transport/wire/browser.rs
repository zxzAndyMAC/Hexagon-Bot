use super::*;
use BrowserSessionLifecycleState as State;
use ProcessCleanupStatus as Cleanup;
use hex_browser::{self as br, BrowserBackend, BrowserError as B};
use resources::Owner;
use std::sync::Mutex;
use uuid::Uuid;
pub(super) fn init(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS browser_dispatch(
        key TEXT PRIMARY KEY NOT NULL,epoch INTEGER NOT NULL,state TEXT NOT NULL)",
    )?;
    Ok(())
}
fn map(e: B) -> Error {
    match e {
        B::Denied => Error::Denied,
        B::StaleFrame | B::Busy => Error::Stale,
        B::InvalidInput => Error::Invalid,
        B::OutcomeUnknown => Error::OutcomeUnknown,
        _ => Error::Rpc(ErrorCode::BrowserUnavailable),
    }
}
fn viewport(v: BrowserViewport) -> br::Viewport {
    br::Viewport {
        width: v.width,
        height: v.height,
        dpr_milli: v.dpr_milli,
    }
}
fn point(p: ImagePoint) -> br::ImagePoint {
    br::ImagePoint {
        x: p.x,
        y: p.y,
        width: p.width,
        height: p.height,
    }
}
fn core(id: &SessionId) -> Result<hex_core::SessionId> {
    let uuid = Uuid::try_parse(id.as_str()).map_err(|_| Error::Invalid)?;
    Ok(hex_core::SessionId::from_uuid(
        hex_core::UuidV7::try_from_bytes(uuid.into_bytes()).map_err(|_| Error::Invalid)?,
    ))
}
fn target(c: &C) -> Option<&SessionId> {
    match c {
        C::OpenBrowserSession { session_id, .. }
        | C::CloseBrowserSession { session_id }
        | C::NavigateBrowser { session_id, .. }
        | C::CaptureBrowserFrame { session_id }
        | C::AnnotateBrowserElement { session_id, .. }
        | C::DispatchBrowserInput { session_id, .. } => Some(session_id),
        _ => None,
    }
}
pub(super) fn handles(c: &C) -> bool {
    target(c).is_some()
}
#[derive(Default)]
pub(in crate::transport) struct Browser {
    slot: Mutex<Slot>,
    // Observers never hold the CDP write lease or wait for a page load.
    view: Mutex<std::collections::HashMap<SessionId, (SafeU64, Owner, BrowserStatusEvent)>>,
}
#[derive(Default)]
struct Slot {
    verification: Option<std::thread::JoinHandle<Option<br::BrowserDriver>>>,
    driver: Option<br::BrowserDriver>,
    active: Option<Active>,
}
impl Slot {
    fn finish_verification(&mut self) {
        if let Some(worker) = self.verification.take() {
            // Failed verification or a failed worker disables only browsing.
            self.driver = worker.join().ok().flatten();
        }
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.finish_verification();
    }
}
struct Active {
    owner: Owner,
    id: SessionId,
    engine: br::BrowserSession,
    viewport: BrowserViewport,
    latest: Option<(br::FrameId, BrowserFrameSummary)>,
}
impl Active {
    fn frame(&self, id: &FrameId) -> Result<br::FrameId> {
        self.latest
            .as_ref()
            .filter(|(_, v)| v.frame_id == *id)
            .map(|(key, _)| *key)
            .ok_or(Error::Stale)
    }
    fn summary(&self) -> Option<BrowserFrameSummary> {
        self.latest.as_ref().map(|(_, f)| f.clone())
    }
}
impl Browser {
    // A short-lived socket is a view, never the lifetime of a managed
    // browser. Only the operation holds the exclusive slot. Launcher death,
    // explicit close, revocation and shutdown release the process.
    pub(in crate::transport) fn prepare(&self, root: &std::path::Path) -> Result<()> {
        let app = crate::upgrade::data_root(root).join("Google Chrome for Testing.app");
        // Installation is optional. Keep the launch gate (or its absence)
        // for this entire daemon epoch, including after a failed cleanup.
        // Resolve the installation once, before publishing the endpoint.
        // A large pinned bundle can exceed the desktop bootstrap budget.
        // Start verification now, independently of any future RPC, without
        // holding up authentication, SQLite, or other service channels.
        if let Ok(app) = app.canonicalize() {
            let root = root.to_owned();
            self.slot.lock().map_err(|_| Error::Stopped)?.verification =
                std::thread::Builder::new()
                    .name("browser-verify".into())
                    .spawn(move || br::BrowserDriver::verify(&app, &root).ok())
                    .ok();
        }
        Ok(())
    }
    fn publish(
        &self,
        owner: &Owner,
        state: State,
        latest_frame: Option<BrowserFrameSummary>,
        cleanup: Option<Cleanup>,
    ) -> Result<()> {
        let session_id = owner.session.clone().ok_or(Error::Invalid)?;
        let mut v = self.view.lock().map_err(|_| Error::Stopped)?;
        let seq = v.get(&session_id).map_or(1, |(n, _, _)| n.get()) + 1;
        v.insert(
            session_id.clone(),
            (
                safe(seq)?,
                owner.clone(),
                BrowserStatusEvent {
                    session_id,
                    state,
                    latest_frame,
                    cleanup,
                    reason: None,
                    updated_at_ms: now()?,
                },
            ),
        );
        Ok(())
    }
    fn close(&self, slot: &mut Slot) -> Result<Cleanup> {
        let Some(mut active) = slot.active.take() else {
            return Err(Error::Stale);
        };
        // Even if publication fails, a live engine is still ours to drain.
        let closing = self.publish(&active.owner, State::Closing, None, None);
        let closed = active.engine.close();
        let retired = slot
            .driver
            .as_ref()
            .is_some_and(|d| d.wait_for_cleanup().is_ok());
        let clean = closed.is_ok() && retired;
        let (state, cleanup) = if clean {
            (State::Closed, Cleanup::Confirmed)
        } else {
            (State::QuarantinedCleanupUnconfirmed, Cleanup::Unknown)
        };
        self.publish(&active.owner, state, None, Some(cleanup))?;
        closing.map(|_| cleanup)
    }
    pub(super) fn revoke(&self, id: &WorkspaceScopeId, generation: &str) -> Result<()> {
        let mut slot = self.slot.lock().map_err(|_| Error::Stopped)?;
        if slot.active.as_ref().is_some_and(|a| {
            a.owner.scope.as_ref() == Some(id) && a.owner.generation.as_deref() == Some(generation)
        }) && self.close(&mut slot)? != Cleanup::Confirmed
        {
            return Err(Error::OutcomeUnknown);
        }
        Ok(())
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.slot.lock()
            && slot.active.is_some()
        {
            let _ = self.close(&mut slot);
        }
    }
}
impl Kernel {
    fn browser_owner(&self, s: &Session, id: &SessionId) -> Result<Owner> {
        let key = Uuid::try_parse(id.as_str()).map_err(|_| Error::Invalid)?;
        self.authorize(s, key, Op::Cdp)?;
        let id = id.clone();
        let app = self.gate.application(s)?;
        self.store.db.call(move |db| {
            let session = SessionSummary::get(db, &id)?;
            workspace::check(db, &session)?;
            let scope = session.workspace.scope_id().cloned();
            let generation = scope
                .as_ref()
                .map(|scope| workspace::generation(db, scope))
                .transpose()?;
            Ok(Owner {
                app,
                session: Some(id),
                scope,
                generation,
            })
        })
    }
    pub(super) fn browser_status(
        &self,
        s: &Session,
        id: &SessionId,
    ) -> Result<(SafeU64, BrowserStatusEvent)> {
        let owner = self.browser_owner(s, id)?;
        let view = self
            .resources
            .browser
            .view
            .lock()
            .map_err(|_| Error::Stopped)?;
        if let Some((seq, target, event)) = view.get(id)
            && target == &owner
        {
            return Ok((*seq, event.clone()));
        }
        Ok((
            safe(1)?,
            BrowserStatusEvent {
                session_id: id.clone(),
                state: State::Closed,
                latest_frame: None,
                cleanup: None,
                reason: None,
                updated_at_ms: self.epoch,
            },
        ))
    }
    fn reserve_browser_write(&self, id: &SessionId, request: &RequestId) -> Result<String> {
        let key = hex_core::sha256(json(&(id, request))?.as_bytes()).to_hex();
        let hash = key.clone();
        let epoch = self.epoch.get() as i64;
        self.store.db.write(move |db| {
            require(
                db.execute(
                    "INSERT OR IGNORE INTO browser_dispatch VALUES(?,?,'dispatching')",
                    rusqlite::params![hash, epoch],
                )? == 1,
            )
        })?;
        Ok(key)
    }
    fn record_browser_write<T>(&self, key: String, result: &Result<T>) -> Result<()> {
        let state = match result {
            Ok(_) => "dispatched",
            Err(Error::OutcomeUnknown) => "unknown",
            Err(_) => "rejected",
        };
        self.store
            .db
            .write(move |db| {
                require(
                    db.execute(
                        "UPDATE browser_dispatch SET state=? WHERE key=? AND state='dispatching'",
                        [state, &key],
                    )? == 1,
                )
            })
            .map_err(|_| Error::OutcomeUnknown)
    }
    pub(super) fn browser(&self, s: &Session, request: &RequestId, c: C) -> Result<A> {
        let id = target(&c).ok_or(Error::Invalid)?.clone();
        let browser = &self.resources.browser;
        let mut slot = browser.slot.try_lock().map_err(|_| Error::Stale)?;
        let owner = self.browser_owner(s, &id)?;
        if let C::OpenBrowserSession {
            viewport: requested,
            ..
        } = c
        {
            require(slot.active.is_none())?;
            let requested = requested.unwrap_or_default();
            let resize = (requested != BrowserViewport::default())
                .then(|| self.reserve_browser_write(&id, request))
                .transpose()?;
            browser.publish(&owner, State::Opening, None, None)?;
            self.changes.notify();
            let opened = (|| {
                slot.finish_verification();
                require(self.browser_owner(s, &id)? == owner)?;
                let driver = slot
                    .driver
                    .as_ref()
                    .ok_or(Error::Rpc(ErrorCode::BrowserUnavailable))?;
                let engine = driver
                    .open(
                        core(&id)?,
                        hex_core::SecretRedactor::new(),
                        &br::OpenCancel::default(),
                    )
                    .map_err(map)?;
                // Take ownership before any fallible setup. Every later
                // error, including a lost UPDATE after a viewport write,
                // follows the same checked close path as explicit shutdown.
                slot.active = Some(Active {
                    owner: owner.clone(),
                    id: id.clone(),
                    engine,
                    viewport: requested,
                    latest: None,
                });
                let engine = &mut slot.active.as_mut().ok_or(Error::Stopped)?.engine;
                engine.check_ready(&core(&id)?).map_err(map)?;
                if let Some(key) = resize {
                    require(self.browser_owner(s, &id)? == owner)?;
                    let result = engine.set_viewport(viewport(requested)).map_err(map);
                    self.record_browser_write(key, &result)?;
                    result?;
                }
                require(self.browser_owner(s, &id)? == owner)?;
                browser.publish(&owner, State::Ready, None, None)
            })();
            if let Err(e) = opened {
                if slot.active.is_some() {
                    // Cleanup evidence is independent of the original
                    // dispatch outcome. An indeterminate close is published
                    // as quarantined and never authorizes a new driver.
                    browser
                        .close(&mut slot)
                        .map_err(|_| Error::OutcomeUnknown)?;
                } else {
                    let ok = slot
                        .driver
                        .as_ref()
                        .is_none_or(|d| d.wait_for_cleanup().is_ok());
                    browser.publish(
                        &owner,
                        if ok {
                            State::Closed
                        } else {
                            State::QuarantinedCleanupUnconfirmed
                        },
                        None,
                        Some(if ok {
                            Cleanup::Confirmed
                        } else {
                            Cleanup::Unknown
                        }),
                    )?;
                }
                self.changes.notify();
                return Err(e);
            }
            self.changes.notify();
            return Ok(A::BrowserSessionOpened {
                session_id: id,
                state: State::Ready,
                viewport: requested,
            });
        }
        let a = slot
            .active
            .as_mut()
            .filter(|a| a.owner == owner)
            .ok_or(Error::Denied)?;
        if matches!(c, C::CloseBrowserSession { .. }) {
            let cleanup = browser.close(&mut slot)?;
            self.changes.notify();
            let state = if cleanup == Cleanup::Confirmed {
                State::Closed
            } else {
                State::QuarantinedCleanupUnconfirmed
            };
            return Ok(A::BrowserSessionClosed {
                session_id: id,
                state,
                cleanup,
            });
        }
        a.engine.check_ready(&core(&id)?).map_err(map)?;
        // Log only opaque request hashes. Never persist URLs, pixels, input,
        // notes or page text. A lost reply is not a license to redispatch.
        let key = if matches!(
            c,
            C::NavigateBrowser { .. } | C::DispatchBrowserInput { .. }
        ) {
            Some(self.reserve_browser_write(&id, request)?)
        } else {
            None
        };
        let result = a.apply(c);
        // Never release a captured result after its directory was revoked
        // while the driver was outside the SQLite writer.
        let current = self.browser_owner(s, &id).is_ok_and(|o| o == owner);
        let unknown = matches!(result, Err(Error::OutcomeUnknown));
        if unknown || !current {
            browser.close(&mut slot)?;
        } else if result.is_ok() {
            browser.publish(&owner, State::Ready, a.summary(), None)?;
        }
        self.changes.notify();
        if let Some(key) = key
            && let Err(e) = self.record_browser_write(key, &result)
        {
            if slot.active.is_some() {
                browser.close(&mut slot)?;
            }
            self.changes.notify();
            return Err(e);
        }
        if !current {
            return Err(Error::Denied);
        }
        result
    }
    pub(super) fn diagnostics(&self, s: &Session, id: SessionId, limit: Option<u32>) -> Result<R> {
        let owner = self.browser_owner(s, &id)?;
        let slot = self
            .resources
            .browser
            .slot
            .try_lock()
            .map_err(|_| Error::Stale)?;
        let a = slot
            .active
            .as_ref()
            .filter(|a| a.owner == owner)
            .ok_or(Error::Denied)?;
        a.engine.check_ready(&core(&id)?).map_err(map)?;
        let d = a.engine.diagnostics().map_err(map)?;
        let n = limit.unwrap_or(128).min(128) as usize;
        let trust = ContentTrust::UntrustedWebContent;
        let mut console = vec![];
        let mut network = vec![];
        for e in d.console.into_iter().rev().take(n) {
            console.push(BrowserConsoleEntry {
                trust,
                level: e.level,
                text: e.text,
                source: match e.source {
                    br::ConsoleSource::BrowserLog => BrowserConsoleSource::BrowserLog,
                    br::ConsoleSource::ConsoleApi => BrowserConsoleSource::ConsoleApi,
                },
                category: e.category,
                timestamp_ms: safe(e.timestamp_ms)?,
            });
        }
        for e in d.network.into_iter().rev().take(n) {
            network.push(BrowserNetworkEntry {
                trust,
                request_id: e.request_id,
                method: e.method,
                origin: e.url,
                status: e.status,
                mime: e.mime,
                elapsed_ms: e.elapsed_ms.map(safe).transpose()?,
                failed_error: e.failed_error,
            });
        }
        console.reverse();
        network.reverse();
        let mut diagnostics = BrowserDiagnosticsSnapshot {
            session_id: id,
            console,
            network,
            console_capacity: 128,
            network_capacity: 128,
        };
        while json(&diagnostics)?.len() > MAX_FRAME - 1024 {
            if diagnostics.console.len() >= diagnostics.network.len() {
                diagnostics.console.remove(0);
            } else {
                diagnostics.network.remove(0);
            }
        }
        Ok(R::BrowserDiagnostics { diagnostics })
    }
}
impl Active {
    fn apply(&mut self, c: C) -> Result<A> {
        let session_id = self.id.clone();
        match c {
            C::NavigateBrowser { action, .. } => {
                use BrowserNavigationAction::*;
                match action {
                    Navigate { url } => self.engine.navigate(&url),
                    Reload => self.engine.reload(),
                    Back => self.engine.back(),
                    Forward => self.engine.forward(),
                    SetViewport { viewport: v } => {
                        self.engine.set_viewport(viewport(v)).map_err(map)?;
                        self.viewport = v;
                        Ok(())
                    }
                }
                .map_err(map)?;
                self.latest = None;
                Ok(A::BrowserNavigated {
                    session_id,
                    viewport: self.viewport,
                    outcome_unknown: false,
                })
            }
            C::CaptureBrowserFrame { .. } => {
                let shot = self.engine.capture().map_err(map)?;
                let key = shot.id;
                let frame_id = FrameId {
                    session_id,
                    target_generation: safe(key.target_generation())?,
                    document_epoch: safe(key.document_epoch())?,
                    sequence: safe(key.sequence())?,
                };
                let viewport_box = ViewportBbox {
                    x: 0.,
                    y: 0.,
                    width: f64::from(shot.viewport.width),
                    height: f64::from(shot.viewport.height),
                };
                // Snapshot has no authoritative origin. Never promote a
                // subresource or pre-redirect request URL into page identity.
                let frame = BrowserFrameSummary {
                    frame_id,
                    viewport: self.viewport,
                    viewport_box,
                    origin: String::new(),
                    png_byte_len: safe(shot.host_png().len() as u64)?,
                    captured_at_ms: now()?,
                };
                self.latest = Some((key, frame.clone()));
                Ok(A::BrowserFrameCaptured { frame })
            }
            C::AnnotateBrowserElement {
                frame_id,
                point: p,
                user_note,
                ..
            } => {
                if !user_note.is_empty() {
                    clean(&user_note)?;
                }
                let a = self
                    .engine
                    .annotate(self.frame(&frame_id)?, point(p), &user_note)
                    .map_err(map)?;
                let v = a.core;
                let b = v.bbox;
                let bbox = ViewportBbox {
                    x: b.x_milli_px as f64 / 1000.,
                    y: b.y_milli_px as f64 / 1000.,
                    width: b.width_milli_px as f64 / 1000.,
                    height: b.height_milli_px as f64 / 1000.,
                };
                let annotation = ElementAnnotation::untrusted(
                    v.url,
                    v.css_selector,
                    v.fallback_locator,
                    v.dom_snippet,
                    bbox,
                    f64::from(v.viewport_dpr_milli) / 1000.,
                    None,
                    v.user_note,
                    frame_id.document_epoch,
                    frame_id.sequence,
                );
                let draft = Box::new(BrowserAnnotationDraft {
                    trust: ContentTrust::UntrustedWebContent,
                    annotation,
                    frame_id,
                    timestamp_ms: safe(a.timestamp_ms)?,
                    page_x: a.page_x.try_into().map_err(|_| Error::Invalid)?,
                    page_y: a.page_y.try_into().map_err(|_| Error::Invalid)?,
                    tag: a.tag,
                    attributes: a
                        .attributes
                        .into_iter()
                        .map(|(name, value)| BrowserAttributePair { name, value })
                        .collect(),
                    role: a.role,
                    name: a.name,
                    requires_human_confirmation: true,
                });
                Ok(A::BrowserElementAnnotated { draft })
            }
            C::DispatchBrowserInput { action, .. } => {
                use BrowserInputAction::*;
                let id = match &action {
                    Click { frame_id, .. }
                    | InsertText { frame_id, .. }
                    | Scroll { frame_id, .. } => frame_id.clone(),
                };
                let key = self.frame(&id)?;
                match action {
                    Click { point: p, .. } => self.engine.click(key, point(p)),
                    Scroll {
                        point: p,
                        delta_x,
                        delta_y,
                        ..
                    } => self.engine.scroll(key, point(p), delta_x, delta_y),
                    InsertText { text, .. } => {
                        self.engine.insert_text(key, br::TextInput::new(text))
                    }
                }
                .map_err(map)?;
                self.latest = None;
                Ok(A::BrowserInputDispatched {
                    session_id,
                    frame_id: id,
                    dispatched: true,
                    outcome_unknown: false,
                })
            }
            _ => Err(Error::Invalid),
        }
    }
}
