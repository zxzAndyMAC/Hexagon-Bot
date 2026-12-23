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

fn redact_workspace_chunk(chunk: &str, redactor: &SecretRedactor) -> String {
    if redactor.inspect_workspace_source(chunk).is_ok() {
        return chunk.to_owned();
    }
    let mut out = String::with_capacity(chunk.len());
    let mut rest = chunk;
    while !rest.is_empty() {
        let ws = rest.bytes().take_while(|b| b.is_ascii_whitespace()).count();
        if ws > 0 {
            out.push_str(&rest[..ws]);
            rest = &rest[ws..];
            continue;
        }
        let tok_len = rest
            .bytes()
            .take_while(|b| !b.is_ascii_whitespace())
            .count();
        let tok = &rest[..tok_len];
        if redactor.inspect_workspace_source(tok).is_err() {
            out.push_str("[REDACTED]");
        } else {
            out.push_str(tok);
        }
        rest = &rest[tok_len..];
    }
    if redactor.inspect_workspace_source(&out).is_ok() {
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
        let safe = redact_workspace_chunk(&self.pending[..cut], redactor);
        redactor
            .inspect_workspace_source(&safe)
            .map_err(|_| Denied)?;
        if self.emitted.len() + safe.len() > MAX_TEXT {
            return Err(AgentError::TooLarge);
        }
        let mut window = Zeroizing::new(String::from(char_tail(&self.emitted, CROSS_WINDOW)));
        window.push_str(&safe);
        redactor
            .inspect_workspace_source(&window)
            .map_err(|_| Denied)?;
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
        let tail = if self.pending.is_empty() {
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
