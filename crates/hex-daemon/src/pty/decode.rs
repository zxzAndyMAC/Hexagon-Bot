use hex_core::{LogicalTime, ProgramStatusUpdate, SecretRedactor};
use std::collections::{BTreeMap, VecDeque};

/// Bounded monotonic redacted byte ring buffer (`<= 256 KiB`, `INV-ADE-10`).
pub struct RedactedRing {
    cap: usize,
    bytes: VecDeque<u8>,
    base_offset: u64,
    total_written: u64,
    pub eof: bool,
}

impl RedactedRing {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            bytes: VecDeque::new(),
            base_offset: 0,
            total_written: 0,
            eof: false,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if data.len() >= self.cap {
            self.bytes.clear();
            self.bytes.extend(&data[data.len() - self.cap..]);
            self.total_written = self.total_written.saturating_add(data.len() as u64);
            self.base_offset = self.total_written.saturating_sub(self.cap as u64);
            return;
        }
        let drop_n = self
            .bytes
            .len()
            .saturating_add(data.len())
            .saturating_sub(self.cap);
        if drop_n > 0 {
            self.bytes.drain(..drop_n);
            self.base_offset = self.base_offset.saturating_add(drop_n as u64);
        }
        self.bytes.extend(data);
        self.total_written = self.total_written.saturating_add(data.len() as u64);
    }

    pub fn read_from(&self, cursor: u64, max_bytes: usize) -> (String, u64, u64, bool) {
        let dropped = self.base_offset.saturating_sub(cursor);
        let effective = cursor.max(self.base_offset);
        let rel = effective.saturating_sub(self.base_offset) as usize;
        if rel >= self.bytes.len() {
            return (String::new(), self.total_written, dropped, self.eof);
        }
        let slice: Vec<u8> = self
            .bytes
            .iter()
            .skip(rel)
            .take(max_bytes)
            .copied()
            .collect();
        let text = match std::str::from_utf8(&slice) {
            Ok(s) => s.to_owned(),
            Err(e) if e.valid_up_to() > 0 => {
                String::from_utf8_lossy(&slice[..e.valid_up_to()]).into_owned()
            }
            Err(_) => String::from_utf8_lossy(&slice).into_owned(),
        };
        let next = effective.saturating_add(text.len() as u64);
        (text, next, dropped, self.eof && next >= self.total_written)
    }
}

/// Drains a process output pipe through `StreamingRedactor` into a bounded `RedactedRing`.
pub fn pump_pipe_to_ring(
    mut reader: std::io::PipeReader,
    redactor: SecretRedactor,
    ring: &std::sync::Mutex<RedactedRing>,
    mut on_clean: impl FnMut(&str),
) {
    use std::io::Read;
    let mut stream = StreamingRedactor::new(redactor);
    let mut buf = [0u8; 4096];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let clean = stream.push_bytes(&buf[..n]);
                if !clean.is_empty() {
                    on_clean(&clean);
                    if let Ok(mut guard) = ring.lock() {
                        guard.push(clean.as_bytes());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let tail = stream.finish();
    if !tail.is_empty() {
        on_clean(&tail);
        if let Ok(mut guard) = ring.lock() {
            guard.push(tail.as_bytes());
        }
    }
    if let Ok(mut guard) = ring.lock() {
        guard.eof = true;
    }
}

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
    StringControl,
    StringTerminator,
}
#[derive(Default)]
pub struct Decoder {
    screen: super::screen::Screen,
    state: State,
    payload: Vec<u8>,
    csi_overflow: bool,
    pub(super) offsets: Vec<usize>,
}
impl Decoder {
    pub fn feed(&mut self, bytes: &[u8], now: LogicalTime) -> Frame {
        self.parse(bytes, now, false)
    }
    /// Wire-mode incremental parser preserving safe display/interactive ANSI/SGR/CSI
    /// sequences while stripping `OSC 52`, `OSC 1337`, DCS/APC/PM/SOS, and unknown
    /// control strings (`P0-4`, `INV-ADE-13`). Chunk-boundary invariant down to 1-byte chunks.
    pub fn feed_wire(&mut self, bytes: &[u8], now: LogicalTime) -> Frame {
        self.parse(bytes, now, true)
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
                        // Preserve plain C0 data (e.g. Ctrl+C/NUL-free control bytes) in
                        // the wire stream; ESC/OSC/DCS/APC/PM are handled separately.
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
                    self.csi_overflow = false;
                    Csi
                }
                // Hard-strip DCS (P), APC (_), PM (^), and SOS (X) control strings.
                (Escape, b'P' | b'_' | b'^' | b'X') => StringControl,
                (Escape, 27) => Escape,
                (Escape, b'7' | b'8' | b'M' | b'D' | b'E' | b'=' | b'>') => {
                    if wire {
                        out.text.push(27);
                        out.text.push(b);
                    }
                    Plain
                }
                (Escape, _) => Plain,
                (Csi, 0x40..=0x7e) => {
                    self.screen.control(&self.payload, b);
                    if wire && !self.csi_overflow && is_safe_display_csi(&self.payload, b) {
                        out.text.push(27);
                        out.text.push(b'[');
                        out.text.extend_from_slice(&self.payload);
                        out.text.push(b);
                    }
                    Plain
                }
                (Csi, 27) => Escape,
                (Csi, _) => {
                    if self.payload.len() < 64 {
                        self.payload.push(b);
                    } else {
                        self.csi_overflow = true;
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
                (StringControl, 7) => Plain,
                (StringControl, 27) => StringTerminator,
                (StringControl, _) => StringControl,
                (StringTerminator, b'\\' | 7) => Plain,
                (StringTerminator, 27) => StringTerminator,
                (StringTerminator, _) => StringControl,
            };
        }
        out.dirty = self.screen.flush();
        out
    }
}

/// Returns `true` only for safe display & interactive terminal CSI sequences
/// (SGR colors/styles, cursor movement, erase/edit, and allowlisted DEC private modes).
/// Rejects terminal queries (`c`, `n`), window manipulation (`t`), and malformed params.
fn is_safe_display_csi(params: &[u8], final_byte: u8) -> bool {
    if !params.iter().all(|&b| (0x20..=0x3f).contains(&b)) {
        return false;
    }
    match final_byte {
        b'm' | b'A' | b'B' | b'C' | b'D' | b'E' | b'F' | b'G' | b'H' | b'f' | b'd' | b'J'
        | b'K' | b'L' | b'M' | b'P' | b'S' | b'T' | b'X' | b'@' | b's' | b'u' => params
            .iter()
            .all(|&b| b.is_ascii_digit() || matches!(b, b';' | b':')),
        b'r' => params.iter().all(|&b| b.is_ascii_digit() || b == b';'),
        b'h' | b'l' => {
            let Ok(text) = std::str::from_utf8(params) else {
                return false;
            };
            let Some(rest) = text.strip_prefix('?') else {
                return false;
            };
            !rest.is_empty()
                && rest.split(';').all(|code| {
                    matches!(
                        code,
                        "1" | "7"
                            | "25"
                            | "47"
                            | "1000"
                            | "1002"
                            | "1003"
                            | "1006"
                            | "1047"
                            | "1049"
                            | "2004"
                    )
                })
        }
        _ => false,
    }
}

/// Strips ANSI CSI/OSC/DCS/2-byte escape sequences into plain text for secret inspection.
pub fn strip_ansi_escapes(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 27 {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' | b'P' | b'_' | b'^' | b'X' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 7 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 27 && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => {
                    i += 1;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// ANSI-aware line redaction preserving adjacent ordinary text while eliminating
/// secrets and synthetic canaries even when interleaved with ANSI escape sequences (`INV-ADE-08`).
pub fn redact_text_ansi_aware(redactor: &SecretRedactor, raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let plain = strip_ansi_escapes(raw);
    if redactor.inspect(raw).is_ok() && redactor.inspect(&plain).is_ok() {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut idx = 0;
    let bytes = raw.as_bytes();
    while idx < bytes.len() {
        if bytes[idx].is_ascii_whitespace() {
            let start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            out.push_str(&raw[start..idx]);
        } else {
            let start = idx;
            while idx < bytes.len() && !bytes[idx].is_ascii_whitespace() {
                idx += 1;
            }
            let token = &raw[start..idx];
            let token_plain = strip_ansi_escapes(token);
            if redactor.inspect(token).is_err() || redactor.inspect(&token_plain).is_err() {
                out.push_str("[REDACTED]");
            } else {
                out.push_str(token);
            }
        }
    }
    let out_plain = strip_ansi_escapes(&out);
    if redactor.inspect(&out).is_ok() && redactor.inspect(&out_plain).is_ok() {
        return out;
    }
    let fallback = redactor.redact_for_diagnostic(&plain);
    if redactor.inspect(&fallback).is_ok() {
        let mut res = fallback;
        if raw.ends_with('\n') && !res.ends_with('\n') {
            res.push('\n');
        }
        res
    } else if raw.ends_with('\n') {
        "[REDACTED]\n".to_owned()
    } else {
        "[REDACTED]".to_owned()
    }
}

/// Streaming cross-chunk `SecretRedactor` retaining a bounded pending suffix so secrets
/// split across arbitrary read boundaries (down to 1 byte) or interleaved with ANSI
/// escape sequences never leak raw bytes (`INV-ADE-08`).
pub struct StreamingRedactor {
    redactor: SecretRedactor,
    pending: String,
    utf8_carry: Vec<u8>,
    tail_window: usize,
    force_flush_threshold: usize,
}

impl StreamingRedactor {
    pub fn new(redactor: SecretRedactor) -> Self {
        Self {
            redactor,
            pending: String::new(),
            utf8_carry: Vec::new(),
            tail_window: 256,
            force_flush_threshold: 4096,
        }
    }

    pub fn push_bytes(&mut self, input: &[u8]) -> String {
        if input.is_empty() {
            return String::new();
        }
        self.utf8_carry.extend_from_slice(input);
        let decoded = drain_valid_utf8(&mut self.utf8_carry, false);
        self.pending.push_str(&decoded);
        self.drain_ready()
    }

    pub fn push_str(&mut self, input: &str) -> String {
        if input.is_empty() {
            return String::new();
        }
        self.pending.push_str(input);
        self.drain_ready()
    }

    /// Flushes all remaining buffered bytes on EOF, abnormal exit, or timeout (`INV-ADE-08`).
    pub fn finish(&mut self) -> String {
        let trailing = drain_valid_utf8(&mut self.utf8_carry, true);
        self.pending.push_str(&trailing);
        let tail = std::mem::take(&mut self.pending);
        if tail.is_empty() {
            return String::new();
        }
        redact_text_ansi_aware(&self.redactor, &tail)
    }

    fn drain_ready(&mut self) -> String {
        let mut emitted = String::new();
        if let Some(last_nl) = self.pending.rfind('\n') {
            let cut = last_nl + 1;
            let complete = self.pending[..cut].to_owned();
            self.pending.drain(..cut);
            for line in complete.split_inclusive('\n') {
                emitted.push_str(&redact_text_ansi_aware(&self.redactor, line));
            }
        }
        while self.pending.len() >= self.force_flush_threshold {
            let raw_cut = self.pending.len().saturating_sub(self.tail_window);
            let mut cut = self.pending.floor_char_boundary(raw_cut);
            if let Some(ws) = self.pending[..cut].rfind(char::is_whitespace)
                && ws > 0
            {
                cut = ws + 1;
            }
            if cut == 0 {
                cut = self.pending.floor_char_boundary(raw_cut.max(1));
            }
            let overlap_end = self
                .pending
                .floor_char_boundary((cut + self.tail_window).min(self.pending.len()));
            let window = &self.pending[..overlap_end];
            let window_plain = strip_ansi_escapes(window);
            if self.redactor.inspect(window).is_ok() && self.redactor.inspect(&window_plain).is_ok()
            {
                emitted.push_str(&self.pending[..cut]);
                self.pending.drain(..cut);
            } else {
                // Secret spans or precedes the cut boundary: redact the full overlap window
                // atomically so no raw secret prefix can leak across the flush cut.
                let redacted = redact_text_ansi_aware(&self.redactor, window);
                emitted.push_str(&redacted);
                self.pending.drain(..overlap_end);
            }
        }
        emitted
    }
}

fn drain_valid_utf8(buf: &mut Vec<u8>, flush_incomplete: bool) -> String {
    let mut out = String::new();
    loop {
        match std::str::from_utf8(buf) {
            Ok(valid) => {
                out.push_str(valid);
                buf.clear();
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if valid_len > 0 {
                    if let Ok(prefix) = std::str::from_utf8(&buf[..valid_len]) {
                        out.push_str(prefix);
                    }
                    buf.drain(..valid_len);
                }
                match err.error_len() {
                    Some(bad_len) => {
                        out.push('\u{FFFD}');
                        buf.drain(..bad_len.min(buf.len()));
                    }
                    None => {
                        if flush_incomplete && !buf.is_empty() {
                            out.push('\u{FFFD}');
                            buf.clear();
                        }
                        break;
                    }
                }
            }
        }
    }
    out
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
