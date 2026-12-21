//! Read-only CDP DOM/AXTree snapshot (`<= 12 KiB`) and epoch-pinned monotonic ref interaction
//! (`INV-ADE-14, 15, 16, 17`). Zero `Runtime.evaluate` / zero untrusted page JS execution.

use super::*;
use crate::{DomNodeSummary, DomSnapshot};
use percent_encoding::percent_decode_str;
use std::collections::HashMap;
use url::Url;

pub const MAX_DOM_SNAPSHOT_BYTES: usize = 12 * 1024;
const REDACTED: &str = "[REDACTED]";
const MAX_FIELD: usize = 512;
const SENSITIVE_PATS: &[&str] = &[
    "authorization:",
    "set-cookie:",
    "cookie:",
    "bearer ",
    "basic ",
    "x-api-key:",
    "secretref:",
];

impl DomSnapshot {
    pub fn to_json_value(&self) -> Value {
        let mut nodes = Vec::with_capacity(self.nodes.len());
        for n in &self.nodes {
            nodes.push(json!({"ref_id": n.ref_id, "role": n.role, "name": n.name, "value_redacted": n.value_redacted, "clickable": n.clickable, "focusable": n.focusable}));
        }
        json!({"document_epoch": self.document_epoch, "url": self.url, "title": self.title, "truncated": self.truncated, "nodes": nodes})
    }
    pub fn to_json_string(&self) -> Result<String> {
        serde_json::to_string(&self.to_json_value()).map_err(|_| Error::Protocol)
    }
}

fn stale(e: Error) -> Error {
    if e == Error::Protocol {
        Error::StaleFrame
    } else {
        e
    }
}

impl BrowserSession {
    fn epoch(&self) -> Result<u64> {
        let ev = self.link.shared.events()?;
        (!ev.navigating)
            .then_some(ev.epoch)
            .ok_or(Error::StaleFrame)
    }
    fn lookup_ref(&self, ref_id: &str) -> Result<(u64, u64)> {
        let dev = self.dev.as_ref().ok_or(Error::Denied)?;
        let ep = self.epoch()?;
        let &(rep, bid) = dev.refs.get(ref_id).ok_or(Error::StaleFrame)?;
        (rep == ep).then_some((ep, bid)).ok_or(Error::StaleFrame)
    }
    pub fn validate_ref(&self, r: &str) -> Result<()> {
        self.link.check()?;
        self.lookup_ref(r).map(|_| ())
    }

    /// Read-only CDP DOM/AXTree snapshot (`<= 12 KiB`, redacted via `Filter`).
    pub fn dom_snapshot(&mut self) -> Result<DomSnapshot> {
        self.link.check()?;
        self.dev.as_ref().ok_or(Error::Denied)?;
        let ep = self.epoch()?;
        let hist = self
            .link
            .call("Page.getNavigationHistory", json!({}), Some(ep))?;
        let _ = self
            .link
            .call("DOM.getDocument", json!({"depth": 1}), Some(ep))?;
        let ax = self
            .link
            .call("Accessibility.getFullAXTree", json!({}), Some(ep))?;
        if self.link.shared.events()?.epoch != ep {
            return Err(Error::StaleFrame);
        }
        let cur = &hist["entries"][hist["currentIndex"].as_u64().unwrap_or(0) as usize];
        let f = &self.link.shared.filter;
        let (url, t1) = bound(redact_url(f, cur["url"].as_str().unwrap_or("")), MAX_FIELD);
        let (title, t2) = bound(
            redact_text(f, cur["title"].as_str().unwrap_or("")),
            MAX_FIELD,
        );
        let (mut truncated, mut nodes, mut refs) = (t1 || t2, Vec::new(), HashMap::new());
        let dev = self.dev.as_mut().ok_or(Error::Denied)?;
        let mut by_node: HashMap<u64, String> = dev
            .refs
            .iter()
            .filter(|&(_, &(r, _))| r == ep)
            .map(|(k, &(_, b))| (b, k.clone()))
            .collect();
        let mut seq = dev.next_ref_seq;
        for item in ax["nodes"].as_array().into_iter().flatten() {
            let Some(bid) = (item["ignored"] != true)
                .then(|| item["backendDOMNodeId"].as_u64().filter(|&n| n > 0))
                .flatten()
            else {
                continue;
            };
            let r_raw = item["role"]["value"].as_str().unwrap_or("");
            let (clickable, focusable) = classify_ax(r_raw, item);
            let (role, rt) = bound(redact_text(f, r_raw), 64);
            let n_raw = item["name"]["value"].as_str().unwrap_or("");
            let (name, nt) = bound(redact_text(f, n_raw), MAX_FIELD);
            let v_raw = item["value"]["value"].as_str().unwrap_or("");
            let (value_redacted, vt) = if v_raw.is_empty() {
                (None, false)
            } else {
                let (s, t) = bound(redact_text(f, v_raw), MAX_FIELD);
                (Some(s), t)
            };
            if name.is_empty() && value_redacted.is_none() && !clickable && !focusable {
                continue;
            }
            truncated |= rt || nt || vt;
            let ref_id = by_node
                .entry(bid)
                .or_insert_with(|| {
                    let id = format!("e{seq}");
                    seq += 1;
                    id
                })
                .clone();
            refs.insert(ref_id.clone(), (ep, bid));
            nodes.push(DomNodeSummary {
                ref_id,
                role,
                name,
                value_redacted,
                clickable,
                focusable,
            });
        }
        let mut snap = DomSnapshot {
            document_epoch: ep,
            url,
            title,
            truncated,
            nodes,
        };
        enforce_budget(&mut snap, &mut refs)?;
        dev.refs = refs;
        dev.next_ref_seq = seq;
        Ok(snap)
    }

    pub fn click_ref(&mut self, ref_id: &str) -> Result<()> {
        self.link.check()?;
        let (ep, bid) = self.lookup_ref(ref_id)?;
        let m = self
            .link
            .call("DOM.getBoxModel", json!({"backendNodeId": bid}), Some(ep))
            .map_err(stale)?;
        let (cx, cy) = box_center(&m).ok_or(Error::StaleFrame)?;
        self.write(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": cx, "y": cy}),
            Some(ep),
        )?;
        for k in ["mousePressed", "mouseReleased"] {
            let p = json!({"type": k, "x": cx, "y": cy, "button": "left", "clickCount": 1});
            self.write("Input.dispatchMouseEvent", p, Some(ep))?;
        }
        Ok(())
    }

    pub fn type_ref(&mut self, ref_id: &str, text: &str) -> Result<()> {
        self.link.check()?;
        let ok = !text.is_empty()
            && text.len() <= 1024
            && !text.chars().any(char::is_control)
            && self.link.shared.filter.0.inspect(text).is_ok();
        ok.then_some(()).ok_or(Error::Denied)?;
        let (ep, bid) = self.lookup_ref(ref_id)?;
        self.link
            .call("DOM.focus", json!({"backendNodeId": bid}), Some(ep))
            .map_err(stale)?;
        self.write("Input.insertText", json!({"text": text}), Some(ep))?;
        Ok(())
    }

    pub fn scroll_by(&mut self, dx: f64, dy: f64) -> Result<()> {
        self.link.check()?;
        self.dev.as_ref().ok_or(Error::Denied)?;
        let ok = dx.is_finite()
            && dy.is_finite()
            && dx.abs() <= 4096.0
            && dy.abs() <= 4096.0
            && (dx != 0.0 || dy != 0.0);
        ok.then_some(()).ok_or(Error::InvalidInput)?;
        let ep = self.link.shared.events()?.epoch;
        let cx = f64::from(self.viewport.width) / 2.0;
        let cy = f64::from(self.viewport.height) / 2.0;
        let p = json!({"type": "mouseWheel", "x": cx, "y": cy, "deltaX": dx, "deltaY": dy});
        self.write("Input.dispatchMouseEvent", p, Some(ep))?;
        Ok(())
    }
}

fn classify_ax(role: &str, node: &Value) -> (bool, bool) {
    let lo = role.to_ascii_lowercase();
    let mut c = matches!(
        lo.as_str(),
        "button" | "link" | "tab" | "menuitem" | "checkbox" | "radio" | "switch" | "option"
    );
    let mut f = c
        || matches!(
            lo.as_str(),
            "textbox" | "searchbox" | "combobox" | "slider" | "spinbutton"
        );
    for p in node["properties"].as_array().into_iter().flatten() {
        if p["value"]["value"] == true {
            c |= p["name"] == "clickable";
            f |= p["name"] == "focusable";
        }
    }
    (c, f)
}

fn box_center(m: &Value) -> Option<(f64, f64)> {
    let q = m["model"]["content"]
        .as_array()
        .filter(|a| a.len() == 8)
        .or_else(|| m["model"]["border"].as_array().filter(|a| a.len() == 8))?;
    let (mut x0, mut y0) = (f64::INFINITY, f64::INFINITY);
    let (mut x1, mut y1) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for p in q.as_chunks::<2>().0 {
        let (x, y) = (p[0].as_f64()?, p[1].as_f64()?);
        (x.is_finite() && y.is_finite() && x.abs() <= 1e9 && y.abs() <= 1e9).then_some(())?;
        (x0, x1, y0, y1) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y));
    }
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    (x1 > x0 && y1 > y0 && cx >= 0.0 && cy >= 0.0).then_some((cx, cy))
}

fn bound(mut s: String, limit: usize) -> (String, bool) {
    if s.len() <= limit {
        return (s, false);
    }
    s.truncate(s.floor_char_boundary(limit));
    (s, true)
}

fn redact_url(f: &Filter, raw: &str) -> String {
    if raw.is_empty() || raw == "about:blank" {
        return raw.to_owned();
    }
    let s = raw.split('#').next().unwrap_or("");
    let (base, q) = s.split_once('?').map_or((s, None), |(b, q)| (b, Some(q)));
    let Ok(u) = Url::parse(base) else {
        return REDACTED.into();
    };
    let ok = raw.len() <= 4096
        && !raw.contains('\\')
        && !raw.chars().any(char::is_control)
        && matches!(u.scheme(), "http" | "https" | "ws" | "wss")
        && u.has_host();
    if !ok {
        return REDACTED.into();
    }
    let mut out = f.0.redact_for_diagnostic(&u.origin().ascii_serialization());
    for seg in u.path().split_inclusive('/') {
        let seg_ok = percent_decode_str(seg)
            .decode_utf8()
            .is_ok_and(|d| f.0.inspect(&d).is_ok());
        out.push_str(if seg_ok { seg } else { REDACTED });
    }
    for (i, part) in q.into_iter().flat_map(|q| q.split('&')).enumerate() {
        let k = part.split_once('=').map_or(part, |(k, _)| k);
        out.push(if i == 0 { '?' } else { '&' });
        out.push_str(if f.0.inspect(k).is_ok() { k } else { REDACTED });
        out.push_str("=[REDACTED]");
    }
    let clean = f.0.redact_for_diagnostic(&out);
    if f.0.inspect(&clean).is_ok() {
        clean
    } else {
        REDACTED.into()
    }
}

fn redact_text(f: &Filter, raw: &str) -> String {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .map(|c| if c == '\t' { ' ' } else { c })
        .collect();
    let (lo, mut out, mut idx) = (s.to_ascii_lowercase(), String::with_capacity(s.len()), 0);
    for (i, _) in s.char_indices() {
        if i < idx || (i > 0 && lo.as_bytes()[i - 1].is_ascii_alphanumeric()) {
            continue;
        }
        let Some(&p) = SENSITIVE_PATS.iter().find(|&&p| lo[i..].starts_with(p)) else {
            continue;
        };
        out.push_str(&s[idx..i]);
        out.push_str(REDACTED);
        let tr = s[i + p.len()..].trim_start();
        let tail = if p == "authorization:" {
            tr.split_once(' ').map_or(tr, |(_, t)| t.trim_start())
        } else {
            tr
        };
        let d: &[char] = if p.contains("cookie") {
            &['\n', '|']
        } else {
            &[' ', '\n', ',', ';', '|', '}']
        };
        idx = s.len() - tail.len() + tail.find(d).unwrap_or(tail.len());
    }
    out.push_str(&s[idx..]);
    let clean = f.0.redact_for_diagnostic(&out);
    if f.0.inspect(&clean).is_err() {
        REDACTED.into()
    } else {
        clean
    }
}

fn enforce_budget(snap: &mut DomSnapshot, refs: &mut HashMap<String, (u64, u64)>) -> Result<()> {
    while snap.to_json_string()?.len() > MAX_DOM_SNAPSHOT_BYTES {
        snap.truncated = true;
        if let Some(p) = snap.nodes.pop() {
            refs.remove(&p.ref_id);
        } else if snap.title.len() > 64 {
            snap.title
                .truncate(snap.title.floor_char_boundary(snap.title.len() / 2));
        } else if snap.url.len() > 64 {
            snap.url
                .truncate(snap.url.floor_char_boundary(snap.url.len() / 2));
        } else {
            snap.title.clear();
            snap.url.truncate(snap.url.floor_char_boundary(32));
            break;
        }
    }
    Ok(())
}
