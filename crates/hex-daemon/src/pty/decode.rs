use hex_core::{LogicalTime, ProgramStatusUpdate};
use std::collections::BTreeMap;
pub struct Status {
    pub id: String,
    pub state: String,
    pub kind: Option<String>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: String,
    pub update: ProgramStatusUpdate,
}
pub enum Event {
    Probe,
    Status(Status),
    Finished(u8),
}
#[derive(Default)]
pub struct Frame {
    pub dirty: Vec<(usize, String)>,
    pub text: Vec<u8>,
    pub events: Vec<Event>,
}
#[derive(Default)]
enum State {
    #[default]
    Plain,
    Escape,
    Csi,
    Osc,
    Terminator,
}
#[derive(Default)]
pub struct Decoder {
    screen: super::screen::Screen,
    state: State,
    payload: Vec<u8>,
    pub(super) offsets: Vec<usize>,
}
impl Decoder {
    pub fn feed(&mut self, bytes: &[u8], now: LogicalTime) -> Frame {
        self.parse(bytes, now, false)
    }
    pub(super) fn parse(&mut self, bytes: &[u8], now: LogicalTime, wire: bool) -> Frame {
        use State::*;
        self.offsets.clear();
        let mut out = Frame::default();
        for &b in bytes {
            self.state = match (&self.state, b) {
                (Plain, 27) => Escape,
                (Plain, b) => {
                    if b >= 32 && b != 127 || matches!(b, 9 | 10 | 13 | 8) {
                        self.screen.put(b, &mut out.text)
                    } else if wire {
                        // Preserve plain C0 data in the JSON stream. ESC, OSC
                        // and CSI are parsed separately and never replayed.
                        // The screen, Guide and persistent tail remain filtered.
                        out.text.push(b);
                    }
                    Plain
                }
                (Escape, b']') => {
                    self.payload.clear();
                    Osc
                }
                (Escape, b'[') => {
                    self.payload.clear();
                    Csi
                }
                (Escape, 27) => Escape,
                (Escape, _) => Plain,
                (Csi, 0x40..=0x7e) => {
                    self.screen.control(&self.payload, b);
                    Plain
                }
                (Csi, 27) => Escape,
                (Csi, _) => {
                    if self.payload.len() < 64 {
                        self.payload.push(b)
                    }
                    Csi
                }
                (Osc, 7) | (Terminator, b'\\') => {
                    let limit = if b == 7 { 4093 } else { 4092 };
                    if self.payload.len() <= limit
                        && let Some(e) = marker(&self.payload, now)
                    {
                        // Wire delivery omits probes. Record offsets only at
                        // decoded character boundaries for the events it keeps.
                        if wire && !matches!(e, Event::Probe) {
                            self.offsets.push(out.text.len());
                        }
                        out.events.push(e)
                    }
                    Plain
                }
                (Osc, 27) => Terminator,
                // ESC followed by BEL invalidates this OSC but still ends it.
                (Terminator, 7) => Plain,
                (Terminator, next) => {
                    self.payload.clear();
                    self.payload.push(0);
                    // The second ESC can still introduce ST for the invalid packet.
                    if next == 27 { Terminator } else { Osc }
                }
                (Osc, _) => {
                    if self.payload.len() < 4094 {
                        self.payload.push(b)
                    }
                    Osc
                }
            };
        }
        out.dirty = self.screen.flush();
        out
    }
}
fn number(s: &str) -> Option<u8> {
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}
fn marker(bytes: &[u8], now: LogicalTime) -> Option<Event> {
    let line = std::str::from_utf8(bytes).ok()?;
    if let Some(code) = line.strip_prefix("133;D;") {
        return Some(Event::Finished(number(code)?));
    }
    let body = line.strip_prefix("7501;")?;
    // A completion marker is an untrusted command hint. Absence of
    // a status is different from zero. Reject malformed suffixes whole.
    if let Some(code) = body.strip_prefix("done;") {
        return Some(Event::Finished(number(code)?));
    }
    let body = if body == "done" { "state=done" } else { body };
    if body == "?" {
        return Some(Event::Probe);
    }
    let mut map = BTreeMap::new();
    for pair in body.split(':') {
        let (k, v) = pair.split_once('=')?;
        if !matches!(
            k,
            "state" | "kind" | "progress" | "id" | "app" | "title" | "msg"
        ) || map.insert(k, v).is_some()
        {
            return None;
        }
    }
    let state = *map.get("state")?;
    if !matches!(
        state,
        "idle" | "working" | "blocked" | "done" | "error" | "clear"
    ) {
        return None;
    }
    let kind = map.get("kind").copied();
    if let Some(k) = kind
        && (state != "blocked" || !matches!(k, "permission" | "question" | "auth"))
    {
        return None;
    }
    let progress = if let Some(p) = map.get("progress") {
        let n = number(p)?;
        if n > 100 || !matches!(state, "working" | "blocked") {
            return None;
        }
        Some(n)
    } else {
        None
    };
    let valid = |s: &str| {
        (1..=32).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
    };
    if let Some(id) = map.get("id")
        && (id.len() > 128 || id.split('/').count() > 8 || !id.split('/').all(valid))
    {
        return None;
    }
    let app = map.get("app").copied();
    if app.is_some_and(|a| !valid(a)) {
        return None;
    }
    let title = decode(map.get("title").copied().unwrap_or_default(), 192)?;
    let msg = decode(map.get("msg").copied().unwrap_or_default(), 2048)?;
    Some(Event::Status(Status {
        id: map.get("id").copied().unwrap_or_default().into(),
        state: state.into(),
        kind: kind.map(String::from),
        progress,
        app: app.map(String::from),
        title,
        update: ProgramStatusUpdate::from_osc_7501(&msg, now),
    }))
}
// Require canonical padding and zero trailing bits. A decoded string can
// itself contain terminal controls, so pass it through a second VT filter.
fn decode(encoded: &str, limit: usize) -> Option<String> {
    if !encoded.len().is_multiple_of(4) {
        return None;
    }
    let data = encoded.trim_end_matches('=');
    let mut bits = 0;
    let mut acc = 0u16;
    let mut bytes = vec![];
    for c in data.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - 65,
            b'a'..=b'z' => c - 71,
            b'0'..=b'9' => c + 4,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u16::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if bits > 4 || acc != 0 || encoded.len() - data.len() != bits / 2 || bytes.len() > limit {
        return None;
    }
    std::str::from_utf8(&bytes).ok()?;
    // Strip controls without recursively interpreting embedded OSC.
    let mut clean = String::new();
    let mut escape = 0;
    for c in std::str::from_utf8(&bytes).ok()?.chars() {
        escape = match (escape, c) {
            (0, '\x1b') => 1,
            (1, '[') => 2,
            (1, ']') => 3,
            (1, _) => 0,
            (2, '@'..='~') => 0,
            (2, _) => 2,
            (3, '\x07') | (4, '\\') => 0,
            (3, '\x1b') => 4,
            (3 | 4, _) => 3,
            (_, c) => {
                if c.is_whitespace() {
                    clean.push(' ')
                } else if !c.is_control()
                    && !matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                {
                    clean.push(c)
                }
                0
            }
        }
    }
    Some(clean)
}
