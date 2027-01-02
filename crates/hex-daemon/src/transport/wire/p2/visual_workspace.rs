use super::*;
use browser::map;
use engines::workspace_set::{Grant, WorkspaceSet};
use hex_browser as br;
use hex_core as h;

#[path = "visual_raster.rs"]
mod visual_raster;

fn view(db: &Connection, id: &str) -> Result<WorkspaceSetView> {
    let set = WorkspaceSet::load(db, id)?;
    let (name,primary,created,updated)=db.query_row("SELECT display_name,primary_scope_id,created_at_ms,updated_at_ms FROM workspace_sets WHERE set_id=?",[id],|r|Ok((r.get(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?)))?;
    let linked_roots = set
        .links()
        .map(|(alias, scope, read_only)| LinkedWorkspaceRoot {
            alias: alias.into(),
            workspace_scope_id: WorkspaceScopeId::new(scope),
            display_name: alias.into(),
            read_only,
        })
        .collect();
    Ok(WorkspaceSetView {
        set_id: UuidV7::new(id),
        display_name: name,
        primary_scope_id: WorkspaceScopeId::new(primary),
        linked_roots,
        created_at_ms: safe(created as u64)?,
        updated_at_ms: safe(updated as u64)?,
    })
}
pub(super) fn sets(k: &Kernel) -> Result<R> {
    k.store.db.call(|db| {
        let mut stmt = db.prepare(
            "SELECT set_id FROM workspace_sets ORDER BY updated_at_ms DESC,set_id LIMIT 64",
        )?;
        let sets = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .map(|id| view(db, &id?))
            .collect::<Result<_>>()?;
        Ok(R::WorkspaceSetList { sets })
    })
}
pub(super) fn update_set(k: &Kernel, c: C) -> Result<A> {
    match c {
        C::DeleteWorkspaceSet { set_id } => k.store.db.write(move |db| {
            require(
                db.execute(
                    "DELETE FROM workspace_sets WHERE set_id=?",
                    [set_id.as_str()],
                )? == 1,
            )?;
            Ok(A::WorkspaceSetDeleted { set_id })
        }),
        C::UpsertWorkspaceSet {
            set_id,
            display_name,
            primary_scope_id,
            linked_roots,
        } => {
            clean_display_label(&display_name, 128)?;
            valid(linked_roots.len() <= MAX_LINKED_WORKSPACE_ROOTS)?;
            let primary = k.directory(&primary_scope_id)?;
            let roots = linked_roots
                .into_iter()
                .map(|r| Ok((k.directory(&r.workspace_scope_id)?, r)))
                .collect::<Result<Vec<_>>>()?;
            k.store.db.write(move |db| {
                let id = set_id.map_or_else(fresh, |v| v.to_string());
                uuid::Uuid::try_parse(&id).map_err(|_| Error::Invalid)?;
                let p = Grant::pin(db, &primary_scope_id, &primary, "primary", false)?;
                let linked = roots
                    .iter()
                    .map(|(path, r)| {
                        Grant::pin(db, &r.workspace_scope_id, path, &r.alias, r.read_only)
                    })
                    .collect::<Result<Vec<_>>>()?;
                let created = db
                    .query_row(
                        "SELECT created_at_ms FROM workspace_sets WHERE set_id=?",
                        [&id],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()?;
                db.execute("DELETE FROM workspace_sets WHERE set_id=?", [&id])?;
                WorkspaceSet::create(db, &id, &display_name, p, linked, now()?.get())?;
                if let Some(t) = created {
                    db.execute(
                        "UPDATE workspace_sets SET created_at_ms=? WHERE set_id=?",
                        params![t, id],
                    )?;
                }
                Ok(A::WorkspaceSetSaved {
                    set: view(db, &id)?,
                })
            })
        }
        _ => Err(Error::Invalid),
    }
}

pub(in crate::transport::wire) type Frame = (Arc<br::Snapshot>, BrowserFrameSummary);

#[derive(Default)]
pub(in crate::transport::wire) struct Visual {
    pub(in crate::transport::wire) latest: Option<Frame>,
    sequences: std::ops::Range<u64>,
    previous: std::collections::VecDeque<Frame>,
    pub(in crate::transport::wire) pending: Option<browser::VisualDelivery>,
    frames: Vec<(h::ContentDigest, br::FrameId)>,
    picks: Vec<(PickedElement, Option<br::StyleTarget>)>,
    draft: Option<br::VisualDraft>,
    // VisualDraft requires a real DOM selection. Keep unanchored strokes local to this frame.
    brush_draft: Option<(br::BrushInput, Option<h::SparseCursorTrace>)>,
}
const TRUST: ContentTrust = ContentTrust::UntrustedWebContent;

impl Visual {
    pub(in crate::transport::wire) fn read(&self, sequence: SafeU64) -> Option<&Frame> {
        self.latest
            .iter()
            .chain(&self.previous)
            .find(|(_, frame)| frame.frame_id.sequence == sequence)
    }

    pub(in crate::transport::wire) fn resolve_live_input(
        &self,
        id: &FrameId,
    ) -> Option<br::FrameId> {
        let (latest, current) = self.latest.as_ref()?;
        if current.frame_id == *id {
            return Some(latest.id);
        }
        if latest.format != br::FrameFormat::Jpeg {
            return None;
        }
        for (shot, frame) in &self.previous {
            if shot.format != br::FrameFormat::Jpeg
                || frame.frame_id.session_id != current.frame_id.session_id
                || frame.frame_id.target_generation != current.frame_id.target_generation
                || frame.frame_id.document_epoch != current.frame_id.document_epoch
                || frame.viewport != current.viewport
                || shot.id.scroll_revision() != latest.id.scroll_revision()
                || frame.viewport_box != current.viewport_box
            {
                break;
            }
            if frame.frame_id == *id {
                return Some(latest.id);
            }
        }
        None
    }

    pub(in crate::transport::wire) fn clear_frames(&mut self) {
        *self = Self::default();
    }

    pub(in crate::transport::wire) fn install(
        &mut self,
        store: &Store,
        session_id: SessionId,
        shot: br::Snapshot,
    ) -> Result<BrowserFrameSummary> {
        if self
            .latest
            .as_ref()
            .is_some_and(|(old, _)| old.id.document_epoch() != shot.id.document_epoch())
            || self
                .frames
                .last()
                .is_some_and(|(_, id)| id.document_epoch() != shot.id.document_epoch())
        {
            *self = Self::default();
        }
        let frame = browser::summary(store, session_id, &shot, &mut self.sequences)?;
        if shot.format == br::FrameFormat::Png {
            self.frames.push((h::sha256(shot.host_bytes()), shot.id));
            if self.frames.len() > 200 {
                self.frames.remove(0);
            }
        }
        if let Some(old) = self.latest.replace((Arc::new(shot), frame.clone())) {
            self.previous.push_front(old);
            self.previous.truncate(7);
        }
        Ok(frame)
    }

    pub(in crate::transport::wire) fn current(
        &self,
        engine: &mut br::BrowserSession,
    ) -> Result<Option<&Frame>> {
        if let Some((shot, _)) = &self.latest {
            engine.validate_frame(shot.id).map_err(map)?;
        }
        Ok(self.latest.as_ref())
    }
    fn pick(&self, index: u8) -> Result<&(PickedElement, Option<br::StyleTarget>)> {
        self.picks
            .get(usize::from(index.checked_sub(1).ok_or(Error::Invalid)?))
            .ok_or(Error::Stale)
    }
    pub(in crate::transport::wire) fn command(
        &mut self,
        engine: &mut br::BrowserSession,
        store: &Store,
        c: C,
    ) -> Result<A> {
        if let C::CaptureBrowserFrame { session_id } = c {
            let shot = engine.capture_frozen().map_err(map)?;
            let frame = self.install(store, session_id, shot)?;
            return Ok(A::BrowserFrameCaptured { frame });
        }
        let mut c = c;
        if let C::SubmitVisualAnnotationBundle {
            session_id,
            bundle,
            human_confirmed,
        } = &mut c
        {
            let (shot, summary) = self.latest.as_ref().ok_or(Error::Stale)?;
            let epoch = summary.frame_id.document_epoch;
            require(
                *human_confirmed
                    && *session_id == summary.frame_id.session_id
                    && bundle.trust == TRUST
                    && bundle.requires_human_confirmation,
            )?;
            self.pending = None;
            if bundle.document_epoch != epoch {
                return Err(Error::Stale);
            }
            if let Some(brush) = &bundle.brush {
                require(brush.trust == TRUST && brush.requires_human_confirmation)?;
                // Only unanchored strokes may follow the live stream to a newer frame.
                let pure_brush = bundle.elements.is_empty()
                    && bundle.css_diffs.is_none()
                    && bundle.cursor_trace.is_none();
                if brush.document_epoch != epoch
                    || (!pure_brush
                        && h::sha256(shot.host_bytes()).to_hex() != brush.screenshot_ref.as_str())
                    || !self.latest.iter().chain(&self.previous).any(|(s, f)| {
                        f.frame_id.document_epoch == epoch
                            && f.frame_id.session_id == *session_id
                            && h::sha256(s.host_bytes()).to_hex() == brush.screenshot_ref.as_str()
                    })
                {
                    return Err(Error::Stale);
                }
            }
            engine.validate_frame_epoch(shot.id).map_err(map)?;
            if shot.format == br::FrameFormat::Jpeg
                || engine.is_screencast_active()
                || bundle.brush.as_ref().is_some_and(|b| {
                    b.screenshot_ref.as_str() != h::sha256(shot.host_bytes()).to_hex()
                })
            {
                let frozen = engine.capture_frozen().map_err(map)?;
                if frozen.id.document_epoch() != epoch.get() {
                    self.clear_frames();
                    return Err(Error::Stale);
                }
                if let Some(brush) = &mut bundle.brush {
                    brush.screenshot_ref = h::sha256(frozen.host_bytes()).to_hex().into();
                }
                self.install(store, session_id.clone(), frozen)?;
            }
        }
        let (shot, current) = self.current(engine)?.ok_or(Error::Stale)?;
        let (frame, epoch) = (shot.id, current.frame_id.document_epoch);
        match c {
            C::PickBrowserElement {
                session_id,
                frame_id,
                point,
            } => {
                if current.frame_id != frame_id {
                    return Err(Error::Stale);
                }
                let p = engine.pick_element_at(browser::point(point)).map_err(map)?;
                let v = p.element.annotation;
                let b = v.bbox;
                let pairs = |pairs: Vec<(String, String)>| {
                    pairs
                        .into_iter()
                        .map(|(name, value)| BrowserAttributePair { name, value })
                        .collect()
                };
                let style = p.styles.first();
                let tag = v
                    .dom_snippet
                    .trim_start_matches('<')
                    .split([' ', '>'])
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(64)
                    .collect();
                let element = PickedElement {
                    trust: TRUST,
                    frame_id,
                    document_epoch: epoch,
                    css_selector: v.css_selector,
                    fallback_locator: v.fallback_locator,
                    source_hint: p.element.source_hint,
                    tag,
                    bbox: ViewportBbox {
                        x: b.x_milli_px as f64 / 1000.,
                        y: b.y_milli_px as f64 / 1000.,
                        width: b.width_milli_px as f64 / 1000.,
                        height: b.height_milli_px as f64 / 1000.,
                    },
                    attributes: pairs(p.element.attributes),
                    computed_styles: pairs(p.computed),
                    style_sheet_id: style.map(|s| s.style_sheet_id.clone()),
                    requires_human_confirmation: true,
                };
                let binding = (element.clone(), style.map(|s| s.target));
                let i = usize::from(p.ref_index) - 1;
                if i == self.picks.len() {
                    self.picks.push(binding);
                } else {
                    *self.picks.get_mut(i).ok_or(Error::Stale)? = binding;
                }
                Ok(A::BrowserElementPicked {
                    session_id,
                    element: Box::new(element),
                })
            }
            C::PreviewBrowserCssEdits {
                session_id,
                expected_document_epoch,
                edits,
            } => {
                if expected_document_epoch != epoch {
                    return Err(Error::Stale);
                }
                let edits = edits
                    .iter()
                    .map(|e| {
                        let (el, target) = self.pick(e.ref_index)?;
                        require(
                            el.css_selector == e.selector
                                && (e.style_sheet_id.is_none()
                                    || e.style_sheet_id == el.style_sheet_id),
                        )?;
                        Ok(br::CssStyleMutation {
                            target: target.ok_or(Error::Denied)?,
                            property: &e.property,
                            value: &e.value,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                let patch = engine.preview_css_edits(epoch.get(), &edits).map_err(map)?;
                Ok(A::BrowserCssEditsPreviewed {
                    session_id,
                    patch: CssDiffPatch {
                        trust: TRUST,
                        document_epoch: epoch,
                        entries: patch
                            .entries()
                            .iter()
                            .map(|d| CssDiffEntry {
                                ref_index: d.ref_index,
                                selector: d.selector.clone(),
                                source_hint: d.source_hint.clone(),
                                property: d.property.clone(),
                                before: d.before.clone(),
                                after: d.after.clone(),
                            })
                            .collect(),
                        inline_style_fallback: false,
                        requires_human_confirmation: true,
                    },
                })
            }
            C::RevertBrowserCssEdits {
                session_id,
                expected_document_epoch,
                target,
            } => {
                if expected_document_epoch != epoch {
                    return Err(Error::Stale);
                }
                let t = match &target {
                    CssRevertTarget::All => br::CssRevertTarget::All,
                    CssRevertTarget::Element { ref_index } => {
                        br::CssRevertTarget::Element(*ref_index)
                    }
                    CssRevertTarget::Single {
                        ref_index,
                        property,
                    } => br::CssRevertTarget::One {
                        target: self.pick(*ref_index)?.1.ok_or(Error::Denied)?,
                        property,
                    },
                };
                engine.revert_css_edits(epoch.get(), t).map_err(map)?;
                Ok(A::BrowserCssEditsReverted {
                    session_id,
                    document_epoch: epoch,
                })
            }
            C::SubmitVisualAnnotationBundle {
                session_id,
                bundle,
                human_confirmed,
            } => {
                let valid_layer =
                    |trust, ep, confirmation| trust == TRUST && ep == epoch && confirmation;
                let count = bundle.elements.len();
                require(
                    human_confirmed
                        && session_id == current.frame_id.session_id
                        && (count > 0 || bundle.brush.is_some())
                        && valid_layer(
                            bundle.trust,
                            bundle.document_epoch,
                            bundle.requires_human_confirmation,
                        )
                        && bundle.css_diffs.as_ref().is_none_or(|d| {
                            count > 0
                                && valid_layer(
                                    d.trust,
                                    d.document_epoch,
                                    d.requires_human_confirmation,
                                )
                                && d.entries.len() <= MAX_CSS_MUTATIONS_PER_REQUEST
                                && d.entries.iter().all(|e| {
                                    (1..=count).contains(&usize::from(e.ref_index))
                                        && bundle.elements[usize::from(e.ref_index) - 1]
                                            .css_selector
                                            == e.selector
                                })
                        }),
                )?;
                let mut context = if count == 0 {
                    json(&bundle)?
                } else {
                    String::new()
                };
                // Consume each host pick at most once, in the original order.
                let mut picks = self.picks.iter().enumerate();
                let mut selected = Vec::with_capacity(count);
                for element in &bundle.elements {
                    let (index, _) = picks
                        .find(|(_, (p, _))| p == element)
                        .ok_or(Error::Denied)?;
                    selected.push(index as u8 + 1);
                }
                let brush = bundle
                    .brush
                    .map(|b| -> Result<_> {
                        let &(screenshot_ref, id) = self.frames.last().ok_or(Error::Stale)?;
                        require(
                            valid_layer(b.trust, b.document_epoch, b.requires_human_confirmation)
                                && id == frame
                                && b.screenshot_ref.as_str() == screenshot_ref.to_hex()
                                && !b.strokes.is_empty()
                                && b.strokes.len() <= MAX_BRUSH_STROKES
                                && b.strokes.iter().map(|s| s.points.len()).sum::<usize>() <= 8192,
                        )?;
                        for s in &b.strokes {
                            valid(
                                (1..=MAX_BRUSH_POINTS_PER_STROKE).contains(&s.points.len())
                                    && s.anchored_element_indices.is_empty() == (count == 0),
                            )?;
                            if count == 0 {
                                valid(s.points.iter().all(|p| {
                                    p.x_permille <= MAX_BRUSH_COORD_PERMILLE
                                        && p.y_permille <= MAX_BRUSH_COORD_PERMILLE
                                }))?;
                                match &s.kind {
                                    BrushStrokeKind::Freehand => {}
                                    BrushStrokeKind::Arrow | BrushStrokeKind::Rectangle => {
                                        valid(s.points.len() == 2)?
                                    }
                                    BrushStrokeKind::Text { label } => {
                                        valid(s.points.len() == 1)?;
                                        clean_display_label(label, 1024)?;
                                    }
                                }
                            }
                        }
                        Ok(br::BrushInput {
                            frame,
                            screenshot_ref,
                            strokes: b
                                .strokes
                                .into_iter()
                                .map(|s| h::BrushStroke {
                                    kind: match s.kind {
                                        BrushStrokeKind::Freehand => h::BrushKind::Freehand,
                                        BrushStrokeKind::Arrow => h::BrushKind::Arrow,
                                        BrushStrokeKind::Rectangle => h::BrushKind::Rectangle,
                                        BrushStrokeKind::Text { label } => {
                                            h::BrushKind::Text(label)
                                        }
                                    },
                                    points: s
                                        .points
                                        .into_iter()
                                        .map(|p| (p.x_permille, p.y_permille))
                                        .collect(),
                                    anchored_element_indices: s.anchored_element_indices,
                                })
                                .collect(),
                        })
                    })
                    .transpose()?;
                let strokes = brush.as_ref().map_or(&[][..], |b| b.strokes.as_slice());
                let (frozen, viewport_px) =
                    visual_raster::compose(shot, strokes, &bundle.elements)?;
                let mut samples = vec![];
                let trace = if let Some(t) = bundle.cursor_trace {
                    require(
                        valid_layer(t.trust, t.document_epoch, t.requires_human_confirmation)
                            && t.samples.len() <= MAX_CURSOR_TRACE_SAMPLES
                            && t.samples.windows(2).all(|p| p[0].t_ms <= p[1].t_ms),
                    )?;
                    samples.extend(t.samples.into_iter().map(|s| h::CursorSample {
                        t_ms: s.t_ms,
                        x_permille: s.x_permille,
                        y_permille: s.y_permille,
                        target_ref_idx: s.target_ref_idx,
                        kind: match s.kind {
                            CursorSampleKind::Click => h::CursorKind::Click,
                            CursorSampleKind::Move => h::CursorKind::Move,
                            CursorSampleKind::Scroll => h::CursorKind::Scroll,
                            CursorSampleKind::Hover => h::CursorKind::Hover,
                        },
                    }));
                    // Identical pixels can recur after a revert. Resolve each
                    // digest at or after the previous keyframe, including ties.
                    let mut sequence = 0;
                    let frames = t
                        .keyframes
                        .into_iter()
                        .map(|v| {
                            let asset_ref =
                                v.asset_ref.as_str().parse().map_err(|_| Error::Invalid)?;
                            let id = self
                                .frames
                                .iter()
                                .find(|(d, id)| {
                                    *d == asset_ref
                                        && id.session() == frame.session()
                                        && id.target_generation() == frame.target_generation()
                                        && id.document_epoch() == frame.document_epoch()
                                        && id.sequence() >= sequence
                                        && id.sequence() <= frame.sequence()
                                })
                                .ok_or(Error::Stale)?
                                .1;
                            sequence = id.sequence();
                            let reason = match v.reason {
                                SemanticKeyframeReason::Click => h::KeyframeReason::Click,
                                SemanticKeyframeReason::ConsoleError => {
                                    h::KeyframeReason::ConsoleError
                                }
                                SemanticKeyframeReason::NetworkError => {
                                    h::KeyframeReason::NetworkError
                                }
                                SemanticKeyframeReason::DomChange => h::KeyframeReason::DomChange,
                                SemanticKeyframeReason::RouteChange => {
                                    h::KeyframeReason::RouteChange
                                }
                            };
                            Ok((
                                id,
                                h::SemanticKeyframe {
                                    t_ms: v.t_ms,
                                    reason,
                                    asset_ref,
                                },
                            ))
                        })
                        .collect::<Result<_>>()?;
                    Some(br::TraceInput {
                        samples: &samples,
                        frames,
                    })
                } else {
                    None
                };
                if count == 0 {
                    require(engine.dev_proxy_port().is_some())?;
                    let brush = brush.ok_or(Error::Invalid)?;
                    let trace = trace
                        .map(|t| {
                            require(
                                t.samples.iter().all(|s| s.target_ref_idx.is_none())
                                    && t.frames
                                        .windows(2)
                                        .all(|p| p[0].0.sequence() <= p[1].0.sequence()),
                            )?;
                            let frames = t.frames.into_iter().map(|(_, key)| key).collect();
                            h::SparseCursorTrace::new(epoch.get(), t.samples, frames)
                                .ok_or(Error::Invalid)
                        })
                        .transpose()?;
                    engine.validate_frame(frame).map_err(map)?;
                    self.draft = None;
                    self.brush_draft = Some((brush, trace));
                } else {
                    let draft = engine
                        .visual_draft_selected(frame, &selected, brush, trace)
                        .map_err(map)?;
                    require(!draft.bundle().auto_send_allowed())?;
                    context = draft.to_json_string().map_err(map)?;
                    self.draft = Some(draft);
                    self.brush_draft = None;
                }
                let mut metadata: serde_json::Value =
                    serde_json::from_str(&context).map_err(|_| Error::Invalid)?;
                require(metadata.is_object())?;
                metadata["viewport_px"] = serde_json::json!(viewport_px);
                context = json(&metadata)?;
                engine.validate_frame_epoch(frame).map_err(map)?;
                h::SecretRedactor::new()
                    .inspect_workspace_source(&context)
                    .map_err(|_| Error::Rpc(ErrorCode::SecretRedactionBlocked))?;
                self.pending = Some(Arc::new(Mutex::new(Some((frozen, context)))));
                Ok(A::VisualAnnotationBundleAccepted {
                    session_id,
                    document_epoch: epoch,
                    element_count: count as u8,
                })
            }
            _ => Err(Error::Invalid),
        }
    }
}

#[cfg(test)]
mod v46_frames {
    use super::*;
    use serde_json::{Value, json};
    use std::{
        net::{IpAddr, SocketAddr},
        time::{Duration, Instant},
    };
    type Test<T = ()> = std::result::Result<T, br::BrowserError>;

    struct Offline;
    impl br::DevSocket for Offline {
        fn direct_peer(&self) -> Option<SocketAddr> {
            None
        }
        fn submit(&mut self, _: br::DevHop, _: &str) -> Test {
            Err(br::BrowserError::Denied)
        }
    }
    impl br::DevConnector for Offline {
        type Socket = Self;
        fn grant(&self, _: h::SessionId, _: &str) -> Option<br::DevGrant> {
            None
        }
        fn resolve_all(&self, _: &str) -> Test<Vec<IpAddr>> {
            Err(br::BrowserError::Denied)
        }
        fn connect_direct(&mut self, _: SocketAddr) -> Test<Self> {
            Err(br::BrowserError::Denied)
        }
    }

    #[derive(Default)]
    struct StaticPage {
        queue: std::collections::VecDeque<Value>,
        generation: u32,
    }
    impl br::DevCdpTransport for StaticPage {
        fn send(&mut self, msg: Value) -> Test {
            let result = match msg["method"].as_str().ok_or(br::BrowserError::Protocol)? {
                "Target.getTargets" => {
                    json!({"targetInfos":[{"type":"page","targetId":"t","attached":false,"url":"about:blank"}]})
                }
                "Target.attachToTarget" => json!({"sessionId":"s"}),
                "Page.getFrameTree" => {
                    json!({"frameTree":{"frame":{"id":"f","loaderId":self.generation.to_string(),"url":"about:blank"}}})
                }
                "Page.getLayoutMetrics" => {
                    json!({"cssVisualViewport":{"scale":1,"offsetX":0,"offsetY":0},"cssLayoutViewport":{"pageX":0,"pageY":0}})
                }
                "Page.captureScreenshot" => {
                    json!({"data":crate::assets::Sips::test_frame().map_err(|_| br::BrowserError::Protocol)?})
                }
                "Page.getNavigationHistory" => {
                    json!({"currentIndex":if self.generation==0 {1} else {0},"entries":[{"id":1,"url":"about:blank"},{"id":2,"url":"about:blank"}]})
                }
                "Page.reload" | "Page.navigateToHistoryEntry" => {
                    self.generation += 1;
                    let loader = self.generation.to_string();
                    for (method, params) in [
                        ("Page.frameStartedNavigating", json!({"frameId":"f"})),
                        (
                            "Page.frameNavigated",
                            json!({"frame":{"id":"f","loaderId":loader}}),
                        ),
                        (
                            "Page.lifecycleEvent",
                            json!({"name":"load","frameId":"f","loaderId":loader}),
                        ),
                    ] {
                        self.queue
                            .push_back(json!({"sessionId":"s","method":method,"params":params}));
                    }
                    json!({})
                }
                _ => json!({}),
            };
            let mut reply = json!({"id":msg["id"],"result":result});
            if msg.get("sessionId").is_some() {
                reply["sessionId"] = json!("s");
            }
            self.queue.push_back(reply);
            Ok(())
        }
        fn receive(&mut self) -> Test<Option<Value>> {
            if self.queue.is_empty() {
                std::thread::sleep(Duration::from_micros(100));
            }
            Ok(self.queue.pop_front())
        }
        fn shutdown(&mut self) -> Test {
            Ok(())
        }
    }

    #[test]
    fn inv_v418_sec4_01_02_live_ring_barriers()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let uuid = uuid::Uuid::now_v7();
        let id = h::SessionId::from_uuid(
            h::UuidV7::try_from_bytes(uuid.into_bytes()).map_err(|_| Error::Invalid)?,
        );
        let mut engine = br::BrowserSession::open_dev_with_transport(
            id,
            br::DevProxy::start(id, Offline)?,
            Box::<StaticPage>::default(),
            h::SecretRedactor::new(),
            &br::OpenCancel::default(),
        )?;
        let tmp = tempfile::tempdir()?;
        let store = Store::open(tmp.path())?;
        let mut visual = Visual {
            sequences: 1..32,
            ..Default::default()
        };
        let mut ids = vec![];
        for _ in 0..9 {
            let mut shot = engine.capture_frozen()?;
            shot.format = br::FrameFormat::Jpeg;
            ids.push(
                visual
                    .install(&store, uuid.to_string().into(), shot)?
                    .frame_id,
            );
        }
        let latest = visual.latest.as_ref().ok_or(Error::Invalid)?.0.id;
        assert!(visual.resolve_live_input(&ids[0]).is_none());
        for request in &ids[1..] {
            assert_eq!(visual.resolve_live_input(request), Some(latest));
        }
        let mut seed = 0x41804_u32;
        for _ in 0..64 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let i = seed as usize % 6;
            let old = visual.previous[i].1.clone();
            let frame = &mut visual.previous[i].1;
            match (seed >> 8) % 5 {
                0 => frame.frame_id.target_generation = safe(999)?,
                1 => frame.frame_id.document_epoch = safe(999)?,
                2 => frame.frame_id.session_id = fresh().into(),
                3 => frame.viewport.width += 1,
                _ => frame.viewport_box.y += 1.,
            }
            assert!(visual.resolve_live_input(&ids[1]).is_none());
            visual.previous[i].1 = old;
        }
        Arc::get_mut(&mut visual.previous[2].0)
            .ok_or(Error::Invalid)?
            .format = br::FrameFormat::Png;
        assert!(visual.resolve_live_input(&ids[5]).is_none());
        assert!(visual.resolve_live_input(&ids[1]).is_none());
        assert_eq!(visual.resolve_live_input(&ids[6]), Some(latest));
        engine.close()?;
        Ok(())
    }

    #[test]
    fn inv_v46_br_history_ring_and_static_resume()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let uuid = uuid::Uuid::now_v7();
        let id = h::SessionId::from_uuid(
            h::UuidV7::try_from_bytes(uuid.into_bytes()).map_err(|_| Error::Invalid)?,
        );
        let mut engine = br::BrowserSession::open_dev_with_transport(
            id,
            br::DevProxy::start(id, Offline)?,
            Box::<StaticPage>::default(),
            h::SecretRedactor::new(),
            &br::OpenCancel::default(),
        )?;
        engine.go_back()?;
        engine.reload()?;
        let tmp = tempfile::tempdir()?;
        let store = Store::open(tmp.path())?;
        let session: SessionId = uuid.to_string().into();
        let mut visual = Visual {
            sequences: 1..32,
            ..Default::default()
        };
        let mut epoch = safe(0)?;
        let mut digest = String::new();
        for _ in 0..9 {
            let shot = engine.capture_frozen()?;
            digest = h::sha256(shot.host_bytes()).to_hex();
            let summary = visual.install(&store, session.clone(), shot)?;
            assert_eq!(summary.origin, "about:blank");
            epoch = summary.frame_id.document_epoch;
        }
        assert!(visual.read(safe(1)?).is_none());
        assert!(visual.read(safe(2)?).is_some());
        let send = C::SubmitVisualAnnotationBundle {
            session_id: session.clone(),
            human_confirmed: true,
            bundle: Box::new(MultiElementAnnotationBundle {
                trust: TRUST,
                document_epoch: epoch,
                elements: vec![],
                css_diffs: None,
                cursor_trace: None,
                requires_human_confirmation: true,
                brush: Some(BrushAnnotationLayer {
                    trust: TRUST,
                    document_epoch: epoch,
                    screenshot_ref: digest.into(),
                    requires_human_confirmation: true,
                    strokes: vec![BrushStroke {
                        kind: BrushStrokeKind::Freehand,
                        points: vec![BrushPoint {
                            x_permille: 500,
                            y_permille: 500,
                        }],
                        anchored_element_indices: vec![],
                    }],
                }),
            }),
        };
        engine.start_screencast(|| {})?;
        let original = visual.latest.as_ref().ok_or(Error::Invalid)?.0.clone();
        visual.command(&mut engine, &store, send.clone())?;
        {
            let pending = visual
                .pending
                .as_ref()
                .ok_or(Error::Invalid)?
                .lock()
                .map_err(|_| Error::Stopped)?;
            let (marked, metadata) = pending.as_ref().ok_or(Error::Invalid)?;
            assert_eq!(
                serde_json::from_str::<Value>(metadata)?["viewport_px"],
                json!([1600, 1200])
            );
            assert_ne!(marked.host_png(), original.host_png());
            let latest = &visual.latest.as_ref().ok_or(Error::Invalid)?.0;
            assert!(!Arc::ptr_eq(marked, latest));
            assert_eq!(latest.host_png(), original.host_png());
            assert_eq!(
                visual.frames.last().ok_or(Error::Invalid)?.0,
                h::sha256(original.host_png())
            );
            crate::assets::Sips::edit_png(marked.host_png(), |bmp, w, h| {
                let mut pixels = visual_raster::Raster::open(bmp, w, h)?;
                assert_eq!(&pixels.pixel(800, 600)[..3], &[22, 115, 249]);
                Ok(())
            })?;
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir_in("/tmp")?;
            let path = dir.path().canonicalize()?;
            let image = path.join(format!("{}.png", h::sha256(marked.host_png()).to_hex()));
            std::fs::write(&image, marked.host_png())?;
            std::fs::set_permissions(image, std::fs::Permissions::from_mode(0o400))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o500))?;
            let (mut turn, _, _) = hex_agent::live::NativeTurn::prepare("visual".into());
            let attached = turn.attach_image(&path, "image/png", marked.host_png());
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
            assert!(attached.is_ok());
        }
        (engine, visual) = browser::check_visual_sources(session, engine, visual)?;
        assert!(!engine.is_screencast_active());
        let start = Instant::now();
        engine.start_screencast(|| {})?;
        assert!(engine.is_screencast_active() && start.elapsed() < Duration::from_millis(200));
        engine.reload()?;
        assert!(matches!(
            visual.command(&mut engine, &store, send),
            Err(Error::Stale)
        ));
        engine.close()?;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn inv_sec4b_bitmap_stride_bad_offsets_and_badges() -> Result<()> {
    for depth in [24u16, 32] {
        let stride = (41 * usize::from(depth / 8)).next_multiple_of(4);
        let mut bytes = vec![0u8; 54 + stride * 40];
        bytes[..2].copy_from_slice(b"BM");
        let len = bytes.len() as u32;
        for (offset, value) in [(2, len), (10, 54), (14, 40), (18, 41), (22, 40)] {
            bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes[26] = 1;
        bytes[28..30].copy_from_slice(&depth.to_le_bytes());
        let mut img = visual_raster::Raster::open(&mut bytes, 41, 40)?;
        for digit in 1..=8 {
            img.badge(0, 0, digit);
            assert_eq!(&img.pixel(0, 0)[..3], &[22, 115, 249]);
            assert!((14..24).any(|x| img.pixel(x, 2)[..3] == [255; 3]));
        }
        bytes[10] = 53;
        assert!(visual_raster::Raster::open(&mut bytes, 41, 40).is_err());
        bytes[10] = 54;
        bytes.pop();
        assert!(visual_raster::Raster::open(&mut bytes, 41, 40).is_err());
    }
    Ok(())
}
