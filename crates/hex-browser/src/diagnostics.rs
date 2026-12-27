mod redaction;

use crate::{BrowserError, Result};
use hex_core::SecretRedactor;
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::{
    collections::VecDeque,
    hash::{BuildHasher, RandomState},
};
use url::Url;

pub(super) const CAPACITY: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleSource {
    ConsoleApi,
    BrowserLog,
}
#[derive(Clone, Debug)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
    pub source: ConsoleSource,
    /// Browser Log category, e.g. security. Absent for console API entries.
    pub category: Option<String>,
    pub timestamp_ms: u64,
}
#[derive(Clone, Debug)]
pub struct NetworkEntry {
    pub request_id: String,
    pub method: String,
    /// Diagnostic URL with path and query names. Never used for dispatch.
    pub url: String,
    pub status: Option<u16>,
    pub mime: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub failed_error: Option<String>,
}
#[derive(Clone, Default)]
pub struct Diagnostics {
    pub console: VecDeque<ConsoleEntry>,
    pub network: VecDeque<NetworkEntry>,
}

pub(super) struct Filter(pub SecretRedactor);
impl Filter {
    // Conservative input/annotation checks are separate from diagnostic rendering.
    pub(super) fn allowed_input(&self, raw: &str) -> bool {
        if self.0.inspect(raw).is_err() || raw.chars().any(char::is_control) {
            return false;
        }
        let lower = raw.to_ascii_lowercase();
        ![
            "cookie",
            "authorization",
            "bearer",
            "token",
            "key",
            "secret",
            "password",
            "passwd",
            "credential",
            "sessionid",
            "csrf",
            "private",
            "access_id",
            "api_key",
            "signature",
            "passcode",
            "one-time-code",
            "credit-card",
            "cc-number",
            "cc-csc",
            "otp",
            "pwd",
            "basic ",
            "x-auth",
            "x-session",
            "session_id",
            "密码",
            "验证码",
            "密钥",
        ]
        .iter()
        .any(|label| lower.contains(label))
    }

    pub fn safe(&self, s: &str) -> bool {
        s.len() <= 1024
            && self.allowed_input(s)
            && !s.contains(['%', '?', '#', '@', '\\'])
            && !s.contains("://")
    }

    pub fn text(&self, s: &str) -> Option<String> {
        self.safe(s).then(|| s.to_owned())
    }

    pub fn destination(&self, s: &str) -> Result<Url> {
        if s.len() > 4096
            || !s.starts_with("http://") && !s.starts_with("https://")
            || s.split_once("://")
                .is_none_or(|(_, rest)| rest.starts_with(['/', '?', '#']))
            || s.contains(['\\', '@'])
            || s.chars().any(char::is_whitespace)
            || !self.allowed_input(s)
        {
            return Err(BrowserError::InvalidInput);
        }
        let decoded = percent_decode_str(s)
            .decode_utf8()
            .map_err(|_| BrowserError::InvalidInput)?;
        if decoded.contains(['%', '@', '\\']) || !self.allowed_input(&decoded) {
            return Err(BrowserError::Denied);
        }
        let u = Url::parse(s).map_err(|_| BrowserError::InvalidInput)?;
        if !u.has_host()
            || !u.username().is_empty()
            || u.password().is_some()
            || u.port() == Some(0)
            || !self.allowed_input(u.as_str())
        {
            return Err(BrowserError::Denied);
        }
        Ok(u)
    }

    pub fn origin(&self, raw: &str) -> String {
        self.destination(raw)
            .ok()
            .map(|url| url.origin().ascii_serialization())
            .filter(|s| self.allowed_input(s))
            .unwrap_or_default()
    }
}

fn push<T>(ring: &mut VecDeque<T>, value: T) {
    if ring.len() >= CAPACITY {
        ring.pop_front();
    }
    ring.push_back(value);
}

// A CDP requestId spans a redirect chain. Only the most recent hop can
// receive updates. Dropping a ring entry drops its correlation state too.
struct Hop {
    cursor: u64,
    key: u64,
    started: f64,
    last: f64,
    terminal: bool,
    entry: NetworkEntry,
}

impl Hop {
    fn advance(&mut self, time: f64) {
        self.last = time;
        self.entry.elapsed_ms = Some(((time - self.started) * 1000.0).round() as u64);
    }

    fn response(&mut self, filter: &Filter, response: &Value) {
        self.entry.status = response["status"]
            .as_u64()
            .filter(|s| (100..=599).contains(s))
            .map(|v| v as u16);
        self.entry.mime = response["mimeType"].as_str().and_then(|s| filter.text(s));
    }
}

// Only primitive arguments. Never read remote properties or expand previews.
fn console_text(filter: &Filter, args: &Value) -> Option<String> {
    let args = args
        .as_array()
        .filter(|items| (1..=16).contains(&items.len()))?;
    let mut joined = String::new();
    let mut compact = String::new();
    for arg in args {
        let value = &arg["value"];
        let part = match arg["type"].as_str()? {
            "string" => value.as_str()?.to_owned(),
            "boolean" => value.as_bool()?.to_string(),
            "number" if value.is_number() => value.to_string(),
            "number" => match arg["unserializableValue"].as_str()? {
                s @ ("NaN" | "Infinity" | "-Infinity" | "-0") => s.to_owned(),
                _ => return None,
            },
            "object" if arg["subtype"] == "null" && arg.get("value") == Some(&Value::Null) => {
                "null".into()
            }
            "undefined" => "undefined".into(),
            _ => return None,
        };
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(&part);
        if joined.len() > 65536 {
            return None;
        }
        compact.push_str(part.trim());
    }
    // Render the compact form when a credential crosses an argument boundary.
    let safe = filter.message(&compact);
    if safe != compact {
        if safe == "[REDACTED]" || safe == "Message omitted" {
            return None;
        }
        return Some(safe);
    }
    Some(joined)
}

#[derive(Default)]
pub(super) struct Rings {
    console: VecDeque<(u64, ConsoleEntry)>,
    cursor: u64,
    network: VecDeque<Hop>,
    hash: RandomState,
    sequence: u64,
}

impl Rings {
    pub fn collect(&mut self, filter: &Filter, method: &str, params: &Value) {
        self.cursor = self.cursor.saturating_add(1);
        match method {
            "Log.entryAdded" => {
                let entry = &params["entry"];
                self.log(
                    filter,
                    ConsoleSource::BrowserLog,
                    &entry["level"],
                    &entry["text"],
                    &entry["timestamp"],
                    entry["source"].as_str(),
                );
            }
            "Runtime.exceptionThrown" => {
                let details = &params["exceptionDetails"];
                let text = filter.exception(details);
                push(
                    &mut self.console,
                    (
                        self.cursor,
                        ConsoleEntry {
                            level: "error".into(),
                            text,
                            source: ConsoleSource::BrowserLog,
                            category: Some("exception".into()),
                            timestamp_ms: params["timestamp"].as_f64().unwrap_or_default() as u64,
                        },
                    ),
                );
            }
            "Runtime.consoleAPICalled" => {
                let message = console_text(filter, &params["args"]);
                self.log(
                    filter,
                    ConsoleSource::ConsoleApi,
                    &params["type"],
                    &Value::String(message.unwrap_or_else(|| "Message omitted".to_owned())),
                    &params["timestamp"],
                    None,
                );
            }
            "Network.requestWillBeSent"
            | "Network.responseReceived"
            | "Network.loadingFailed"
            | "Network.loadingFinished" => self.request(filter, method, params),
            _ => {}
        }
    }

    fn log(
        &mut self,
        f: &Filter,
        source: ConsoleSource,
        level: &Value,
        text: &Value,
        time: &Value,
        category: Option<&str>,
    ) {
        let (Some(level), Some(text), Some(ms)) = (
            level.as_str().and_then(|s| f.text(s)),
            text.as_str(),
            time.as_f64(),
        ) else {
            return;
        };
        let text = f.message(text);
        push(
            &mut self.console,
            (
                self.cursor,
                ConsoleEntry {
                    level,
                    text,
                    source,
                    category: category.and_then(|s| f.text(s)),
                    timestamp_ms: ms as u64,
                },
            ),
        );
    }

    fn request(&mut self, f: &Filter, method: &str, p: &Value) {
        let (Some(id), Some(time)) = (
            p["requestId"]
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 256),
            p["timestamp"].as_f64(),
        ) else {
            return;
        };
        // Chromium document IDs often resemble high-entropy tokens. Correlate
        // privately and expose only a ring-local ordinal.
        let key = self.hash.hash_one(id);
        if !time.is_finite() || time < 0.0 {
            return;
        }
        let previous = self.network.iter_mut().rev().find(|hop| hop.key == key);
        if method != "Network.requestWillBeSent" {
            let Some(hop) = previous else {
                return;
            };
            if hop.terminal || time < hop.last {
                return;
            }
            hop.advance(time);
            if method != "Network.loadingFinished" {
                hop.cursor = self.cursor;
            }
            match method {
                "Network.responseReceived" => hop.response(f, &p["response"]),
                "Network.loadingFailed" => {
                    hop.terminal = true;
                    hop.entry.failed_error = p["errorText"].as_str().map(|s| f.message(s));
                }
                "Network.loadingFinished" => hop.terminal = true,
                _ => {}
            }
            return;
        }

        if let Some(hop) = previous {
            // A duplicate start, late response or a stale redirect must never
            // mutate a newer request bearing the same ID.
            if hop.terminal
                || time <= hop.started
                || time < hop.last
                || !p["redirectResponse"].is_object()
            {
                return;
            }
            hop.cursor = self.cursor;
            hop.response(f, &p["redirectResponse"]);
            hop.advance(time);
            hop.terminal = true;
        }
        // Even if the next method fails validation the last hop stays sealed.
        // An evicted predecessor does not stop us recording the new request.
        self.sequence = self.sequence.saturating_add(1);
        let Some(alias) = f.text(&format!("r{}", self.sequence)) else {
            return;
        };
        let req = &p["request"];
        let Some(verb) = req["method"].as_str().and_then(|s| f.text(s)) else {
            return;
        };
        let url = f.diagnostic_url(req["url"].as_str().unwrap_or_default());
        push(
            &mut self.network,
            Hop {
                cursor: self.cursor,
                key,
                started: time,
                last: time,
                terminal: false,
                entry: NetworkEntry {
                    request_id: alias,
                    method: verb,
                    url,
                    status: None,
                    mime: None,
                    elapsed_ms: None,
                    failed_error: None,
                },
            },
        );
    }

    pub fn export(&self, f: &Filter) -> Diagnostics {
        self.export_since(f, 0).1
    }
    pub fn export_since(&self, f: &Filter, seq: u64) -> (u64, Diagnostics) {
        (
            self.cursor,
            Diagnostics {
                console: self
                    .console
                    .iter()
                    .filter_map(|(at, e)| (*at > seq).then_some(e))
                    .filter(|e| {
                        f.0.inspect(&e.text).is_ok()
                            && f.safe(&e.level)
                            && e.category.as_deref().is_none_or(|s| f.safe(s))
                    })
                    .cloned()
                    .collect(),
                network: self
                    .network
                    .iter()
                    .filter(|hop| hop.cursor > seq)
                    .map(|hop| &hop.entry)
                    .filter(|e| {
                        f.safe(&e.request_id)
                            && f.safe(&e.method)
                            && f.0.inspect(&e.url).is_ok()
                            && e.mime.as_deref().is_none_or(|s| f.safe(s))
                            && e.failed_error
                                .as_deref()
                                .is_none_or(|s| f.0.inspect(s).is_ok())
                    })
                    .cloned()
                    .collect(),
            },
        )
    }
}
