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

fn char_tail(s: &str, max_bytes: usize) -> &str {
    let mut i = s.len().saturating_sub(max_bytes);
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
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
    pub(super) fn push(
        &mut self,
        part: &str,
        redactor: &SecretRedactor,
        host: &impl session::NativeHost,
    ) -> Result<()> {
        self.raw_bytes = self
            .raw_bytes
            .checked_add(part.len())
            .filter(|&n| n <= MAX_TEXT)
            .ok_or(AgentError::TooLarge)?;
        strip_into(&mut self.ansi, part, &mut self.pending);
        if self.emitted.len() + self.pending.len() > MAX_TEXT {
            return Err(AgentError::TooLarge);
        }
        let cut = last_safe_cut(&self.pending);
        if cut == 0 {
            return Ok(());
        }
        let mut safe = redact_workspace_chunk(&self.pending[..cut], redactor);
        redactor.inspect(&safe).map_err(|_| Denied)?;
        if self.emitted.len() + safe.len() > MAX_TEXT {
            return Err(AgentError::TooLarge);
        }
        let tail = char_tail(&self.emitted, CROSS_WINDOW);
        let mut window = Zeroizing::new(String::from(tail));
        window.push_str(&safe);
        // Cross-boundary hard secrets (canary, PEM, known keys, JWT, Bearer, URL creds)
        // must fail closed immediately without emission.
        redactor
            .inspect_workspace_source(&window)
            .map_err(|_| Denied)?;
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
                redactor.inspect(&window).map_err(|_| Denied)?;
            }
        }
        self.pending.drain(..cut);
        if !safe.is_empty() {
            host.on_delta(&safe)?;
            self.emitted.push_str(&safe);
        }
        Ok(())
    }

    pub(super) fn finish(
        &mut self,
        redactor: &SecretRedactor,
        host: &impl session::NativeHost,
    ) -> Result<String> {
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
        redactor
            .inspect_workspace_source(&full)
            .map_err(|_| Denied)?;
        if redactor.inspect(&full).is_err() {
            if tail.is_empty() {
                return Err(Denied);
            }
            tail = redact_leading_token(&tail);
            if self.emitted.len() + tail.len() > MAX_TEXT {
                return Err(AgentError::TooLarge);
            }
            full.clear();
            full.push_str(&self.emitted);
            full.push_str(&tail);
            redactor.inspect(&full).map_err(|_| Denied)?;
        }
        if !tail.is_empty() {
            host.on_delta(&tail)?;
        }
        *self = Self::default();
        Ok(std::mem::take(&mut *full))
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
        self.stream.push(part, host.redactor(), host)
    }

    pub(super) fn finish_stream(&mut self) -> Result<String> {
        self.text = Zeroizing::default();
        self.stream.finish(self.host().redactor(), self.host())
    }
}
