use super::*;

const MASK: &str = "[REDACTED]";
const LIMIT: usize = 1024;

fn bounded(mut s: String, limit: usize) -> String {
    s.truncate(s.floor_char_boundary(limit));
    s
}

fn plain(raw: &str) -> String {
    let mut text = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    let _ = chars.find(|c| ('@'..='~').contains(c));
                }
                Some(']' | 'P' | '^' | '_') => {
                    let _ = chars.find(|&c| matches!(c, '\x07' | '\x1b'));
                    if chars.clone().next() == Some('\\') {
                        let _ = chars.next();
                    }
                }
                _ => {}
            },
            '\n' | '\r' => text.push('\n'),
            '\t' => text.push(' '),
            _ if !c.is_control() => text.push(c),
            _ => {}
        }
    }
    text
}

// Mask one field at a time. Cookies may have arbitrarily many semicolon pairs.
fn fields(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    let mut out = String::new();
    let mut start = 0;
    for (i, _) in line.char_indices() {
        if i < start || (i > 0 && lower.as_bytes()[i - 1].is_ascii_alphanumeric()) {
            continue;
        }
        let tail = &lower[i..];
        let Some(key) = [
            "authorization",
            "set-cookie",
            "cookie",
            "x-api-key",
            "secretref",
            "secret_ref",
            "secret-ref",
            "keychain",
            "op",
            "env",
            "bearer",
            "basic",
        ]
        .into_iter()
        .find(|name| tail.starts_with(name)) else {
            continue;
        };
        let rest = &line[i + key.len()..];
        let sep = rest.trim_start_matches([' ', '\t', '"', '\'']);
        let scheme = matches!(key, "bearer" | "basic");
        if i > 0
            && matches!(line.as_bytes()[i - 1], b'?' | b'&')
            && sep
                .strip_prefix("=[REDACTED]")
                .is_some_and(|s| s.is_empty() || s.starts_with(['&', ' ']))
        {
            continue;
        }
        let value = if scheme && rest.starts_with(' ') {
            rest.trim_start()
        } else if let Some(v) = sep.strip_prefix([':', '=']) {
            v.trim_start()
        } else if matches!(key, "secretref" | "secret_ref" | "secret-ref") && sep.starts_with('(') {
            sep
        } else {
            continue;
        };
        let end = if let Some(q @ ('"' | '\'')) = value.chars().next() {
            value[1..].find(q).map(|n| n + 2)
        } else if matches!(key, "cookie" | "set-cookie") {
            value.find(" | ")
        } else if key == "authorization" {
            let rest = value
                .split_once(' ')
                .map_or(value, |(_, tail)| tail.trim_start());
            rest.find([' ', ',', ';', '|', '}'])
                .map(|n| value.len() - rest.len() + n)
        } else {
            value.find([' ', ',', ';', '|', '}'])
        };
        out.push_str(&line[start..i]);
        out.push_str(MASK);
        start = line.len() - value.len() + end.unwrap_or(value.len());
    }
    out.push_str(&line[start..]);
    out
}

impl Filter {
    fn segment(&self, raw: &str) -> String {
        let Ok(decoded) = percent_decode_str(raw).decode_utf8() else {
            return MASK.into();
        };
        if decoded.contains('%')
            || decoded.chars().any(char::is_control)
            || self.0.inspect(&decoded).is_err()
            || fields(&decoded) != decoded
        {
            return MASK.into();
        }
        raw.into()
    }

    pub(crate) fn diagnostic_url(&self, raw: &str) -> String {
        if raw.len() > 16384 || raw.contains('\\') || raw.chars().any(char::is_control) {
            return MASK.into();
        }
        let raw = raw.split('#').next().unwrap_or_default();
        let (base, query) = raw
            .split_once('?')
            .map_or((raw, None), |(b, q)| (b, Some(q)));
        let mut out = String::new();
        let path = if base.starts_with('/') && !base.starts_with("//") {
            base
        } else {
            let Ok(url) = Url::parse(base) else {
                return MASK.into();
            };
            if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") || !url.has_host() {
                return MASK.into();
            }
            let origin = url.origin().ascii_serialization();
            out.push_str(&self.0.redact_for_diagnostic(&origin));
            base.split_once("://")
                .and_then(|(_, rest)| rest.find('/').map(|n| &rest[n..]))
                .unwrap_or("/")
        };
        for s in path.split_inclusive('/') {
            out.push_str(&self.segment(s));
        }
        if let Some(q) = query {
            for (i, part) in q.split('&').enumerate() {
                let name = part.split_once('=').map_or(part, |(name, _)| name);
                out.push(if i == 0 { '?' } else { '&' });
                out.push_str(&self.segment(name));
                out.push('=');
                out.push_str(MASK);
            }
        }
        bounded(self.0.redact_for_diagnostic(&out), LIMIT)
    }

    fn word(&self, word: &str) -> String {
        let lower = word.to_ascii_lowercase();
        let offset = ["http://", "https://", "ws://", "wss://"]
            .iter()
            .filter_map(|prefix| lower.find(prefix))
            .min()
            .or_else(|| word.find('/').filter(|_| word.contains(['?', '#'])));
        if let Some(i) = offset {
            return format!("{}{}", &word[..i], self.diagnostic_url(&word[i..]));
        }
        word.into()
    }

    pub(super) fn message(&self, raw: &str) -> String {
        if raw.len() > 65536 {
            return "Message omitted".into();
        }
        let mut rendered = String::new();
        for line in plain(raw).lines() {
            if !rendered.is_empty() {
                rendered.push('\n');
            }
            let mut words = String::new();
            for word in line.split_inclusive(' ') {
                let bare = word.trim_end();
                words.push_str(&self.word(bare));
                words.push_str(&word[bare.len()..]);
            }
            let mut clean = fields(&words);
            // Core identifies assignments even when whitespace surrounds '='.
            // Mask that value locally before the final whole-message scan.
            for _ in 0..16 {
                let Err(hex_core::SecretFinding::CredentialAssignment(key)) =
                    self.0.inspect(&clean)
                else {
                    break;
                };
                let Some((start, end)) =
                    clean
                        .to_ascii_lowercase()
                        .match_indices(key)
                        .find_map(|(i, _)| {
                            let tail = clean[i + key.len()..].trim_start_matches([' ', '"', '\'']);
                            let value = tail.strip_prefix([':', '='])?.trim_start();
                            if value.starts_with(MASK) || value.is_empty() {
                                return None;
                            }
                            let offset = clean.len() - value.len();
                            let n = if let Some(q @ ('"' | '\'')) = value.chars().next() {
                                value[1..].find(q).map(|n| n + 2)
                            } else {
                                value.find([' ', ',', ';', '}'])
                            };
                            Some((offset, offset + n.unwrap_or(value.len())))
                        })
                else {
                    break;
                };
                clean.replace_range(start..end, MASK);
            }
            rendered.push_str(&clean);
        }
        bounded(self.0.redact_for_diagnostic(&rendered), LIMIT)
    }

    pub(super) fn exception(&self, details: &Value) -> String {
        let ex = &details["exception"];
        let description = ex["description"]
            .as_str()
            .or_else(|| details["text"].as_str())
            .unwrap_or("Exception");
        let name = ex["className"].as_str().unwrap_or_default();
        let mut text = if name.is_empty() || description.starts_with(name) {
            self.message(description)
        } else {
            self.message(&format!("{name}: {description}"))
        };
        let frame = &details["stackTrace"]["callFrames"][0];
        let site = if frame.is_object() { frame } else { details };
        if let (Some(url), Some(line), Some(column)) = (
            site["url"].as_str(),
            site["lineNumber"].as_u64(),
            site["columnNumber"].as_u64(),
        ) {
            let file = if url.contains("://") && !url.starts_with("file://") {
                self.diagnostic_url(url)
            } else {
                let path = url.split(['?', '#']).next().unwrap_or_default();
                self.segment(path.rsplit('/').next().unwrap_or_default())
            };
            let file = bounded(file, 480);
            let location = format!(
                " at {file}:{}:{}",
                line.saturating_add(1),
                column.saturating_add(1)
            );
            text = bounded(text, LIMIT - location.len());
            text.push_str(&location);
        }
        text
    }
}
