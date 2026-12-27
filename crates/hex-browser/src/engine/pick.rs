//! Developer-only visual selections. All source coordinates used for writes
//! originate here; a host cannot name an arbitrary sheet or declaration.
use super::{input, style::Rule, *};
use hex_core::{MAX_SELECTED_ELEMENTS, SelectedElement};
use std::{collections::HashMap, sync::MutexGuard};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StyleTarget {
    pub(super) frame: FrameId,
    pub(super) ref_index: u8,
    pub(super) rule: usize,
}

#[derive(Clone, Debug)]
pub struct MatchedStyle {
    pub target: StyleTarget,
    /// A display hint only. CDP writes never execute a selector.
    pub selector: Option<String>,
    pub style_sheet_id: String,
    pub range: StyleRange,
    pub source_hint: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PickedElement {
    pub ref_index: u8,
    pub element: SelectedElement,
    pub computed: Vec<(String, String)>,
    pub styles: Vec<MatchedStyle>,
}

#[derive(Default)]
pub(crate) struct StyleLedger {
    css_enabled: bool,
    sources: HashMap<String, String>,
    pub(super) picks: Vec<(u64, PickedElement)>,
    pub(super) rules: Vec<Rule>,
}

fn clipped(mut s: String, limit: usize) -> String {
    s.truncate(s.floor_char_boundary(limit));
    s
}

impl StyleLedger {
    pub(crate) fn sheet_event(&mut self, f: &Filter, method: &str, params: &Value) {
        if method == "CSS.styleSheetRemoved" {
            if let Some(id) = params["styleSheetId"].as_str() {
                self.sources.remove(id);
            }
            return;
        }
        let h = &params["header"];
        if let Some(id) = h["styleSheetId"].as_str()
            && id.len() <= 96
            && f.safe(id)
            && self.sources.len() < 128
            && let Some(raw) = h["sourceMapURL"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| h["sourceURL"].as_str())
            && let Some(path) = raw
                .split(['?', '#'])
                .next()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
        {
            let safe = if path.contains("://") || path.starts_with('/') {
                f.diagnostic_url(path)
            } else {
                f.diagnostic_url(&format!("/{path}"))
            };
            if f.allowed_input(&safe) {
                self.sources.insert(id.to_owned(), clipped(safe, 48));
            }
        }
    }

    fn register(&mut self, frame: FrameId, index: u8, rule: Rule) -> Result<MatchedStyle> {
        let hint = self
            .sources
            .get(&rule.sheet)
            .map(|s| format!("{s}:{}", u64::from(rule.range.start.0) + 1));
        let mut slot = self.rules.len();
        for (i, existing) in self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.sheet == rule.sheet)
        {
            if existing.range == rule.range && existing.text() == rule.text() {
                slot = i;
                break;
            }
            if existing.range.start == rule.range.start
                || (existing.range.start < rule.range.end && rule.range.start < existing.range.end)
            {
                return Err(Error::StaleFrame);
            }
        }
        let frame = self
            .picks
            .get(usize::from(index) - 1)
            .and_then(|(_, p)| p.styles.iter().find(|s| s.target.rule == slot))
            .map_or(frame, |s| s.target.frame);
        let matched = MatchedStyle {
            selector: rule.selector.clone(),
            target: StyleTarget {
                frame,
                ref_index: index,
                rule: slot,
            },
            style_sheet_id: rule.sheet.clone(),
            range: rule.range,
            source_hint: hint,
        };
        if slot == self.rules.len() {
            if slot >= 128 {
                return Err(Error::InvalidInput);
            }
            self.rules.push(rule);
        }
        Ok(matched)
    }
}

impl BrowserSession {
    // The pump takes these locks in the same order. Never hold either over RPC.
    pub(super) fn visual(&self, ep: u64) -> Result<MutexGuard<'_, StyleLedger>> {
        self.link.check()?;
        let dev = self
            .dev
            .as_ref()
            .filter(|d| !d.proxy.is_revoked())
            .ok_or(Error::Denied)?;
        let events = self.link.shared.events()?;
        if events.navigating || events.epoch != ep {
            return Err(Error::StaleFrame);
        }
        dev.style_ledger.lock().map_err(|_| Error::Disconnected)
    }

    pub(super) fn enable_css(&mut self, ep: u64) -> Result<()> {
        if !self.visual(ep)?.css_enabled {
            self.link.call("CSS.enable", json!({}), Some(ep))?;
            // The frontend node id in a hit requires a requested DOM document.
            self.link
                .call("DOM.getDocument", json!({"depth":0}), Some(ep))?;
            self.visual(ep)?.css_enabled = true;
        }
        Ok(())
    }

    /// Pick on the most recently displayed snapshot only. Repeated hits keep
    /// the same one-based reference within a document.
    pub fn pick_element_at(&mut self, point: ImagePoint) -> Result<PickedElement> {
        self.link.check()?;
        self.dev.as_ref().ok_or(Error::Denied)?;
        let (x, y) = point.css(self.viewport)?;
        let id = self.current.as_ref().ok_or(Error::StaleFrame)?.0;
        let ep = self.epoch()?;
        let result = self.pick(id, x, y);
        if self.epoch()? != ep {
            return Err(Error::StaleFrame);
        }
        result
    }

    fn pick(&mut self, id: FrameId, x: i64, y: i64) -> Result<PickedElement> {
        let obs = self.validate(id)?;
        let ep = obs.epoch;
        self.enable_css(ep)?;
        let (backend, node, ..) = self.hit_at(&obs, x, y)?;
        let desc = self.link.call(
            "DOM.describeNode",
            json!({"backendNodeId":backend,"depth":1}),
            Some(ep),
        )?;
        let el = &desc["node"];
        if el["backendNodeId"] != backend || el["nodeType"] != 1 {
            return Err(Error::StaleFrame);
        }
        let node = node
            .or_else(|| el["nodeId"].as_u64())
            .filter(|n| *n > 0)
            .ok_or(Error::Protocol)?;
        let model = self.link.call(
            "DOM.getBoxModel",
            json!({"backendNodeId":backend}),
            Some(ep),
        )?;
        let bbox = input::bounds(&model["model"]["border"], Some((x, y)))?;
        let matched = self.link.call(
            "CSS.getMatchedStylesForNode",
            json!({"nodeId":node}),
            Some(ep),
        )?;
        let computed = self.link.call(
            "CSS.getComputedStyleForNode",
            json!({"nodeId":node}),
            Some(ep),
        )?;
        self.validate(id)?;
        let f = &self.link.shared.filter;
        let mut element = selection(f, &obs, el, bbox, self.viewport.dpr_milli)?;
        let computed = computed["computedStyle"]
            .as_array()
            .ok_or(Error::Protocol)?
            .iter()
            .filter_map(|p| {
                let key = p["name"].as_str()?;
                let value = p["value"].as_str()?;
                if value.len() > 1024 {
                    return None;
                }
                (matches!(
                    key,
                    "color"
                        | "background-color"
                        | "font-size"
                        | "font-weight"
                        | "line-height"
                        | "width"
                        | "height"
                        | "display"
                        | "opacity"
                        | "gap"
                        | "padding"
                        | "margin"
                        | "border-radius"
                ) && f.safe(key)
                    && f.allowed_input(value))
                .then(|| (key.to_owned(), clipped(value.to_owned(), 96)))
            })
            .take(16)
            .collect();
        let mut ledger = self.visual(ep)?;
        let slot = ledger
            .picks
            .iter()
            .position(|(b, _)| *b == backend)
            .unwrap_or(ledger.picks.len());
        if slot >= usize::from(MAX_SELECTED_ELEMENTS) {
            return Err(Error::InvalidInput);
        }
        let ref_index = slot as u8 + 1;
        let rules = std::iter::once((&matched["inlineStyle"], &Value::Null)).chain(
            matched["matchedCSSRules"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter(|r| r["rule"]["origin"] == "regular")
                .map(|r| (&r["rule"]["style"], &r["rule"])),
        );
        let old = ledger.rules.len();
        let mut styles = Vec::new();
        for rule in rules.filter_map(|(v, r)| Rule::read(v, r, f)).take(16) {
            match ledger.register(id, ref_index, rule) {
                Ok(s) => styles.push(s),
                Err(error) => {
                    ledger.rules.truncate(old);
                    return Err(error);
                }
            }
        }
        element.source_hint = styles
            .iter()
            .find_map(|s| s.source_hint.clone())
            .or_else(|| {
                element
                    .attributes
                    .iter()
                    .find(|(k, _)| k == "data-hex-src")
                    .map(|(_, v)| v.clone())
            });
        let pick = PickedElement {
            ref_index,
            element,
            styles,
            computed,
        };
        if slot == ledger.picks.len() {
            ledger.picks.push((backend, pick.clone()));
        } else {
            ledger.picks[slot].1 = pick.clone();
        }
        Ok(pick)
    }

    /// Clearing the references requires resolving any pending previews first.
    pub fn clear_visual_selection(&mut self, expected_epoch: u64) -> Result<()> {
        {
            let mut ledger = self.visual(expected_epoch)?;
            if ledger.rules.iter().any(|r| !r.edits.is_empty()) {
                return Err(Error::Busy);
            }
            ledger.rules.clear();
            ledger.picks.clear();
        }
        self.current = None;
        Ok(())
    }
}

fn selection(
    f: &Filter,
    obs: &Observation,
    el: &Value,
    bbox: CssBoundingBox,
    dpr: u32,
) -> Result<SelectedElement> {
    let tag = f
        .text(field(&el["localName"])?)
        .filter(|s| s.len() <= 32 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        .ok_or(Error::Denied)?;
    let mut attributes = Vec::new();
    if el.get("attributes").is_some() {
        for (key, value) in input::attrs(el)? {
            if matches!(
                key,
                "id" | "class"
                    | "data-testid"
                    | "data-hex-src"
                    | "role"
                    | "aria-label"
                    | "type"
                    | "lang"
                    | "dir"
            ) && f.safe(key)
                && f.safe(value)
            {
                attributes.push((key.to_owned(), clipped(value.to_owned(), 128)));
            }
        }
    }
    let attr = |name: &str| {
        attributes
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let ident = |s: &&str| {
        s.len() <= 48
            && s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && s.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    };
    let class = attr("class").and_then(|s| s.split_ascii_whitespace().find(ident));
    let css_selector = attr("id")
        .filter(ident)
        .map(|s| format!("#{s}"))
        .or_else(|| {
            attr("data-testid")
                .filter(ident)
                .map(|s| format!("[data-testid=\"{s}\"]"))
        })
        .or_else(|| class.map(|s| format!("{tag}.{s}")))
        .unwrap_or_else(|| tag.clone());
    let fallback_locator = Some(class.map_or_else(|| tag.clone(), |s| format!("{tag}.{s}")));
    if !f.allowed_input(&css_selector)
        || !f.allowed_input(fallback_locator.as_deref().unwrap_or_default())
    {
        return Err(Error::Denied);
    }
    let text = el["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["nodeType"] == 3)
        .filter_map(|c| c["nodeValue"].as_str())
        .take(16)
        .try_fold(String::new(), |mut out, s| {
            if out.len() + s.len() > 1024 {
                return None;
            }
            out.push_str(s);
            Some(out)
        })
        .unwrap_or_default();
    let snippet = if matches!(tag.as_str(), "textarea" | "input" | "script" | "style") {
        String::new()
    } else {
        f.text(&text).map(|s| clipped(s, 160)).unwrap_or_default()
    };
    let annotation = ElementAnnotation::new(ElementAnnotationInput {
        url: clipped(obs.document.route.clone(), 192),
        css_selector,
        fallback_locator,
        dom_snippet: snippet,
        bbox,
        viewport_dpr_milli: dpr,
        cropped_png_ref: String::new(),
        user_note: String::new(),
    });
    Ok(SelectedElement {
        document_epoch: obs.epoch,
        annotation,
        source_hint: None,
        attributes,
    })
}
