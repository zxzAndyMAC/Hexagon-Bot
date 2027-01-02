#![forbid(unsafe_code)]
//! Incremental ANSI/control stripper and safe-boundary secret redactor for live native deltas.
use super::*;

const MAX_TEXT: usize = 262_144;
const HOLDBACK_MAX: usize = 512;
const HOLDBACK_TAIL: usize = 64;
const CROSS_WINDOW: usize = 128;

#[derive(Clone, Copy, Default)]
enum AnsiState {
    #[default]
    Normal,
    Esc,
    Csi,
    OscLike,
    OscEsc,
}

#[derive(Default)]
pub(super) struct StreamSanitizer {
    ansi: AnsiState,
    raw_bytes: usize,
    pending: Zeroizing<String>,
    emitted: Zeroizing<String>,
    raw_tail: Zeroizing<String>,
    poisoned: bool,
    redaction_rejected: bool,
}

fn last_safe_cut(s: &str) -> usize {
    const SAFE: &str = " \t\n\r!?,;()[]{}\"'<>*`";
    let mut cut = 0;
    for (idx, c) in s.char_indices() {
        if c >= '\u{2E80}' || SAFE.contains(c) {
            cut = idx + c.len_utf8();
        }
    }
    if cut == 0 && s.len() > HOLDBACK_MAX {
        return s.floor_char_boundary(s.len() - HOLDBACK_TAIL);
    }
    cut
}

const RAW_TAIL_MAX: usize = 512;

fn token_aligned_tail(s: &str) -> &str {
    let start = s.floor_char_boundary(s.len().saturating_sub(CROSS_WINDOW));
    let floor = s.ceil_char_boundary(s.len().saturating_sub(RAW_TAIL_MAX));
    let delim = |c: char| !c.is_ascii_graphic() || "\"'\x60,;()[]{}<>".contains(c);
    let index = s[floor..start]
        .rmatch_indices(delim)
        .next()
        .map_or(floor, |(i, c)| floor + i + c.len());
    &s[index..]
}

fn strip_into(state: &mut AnsiState, part: &str, out: &mut String) {
    use AnsiState::*;
    for c in part.chars() {
        let mut ch = Some(c);
        while let Some(cur) = ch.take() {
            match (*state, cur) {
                (Normal, '\x1b') => *state = Esc,
                (Normal, '\n' | '\t') => out.push(cur),
                (Normal, c) if !c.is_control() => out.push(c),
                (Esc, '[') => *state = Csi,
                (Esc, ']' | 'P' | '_' | '^') => *state = OscLike,
                (Esc, _) | (OscLike, '\x07') | (Csi, '@'..='~') | (OscEsc, '\\') => {
                    *state = Normal;
                }
                (OscLike, '\x1b') => *state = OscEsc,
                (OscEsc, c) => {
                    *state = Normal;
                    ch = Some(c);
                }
                _ => {}
            }
        }
    }
}

fn redact_tokens_for(chunk: &str, check: impl Fn(&str) -> bool) -> String {
    let mut segs: Vec<(&str, &str)> = Vec::new();
    let mut rest = chunk;
    while !rest.is_empty() {
        let ws = rest.bytes().take_while(|b| b.is_ascii_whitespace()).count();
        let ws_s = &rest[..ws];
        rest = &rest[ws..];
        let tok = rest
            .bytes()
            .take_while(|b| !b.is_ascii_whitespace())
            .count();
        let tok_s = &rest[..tok];
        rest = &rest[tok..];
        segs.push((ws_s, tok_s));
    }
    let mut out_toks: Vec<std::borrow::Cow<'_, str>> = segs
        .iter()
        .map(|(_, tok)| {
            if !tok.is_empty() && !check(tok) {
                std::borrow::Cow::Borrowed("[REDACTED]")
            } else {
                std::borrow::Cow::Borrowed(*tok)
            }
        })
        .collect();
    let assemble = |toks: &[std::borrow::Cow<'_, str>]| -> String {
        let mut s = String::with_capacity(chunk.len());
        for ((ws, _), t) in segs.iter().zip(toks.iter()) {
            s.push_str(ws);
            s.push_str(t);
        }
        s
    };
    let first = assemble(&out_toks);
    if check(&first) {
        return first;
    }
    // Redact multi-token benign assignments (e.g. `session: 'local-demo'`, `pwd: /work`,
    // `token = 'abc12345'`) in-place so Host::project's strict guard_visible preserves the reply.
    let mut buf = String::new();
    for i in 0..segs.len() {
        for span in [2usize, 3usize] {
            if i + span > segs.len() {
                continue;
            }
            buf.clear();
            for j in i..i + span {
                if j > i {
                    buf.push_str(segs[j].0);
                }
                buf.push_str(&out_toks[j]);
            }
            if !check(&buf) {
                let last = i + span - 1;
                if !out_toks[last].is_empty() {
                    out_toks[last] = std::borrow::Cow::Borrowed("[REDACTED]");
                }
            }
        }
    }
    assemble(&out_toks)
}

fn redact_leading_token(s: &str) -> String {
    let ws = s.bytes().take_while(|b| b.is_ascii_whitespace()).count();
    let rest = &s[ws..];
    let tok = rest
        .bytes()
        .take_while(|b| !b.is_ascii_whitespace())
        .count();
    if tok == 0 {
        return "[REDACTED]".to_owned();
    }
    let mut out = String::with_capacity(s.len() + 10);
    out.push_str(&s[..ws]);
    out.push_str("[REDACTED]");
    out.push_str(&rest[tok..]);
    out
}

fn redact_workspace_chunk(chunk: &str, redactor: &SecretRedactor) -> String {
    if redactor.inspect(chunk).is_ok() {
        return chunk.to_owned();
    }
    let out = redact_tokens_for(chunk, |s| redactor.inspect(s).is_ok());
    if redactor.inspect(&out).is_ok() {
        out
    } else {
        redactor.redact_for_diagnostic(chunk)
    }
}

#[cfg(test)]
pub(super) fn sanitize(raw: &str, redactor: &SecretRedactor) -> String {
    let mut state = AnsiState::Normal;
    let mut visible = Zeroizing::new(String::new());
    strip_into(&mut state, raw, &mut visible);
    redact_workspace_chunk(&visible, redactor)
}

impl StreamSanitizer {
    pub(super) fn emitted(&self) -> &str {
        if self.poisoned { "" } else { &self.emitted }
    }

    pub(super) fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    pub(super) fn redaction_rejected(&self) -> bool {
        self.redaction_rejected
    }

    fn poison(&mut self, redaction: bool) {
        self.poisoned = true;
        self.redaction_rejected |= redaction;
        self.pending.clear();
        self.emitted.clear();
        self.raw_tail.clear();
    }

    fn append_raw_tail(&mut self, raw: &str) {
        self.raw_tail.push_str(raw);
        if self.raw_tail.len() > RAW_TAIL_MAX {
            let drop_len = self.raw_tail.len() - token_aligned_tail(&self.raw_tail).len();
            self.raw_tail.drain(..drop_len);
        }
    }

    /// Strict hard-secret / canary inspection on raw unredacted text + rolling seam
    /// BEFORE any benign workspace replacement runs.
    fn check_hard_secret(&mut self, cut: usize, redactor: &SecretRedactor) -> Result<()> {
        let raw = self.pending.as_str();
        let held = raw.len() - cut;
        let incomplete = held <= HOLDBACK_MAX && raw[cut..].contains(['-', '_', '/']);
        let blocked = |text: &str| match redactor.inspect_workspace_source(text) {
            Ok(()) => false,
            // Only entropy depends on token completion. Check all bytes being released now.
            Err(hex_core::SecretFinding::HighEntropyToken) if incomplete => redactor
                .inspect_workspace_source(&text[..text.len() - held])
                .is_err(),
            Err(_) => true,
        };
        let mut window = Zeroizing::new(token_aligned_tail(&self.raw_tail).to_owned());
        window.push_str(raw);
        if blocked(raw) || !self.raw_tail.is_empty() && blocked(&window) {
            self.poison(true);
            return Err(Denied);
        }
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        part: &str,
        redactor: &SecretRedactor,
        host: &impl session::NativeHost,
    ) -> Result<()> {
        if self.poisoned {
            return Err(Denied);
        }
        self.raw_bytes = self
            .raw_bytes
            .checked_add(part.len())
            .filter(|&n| n <= MAX_TEXT)
            .ok_or(AgentError::TooLarge)?;
        strip_into(&mut self.ansi, part, &mut self.pending);
        if self.emitted.len() + self.pending.len() > MAX_TEXT {
            return Err(AgentError::TooLarge);
        }
        // Hard secrets & registered canaries MUST fail closed BEFORE any benign
        // workspace digest/path/key-value replacement can mask them.
        let cut = last_safe_cut(&self.pending);
        self.check_hard_secret(cut, redactor)?;
        if cut == 0 {
            return Ok(());
        }
        let raw_chunk = Zeroizing::new(self.pending[..cut].to_owned());
        let mut safe = redact_workspace_chunk(&raw_chunk, redactor);
        if redactor.inspect(&safe).is_err() {
            self.poison(true);
            return Err(Denied);
        }
        if self.emitted.len() + safe.len() > MAX_TEXT {
            return Err(AgentError::TooLarge);
        }
        let tail = token_aligned_tail(&self.emitted);
        let mut window = Zeroizing::new(String::from(tail));
        window.push_str(&safe);
        if redactor.inspect_workspace_source(&window).is_err() {
            self.poison(true);
            return Err(Denied);
        }
        if redactor.inspect(&window).is_err() {
            safe = redact_leading_token(&safe);
            if self.emitted.len() + safe.len() > MAX_TEXT {
                return Err(AgentError::TooLarge);
            }
            window.clear();
            window.push_str(tail);
            window.push_str(&safe);
            if redactor.inspect(&window).is_err() {
                safe = "[REDACTED]".to_owned();
                window.clear();
                window.push_str(tail);
                window.push_str(&safe);
                if redactor.inspect(&window).is_err() {
                    self.poison(true);
                    return Err(Denied);
                }
            }
        }
        self.append_raw_tail(&raw_chunk);
        self.pending.drain(..cut);
        if !safe.is_empty() {
            if let Err(err) = host.on_delta(&safe) {
                if err == Denied {
                    self.poison(false);
                }
                return Err(err);
            }
            self.emitted.push_str(&safe);
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        redactor: &SecretRedactor,
        host: &impl session::NativeHost,
    ) -> Result<String> {
        self.flush(redactor, host)?;
        let mut done = std::mem::take(self);
        Ok(std::mem::take(&mut *done.emitted))
    }

    fn flush(&mut self, redactor: &SecretRedactor, host: &impl session::NativeHost) -> Result<()> {
        if self.poisoned {
            return Err(Denied);
        }
        if !self.pending.is_empty() {
            self.check_hard_secret(self.pending.len(), redactor)?;
        }
        let mut tail = if self.pending.is_empty() {
            String::new()
        } else {
            redact_workspace_chunk(&self.pending, redactor)
        };
        if self.emitted.len() + tail.len() > MAX_TEXT {
            return Err(AgentError::TooLarge);
        }
        let mut full = Zeroizing::new(String::with_capacity(self.emitted.len() + tail.len()));
        full.push_str(&self.emitted);
        full.push_str(&tail);
        if redactor.inspect_workspace_source(&full).is_err() {
            self.poison(true);
            return Err(Denied);
        }
        if redactor.inspect(&full).is_err() {
            if tail.is_empty() {
                self.poison(true);
                return Err(Denied);
            }
            tail = redact_leading_token(&tail);
            if self.emitted.len() + tail.len() > MAX_TEXT {
                return Err(AgentError::TooLarge);
            }
            full.clear();
            full.push_str(&self.emitted);
            full.push_str(&tail);
            if redactor.inspect(&full).is_err() {
                self.poison(true);
                return Err(Denied);
            }
        }
        if !tail.is_empty()
            && let Err(err) = host.on_delta(&tail)
        {
            if err == Denied {
                self.poison(false);
            }
            return Err(err);
        }
        let raw = std::mem::take(&mut self.pending);
        self.append_raw_tail(&raw);
        self.emitted = full;
        Ok(())
    }
}

impl<H: session::NativeHost> session::Run<'_, H> {
    pub fn delta(&mut self, text: &Value) -> Result<()> {
        let part = text.as_str().ok_or(AgentError::InvalidFrame)?;
        if self.text.len() + part.len() > MAX_TEXT {
            return Err(AgentError::TooLarge);
        }
        self.text.push_str(part);
        let host = self.host();
        if let Err(err) = self.stream.push(part, host.redactor(), host) {
            self.text.clear();
            if err == Denied {
                host.revoke_output();
                if self.stream.redaction_rejected() {
                    self.mark_output_redaction_blocked();
                }
            }
            return Err(err);
        }
        Ok(())
    }

    pub(super) fn flush_at_steer_boundary(&mut self) -> Result<()> {
        let host = self.host();
        self.stream.flush(host.redactor(), host).inspect_err(|err| {
            if *err != Denied {
                return;
            }
            host.revoke_output();
            if self.stream.redaction_rejected() {
                self.mark_output_redaction_blocked();
            }
        })
    }

    pub(super) fn finish_stream(&mut self) -> Result<String> {
        self.text = Zeroizing::default();
        let host = self.host();
        match self.stream.finish(host.redactor(), host) {
            Ok(out) => Ok(out),
            Err(err) => {
                if err == Denied {
                    host.revoke_output();
                    if self.stream.redaction_rejected() {
                        self.mark_output_redaction_blocked();
                    }
                }
                Err(err)
            }
        }
    }
}

#[test]
fn v414_token_window_is_bounded_superset() {
    let mut seed = 414_u32;
    let mut s = String::new();
    let mut stream = StreamSanitizer::default();
    for _ in 0..1024 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let part = ["海", "a", "/", "中文", " ", ",", "file:///", "segment"][seed as usize >> 29];
        s.push_str(part);
        stream.append_raw_tail(part);
        let tail = token_aligned_tail(&s);
        assert!(tail.ends_with(&s[s.floor_char_boundary(s.len().saturating_sub(CROSS_WINDOW))..]));
        assert!(tail.len() <= RAW_TAIL_MAX && stream.raw_tail.len() <= RAW_TAIL_MAX);
        assert!(stream.raw_tail.ends_with(tail));
    }
}
