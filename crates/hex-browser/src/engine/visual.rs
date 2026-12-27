//! Host-only overlays. Image bytes stay in the trusted host's private asset
//! channel. This boundary only accepts references and returns an unsent draft.
use super::*;
use hex_core::{
    BrushAnnotationLayer, BrushKind, BrushStroke, ContentDigest, CursorKind, CursorSample,
    KeyframeReason, MultiElementAnnotationBundle, SelectedElement, SemanticKeyframe,
    SparseCursorTrace,
};

pub struct BrushInput {
    /// Host-composited screenshot of the supplied frame, never raw page data.
    pub frame: FrameId,
    pub screenshot_ref: ContentDigest,
    /// Leave anchors empty to snap to the nearest selection at the stroke tip.
    pub strokes: Vec<BrushStroke>,
}

pub struct TraceInput<'a> {
    pub samples: &'a [CursorSample],
    pub frames: Vec<(FrameId, SemanticKeyframe)>,
}

pub struct VisualDraft {
    frame: FrameId,
    bundle: MultiElementAnnotationBundle,
}

impl ImagePoint {
    /// Positions relative to the displayed host image, including its edges.
    pub fn permille(self) -> Result<(u16, u16)> {
        let axis = |p: f64, extent: f64| {
            if !extent.is_finite() || extent <= 0. || !(0.0..=extent).contains(&p) {
                return Err(Error::InvalidInput);
            }
            Ok((p / extent * 1000.).round() as u16)
        };
        Ok((axis(self.x, self.width)?, axis(self.y, self.height)?))
    }
}

impl BrowserSession {
    pub fn visual_draft(
        &mut self,
        id: FrameId,
        brush: Option<BrushInput>,
        trace: Option<TraceInput<'_>>,
    ) -> Result<VisualDraft> {
        let count = self.visual(id.document_epoch())?.picks.len();
        let selected: Vec<_> = (1..=count as u8).collect();
        self.visual_draft_selected(id, &selected, brush, trace)
    }

    /// Select increasing one-based ledger references. Draft indices are dense
    /// even when a chip was removed, without changing the live undo targets.
    pub fn visual_draft_selected(
        &mut self,
        id: FrameId,
        selected: &[u8],
        brush: Option<BrushInput>,
        trace: Option<TraceInput<'_>>,
    ) -> Result<VisualDraft> {
        let ep = id.document_epoch();
        self.validate(id)?;
        let (picks, diffs) = {
            let ledger = self.visual(ep)?;
            if selected.is_empty() || selected.windows(2).any(|w| w[0] >= w[1]) {
                return Err(Error::InvalidInput);
            }
            let picks = selected
                .iter()
                .map(|&i| {
                    let index = i.checked_sub(1).ok_or(Error::InvalidInput)?;
                    let (b, p) = ledger
                        .picks
                        .get(usize::from(index))
                        .ok_or(Error::StaleFrame)?;
                    Ok((*b, p.element.clone()))
                })
                .collect::<Result<Vec<_>>>()?;
            let f = &self.link.shared.filter;
            let entries: Vec<_> = ledger
                .patch(ep, f)?
                .iter()
                .flat_map(|p| p.entries())
                .filter_map(|entry| {
                    let index = selected.iter().position(|i| *i == entry.ref_index)?;
                    let mut diff = entry.clone();
                    diff.ref_index = index as u8 + 1;
                    Some(diff)
                })
                .collect();
            let diffs = if entries.is_empty() {
                None
            } else {
                Some(hex_core::CssDiffPatch::new(ep, entries, &f.0).ok_or(Error::Denied)?)
            };
            (picks, diffs)
        };
        let mut elements = Vec::new();
        for (backend, mut el) in picks {
            // Preview and scrolling can change the anchor rectangles.
            let model = self.link.call(
                "DOM.getBoxModel",
                json!({"backendNodeId":backend}),
                Some(ep),
            )?;
            el.annotation.bbox = input::bounds(&model["model"]["border"], None)?;
            elements.push(el);
        }
        let f = &self.link.shared.filter;
        let layer = if let Some(mut input) = brush {
            if input.frame != id {
                return Err(Error::StaleFrame);
            }
            if input.strokes.len() > 128
                || input.strokes.iter().map(|s| s.points.len()).sum::<usize>() > 8192
            {
                return Err(Error::InvalidInput);
            }
            for stroke in &mut input.strokes {
                if let BrushKind::Text(text) = &stroke.kind
                    && !f.safe(text)
                {
                    return Err(Error::Denied);
                }
                if stroke.anchored_element_indices.is_empty() {
                    let tip = stroke.points.last().ok_or(Error::InvalidInput)?;
                    stroke
                        .anchored_element_indices
                        .push(nearest(&elements, self.viewport, *tip)?);
                }
            }
            Some(
                BrushAnnotationLayer::new(ep, input.screenshot_ref, input.strokes, &f.0)
                    .ok_or(Error::InvalidInput)?,
            )
        } else {
            None
        };
        let trace = if let Some(input) = trace {
            if input
                .frames
                .windows(2)
                .any(|w| w[0].0.sequence > w[1].0.sequence)
                || input
                    .samples
                    .iter()
                    .filter_map(|s| s.target_ref_idx)
                    .any(|i| usize::from(i) > elements.len())
            {
                return Err(Error::InvalidInput);
            }
            if input.frames.iter().any(|(frame, _)| {
                frame.session != self.id
                    || frame.target_generation != self.generation
                    || frame.document_epoch != ep
                    || frame.sequence > id.sequence
            }) {
                return Err(Error::StaleFrame);
            }
            let frames = input
                .frames
                .into_iter()
                .map(|(_, keyframe)| keyframe)
                .collect();
            Some(SparseCursorTrace::new(ep, input.samples, frames).ok_or(Error::InvalidInput)?)
        } else {
            None
        };
        let bundle = MultiElementAnnotationBundle::new(ep, elements, diffs, layer, trace, &f.0)
            .ok_or(Error::InvalidInput)?;
        self.validate(id)?;
        Ok(VisualDraft { frame: id, bundle })
    }
}

fn nearest(elements: &[SelectedElement], viewport: Viewport, (x, y): (u16, u16)) -> Result<u8> {
    let gap = |p: u16, size: u32, origin: i64, extent: u64| {
        let offset = i64::from(p) * i64::from(size) - origin;
        let d = offset - offset.clamp(0, extent as i64);
        i128::from(d).pow(2)
    };
    elements
        .iter()
        .enumerate()
        .min_by_key(|(_, e)| {
            let b = e.annotation.bbox;
            gap(x, viewport.width, b.x_milli_px, b.width_milli_px)
                + gap(y, viewport.height, b.y_milli_px, b.height_milli_px)
        })
        .map(|(i, _)| i as u8 + 1)
        .ok_or(Error::InvalidInput)
}

impl VisualDraft {
    pub fn frame(&self) -> FrameId {
        self.frame
    }
    pub fn bundle(&self) -> &MultiElementAnnotationBundle {
        &self.bundle
    }

    /// One-based element indices join stroke anchors, selectors and diffs
    /// without duplicating selector strings for every brush point.
    pub fn to_json_string(&self) -> Result<String> {
        let b = &self.bundle;
        let elements: Vec<_> = b.elements().iter().enumerate().map(|(i,e)| {
            let a = &e.annotation;
            let rect = a.bbox;
            json!({"ref_index":i+1,"selector":a.css_selector,"fallback":a.fallback_locator,
                "source_hint":e.source_hint,"route":a.url,"text":a.dom_snippet,"attributes":e.attributes,
                "bbox_milli_px":[rect.x_milli_px,rect.y_milli_px,rect.width_milli_px,rect.height_milli_px]})
        }).collect();
        let diffs: Vec<_> = b
            .css_diffs()
            .into_iter()
            .flat_map(|p| p.entries())
            .map(|d| {
                json!({
                    "ref_index":d.ref_index,"selector":d.selector,"source_hint":d.source_hint,
                    "property":d.property,"before":d.before,"after":d.after
                })
            })
            .collect();
        let brush = b.brush().map(|layer| {
            let strokes: Vec<_> = layer
                .strokes()
                .iter()
                .map(|s| {
                    let kind = match &s.kind {
                        BrushKind::Text(t) => json!({"text":t}),
                        BrushKind::Freehand => json!("freehand"),
                        BrushKind::Rectangle => json!("rectangle"),
                        BrushKind::Arrow => json!("arrow"),
                    };
                    json!({"kind":kind,"points":s.points,"refs":s.anchored_element_indices})
                })
                .collect();
            json!({"screenshot_ref":layer.screenshot_ref().to_hex(),"strokes":strokes})
        });
        let trace = b.trace().map(|t| {
            let samples: Vec<_> = t
                .samples()
                .iter()
                .map(|s| {
                    let kind = match s.kind {
                        CursorKind::Move => "m",
                        CursorKind::Click => "c",
                        CursorKind::Hover => "h",
                        CursorKind::Scroll => "s",
                    };
                    json!([s.t_ms, s.x_permille, s.y_permille, kind, s.target_ref_idx])
                })
                .collect();
            let frames: Vec<_> = t
                .frames()
                .iter()
                .map(|s| {
                    let reason = match s.reason {
                        KeyframeReason::Click => "click",
                        KeyframeReason::DomChange => "dom",
                        KeyframeReason::RouteChange => "route",
                        KeyframeReason::ConsoleError => "console",
                        KeyframeReason::NetworkError => "network",
                    };
                    json!([s.t_ms, reason, s.asset_ref.to_hex()])
                })
                .collect();
            json!({"samples":samples,"frames":frames})
        });
        let draft = json!({
            "trust":"UntrustedWebContent",
            "requires_human_confirmation":b.requires_human_confirmation(),
            "auto_send_allowed":b.auto_send_allowed(),
            "document_epoch":b.document_epoch(),
            "elements":elements, "css_diffs":diffs, "brush":brush, "trace":trace
        });
        serde_json::to_string(&draft).map_err(|_| Error::Protocol)
    }
}
