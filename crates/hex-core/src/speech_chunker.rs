//! Inspect whole lexical windows before splitting for TTS. A rejection ends the utterance.

use crate::{SecretRedactor, Seq, persona_gate::hidden};

const WINDOW_BYTES: usize = 4096;
const MAX_CHARS: usize = 512;

fn markup(c: char) -> bool {
    hidden(c) || "*`~#[]()<>|".contains(c)
}

#[derive(Clone, Copy, Default)]
pub enum SpeechLanguage {
    #[default]
    Chinese,
    English,
}

#[derive(Default)]
pub struct SentenceChunker {
    language: SpeechLanguage,
    utterance_seq: Seq,
    active: bool,
    raw: String,
    spoken: String,
    first: bool,
    chars: usize,
    han: usize,
    ascii: usize,
    fence: Option<(char, usize)>,
    marker: char,
    run: usize,
    url: bool,
}

impl SentenceChunker {
    pub fn new(language: SpeechLanguage) -> Self {
        Self {
            language,
            ..Self::default()
        }
    }

    pub fn begin(&mut self) -> Option<Seq> {
        self.barge_in();
        self.utterance_seq = self.utterance_seq.next()?;
        self.first = true;
        self.active = true;
        Some(self.utterance_seq)
    }

    pub fn cancel(&mut self, seq: Seq) {
        if seq == self.utterance_seq {
            self.barge_in();
        }
    }

    pub fn barge_in(&mut self) {
        *self = Self {
            utterance_seq: self.utterance_seq,
            ..Self::new(self.language)
        };
    }

    pub fn push(&mut self, seq: Seq, delta: &str, mut emit: impl FnMut(&str)) {
        if !self.active || seq != self.utterance_seq {
            return;
        }
        for c in delta.chars() {
            if self.run > 0 && c == self.marker {
                self.run = self.run.saturating_add(1);
                continue;
            }
            if self.run >= 3 && !self.finish_block(false, &mut emit) {
                return self.barge_in();
            }
            self.marker = c;
            self.run = usize::from(matches!(c, '`' | '~'));
            if self.fence.is_some() {
                continue;
            }

            if self.url {
                if !c.is_whitespace() && !")>。！？".contains(c) {
                    continue;
                }
                self.url = false;
            }
            // Look past whitespace before separating a key from a possible ':' or '='.
            let long = self.raw.len() >= if self.first { 60 } else { MAX_CHARS * 4 };
            let gap = self.raw.ends_with(char::is_whitespace);
            let stop = self.raw.trim_end().ends_with(['.', '!', '?']);
            let end = gap && (stop || self.raw.contains(['\r', '\n']));
            let next = !c.is_whitespace() && !markup(c) && !":=".contains(c);
            if next && (end || long && (gap || !c.is_ascii())) && !self.drain(false, &mut emit) {
                return self.barge_in();
            }
            if self.raw.len() + c.len_utf8() > WINDOW_BYTES {
                return self.barge_in();
            }
            self.raw.push(c);
            if self.raw.ends_with("://") || self.raw.ends_with("www.") {
                let start = self
                    .raw
                    .trim_end_matches(|ch: char| ch.is_ascii_alphanumeric() || ".:/+-".contains(ch))
                    .len();
                self.raw.truncate(start);
                self.url = true;
            } else if "。！？;；,，：".contains(c) && !self.drain(false, &mut emit) {
                return self.barge_in();
            }
        }
    }

    pub fn flush(&mut self, seq: Seq, mut emit: impl FnMut(&str)) {
        if self.active && seq == self.utterance_seq {
            self.finish_block(true, &mut emit);
            self.barge_in();
        }
    }

    // A complete marker run ends either prose or a matching fence. EOF ends both.
    fn finish_block(&mut self, eof: bool, emit: &mut impl FnMut(&str)) -> bool {
        if let Some((marker, width)) = self.fence {
            if !eof && (marker != self.marker || self.run < width) {
                return true;
            }
        } else {
            if !self.drain(true, emit) || !self.release(emit) {
                return false;
            }
            if self.run < 3 {
                return true;
            }
            if !eof {
                self.url = false;
                self.fence = Some((self.marker, self.run));
                return true;
            }
        }
        self.fence = None;
        self.spoken.push_str(match self.language {
            SpeechLanguage::Chinese => "代码片段已展示在屏幕上",
            SpeechLanguage::English => "(code shown on screen)",
        });
        self.release(emit)
    }

    fn drain(&mut self, terminal: bool, emit: &mut impl FnMut(&str)) -> bool {
        let plain = self.raw.replace(markup, "");
        let compact = plain.replace('_', "");
        let spoken = plain.replace('_', " ");
        let lexical = plain.replace(|c: char| c.is_whitespace() || "。！？；，".contains(c), " ");
        let views: [&str; 5] = [&self.raw, &plain, &compact, &spoken, &lexical];
        if !terminal && views.into_iter().any(pending) {
            return true;
        }
        if !views.into_iter().all(safe) {
            return false;
        }
        self.raw.clear();
        for c in spoken.chars() {
            let strong = "。！？.!?;；\r\n".contains(c);
            let weak = ",，:：".contains(c);
            let ready = self.han >= 8 || self.ascii >= 40;
            let full = self.han >= 20 || self.ascii >= 80;
            if self.first && full && !strong && !weak && !self.release(emit) {
                return false;
            }
            if !c.is_whitespace() || !self.spoken.is_empty() {
                self.spoken.push(if c.is_whitespace() { ' ' } else { c });
                self.chars += 1;
                let han = matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{323af}');
                self.han += usize::from(han);
                self.ascii += usize::from(c.is_ascii());
            }
            let fast = self.first && ready && (strong || weak);
            let end = fast || !self.first && strong;
            if (end || self.chars >= MAX_CHARS) && !self.release(emit) {
                return false;
            }
        }
        true
    }

    fn release(&mut self, emit: &mut impl FnMut(&str)) -> bool {
        let chunk = self.spoken.trim();
        if !chunk.is_empty() {
            if !safe(chunk) {
                return false;
            }
            emit(chunk);
            self.first = false;
        }
        self.spoken.clear();
        self.chars = 0;
        self.han = 0;
        self.ascii = 0;
        true
    }
}

fn pending(text: &str) -> bool {
    let tail = text.trim_end();
    let lead = |s: &str| {
        let word = s
            .trim_end()
            .rsplit(|c: char| !c.is_ascii_alphanumeric())
            .next();
        word.is_some_and(|w| w.eq_ignore_ascii_case("bearer") || w.eq_ignore_ascii_case("basic"))
    };
    let token = text.rsplit_once(char::is_whitespace);
    if lead(tail) || token.is_some_and(|(s, t)| !t.is_empty() && lead(s)) {
        return true;
    }
    tail.rsplit_once([':', '=']).is_some_and(|(_, rhs)| {
        let value = rhs.trim_start();
        value.is_empty()
            || value.starts_with(['|', '>']) && !value.contains(['\r', '\n'])
            || value.strip_prefix('"').is_some_and(|s| !s.contains('"'))
            || value.strip_prefix('\'').is_some_and(|s| !s.contains('\''))
    })
}

fn safe(text: &str) -> bool {
    // The complete-token scanner requires four trailing bytes. Also reject bare key prefixes.
    const PREFIXES: &str = "sk- AIza github_pat_ ghp_ gho_ ghs_ ghu_ ghr_ glpat- AKIA ASIA \
                            xoxb- xoxp- xoxa- xoxr- xoxs- xoxe- xoxc-";
    let lower = text.to_ascii_lowercase();
    SecretRedactor::new().inspect(text).is_ok()
        && !["-----begin", "cookie:", "://", "www."]
            .iter()
            .any(|&s| lower.contains(s))
        && !text.contains("eyJ")
        && !PREFIXES.split_ascii_whitespace().any(|prefix| {
            text.match_indices(prefix)
                .any(|(i, _)| i == 0 || !text.as_bytes()[i - 1].is_ascii_alphanumeric())
        })
}
