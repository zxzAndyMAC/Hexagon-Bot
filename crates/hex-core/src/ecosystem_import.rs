//! Pure zero-dependency external ecosystem config parsers (Claude Code JSON,
//! Codex TOML, Cursor MCP JSON) with fail-closed zero-leak secret stripping and diffing.

use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::hash::sha256;
use crate::lite_format::{ConfigVal, MAX_CONFIG_BYTES, ParseError, parse_json, parse_toml};
use crate::markdown_export::strip_host_home_prefixes;
use crate::memory::SecretRedactor;

pub const MAX_ECOSYSTEM_CONFIG_BYTES: usize = MAX_CONFIG_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EcosystemSourceKind {
    ClaudeCode,
    Codex,
    Cursor,
    WorkspaceLocal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EcosystemItemKind {
    McpServer,
    Skill,
    RuleFile,
    SlashCommand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EcosystemDiffStatus {
    New,
    Conflict,
    AlreadyExists,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecretPlaceholder {
    pub key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SanitizedMcpServer {
    pub name: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env_placeholders: Vec<SecretPlaceholder>,
    pub header_placeholders: Vec<SecretPlaceholder>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EcosystemCandidate {
    pub item_id: String,
    pub source: EcosystemSourceKind,
    pub kind: EcosystemItemKind,
    pub name: String,
    pub fingerprint: String,
    pub redacted_secret_keys: Vec<String>,
    pub summary: String,
    pub mcp_server: Option<SanitizedMcpServer>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExistingEcosystemItem {
    pub kind: EcosystemItemKind,
    pub name: String,
    pub fingerprint: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EcosystemDiffItem {
    pub candidate: EcosystemCandidate,
    pub diff_status: EcosystemDiffStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EcosystemImportError {
    InputTooLarge { bytes: usize, max_bytes: usize },
    InvalidJson { offset: usize },
    InvalidToml { line: usize },
    NestingTooDeep,
}

impl fmt::Display for EcosystemImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for EcosystemImportError {}

fn map_parse_err(e: ParseError) -> EcosystemImportError {
    match e {
        ParseError::TooLarge(bytes) => EcosystemImportError::InputTooLarge {
            bytes,
            max_bytes: MAX_ECOSYSTEM_CONFIG_BYTES,
        },
        ParseError::NestingTooDeep => EcosystemImportError::NestingTooDeep,
        ParseError::JsonSyntax(offset) => EcosystemImportError::InvalidJson { offset },
        ParseError::TomlSyntax(line) => EcosystemImportError::InvalidToml { line },
    }
}

fn is_secret_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    const KEYWORDS: &[&str] = &[
        "token",
        "api_key",
        "apikey",
        "api-key",
        "secret",
        "password",
        "passwd",
        "authorization",
        "bearer",
        "cookie",
        "credential",
        "private_key",
        "access_key",
        "client_secret",
        "auth",
        "key",
    ];
    KEYWORDS.iter().any(|kw| lower.contains(kw))
}

fn sanitize_str(raw: &str, redactor: &SecretRedactor) -> String {
    let mut s = strip_host_home_prefixes(raw);
    if let Some(sp) = s.find("://") {
        let a = sp + 3;
        let end = s[a..].find(['/', '?', '#']).map_or(s.len(), |i| a + i);
        if let Some(at) = s[a..end].rfind('@') {
            s.replace_range(a..a + at, "[REDACTED]");
        }
    }
    if let Some(q) = s.find('?') {
        let (head, tail) = s.split_at(q + 1);
        let qs: Vec<String> = tail
            .split('&')
            .map(|kv| match kv.split_once('=') {
                Some((k, _)) if is_secret_key(k) => format!("{k}=[REDACTED]"),
                _ => kv.to_owned(),
            })
            .collect();
        s = format!("{head}{}", qs.join("&"));
    }
    if redactor.inspect(&s).is_ok() {
        s
    } else {
        let cleaned = redactor.redact_for_diagnostic(&s);
        if redactor.inspect(&cleaned).is_ok() {
            cleaned
        } else {
            "[REDACTED]".to_owned()
        }
    }
}

fn scrub_args(
    raw_args: &[String],
    keys: &mut BTreeSet<String>,
    redactor: &SecretRedactor,
) -> Vec<String> {
    let (mut out, mut next_secret, mut next_header) =
        (Vec::with_capacity(raw_args.len()), false, false);
    for arg in raw_args {
        if next_header {
            next_header = false;
            let hdr = arg
                .split_once(':')
                .map(|(x, _)| x.trim())
                .filter(|x| !x.is_empty());
            keys.insert(hdr.unwrap_or("header").to_owned());
            out.push(hdr.map_or_else(|| "[REDACTED]".into(), |h| format!("{h}: [REDACTED]")));
        } else if next_secret {
            next_secret = false;
            out.push("[REDACTED]".into());
        } else if matches!(arg.as_str(), "-H" | "--header") {
            next_header = true;
            out.push(arg.clone());
        } else if let Some((flag, _)) = arg.split_once('=')
            && flag.starts_with('-')
            && is_secret_key(flag)
        {
            keys.insert(flag.trim_start_matches('-').to_owned());
            out.push(format!("{flag}=[REDACTED]"));
        } else if arg.starts_with('-') && is_secret_key(arg) {
            keys.insert(arg.trim_start_matches('-').to_owned());
            next_secret = true;
            out.push(arg.clone());
        } else {
            let clean = sanitize_str(arg, redactor);
            if clean != strip_host_home_prefixes(arg) {
                keys.insert("inline_arg_secret".into());
            }
            out.push(clean);
        }
    }
    out
}

fn extract_mcp_servers(
    source: EcosystemSourceKind,
    servers: &BTreeMap<String, ConfigVal>,
    redactor: &SecretRedactor,
) -> Vec<EcosystemCandidate> {
    let mut out = Vec::new();
    for (raw_name, val) in servers {
        let ConfigVal::Obj(obj) = val else { continue };
        let name = sanitize_str(raw_name, redactor);
        let (mut sk, mut ek, mut hk) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let (mut raw_args, mut cmd, mut url) = (Vec::new(), None, None);
        for (k, v) in obj {
            match (k.as_str(), v) {
                ("command", ConfigVal::Str(s)) => cmd = Some(sanitize_str(s, redactor)),
                ("url", ConfigVal::Str(s)) => {
                    let clean = sanitize_str(s, redactor);
                    if clean != strip_host_home_prefixes(s) {
                        sk.insert("url_credential".into());
                    }
                    url = Some(clean);
                }
                ("args", ConfigVal::Arr(xs)) => {
                    raw_args.extend(xs.iter().filter_map(|x| match x {
                        ConfigVal::Str(s) => Some(s.clone()),
                        _ => None,
                    }));
                }
                ("env", ConfigVal::Obj(m)) => {
                    for k2 in m.keys() {
                        ek.insert(k2.clone());
                        sk.insert(k2.clone());
                    }
                }
                ("headers" | "http_headers" | "env_http_headers", ConfigVal::Obj(m)) => {
                    for k2 in m.keys() {
                        hk.insert(k2.clone());
                        sk.insert(k2.clone());
                    }
                }
                (other, _) if is_secret_key(other) => {
                    sk.insert(other.to_owned());
                }
                _ => {}
            }
        }
        let args = scrub_args(&raw_args, &mut sk, redactor);
        let redacted_secret_keys: Vec<_> = sk.into_iter().collect();
        let sum = match (&cmd, &url) {
            (Some(c), _) => format!("stdio: {c} ({} args)", args.len()),
            (None, Some(u)) => format!("http: {u}"),
            (None, None) => "mcp server".into(),
        };
        let fp_src = format!("mcp|{name}|{cmd:?}|{args:?}|{url:?}|{redacted_secret_keys:?}");
        out.push(EcosystemCandidate {
            item_id: sha256(format!("{source:?}|mcp|{name}").as_bytes()).to_hex()[..16].to_owned(),
            source,
            kind: EcosystemItemKind::McpServer,
            name: name.clone(),
            fingerprint: sha256(fp_src.as_bytes()).to_hex(),
            redacted_secret_keys,
            summary: sanitize_str(&sum, redactor),
            mcp_server: Some(SanitizedMcpServer {
                name,
                command: cmd,
                args,
                url,
                env_placeholders: ek
                    .into_iter()
                    .map(|key| SecretPlaceholder { key })
                    .collect(),
                header_placeholders: hk
                    .into_iter()
                    .map(|key| SecretPlaceholder { key })
                    .collect(),
            }),
        });
    }
    out
}

pub fn parse_claude_mcp_json(
    source: EcosystemSourceKind,
    raw_json: &str,
    redactor: &SecretRedactor,
) -> Result<Vec<EcosystemCandidate>, EcosystemImportError> {
    let ConfigVal::Obj(root) = parse_json(raw_json).map_err(map_parse_err)? else {
        return Err(EcosystemImportError::InvalidJson { offset: 0 });
    };
    let (mut out, mut seen) = (Vec::new(), BTreeSet::new());
    for key in ["mcpServers", "mcp_servers"] {
        if let Some(ConfigVal::Obj(servers)) = root.get(key) {
            for item in extract_mcp_servers(source, servers, redactor) {
                if seen.insert(item.item_id.clone()) {
                    out.push(item);
                }
            }
        }
    }
    Ok(out)
}

pub fn parse_cursor_mcp_json(
    source: EcosystemSourceKind,
    raw_json: &str,
    redactor: &SecretRedactor,
) -> Result<Vec<EcosystemCandidate>, EcosystemImportError> {
    parse_claude_mcp_json(source, raw_json, redactor)
}

pub fn parse_codex_config_toml(
    raw_toml: &str,
    redactor: &SecretRedactor,
) -> Result<Vec<EcosystemCandidate>, EcosystemImportError> {
    let root = parse_toml(raw_toml).map_err(map_parse_err)?;
    let Some(ConfigVal::Obj(servers)) = root.get("mcp_servers") else {
        return Ok(Vec::new());
    };
    Ok(extract_mcp_servers(
        EcosystemSourceKind::Codex,
        servers,
        redactor,
    ))
}

#[must_use]
pub fn normalize_ecosystem_item(
    source: EcosystemSourceKind,
    kind: EcosystemItemKind,
    name: &str,
    summary: &str,
    content: &str,
    redactor: &SecretRedactor,
) -> EcosystemCandidate {
    let cn = sanitize_str(name, redactor);
    let cs = sanitize_str(summary, redactor);
    let cc = sanitize_str(content, redactor);
    let mut redacted = Vec::new();
    if redactor.inspect(content).is_err() || redactor.inspect(summary).is_err() {
        redacted.push("inline_secret".into());
    }
    EcosystemCandidate {
        item_id: sha256(format!("{source:?}|{kind:?}|{cn}").as_bytes()).to_hex()[..16].to_owned(),
        source,
        kind,
        name: cn,
        fingerprint: sha256(cc.as_bytes()).to_hex(),
        redacted_secret_keys: redacted,
        summary: cs,
        mcp_server: None,
    }
}

#[must_use]
pub fn compute_ecosystem_diff(
    candidates: Vec<EcosystemCandidate>,
    existing: &[ExistingEcosystemItem],
) -> Vec<EcosystemDiffItem> {
    candidates
        .into_iter()
        .map(|candidate| {
            let found = existing
                .iter()
                .find(|e| e.kind == candidate.kind && e.name.eq_ignore_ascii_case(&candidate.name));
            let diff_status = match found {
                None => EcosystemDiffStatus::New,
                Some(e) if e.fingerprint == candidate.fingerprint => {
                    EcosystemDiffStatus::AlreadyExists
                }
                Some(_) => EcosystemDiffStatus::Conflict,
            };
            EcosystemDiffItem {
                candidate,
                diff_status,
            }
        })
        .collect()
}
