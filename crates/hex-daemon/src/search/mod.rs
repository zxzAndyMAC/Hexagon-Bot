//! Workspace Quick Open lazy Arena index, streaming `rg --json` / pure-Rust fallback
//! code search, and workspace eviction orchestration (`V38-DAEMON-SEARCH-DIAG`).

pub mod arena_index;
pub mod code_search;
pub(crate) mod fs_walk;
pub(crate) mod regex_nfa;

use crate::{Error, Result};
use hex_core::{PrivacyShield, SecretRedactor};
use hex_protocol::{
    MAX_CODE_SEARCH_LINE_CHARS, TextHighlightRange, WorkspaceCodeMatch, WorkspaceDiagnosticEntry,
    WorkspaceDiagnosticsSnapshot, WorkspaceScopeId,
};
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub use arena_index::{
    ARENA_IDLE_TTL, MAX_ARENA_BYTES, MAX_ARENA_ENTRIES, WorkspaceArena, WorkspaceArenaCache,
};
pub use code_search::{
    CODE_SEARCH_TIMEOUT, CodeSearchEngine, CodeSearchRequest, CodeSearchResponse, FlightHandle,
    SearchFlightKey, SearchRegistry,
};
pub use fs_walk::check_path_allowed;

#[derive(Clone, Copy)]
pub(crate) struct DiagHooks {
    pub evict: fn(&WorkspaceScopeId),
    pub publish: fn(
        &WorkspaceScopeId,
        Vec<WorkspaceDiagnosticEntry>,
        &PrivacyShield,
        &SecretRedactor,
    ) -> WorkspaceDiagnosticsSnapshot,
    pub cached_count: fn() -> usize,
    pub track_pgid: fn(&WorkspaceScopeId, i32) -> bool,
}

static DIAG_HOOKS: OnceLock<DiagHooks> = OnceLock::new();

pub(crate) fn register_diag_hooks(hooks: DiagHooks) {
    let _ = DIAG_HOOKS.set(hooks);
}

pub fn publish_workspace_diagnostics(
    scope_id: &WorkspaceScopeId,
    entries: Vec<WorkspaceDiagnosticEntry>,
    shield: &PrivacyShield,
    redactor: &SecretRedactor,
) -> Option<WorkspaceDiagnosticsSnapshot> {
    DIAG_HOOKS
        .get()
        .map(|h| (h.publish)(scope_id, entries, shield, redactor))
}

#[must_use]
pub fn diag_cached_scope_count() -> usize {
    DIAG_HOOKS.get().map_or(0, |h| (h.cached_count)())
}

pub fn track_diag_pgid(scope_id: &WorkspaceScopeId, pgid: i32) -> bool {
    DIAG_HOOKS
        .get()
        .is_some_and(|h| (h.track_pgid)(scope_id, pgid))
}

/// Immediately drops cached Arena state and cancels + `killpg`-reaps any in-flight code search
/// or diagnostic child processes bound to `scope_id` (`INV-P1-SEARCH-03`).
pub fn evict_workspace(scope_id: &WorkspaceScopeId) {
    WorkspaceArenaCache::global().evict_workspace(scope_id);
    SearchRegistry::global().cancel_workspace(scope_id);
    if let Some(h) = DIAG_HOOKS.get() {
        (h.evict)(scope_id);
    }
}

/// Validates `include_glob` / `exclude_glob`, rejecting leading flags, negation `!`, traversal,
/// and absolute/home paths uniformly across both `rg` and pure-Rust fallback.
pub fn validate_glob_arg(raw: &str, _is_include: bool) -> Result<String> {
    let t = raw.trim();
    let bad = t.is_empty()
        || t.chars().count() > code_search::MAX_SEARCH_GLOB_CHARS
        || t.starts_with(['-', '/', '~', '!'])
        || t.contains(['\0', '\n', '\r', '\\'])
        || t.chars().any(char::is_control)
        || t.split('/').any(|s| s == "..");
    if bad {
        Err(Error::Invalid)
    } else {
        Ok(t.to_owned())
    }
}

/// Resolves a trusted host `rg` binary strictly outside `workspace_root` (if provided).
pub fn find_trusted_rg(workspace_root: Option<&Path>) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    if let Ok(home) = std::env::var("HOME")
        && home.starts_with('/')
    {
        dirs.push(Path::new(&home).join(".cargo/bin"));
        dirs.push(Path::new(&home).join(".local/bin"));
    }
    dirs.into_iter()
        .find_map(|d| fs_walk::verify_trusted_rg_binary(&d.join("rg"), workspace_root))
}

pub(crate) fn parse_rg_match_line(
    line: &[u8],
    root_fd: &File,
    shield: &PrivacyShield,
    redactor: &SecretRedactor,
) -> Option<WorkspaceCodeMatch> {
    let val = serde_json::from_slice::<serde_json::Value>(line).ok()?;
    if val.get("type").and_then(serde_json::Value::as_str) != Some("match") {
        return None;
    }
    let data = val.get("data")?;
    let rel = data["path"]["text"].as_str()?.trim_start_matches("./");
    if !check_path_allowed(shield, rel, false) || !fs_walk::verify_regular_nofollow(root_fd, rel) {
        return None;
    }
    let line_no = u32::try_from(data["line_number"].as_u64()?).ok()?;
    let raw_text = data["lines"]["text"].as_str()?;
    let spans: Vec<(usize, usize)> = data["submatches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|sm| {
            let (s, e) = (sm["start"].as_u64()? as usize, sm["end"].as_u64()? as usize);
            (e > s).then_some((s, e))
        })
        .collect();
    Some(build_sanitized_match(
        rel, line_no, raw_text, &spans, redactor,
    ))
}

pub(crate) fn build_sanitized_match(
    rel_path: &str,
    line_number: u32,
    raw_line: &str,
    raw_spans: &[(usize, usize)],
    redactor: &SecretRedactor,
) -> WorkspaceCodeMatch {
    let trimmed = raw_line.trim_end_matches(['\r', '\n']);
    let (line_text, highlight_ranges) = if redactor.inspect(trimmed).is_ok() {
        let trunc = truncate_chars(trimmed, MAX_CODE_SEARCH_LINE_CHARS);
        (trunc.to_owned(), byte_spans_to_utf16(trunc, raw_spans))
    } else {
        let redacted = redactor.redact_for_diagnostic(trimmed);
        let safe = if redactor.inspect(&redacted).is_ok() {
            redacted
        } else {
            "[REDACTED]".to_owned()
        };
        (
            truncate_chars(&safe, MAX_CODE_SEARCH_LINE_CHARS).to_owned(),
            Vec::new(),
        )
    };
    WorkspaceCodeMatch {
        rel_path: rel_path.to_owned(),
        line_number,
        column_utf16: highlight_ranges.first().map_or(0, |r| r.start_utf16),
        line_text,
        highlight_ranges,
    }
}

pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> &str {
    s.char_indices()
        .nth(max_chars)
        .map_or(s, |(idx, _)| &s[..idx])
}

fn byte_spans_to_utf16(text: &str, spans: &[(usize, usize)]) -> Vec<TextHighlightRange> {
    let mut out = Vec::new();
    for &(s, e) in spans {
        let ce = e.min(text.len());
        if s < ce && text.is_char_boundary(s) && text.is_char_boundary(ce) {
            let su = text[..s].encode_utf16().count() as u32;
            let eu = su.saturating_add(text[s..ce].encode_utf16().count() as u32);
            if eu > su {
                out.push(TextHighlightRange {
                    start_utf16: su,
                    end_utf16: eu,
                });
            }
        }
    }
    out
}
