//! Primitive 3: `Bot`, `Soul`, `WorkspaceScope`, `MemoryEntry`, `SecretRedactor`, and `MemoryLedger`.
//!
//! Enforces Z0-SPEC, Z0-INV INV-05, Z0-QA P02/P03/P08, and Z0-AGENT M02–M05:
//! - Deterministic SHA-256 `WorkspaceScopeId` derivation (`GitRepo` common-dir shared across worktrees).
//! - Strict total priority order:
//!   `CurrentInstruction > BotSoul > WorkspaceMemory > GroupConvention > BotExperience > UserPreference`
//!   with deterministic intra-layer tiebreaking (`pinned > verified > recency > id`).
//! - Hardened fail-closed `SecretRedactor` rejecting API keys (`sk-`, `sk-ant-`, `sk-proj-`, `AIza`,
//!   `ghp_`, `gho_`, `github_pat_`, `ghs_`, `ghu_`, `ghr_`, `xoxb-`, `xoxp-`, `xoxa-`, `xoxr-`,
//!   `xoxs-`, `xoxe-`, `xoxc-`, `glpat-`, `AKIA`, `ASIA`), raw JWTs, Bearer/Basic auth credentials,
//!   case-insensitive PEM private keys, JSON/YAML/env/header credential assignments (including
//!   escaped quotes, CamelCase keys, and multiline scalars), URL userinfo, query & fragment
//!   credentials, Base64/high-entropy credentials (including URL path/query/fragment segments),
//!   and zeroized synthetic canaries.
//! - `Unbound` sessions reject workspace reads/writes (never falling back to global memory).
//! - Duplicate active ID rejection, same-scope `supersedes` enforcement, instant tombstone
//!   invisibility with non-extendable closed-interval 5000 ms undo window, anti-resurrection, and CAS.

use core::cmp::Ordering;
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};

use crate::hash::Sha256;
use crate::id::{
    BasisPoints, BotId, FallbackChainId, GroupId, MemoryId, Revision, SoulRev, WorkspaceScopeId,
};
use crate::time::{LogicalTime, TimestampMs};

/// Closed-interval undo window for tombstoned memory entries (`elapsed <= 5_000` succeeds).
pub const MEMORY_UNDO_WINDOW_MS: u64 = 5_000;

/// Editable persona and behavioral guidelines for a [`Bot`].
///
/// Rationale: hot-editing bumps `soul_rev` for the *next* Turn without mutating any
/// in-flight Turn snapshot, and a `Soul` can NEVER grant tool or workspace permissions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Soul {
    pub markdown: String,
    pub soul_rev: SoulRev,
    pub updated_at: TimestampMs,
}

impl Soul {
    #[must_use]
    pub fn new(markdown: impl Into<String>, now: TimestampMs) -> Self {
        Self {
            markdown: markdown.into(),
            soul_rev: SoulRev::initial(),
            updated_at: now,
        }
    }

    /// Optimistic-concurrency hot edit; fails on revision mismatch.
    pub fn hot_edit(
        &mut self,
        expected_rev: SoulRev,
        new_markdown: impl Into<String>,
        now: TimestampMs,
    ) -> Result<SoulRev, MemoryError> {
        if self.soul_rev != expected_rev {
            return Err(MemoryError::SoulRevisionConflict {
                expected: expected_rev,
                actual: self.soul_rev,
            });
        }
        let next_rev = self.soul_rev.next().ok_or(MemoryError::RevisionOverflow)?;
        self.markdown = new_markdown.into();
        self.soul_rev = next_rev;
        self.updated_at = now;
        Ok(next_rev)
    }

    /// Soul text is advisory style/role guidance and never grants execution authority.
    #[must_use]
    pub const fn grants_permissions(&self) -> bool {
        false
    }
}

/// Primitive 3: `Bot` entity with stable identity, editable [`Soul`], and bound [`FallbackChainId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bot {
    pub id: BotId,
    pub display_name: String,
    pub color_tag: String,
    pub soul: Soul,
    pub fallback_chain_id: FallbackChainId,
    pub allowed_tools: Vec<String>,
}

/// Pure derived workspace identity (zero explicit setup wizard or registration entity).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WorkspaceScope {
    Unbound,
    GitRepo {
        scope_id: WorkspaceScopeId,
        display_name: String,
    },
    Directory {
        scope_id: WorkspaceScopeId,
        display_name: String,
    },
}

impl WorkspaceScope {
    /// Derives a shared `GitRepo` scope from the canonical `git rev-parse --git-common-dir`
    /// path so a main repository and all of its Git worktrees share one [`WorkspaceScopeId`].
    #[must_use]
    pub fn from_git_common_dir(
        canonical_common_dir: &str,
        display_name: impl Into<String>,
    ) -> Self {
        let normalized = normalize_canonical_path(canonical_common_dir);
        let mut hasher = Sha256::new();
        hasher.update(b"hex-workspace-git-common-dir\0");
        hasher.update(normalized.as_bytes());
        Self::GitRepo {
            scope_id: WorkspaceScopeId::from_digest(hasher.finalize()),
            display_name: display_name.into(),
        }
    }

    /// Derives a `Directory` scope from a canonical non-Git working directory path.
    ///
    /// Uses a distinct domain separator from `GitRepo` and hashes the full canonical path
    /// so two different roots with identical folder names never collide (`P08`).
    #[must_use]
    pub fn from_directory(canonical_dir: &str, display_name: impl Into<String>) -> Self {
        let normalized = normalize_canonical_path(canonical_dir);
        let mut hasher = Sha256::new();
        hasher.update(b"hex-workspace-directory\0");
        hasher.update(normalized.as_bytes());
        Self::Directory {
            scope_id: WorkspaceScopeId::from_digest(hasher.finalize()),
            display_name: display_name.into(),
        }
    }

    #[must_use]
    pub const fn scope_id(&self) -> Option<WorkspaceScopeId> {
        match self {
            Self::Unbound => None,
            Self::GitRepo { scope_id, .. } | Self::Directory { scope_id, .. } => Some(*scope_id),
        }
    }

    #[must_use]
    pub const fn is_unbound(&self) -> bool {
        matches!(self, Self::Unbound)
    }
}

fn normalize_canonical_path(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && path.starts_with('/') {
        "/"
    } else {
        trimmed
    }
}

/// Typed scope of a [`MemoryEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemoryScope {
    Workspace(WorkspaceScopeId),
    GroupConvention(GroupId),
    BotExperience(BotId),
    UserPreference,
}

/// Complete strict total priority order across instruction, soul, and memory layers.
///
/// Higher rank overrides lower rank (`CurrentInstruction > BotSoul > WorkspaceMemory
/// > GroupConvention > BotExperience > UserPreference`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContextPriorityLayer {
    CurrentInstruction,
    BotSoul,
    WorkspaceMemory,
    GroupConvention,
    BotExperience,
    UserPreference,
}

impl ContextPriorityLayer {
    #[must_use]
    pub const fn rank(self) -> u8 {
        match self {
            Self::CurrentInstruction => 6,
            Self::BotSoul => 5,
            Self::WorkspaceMemory => 4,
            Self::GroupConvention => 3,
            Self::BotExperience => 2,
            Self::UserPreference => 1,
        }
    }

    #[must_use]
    pub const fn from_memory_scope(scope: MemoryScope) -> Self {
        match scope {
            MemoryScope::Workspace(_) => Self::WorkspaceMemory,
            MemoryScope::GroupConvention(_) => Self::GroupConvention,
            MemoryScope::BotExperience(_) => Self::BotExperience,
            MemoryScope::UserPreference => Self::UserPreference,
        }
    }
}

impl Ord for ContextPriorityLayer {
    fn cmp(&self, other: &Self) -> Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl PartialOrd for ContextPriorityLayer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Category of distilled or user-authored memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemoryKind {
    Pitfall,
    Convention,
    Recipe,
    Preference,
}

/// Creation path of a [`MemoryEntry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MemorySource {
    Manual,
    AutoDistilled,
}

/// Trust level of the provenance backing a candidate memory (`M02`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProvenanceTrust {
    UserExplicit,
    VerifiedFixLoop,
    UntrustedWeb,
    UntrustedToolOutput,
    UnsupportedClaim,
}

/// Traceable provenance anchor for a [`MemoryEntry`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProvenance {
    pub trust: ProvenanceTrust,
    pub evidence_refs: Vec<String>,
    pub verified: bool,
}

/// Persisted memory item governed by [`MemoryLedger`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: MemoryId,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub source: MemorySource,
    pub content: String,
    pub provenance: MemoryProvenance,
    pub confidence_bps: BasisPoints,
    pub pinned: bool,
    pub revision: Revision,
    pub supersedes: Option<MemoryId>,
    pub created_at: TimestampMs,
    pub tombstoned_at: Option<LogicalTime>,
}

/// Reason a string or byte buffer was rejected by [`SecretRedactor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretFinding {
    CanaryMarker,
    KnownKeyPrefix(&'static str),
    JwtToken,
    BearerToken,
    PemPrivateKey,
    CredentialAssignment(&'static str),
    UrlCredential,
    HighEntropyToken,
}

/// Deterministic, fail-closed secret and synthetic-canary scanner.
///
/// Cost model (fail-closed):
/// - False negative (letting a real API key or synthetic canary into memory/diagnostics):
///   permanent credential exposure across sessions/exports (`P03`, `M02`).
/// - False positive (blocking a random-looking token from auto-memory):
///   user can rephrase without the token.
///
/// Therefore any detected pattern, URL credential, JWT, PEM key, or high-entropy token
/// rejects persistence completely (0 bytes stored).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretRedactor {
    canaries: Vec<Vec<u8>>,
}

impl fmt::Debug for SecretRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRedactor")
            .field("canary_count", &self.canaries.len())
            .finish()
    }
}

impl Drop for SecretRedactor {
    fn drop(&mut self) {
        for canary in &mut self.canaries {
            zeroize_bytes(canary.as_mut_slice());
        }
        self.canaries.clear();
    }
}

fn zeroize_bytes(buf: &mut [u8]) {
    buf.fill(0);
    let _ = core::hint::black_box(buf);
}

fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

impl SecretRedactor {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            canaries: Vec::new(),
        }
    }

    pub fn register_canary(&mut self, marker: impl Into<String>) {
        let mut marker = marker.into().into_bytes();
        if marker.is_empty() || self.canaries.iter().any(|existing| existing == &marker) {
            zeroize_bytes(marker.as_mut_slice());
            return;
        }
        self.canaries.push(marker);
    }

    /// Returns `Err(SecretFinding::CanaryMarker)` if any registered synthetic canary occurs in `text`.
    pub fn inspect_canaries(&self, text: &str) -> Result<(), SecretFinding> {
        let text_bytes = text.as_bytes();
        for canary in &self.canaries {
            if bytes_contains(text_bytes, canary) {
                return Err(SecretFinding::CanaryMarker);
            }
        }
        Ok(())
    }

    /// Whether the final word could be a split credential introducer or canary.
    #[must_use]
    pub fn pending_secret_prefix(&self, word: &str) -> bool {
        !word.is_empty()
            && (word.len() > 1 && KEY_PREFIXES.iter().any(|p| p.starts_with(word))
                || self.canaries.iter().any(|c| c.starts_with(word.as_bytes())))
    }

    /// Inspects UTF-8 text and returns `Err(SecretFinding)` if any secret pattern or canary is detected.
    pub fn inspect(&self, text: &str) -> Result<(), SecretFinding> {
        self.inspect_framed(text, &[])
    }

    /// Sorted byte offsets of original frames also delimit credential introducers.
    /// Entropy and file names still use complete words across those boundaries.
    pub fn inspect_framed(&self, text: &str, starts: &[usize]) -> Result<(), SecretFinding> {
        self.inspect_canaries(text)?;

        if contains_pem_private_key(text) {
            return Err(SecretFinding::PemPrivateKey);
        }

        if let Some(prefix) = detect_known_key_prefix(text, starts) {
            return Err(SecretFinding::KnownKeyPrefix(prefix));
        }

        if contains_jwt_token(text, starts) {
            return Err(SecretFinding::JwtToken);
        }

        if contains_bearer_token(text, starts) {
            return Err(SecretFinding::BearerToken);
        }

        if contains_url_credential(text) {
            return Err(SecretFinding::UrlCredential);
        }

        if let Some(field) = detect_credential_assignment(text, starts) {
            return Err(SecretFinding::CredentialAssignment(field));
        }

        if contains_high_entropy_token(text) {
            return Err(SecretFinding::HighEntropyToken);
        }

        Ok(())
    }

    /// Targeted scanner for workspace source writes (`apply_patch` create/modify).
    ///
    /// Hard-rejects registered canaries, PEM private keys, known provider key prefixes,
    /// JWTs, Bearer/Basic auth headers, `scheme://user:pass@host` URL credentials, and
    /// mixed-case + digit high-entropy secrets (excluding pure hex digests), while omitting
    /// the broad `detect_credential_assignment` short-literal heuristic that false-positives
    /// on benign application code such as `fetch('/api/fail?token=secret123')` or
    /// `new URLSearchParams({ token: 'secret123' })`.
    pub fn inspect_workspace_source(&self, text: &str) -> Result<(), SecretFinding> {
        self.inspect_canaries(text)?;

        if contains_pem_private_key(text) {
            return Err(SecretFinding::PemPrivateKey);
        }

        if let Some(prefix) = detect_known_key_prefix(text, &[]) {
            return Err(SecretFinding::KnownKeyPrefix(prefix));
        }

        if contains_jwt_token(text, &[]) {
            return Err(SecretFinding::JwtToken);
        }

        if contains_bearer_token(text, &[]) {
            return Err(SecretFinding::BearerToken);
        }

        if contains_url_userinfo_credential(text) {
            return Err(SecretFinding::UrlCredential);
        }

        if contains_high_entropy_workspace_token(text) {
            return Err(SecretFinding::HighEntropyToken);
        }

        Ok(())
    }

    /// Inspects raw bytes (e.g. `HandoffCapsule::payload_bytes`) by checking raw byte
    /// occurrences of registered canaries AND lossy UTF-8 text inspection (P0-3).
    pub fn inspect_bytes(&self, bytes: &[u8]) -> Result<(), SecretFinding> {
        for canary in &self.canaries {
            if bytes_contains(bytes, canary) {
                return Err(SecretFinding::CanaryMarker);
            }
        }
        let lossy = String::from_utf8_lossy(bytes);
        self.inspect(&lossy)
    }

    /// Sanitizes text for diagnostic/error surfaces so neither secrets nor canaries leak (`P03`).
    #[must_use]
    pub fn redact_for_diagnostic(&self, text: &str) -> String {
        let mut sanitized = text.to_owned();
        for canary in &self.canaries {
            if let Ok(canary_str) = core::str::from_utf8(canary)
                && sanitized.contains(canary_str)
            {
                sanitized = sanitized.replace(canary_str, "[REDACTED]");
            }
        }
        if self.inspect(&sanitized).is_ok() {
            return sanitized;
        }
        let mut lines_out = Vec::new();
        let mut redacted_any = false;
        for line in sanitized.split('\n') {
            let mut tokens_out = Vec::new();
            for token in line.split_whitespace() {
                if self.inspect(token).is_err() {
                    tokens_out.push("[REDACTED]");
                    redacted_any = true;
                } else {
                    tokens_out.push(token);
                }
            }
            lines_out.push(tokens_out.join(" "));
        }
        let joined = lines_out.join("\n");
        if !redacted_any || self.inspect(&joined).is_err() {
            "[REDACTED]".to_owned()
        } else {
            joined
        }
    }
}

fn contains_pem_private_key(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("-----begin ") && lower.contains("private key-----")
}

const KEY_PREFIXES: &[&str] = &[
    "sk-ant-",
    "sk-proj-",
    "sk-",
    "AIza",
    "github_pat_",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxr-",
    "xoxs-",
    "xoxe-",
    "xoxc-",
    "glpat-",
    "AKIA",
    "ASIA",
];

fn credential_boundary(text: &str, pos: usize, starts: &[usize]) -> bool {
    pos == 0
        || !text.as_bytes()[pos - 1].is_ascii_alphanumeric()
        || starts.binary_search(&pos).is_ok()
}

fn detect_known_key_prefix(text: &str, starts: &[usize]) -> Option<&'static str> {
    for &prefix in KEY_PREFIXES {
        let mut start = 0usize;
        while let Some(rel) = text[start..].find(prefix) {
            let pos = start + rel;
            let boundary_ok = credential_boundary(text, pos, starts);
            let tail = &text[pos + prefix.len()..];
            let token_chars = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
                .count();
            if boundary_ok && token_chars >= 4 {
                return Some(prefix);
            }
            start = pos + prefix.len();
        }
    }
    None
}

fn contains_jwt_token(text: &str, starts: &[usize]) -> bool {
    let mut start = 0usize;
    while let Some(rel) = text[start..].find("eyJ") {
        let pos = start + rel;
        let boundary_ok = credential_boundary(text, pos, starts);
        if boundary_ok {
            let candidate: String = text[pos..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                .collect();
            let mut parts = candidate.split('.');
            if let (Some(h), Some(p), Some(s), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
                && h.len() >= 8
                && p.len() >= 8
                && s.len() >= 4
            {
                return true;
            }
        }
        start = pos + 3;
    }
    false
}

fn contains_bearer_token(text: &str, starts: &[usize]) -> bool {
    let lower = text.to_ascii_lowercase();

    // 1. Bearer\s+<token> (one or more ASCII whitespace characters: ' ', '\t', '\r', '\n')
    let mut start = 0usize;
    while let Some(rel) = lower[start..].find("bearer") {
        let pos = start + rel;
        let boundary_ok = credential_boundary(text, pos, starts);
        let after_kw = &text[pos + "bearer".len()..];
        let has_ws = after_kw
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_whitespace);
        if boundary_ok && has_ws {
            let after = after_kw.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let tok_len = after
                .bytes()
                .take_while(|b| {
                    !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b',' | b';' | b'\\')
                })
                .count();
            if tok_len >= 8 {
                return true;
            }
        }
        start = pos + "bearer".len();
    }

    // 2. Basic\s+<base64> (RFC 7617 userid:password or Authorization: Basic <valid-base64>)
    let mut basic_start = 0usize;
    while let Some(rel) = lower[basic_start..].find("basic") {
        let pos = basic_start + rel;
        let boundary_ok = credential_boundary(text, pos, starts);
        let after_kw = &text[pos + "basic".len()..];
        let has_ws = after_kw
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_whitespace);
        if boundary_ok && has_ws {
            let after = after_kw.trim_start_matches(|c: char| c.is_ascii_whitespace());
            let tok_end = after
                .bytes()
                .take_while(|b| {
                    !b.is_ascii_whitespace()
                        && !matches!(
                            b,
                            b'"' | b'\'' | b',' | b';' | b'\\' | b')' | b'}' | b']' | b'>'
                        )
                })
                .count();
            let candidate = after[..tok_end].trim_end_matches(['.', ',', ';', ')', ']', '}', '>']);
            if candidate.len() >= 4
                && let Some(decoded) = decode_base64_standard(candidate)
            {
                let has_rfc7617_pair = decoded.len() >= 3
                    && core::str::from_utf8(&decoded).is_ok_and(|s| {
                        !s.bytes().any(|b| b.is_ascii_control())
                            && s.split_once(':')
                                .is_some_and(|(u, p)| !u.is_empty() || !p.is_empty())
                    });
                let after_auth_header =
                    candidate.len() >= 8 && is_preceded_by_authorization_header(&lower, pos);
                if has_rfc7617_pair || after_auth_header {
                    return true;
                }
            }
        }
        basic_start = pos + "basic".len();
    }

    false
}

fn is_preceded_by_authorization_header(lower: &str, pos: usize) -> bool {
    let prefix = lower[..pos].trim_end_matches([' ', '\t', '\r', '\n', '"', '\'', '\\']);
    let Some(before_colon) = prefix.strip_suffix(':') else {
        return false;
    };
    let key_part = before_colon.trim_end_matches([' ', '\t', '"', '\'', '\\']);
    let Some(before_key) = key_part.strip_suffix("authorization") else {
        return false;
    };
    before_key
        .as_bytes()
        .last()
        .is_none_or(|b| !b.is_ascii_alphanumeric())
}

fn decode_base64_char(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

fn decode_base64_standard(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.len() < 4 || bytes.len() % 4 == 1 {
        return None;
    }
    let has_padding = bytes.contains(&b'=');
    if has_padding && !bytes.len().is_multiple_of(4) {
        return None;
    }
    let unpadded = if let Some(stripped) = bytes.strip_suffix(b"==") {
        stripped
    } else if let Some(stripped) = bytes.strip_suffix(b"=") {
        stripped
    } else {
        bytes
    };
    if unpadded.contains(&b'=') || unpadded.len() % 4 == 1 {
        return None;
    }

    let mut out = Vec::with_capacity((unpadded.len() * 3) / 4);
    let (chunks, remainder) = unpadded.as_chunks::<4>();
    for chunk in chunks {
        let a = decode_base64_char(chunk[0])?;
        let b = decode_base64_char(chunk[1])?;
        let c = decode_base64_char(chunk[2])?;
        let d = decode_base64_char(chunk[3])?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
    }
    match remainder {
        [] => {}
        [c0, c1] => {
            let a = decode_base64_char(*c0)?;
            let b = decode_base64_char(*c1)?;
            out.push((a << 2) | (b >> 4));
        }
        [c0, c1, c2] => {
            let a = decode_base64_char(*c0)?;
            let b = decode_base64_char(*c1)?;
            let c = decode_base64_char(*c2)?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        _ => return None,
    }
    Some(out)
}

fn is_url_stop_char(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\''
                | '`'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | '\u{FFFD}'
                | '\u{3000}'..='\u{303F}'
                | '\u{FF01}'..='\u{FF65}'
                | '\u{2018}'..='\u{201F}'
        )
}

fn for_each_url(text: &str, mut f: impl FnMut(&str) -> bool) -> bool {
    let mut search = 0usize;
    while let Some(rel) = text[search..].find("://") {
        let sep_pos = search + rel;
        let bytes = text.as_bytes();
        let mut scheme_start = sep_pos;
        while scheme_start > 0 {
            let b = bytes[scheme_start - 1];
            if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.') {
                scheme_start -= 1;
            } else {
                break;
            }
        }
        let after_sep = &text[sep_pos + 3..];
        let end_rel = after_sep.find(is_url_stop_char).unwrap_or(after_sep.len());
        let url_end = sep_pos + 3 + end_rel;
        let raw_url = text[scheme_start..url_end]
            .trim_end_matches(['.', ',', ';', ')', ']', '}', '>', '"', '\'', '\\']);
        if raw_url.contains("://") && f(raw_url) {
            return true;
        }
        search = url_end.max(sep_pos + 3);
    }
    false
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_ascii(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_percent_encoded_http_url(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    lower.starts_with("http%3a%2f%2f") || lower.starts_with("https%3a%2f%2f")
}

fn contains_sensitive_kv_pairs(part: &str, depth: u8) -> bool {
    const SENSITIVE_PARAM_KEYS: &[&str] = &[
        "token",
        "access_token",
        "access-token",
        "accesstoken",
        "api_key",
        "apikey",
        "api-key",
        "secret",
        "key",
        "password",
        "passwd",
        "pwd",
        "auth",
        "x-amz-signature",
        "x-amz-security-token",
        "x-amz-credential",
        "sig",
        "signature",
        "session",
        "session_id",
        "sessionid",
        "session-id",
        "jwt",
        "id_token",
        "id-token",
        "idtoken",
        "refresh_token",
        "refresh-token",
        "refreshtoken",
        "client_secret",
        "client-secret",
        "clientsecret",
        "private_key",
        "private-key",
        "privatekey",
        "access_key",
        "access-key",
        "accesskey",
        "bearer",
    ];
    let lower = part.to_ascii_lowercase();
    for section in lower.split(['?', '#']) {
        for pair in section.split(['&', ';']) {
            let tail = pair.rsplit('/').next().unwrap_or(pair);
            for cand in [pair, tail] {
                let Some((raw_key, raw_val)) = cand.split_once('=') else {
                    continue;
                };
                let key = raw_key.trim_start_matches(['!', '/']);
                let val = raw_val.trim_end_matches('\\');
                if val.len() >= 3 && SENSITIVE_PARAM_KEYS.contains(&key) {
                    return true;
                }
                if depth == 0 && is_percent_encoded_http_url(val) {
                    let decoded = percent_decode_ascii(val);
                    if url_has_credential(&decoded, 1) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn url_has_credential(raw: &str, depth: u8) -> bool {
    let Some(scheme_pos) = raw.find("://") else {
        return false;
    };
    let after_scheme = &raw[scheme_pos + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if let Some(at_pos) = authority.rfind('@') {
        let userinfo = &authority[..at_pos];
        if userinfo.contains(':') && userinfo.len() >= 3 {
            return true;
        }
    }
    // Inspect BOTH `?query` AND `#fragment` (never discard `#fragment`; catches OAuth implicit
    // flow `#access_token=...`, combined `?query#fragment`, `;`-delimited params, and `#/cb?token=...`).
    let (before_frag, fragment) = match after_scheme.split_once('#') {
        Some((head, frag)) => (head, Some(frag)),
        None => (after_scheme, None),
    };
    if let Some((_, query)) = before_frag.split_once('?')
        && contains_sensitive_kv_pairs(query, depth)
    {
        return true;
    }
    if let Some(frag) = fragment
        && contains_sensitive_kv_pairs(frag, depth)
    {
        return true;
    }
    false
}

fn contains_url_credential(text: &str) -> bool {
    for_each_url(text, |raw| url_has_credential(raw, 0))
}

fn contains_url_userinfo_credential(text: &str) -> bool {
    for_each_url(text, |raw| {
        let Some(scheme_pos) = raw.find("://") else {
            return false;
        };
        let after_scheme = &raw[scheme_pos + 3..];
        let authority_end = after_scheme
            .find(['/', '?', '#'])
            .unwrap_or(after_scheme.len());
        let authority = &after_scheme[..authority_end];
        authority.rfind('@').is_some_and(|at_pos| {
            let userinfo = &authority[..at_pos];
            userinfo.contains(':') && userinfo.len() >= 3
        })
    })
}

fn strip_optional_quote_token(s: &str) -> &str {
    if let Some(rest) = s.strip_prefix(['"', '\'']) {
        return rest;
    }
    let bs_count = s.bytes().take_while(|&b| b == b'\\').count();
    if bs_count > 0 {
        let after_bs = &s[bs_count..];
        if let Some(rest) = after_bs.strip_prefix(['"', '\'']) {
            return rest;
        }
    }
    s
}

fn skip_yaml_block_scalar_header(s: &str) -> Option<&str> {
    let after_indicator = s.strip_prefix(['|', '>'])?;
    let mut rest =
        after_indicator.trim_start_matches(|c: char| matches!(c, '-' | '+') || c.is_ascii_digit());
    rest = rest.trim_start_matches([' ', '\t']);
    if rest.starts_with('#') {
        let nl_pos = rest.find(['\r', '\n'])?;
        rest = &rest[nl_pos..];
    }
    rest.strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
        .or_else(|| rest.strip_prefix('\r'))
}

fn skip_ws_and_literal_escapes(mut s: &str) -> (&str, bool) {
    let mut crossed_newline = false;
    loop {
        if let Some(rest) = s.strip_prefix([' ', '\t']) {
            s = rest;
        } else if let Some(rest) = s.strip_prefix(['\r', '\n']) {
            crossed_newline = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix("\\r").or_else(|| s.strip_prefix("\\n")) {
            crossed_newline = true;
            s = rest;
        } else if let Some(rest) = s.strip_prefix("\\t") {
            s = rest;
        } else {
            break;
        }
    }
    (s, crossed_newline)
}

fn extract_quoted_value(s: &str) -> Option<(&str, &str)> {
    // Handle escaped quotes (`\"`, `\'`, `\\\"`, `\\\'`) inside JSON / JSON-in-JSON strings.
    let bs_count = s.bytes().take_while(|&b| b == b'\\').count();
    if bs_count > 0 {
        let after_bs = &s[bs_count..];
        let quote = after_bs.as_bytes().first().copied()?;
        if matches!(quote, b'"' | b'\'') {
            let content = &after_bs[1..];
            let end = content
                .find([quote as char, '\r', '\n'])
                .unwrap_or(content.len());
            let raw_val = &content[..end];
            let val = raw_val.trim_end_matches('\\');
            let rest = content.get(end + 1..).unwrap_or(&content[end..]);
            return Some((val, rest));
        }
        return None;
    }

    // Handle plain single/double quoted string literals.
    let quote = s.as_bytes().first().copied()?;
    if !matches!(quote, b'"' | b'\'') {
        return None;
    }
    let content = &s[1..];
    let mut escaped = false;
    let mut end = content.len();
    for (idx, ch) in content.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote as char || ch == '\r' || ch == '\n' {
            end = idx;
            break;
        }
    }
    let val = &content[..end];
    let rest = content.get(end + 1..).unwrap_or(&content[end..]);
    Some((val, rest))
}

fn is_benign_null_or_bool(val: &str) -> bool {
    matches!(
        val.to_ascii_lowercase().as_str(),
        "none" | "null" | "nil" | "undefined" | "true" | "false"
    )
}

fn is_whitelisted_type_ident(ident: &str) -> bool {
    matches!(
        ident,
        "String"
            | "str"
            | "bool"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
            | "char"
            | "number"
            | "boolean"
            | "string"
            | "any"
            | "unknown"
            | "never"
            | "null"
            | "undefined"
            | "void"
            | "None"
            | "AuthState"
            | "TokenKind"
            | "SecretHandle"
            | "CredentialRef"
            | "SecretRef"
            | "Error"
    )
}

fn is_whitelisted_generic_head(ident: &str) -> bool {
    matches!(
        ident,
        "Option" | "Result" | "Vec" | "Box" | "Arc" | "Rc" | "Cow"
    )
}

fn parse_lifetime_prefix(s: &str) -> Option<&str> {
    let rest = s.strip_prefix('\'')?;
    let len = rest
        .bytes()
        .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
        .count();
    if len == 0 {
        return None;
    }
    Some(&rest[len..])
}

/// Strict recursive parser for Rust/TS type annotations (`String`, `Option<String>`,
/// `Result<String, Error>`, `&str`, `&[u8]`, `&'a str`, `&mut String`, `AuthState`, etc.).
/// Contains ZERO wildcard PascalCase or arbitrary generic/reference exemptions (P0-1).
fn parse_benign_type_expr(s: &str, depth: u8) -> Option<&str> {
    if depth > 4 {
        return None;
    }
    let s = s.trim_start_matches([' ', '\t']);

    // Unit type `()`
    if let Some(rest) = s.strip_prefix("()") {
        return Some(rest);
    }

    // Slice type `[T]`
    if let Some(inner) = s.strip_prefix('[') {
        let after_elem = parse_benign_type_expr(inner, depth + 1)?;
        let after_close = after_elem
            .trim_start_matches([' ', '\t'])
            .strip_prefix(']')?;
        return Some(after_close);
    }

    // Rust references: `&str`, `&[u8]`, `&mut <T>`, `&'a <T>`, `&'a mut <T>`, `&<T>`
    if let Some(mut rest) = s.strip_prefix('&') {
        if let Some(after_lt) = parse_lifetime_prefix(rest)
            && after_lt.starts_with([' ', '\t'])
        {
            rest = after_lt.trim_start_matches([' ', '\t']);
        }
        if let Some(after_mut) = rest.strip_prefix("mut")
            && after_mut.starts_with([' ', '\t'])
        {
            rest = after_mut.trim_start_matches([' ', '\t']);
        }
        return parse_benign_type_expr(rest, depth + 1);
    }

    let ident_len = s
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    if ident_len == 0 {
        return None;
    }
    let ident = &s[..ident_len];
    let after_ident = &s[ident_len..];

    // Whitelisted generic container head with balanced `<...>` and validated inner type args
    if let Some(mut inner) = after_ident.strip_prefix('<') {
        if !is_whitelisted_generic_head(ident) {
            return None;
        }
        let mut arg_count = 0usize;
        loop {
            inner = inner.trim_start_matches([' ', '\t']);
            if let Some(after_lt) = parse_lifetime_prefix(inner) {
                inner = after_lt;
            } else {
                inner = parse_benign_type_expr(inner, depth + 1)?;
            }
            arg_count += 1;
            if arg_count > 2 {
                return None;
            }
            inner = inner.trim_start_matches([' ', '\t']);
            if let Some(after_close) = inner.strip_prefix('>') {
                return Some(after_close);
            }
            inner = inner.strip_prefix(',')?;
        }
    }

    if is_whitelisted_type_ident(ident) {
        Some(after_ident)
    } else {
        None
    }
}

fn is_valid_code_type_annotation(val_start: &str) -> bool {
    let Some(after_type) = parse_benign_type_expr(val_start, 0) else {
        return false;
    };
    let next_byte = after_type
        .trim_start_matches([' ', '\t'])
        .as_bytes()
        .first()
        .copied();
    next_byte.is_none_or(|b| {
        matches!(
            b,
            b'\r'
                | b'\n'
                | b','
                | b')'
                | b'}'
                | b']'
                | b';'
                | b'='
                | b'{'
                | b'/'
                | b'|'
                | b'&'
                | b'?'
                | b'-'
        )
    })
}

fn is_canonical_rfc4122_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

fn is_session_id_key(key: &str) -> bool {
    matches!(key, "session_id" | "session-id" | "sessionid")
}

fn is_in_cookie_header_context(lower: &str, pos: usize, is_colon: bool) -> bool {
    let line_start = lower[..pos].rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let line_prefix = &lower[line_start..pos];
    for header_key in ["set-cookie", "set_cookie", "cookie"] {
        let mut search = 0usize;
        while let Some(rel) = line_prefix[search..].find(header_key) {
            let kpos = search + rel;
            let boundary_ok = kpos == 0
                || (!line_prefix.as_bytes()[kpos - 1].is_ascii_alphanumeric()
                    && line_prefix.as_bytes()[kpos - 1] != b'_');
            if boundary_ok {
                let after = strip_optional_quote_token(&line_prefix[kpos + header_key.len()..])
                    .trim_start_matches([' ', '\t']);
                let after_sep = if let Some(rest) = after.strip_prefix(':') {
                    (!rest.starts_with(':')).then_some(rest)
                } else if let Some(rest) = after.strip_prefix('=') {
                    (!rest.starts_with(['=', '>'])).then_some(rest)
                } else {
                    None
                };
                if let Some(val_prefix) = after_sep {
                    let closed_object = val_prefix.contains(['}', ']']);
                    let separated_json_field = is_colon && val_prefix.contains(',');
                    if !closed_object && !separated_json_field {
                        return true;
                    }
                }
            }
            search = kpos + header_key.len();
        }
    }
    false
}

fn is_in_url_context(text: &str, pos: usize) -> bool {
    if pos > 0 && matches!(text.as_bytes()[pos - 1], b'?' | b'&' | b'#') {
        return true;
    }
    let before = &text[..pos];
    let tok_start = before
        .char_indices()
        .rev()
        .find(|&(_, c)| is_url_stop_char(c))
        .map_or(0, |(idx, c)| idx + c.len_utf8());
    let token_prefix = &before[tok_start..];
    token_prefix.contains("://")
        || token_prefix.contains('?')
        || token_prefix.contains('#')
        || token_prefix.contains('&')
}

fn is_cookie_header_key(key: &str) -> bool {
    matches!(key, "cookie" | "set-cookie" | "set_cookie")
}

fn cookie_line_has_credential(line: &str) -> bool {
    let end = line
        .find(['\r', '\n', '"', '\'', '}', ']', ')'])
        .unwrap_or(line.len());
    for part in line[..end].split(';') {
        let trimmed = part.trim();
        if let Some((name, val)) = trimmed.split_once('=') {
            let attr_name = name.trim().to_ascii_lowercase();
            if matches!(
                attr_name.as_str(),
                "path" | "domain" | "expires" | "max-age" | "samesite" | "priority"
            ) {
                continue;
            }
            if !attr_name.is_empty() && val.trim().len() >= 3 {
                return true;
            }
        }
    }
    false
}

fn detect_credential_assignment(text: &str, starts: &[usize]) -> Option<&'static str> {
    // Ordered longest/most-specific first so returned key is maximally descriptive.
    const KEYS: &[&str] = &[
        "aws_secret_access_key",
        "client_secret",
        "client-secret",
        "clientsecret",
        "refresh_token",
        "refresh-token",
        "refreshtoken",
        "authorization",
        "access_token",
        "access-token",
        "accesstoken",
        "private_key",
        "private-key",
        "privatekey",
        "access_key",
        "access-key",
        "accesskey",
        "secret_key",
        "secret-key",
        "secretkey",
        "auth_token",
        "auth-token",
        "authtoken",
        "session_id",
        "session-id",
        "sessionid",
        "passphrase",
        "set-cookie",
        "set_cookie",
        "password",
        "id_token",
        "id-token",
        "idtoken",
        "api_key",
        "api-key",
        "apikey",
        "passwd",
        "cookie",
        "session",
        "secret",
        "token",
        "pwd",
    ];
    let lower = text.to_ascii_lowercase();
    for &key in KEYS {
        let mut start = 0usize;
        while let Some(rel) = lower[start..].find(key) {
            let pos = start + rel;
            let boundary_ok = credential_boundary(text, pos, starts);
            let key_quoted = pos > 0 && matches!(text.as_bytes()[pos - 1], b'"' | b'\'');
            let orig_key_starts_lower = text.as_bytes()[pos].is_ascii_lowercase();
            let after_key = &text[pos + key.len()..];
            // Allow optional closing quote (JSON `"api_key"`, escaped `\"api_key\"`, double-escaped `\\\"api_key\\\"`),
            // optional horizontal whitespace, then `=` or `:`.
            let mut rest = strip_optional_quote_token(after_key);
            rest = rest.trim_start_matches([' ', '\t']);
            let sep = if let Some(after_colon) = rest.strip_prefix(':') {
                if after_colon.starts_with(':') {
                    None
                } else {
                    Some((true, after_colon))
                }
            } else if let Some(after_eq) = rest.strip_prefix('=') {
                if after_eq.starts_with(['=', '>']) {
                    None
                } else {
                    Some((false, after_eq))
                }
            } else {
                None
            };

            if boundary_ok && let Some((is_colon, after_sep)) = sep {
                let mut val_start = after_sep.trim_start_matches([' ', '\t']);
                let mut crossed_newline = false;
                if is_colon && let Some(after_block) = skip_yaml_block_scalar_header(val_start) {
                    val_start = after_block;
                    crossed_newline = true;
                }
                let (next_val_start, skipped_nl) = skip_ws_and_literal_escapes(val_start);
                val_start = next_val_start;
                if skipped_nl {
                    crossed_newline = true;
                }

                // Skip container/delimiter tokens (`{`, `[`, `}`, `]`, `,`, `;`, `)`).
                if val_start
                    .as_bytes()
                    .first()
                    .is_none_or(|b| matches!(b, b'{' | b'[' | b'}' | b']' | b',' | b';' | b')'))
                {
                    start = pos + key.len();
                    continue;
                }

                // Scan across `;`-separated pairs in `Cookie:` / `Set-Cookie:` headers (P2-2).
                if is_colon
                    && is_cookie_header_key(key)
                    && !val_start.starts_with(['"', '\'', '\\'])
                    && cookie_line_has_credential(val_start)
                {
                    return Some(key);
                }

                let (val, val_quoted, val_tail, raw_had_trailing_bs) =
                    if let Some((quoted, tail)) = extract_quoted_value(val_start) {
                        (quoted, true, tail, false)
                    } else {
                        let end = val_start
                            .bytes()
                            .take_while(|b| {
                                !b.is_ascii_whitespace()
                                    && !matches!(b, b'"' | b'\'' | b',' | b';' | b'}' | b']' | b')')
                            })
                            .count();
                        let raw_val = &val_start[..end];
                        let trimmed = raw_val.trim_end_matches('\\');
                        (trimmed, false, &val_start[end..], raw_val.ends_with('\\'))
                    };

                if val.len() >= 3 {
                    // Reject unquoted nested YAML map keys after a newline (e.g. `token:\n  type: bearer`).
                    let nested_yaml_key = crossed_newline && !val_quoted && val.ends_with(':');
                    // Reject benign unquoted null/bool literals (`token = None`, `"secret": null`).
                    let benign_literal = !val_quoted && is_benign_null_or_bool(val);
                    // Only lowercase non-hyphenated Rust/TS identifier keys on a single unquoted
                    // colon line may match the strict whitelisted type-annotation parser (P0-1).
                    let key_allows_type_annotation =
                        orig_key_starts_lower && !key.contains('-') && key != "set_cookie";
                    let benign_type = is_colon
                        && !key_quoted
                        && !val_quoted
                        && !crossed_newline
                        && key_allows_type_annotation
                        && is_valid_code_type_annotation(val_start);
                    // W2-SEC-FIX-CORE-UUID: Allow canonical 36-char RFC-4122/RFC-9562 UUIDs ONLY
                    // on `session_id` / `session-id` / `sessionid` outside `Cookie:` / `Set-Cookie:`
                    // headers and outside URL query/fragment contexts so D20 structured JSON logs
                    // pass without weakening P1-2 protections; scanning continues for later secrets.
                    let val_boundary_ok = val_tail.as_bytes().first().is_none_or(|b| {
                        b.is_ascii_whitespace()
                            || matches!(b, b',' | b';' | b'}' | b']' | b')' | b'"' | b'\'' | b'\\')
                    });
                    let benign_session_uuid = is_session_id_key(key)
                        && (!crossed_newline || val_quoted)
                        && !raw_had_trailing_bs
                        && val_boundary_ok
                        && is_canonical_rfc4122_uuid(val)
                        && !is_in_cookie_header_context(&lower, pos, is_colon)
                        && !is_in_url_context(text, pos);

                    if !nested_yaml_key && !benign_literal && !benign_type && !benign_session_uuid {
                        return Some(key);
                    }
                }
            }
            start = pos + key.len();
        }
    }
    None
}

fn is_high_entropy_candidate(segment: &str, min_mixed_len: usize, allow_hex: bool) -> bool {
    let token = segment.trim_matches(|c: char| matches!(c, '.' | ':' | '=' | '\\'));
    if !token.is_ascii() || token.len() < min_mixed_len {
        return false;
    }
    let has_upper = token.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = token.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = token.bytes().any(|b| b.is_ascii_digit());
    let all_hex = token.bytes().all(|b| b.is_ascii_hexdigit());
    let looks_like_secret_charset = (has_upper && has_lower && has_digit)
        || (allow_hex && all_hex && token.len() >= 32 && has_digit && (has_lower || has_upper));
    looks_like_secret_charset && shannon_entropy_bits(token.as_bytes()) >= 3.8
}

fn strip_benign_file_extension(seg: &str) -> Option<&str> {
    const EXTS: &[&str] = &[
        ".tar.gz",
        ".tar.xz",
        ".tar.bz2",
        ".appimage",
        ".sha256",
        ".html",
        ".htm",
        ".woff2",
        ".jpeg",
        ".webp",
        ".json",
        ".yaml",
        ".toml",
        ".mjs",
        ".css",
        ".txt",
        ".pdf",
        ".svg",
        ".png",
        ".jpg",
        ".gif",
        ".ico",
        ".xml",
        ".yml",
        ".tgz",
        ".zip",
        ".dmg",
        ".pkg",
        ".deb",
        ".rpm",
        ".msi",
        ".exe",
        ".asc",
        ".md",
        ".js",
        ".ts",
        ".rs",
        ".py",
        ".go",
    ];
    let lower = seg.to_ascii_lowercase();
    for &ext in EXTS {
        if lower.ends_with(ext) && seg.len() > ext.len() {
            return Some(&seg[..seg.len() - ext.len()]);
        }
    }
    None
}

fn is_benign_url_slug_or_filename(seg: &str) -> bool {
    let (stem, has_ext) = match strip_benign_file_extension(seg) {
        Some(s) => (s, true),
        None => (seg, false),
    };
    let parts: Vec<&str> = stem.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    let min_parts = if has_ext { 2 } else { 3 };
    if parts.len() < min_parts {
        return false;
    }
    let mut alpha_words = 0usize;
    for part in &parts {
        if part.len() > 16 {
            return false;
        }
        let has_u = part.bytes().any(|b| b.is_ascii_uppercase());
        let has_l = part.bytes().any(|b| b.is_ascii_lowercase());
        let has_d = part.bytes().any(|b| b.is_ascii_digit());
        if has_u && has_l && has_d {
            return false;
        }
        if part.len() >= 3 && part.bytes().all(|b| b.is_ascii_alphabetic()) {
            alpha_words += 1;
        }
    }
    if has_ext {
        alpha_words >= 1
    } else {
        alpha_words >= 2 && alpha_words * 2 >= parts.len()
    }
}

fn is_vcs_hex_parent_segment(seg: &str) -> bool {
    matches!(
        seg.to_ascii_lowercase().as_str(),
        "commit"
            | "commits"
            | "tree"
            | "blob"
            | "raw"
            | "compare"
            | "archive"
            | "objects"
            | "sha"
            | "sha256"
    )
}

fn inspect_url_path_segments(path: &str) -> bool {
    let mut prev_seg = "";
    for seg in path.split('/') {
        if seg.is_empty() {
            continue;
        }
        if seg.is_ascii() && !is_benign_url_slug_or_filename(seg) {
            let allow_hex = !is_vcs_hex_parent_segment(prev_seg);
            if is_high_entropy_candidate(seg, 22, allow_hex) {
                return true;
            }
        }
        prev_seg = seg;
    }
    false
}

fn inspect_url_query_or_frag_value(val: &str, depth: u8) -> bool {
    if !val.is_ascii() {
        return false;
    }
    if is_percent_encoded_http_url(val) {
        if depth == 0 {
            let decoded = percent_decode_ascii(val);
            return url_contains_high_entropy_secret(&decoded, 1);
        }
        return false;
    }
    is_high_entropy_candidate(val, 22, true)
}

fn url_contains_high_entropy_secret(url: &str, depth: u8) -> bool {
    let Some(scheme_pos) = url.find("://") else {
        return false;
    };
    let after_scheme = &url[scheme_pos + 3..];
    // Strip ONLY `scheme://host[:port]` authority prefix; inspect path, query, and fragment!
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let rest = &after_scheme[authority_end..];
    if rest.is_empty() {
        return false;
    }

    let (before_frag, fragment) = match rest.split_once('#') {
        Some((head, frag)) => (head, Some(frag)),
        None => (rest, None),
    };
    let (path, query) = match before_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (before_frag, None),
    };

    // 1. Inspect each `/` path segment individually (catches webhook secret path segments & presigned path keys).
    if inspect_url_path_segments(path) {
        return true;
    }

    // 2. Inspect each `?query` parameter value (split on `&`/`;`, taking value after `=`).
    if let Some(q) = query {
        for pair in q.split(['&', ';']) {
            let val = pair.split_once('=').map_or(pair, |(_, v)| v);
            if inspect_url_query_or_frag_value(val, depth) {
                return true;
            }
        }
    }

    // 3. Inspect `#fragment` path segments (`#/reset/<secret>`) and query/param values.
    if let Some(frag) = fragment {
        for section in frag.split(['?', '#']) {
            if inspect_url_path_segments(section) {
                return true;
            }
            for pair in section.split(['&', ';']) {
                if inspect_url_query_or_frag_value(pair, depth) {
                    return true;
                }
                if let Some((_, val)) = pair.split_once('=')
                    && inspect_url_query_or_frag_value(val, depth)
                {
                    return true;
                }
            }
        }
    }

    false
}

fn is_benign_slash_identifier_list(token: &str) -> bool {
    if !token.contains('/')
        || token.contains(['+', '=', '%'])
        || token.starts_with('/')
        || token.ends_with('/')
        || token.contains("//")
        || detect_known_key_prefix(token, &[]).is_some()
        || contains_jwt_token(token, &[])
    {
        return false;
    }
    let segments: Vec<&str> = token.split('/').collect();
    if segments.len() < 2 {
        return false;
    }
    let has_code_ext = segments
        .last()
        .is_some_and(|s| strip_benign_file_extension(s).is_some());
    let (mut lower_words, mut total_digits, mut mixed_segs, mut all_short_mixed) = (0, 0, 0, true);
    for seg in &segments {
        let b = seg.as_bytes();
        if seg.is_empty()
            || seg.len() > 24
            || !(b[0].is_ascii_alphabetic() || b[0] == b'_')
            || !b
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
            || detect_known_key_prefix(seg, &[]).is_some()
            || contains_jwt_token(seg, &[])
            || is_high_entropy_candidate(seg, 16, true)
        {
            return false;
        }
        let uppers = b.iter().filter(|c| c.is_ascii_uppercase()).count();
        let lowers = b.iter().filter(|c| c.is_ascii_lowercase()).count();
        let digits = b.iter().filter(|c| c.is_ascii_digit()).count();
        let non_lead_cluster = b.get(1..).is_some_and(|r| {
            r.windows(2)
                .any(|w| w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase())
        });
        if uppers > 0 && (lowers == 0 || uppers > 3 || digits > 2 || non_lead_cluster) {
            return false;
        }
        total_digits += digits;
        if uppers > 0 && lowers > 0 && digits > 0 {
            if seg.len() >= 10
                && !(digits == 1
                    && uppers <= 2
                    && b.last().is_some_and(u8::is_ascii_digit)
                    && shannon_entropy_bits(b) < 3.8)
            {
                return false;
            }
            mixed_segs += 1;
            all_short_mixed &= seg.len() <= 10 && uppers == 1 && digits == 1;
        }
        if b.windows(2)
            .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_lowercase())
        {
            lower_words += 1;
        }
    }
    lower_words >= 2
        && (total_digits <= 3 || (mixed_segs == 0 && has_code_ext && total_digits <= 12))
        && (has_code_ext || mixed_segs <= 1 || all_short_mixed)
}

fn is_benign_delimited_identifier(token: &str) -> bool {
    if !token.contains(['-', '_'])
        || token.contains(['/', '+', '=', '%'])
        || detect_known_key_prefix(token, &[]).is_some()
        || contains_jwt_token(token, &[])
    {
        return false;
    }
    let stem = strip_benign_file_extension(token);
    let (mut words, mut count) = (0, 0);
    for part in stem.unwrap_or(token).split(['-', '_']) {
        count += 1;
        let p = part.as_bytes();
        if p.is_empty() || p.len() > 16 {
            return false;
        }
        if p.iter().all(u8::is_ascii_digit) {
            if p.len() > 14 {
                return false;
            }
            continue;
        }
        if p.len() > 8 && p.iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        if p[0].is_ascii_alphabetic() && p[1..].iter().all(u8::is_ascii_lowercase) {
            words += usize::from(p.len() >= 3);
            continue;
        }
        if p.len() <= 6 && p.iter().all(u8::is_ascii_uppercase) {
            continue;
        }
        let head = p.iter().take_while(|c| c.is_ascii_alphabetic()).count();
        let digits = &part[head..];
        if p.len() > 10
            || !(1..=4).contains(&head)
            || digits.is_empty()
            || digits.len() > 8
            || !(p[..head].iter().all(u8::is_ascii_lowercase)
                || p[..head].iter().all(u8::is_ascii_uppercase))
            || !(digits.bytes().all(|c| c.is_ascii_digit())
                || stem.is_some()
                    && part.starts_with('v')
                    && digits
                        .split('.')
                        .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())))
        {
            return false;
        }
    }
    if stem.is_some() {
        count >= 2 && words >= 1
    } else {
        count >= 3 && words >= 2 && words * 2 >= count
    }
}

fn contains_high_entropy_in_tokens(text: &str, allow_hex: bool) -> bool {
    for raw in text.split(|c: char| {
        !c.is_ascii_graphic()
            || matches!(
                c,
                '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
            )
    }) {
        let token = raw.trim_matches(|c: char| matches!(c, '.' | ':' | '=' | '\\'));
        if token.contains("://")
            || token.starts_with('/')
            || token.starts_with("./")
            || token.starts_with("../")
            || token.starts_with("~/")
            || (raw == token
                && is_canonical_rfc4122_uuid(token)
                && matches!(token.as_bytes()[14], b'1'..=b'5' | b'7')
                && matches!(
                    token.as_bytes()[19],
                    b'8' | b'9' | b'a' | b'A' | b'b' | b'B'
                ))
            || (!raw.ends_with('=') && is_benign_slash_identifier_list(token))
        {
            continue;
        }
        let upper_slash_secret = token.is_ascii()
            && token.len() >= 28
            && token.contains('/')
            && token.bytes().any(|b| b.is_ascii_uppercase())
            && token.bytes().any(|b| b.is_ascii_digit())
            && !token.bytes().any(|b| b.is_ascii_lowercase())
            && shannon_entropy_bits(token.as_bytes()) >= 4.0;
        // A delimited hex key needs no uppercase letter to carry entropy.
        let hex_segment = token.matches(['-', '_']).nth(1).is_some()
            && token.split(['-', '_']).any(|s| {
                s.len() > 8
                    && s.bytes().all(|b| b.is_ascii_hexdigit())
                    && s.bytes().any(|b| b.is_ascii_digit())
                    && s.bytes().any(|b| b.is_ascii_alphabetic())
                    // An ordered alphabet has high unigram entropy but no random transitions.
                    && !(s.len()==16 && s.chars().zip(0..).all(|(c,i)| c.to_digit(16)==Some(i)))
                    && shannon_entropy_bits(s.as_bytes()) >= 3.8
            });
        if hex_segment
            || upper_slash_secret
            || (is_high_entropy_candidate(token, 28, allow_hex)
                && (raw.ends_with('=') || !is_benign_delimited_identifier(token)))
        {
            return true;
        }
    }
    false
}

fn contains_high_entropy_token(text: &str) -> bool {
    // 1. Inspect every URL (preserving `,`/`;` inside URLs and separating adjacent CJK/non-ASCII text).
    if for_each_url(text, |url| url_contains_high_entropy_secret(url, 0)) {
        return true;
    }
    // 2. Tokenize remaining non-URL candidates by splitting on `!is_ascii_graphic()` (P1-1).
    contains_high_entropy_in_tokens(text, true)
}

fn contains_high_entropy_workspace_token(text: &str) -> bool {
    contains_high_entropy_in_tokens(text, false)
}

fn shannon_entropy_bits(bytes: &[u8]) -> f64 {
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let len = bytes.len() as f64;
    let mut entropy = 0.0;
    for &count in &counts {
        if count > 0 {
            let p = f64::from(count) / len;
            entropy -= p * p.log2();
        }
    }
    entropy
}

/// Errors returned by [`MemoryLedger`] and [`Soul`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryError {
    UnboundWorkspaceRejected,
    WorkspaceScopeMismatch {
        session_scope: WorkspaceScopeId,
        entry_scope: WorkspaceScopeId,
    },
    SecretDetected(SecretFinding),
    UntrustedOrUnsupportedPromotion(ProvenanceTrust),
    DuplicateId(MemoryId),
    CrossScopeSupersede {
        entry_scope: MemoryScope,
        target_scope: MemoryScope,
    },
    EntryNotFound(MemoryId),
    EntryAlreadyDeleted(MemoryId),
    EntryTombstoned(MemoryId),
    AlreadyTombstoned(MemoryId),
    RevisionConflict {
        expected: Revision,
        actual: Revision,
    },
    SoulRevisionConflict {
        expected: SoulRev,
        actual: SoulRev,
    },
    UndoWindowExpired {
        elapsed_ms: u64,
        window_ms: u64,
    },
    NotTombstoned(MemoryId),
    RevisionOverflow,
}

impl fmt::Display for MemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnboundWorkspaceRejected => {
                f.write_str("unbound session cannot read or write workspace memory")
            }
            Self::WorkspaceScopeMismatch { .. } => {
                f.write_str("memory workspace scope does not match active session workspace")
            }
            Self::SecretDetected(finding) => {
                write!(f, "secret redactor rejected content: {finding:?}")
            }
            Self::UntrustedOrUnsupportedPromotion(trust) => {
                write!(
                    f,
                    "untrusted or unsupported provenance cannot be promoted: {trust:?}"
                )
            }
            Self::DuplicateId(id) => write!(f, "duplicate active memory id: {id}"),
            Self::CrossScopeSupersede { .. } => {
                f.write_str("memory entry cannot supersede an entry in a different scope")
            }
            Self::EntryNotFound(id) => write!(f, "memory entry not found: {id}"),
            Self::EntryAlreadyDeleted(id) => write!(f, "memory entry permanently deleted: {id}"),
            Self::EntryTombstoned(id) => write!(f, "memory entry is tombstoned: {id}"),
            Self::AlreadyTombstoned(id) => write!(f, "memory entry is already tombstoned: {id}"),
            Self::RevisionConflict { expected, actual } => write!(
                f,
                "memory revision conflict: expected {}, actual {}",
                expected.get(),
                actual.get()
            ),
            Self::SoulRevisionConflict { expected, actual } => write!(
                f,
                "soul revision conflict: expected {}, actual {}",
                expected.get(),
                actual.get()
            ),
            Self::UndoWindowExpired {
                elapsed_ms,
                window_ms,
            } => write!(
                f,
                "undo window expired: elapsed {elapsed_ms}ms > {window_ms}ms"
            ),
            Self::NotTombstoned(id) => write!(f, "memory entry is not tombstoned: {id}"),
            Self::RevisionOverflow => f.write_str("revision counter overflow"),
        }
    }
}

impl std::error::Error for MemoryError {}

/// Query parameters for retrieving prioritized active memories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryQuery {
    pub workspace: WorkspaceScope,
    pub group_id: Option<GroupId>,
    pub bot_id: Option<BotId>,
    pub include_user_preferences: bool,
}

impl MemoryQuery {
    fn matches_scope(&self, scope: MemoryScope) -> bool {
        match scope {
            MemoryScope::Workspace(ws_id) => self.workspace.scope_id() == Some(ws_id),
            MemoryScope::GroupConvention(gid) => self.group_id == Some(gid),
            MemoryScope::BotExperience(bid) => self.bot_id == Some(bid),
            MemoryScope::UserPreference => self.include_user_preferences,
        }
    }
}

/// Dual-layer memory ledger enforcing scope isolation, secret redaction, duplicate ID rejection,
/// same-scope `supersedes`, CAS edits, instant non-extendable tombstone invisibility,
/// closed-interval 5000 ms undo, and anti-resurrection.
#[derive(Clone, Debug, Default)]
pub struct MemoryLedger {
    redactor: SecretRedactor,
    entries: BTreeMap<MemoryId, MemoryEntry>,
    permanently_deleted: BTreeSet<MemoryId>,
}

impl MemoryLedger {
    #[must_use]
    pub fn new(redactor: SecretRedactor) -> Self {
        Self {
            redactor,
            entries: BTreeMap::new(),
            permanently_deleted: BTreeSet::new(),
        }
    }

    #[must_use]
    pub const fn redactor(&self) -> &SecretRedactor {
        &self.redactor
    }

    pub fn redactor_mut(&mut self) -> &mut SecretRedactor {
        &mut self.redactor
    }

    /// Inserts a validated memory entry (fail-closed on duplicate ID, cross-scope supersede,
    /// secret detection, scope mismatch, untrusted provenance, or resurrection).
    pub fn add_entry(
        &mut self,
        active_workspace: &WorkspaceScope,
        entry: MemoryEntry,
    ) -> Result<(), MemoryError> {
        // Anti-resurrection guard (M03)
        if self.permanently_deleted.contains(&entry.id) {
            return Err(MemoryError::EntryAlreadyDeleted(entry.id));
        }
        if let Some(existing) = self.entries.get(&entry.id) {
            if existing.tombstoned_at.is_some() {
                return Err(MemoryError::EntryTombstoned(entry.id));
            }
            // P1-2: Never silently overwrite an active entry without CAS edit.
            return Err(MemoryError::DuplicateId(entry.id));
        }

        // Workspace scope isolation (P08, M04)
        if let MemoryScope::Workspace(target_ws) = entry.scope {
            match active_workspace.scope_id() {
                None => return Err(MemoryError::UnboundWorkspaceRejected),
                Some(active_id) if active_id != target_ws => {
                    return Err(MemoryError::WorkspaceScopeMismatch {
                        session_scope: active_id,
                        entry_scope: target_ws,
                    });
                }
                Some(_) => {}
            }
        }

        // P1-2: Reject cross-scope supersedes on insert.
        if let Some(target_id) = entry.supersedes
            && let Some(target) = self.entries.get(&target_id)
            && target.scope != entry.scope
        {
            return Err(MemoryError::CrossScopeSupersede {
                entry_scope: entry.scope,
                target_scope: target.scope,
            });
        }

        // Provenance trust gate (M02)
        match entry.provenance.trust {
            ProvenanceTrust::UntrustedWeb
            | ProvenanceTrust::UntrustedToolOutput
            | ProvenanceTrust::UnsupportedClaim => {
                return Err(MemoryError::UntrustedOrUnsupportedPromotion(
                    entry.provenance.trust,
                ));
            }
            ProvenanceTrust::UserExplicit | ProvenanceTrust::VerifiedFixLoop => {
                if entry.source == MemorySource::AutoDistilled
                    && (!entry.provenance.verified || entry.provenance.evidence_refs.is_empty())
                {
                    return Err(MemoryError::UntrustedOrUnsupportedPromotion(
                        ProvenanceTrust::UnsupportedClaim,
                    ));
                }
            }
        }

        // Fail-closed secret redactor (P03, M02)
        self.redactor
            .inspect(&entry.content)
            .map_err(MemoryError::SecretDetected)?;

        self.entries.insert(entry.id, entry);
        Ok(())
    }

    /// Optimistic-concurrency edit requiring `expected_revision` (`P02`).
    pub fn edit_entry(
        &mut self,
        id: MemoryId,
        expected_revision: Revision,
        new_content: impl Into<String>,
    ) -> Result<Revision, MemoryError> {
        if self.permanently_deleted.contains(&id) {
            return Err(MemoryError::EntryAlreadyDeleted(id));
        }
        let content = new_content.into();
        self.redactor
            .inspect(&content)
            .map_err(MemoryError::SecretDetected)?;

        let entry = self
            .entries
            .get_mut(&id)
            .ok_or(MemoryError::EntryNotFound(id))?;
        if entry.tombstoned_at.is_some() {
            return Err(MemoryError::EntryTombstoned(id));
        }
        if entry.revision != expected_revision {
            return Err(MemoryError::RevisionConflict {
                expected: expected_revision,
                actual: entry.revision,
            });
        }
        let next_rev = entry.revision.next().ok_or(MemoryError::RevisionOverflow)?;
        entry.content = content;
        entry.revision = next_rev;
        Ok(next_rev)
    }

    /// Marks an entry as tombstoned at `now`. Immediately invisible to all subsequent reads (`M05`, `P08`).
    ///
    /// P1-2: Calling `tombstone` on an already-tombstoned entry returns `Err(AlreadyTombstoned)`
    /// without mutating `tombstoned_at`, preventing callers from resetting an expired undo window.
    pub fn tombstone(&mut self, id: MemoryId, now: LogicalTime) -> Result<(), MemoryError> {
        if self.permanently_deleted.contains(&id) {
            return Err(MemoryError::EntryAlreadyDeleted(id));
        }
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or(MemoryError::EntryNotFound(id))?;
        if entry.tombstoned_at.is_some() {
            return Err(MemoryError::AlreadyTombstoned(id));
        }
        entry.tombstoned_at = Some(now);
        Ok(())
    }

    /// Permanently deletes an entry and records anti-resurrection tombstone (`M03`).
    pub fn hard_delete(&mut self, id: MemoryId) -> Result<(), MemoryError> {
        if self.entries.remove(&id).is_none() && !self.permanently_deleted.contains(&id) {
            return Err(MemoryError::EntryNotFound(id));
        }
        self.permanently_deleted.insert(id);
        Ok(())
    }

    /// Undoes a tombstone within the closed interval `elapsed <= 5_000 ms` (`M05`, `P08`).
    pub fn undo_tombstone(&mut self, id: MemoryId, now: LogicalTime) -> Result<(), MemoryError> {
        if self.permanently_deleted.contains(&id) {
            return Err(MemoryError::EntryAlreadyDeleted(id));
        }
        let tombstoned_at = self
            .entries
            .get(&id)
            .ok_or(MemoryError::EntryNotFound(id))?
            .tombstoned_at
            .ok_or(MemoryError::NotTombstoned(id))?;

        let elapsed = now.saturating_sub(tombstoned_at);
        if elapsed <= MEMORY_UNDO_WINDOW_MS {
            if let Some(entry) = self.entries.get_mut(&id) {
                entry.tombstoned_at = None;
            }
            Ok(())
        } else {
            self.entries.remove(&id);
            self.permanently_deleted.insert(id);
            Err(MemoryError::UndoWindowExpired {
                elapsed_ms: elapsed,
                window_ms: MEMORY_UNDO_WINDOW_MS,
            })
        }
    }

    /// Retrieves active, non-tombstoned, non-superseded entries matching `query`,
    /// ordered strictly by total priority (`Workspace > GroupConvention > BotExperience > UserPreference`,
    /// then `pinned > verified > created_at desc > revision desc > id desc`).
    ///
    /// P1-2: `superseded_ids` is scoped strictly to active entries matching `query` AND matching
    /// the target entry's `MemoryScope`, so no foreign scope can ever hide an entry in `Workspace(A)`.
    #[must_use]
    pub fn retrieve(&self, query: &MemoryQuery) -> Vec<&MemoryEntry> {
        let mut superseded_by_scope: BTreeSet<(MemoryScope, MemoryId)> = BTreeSet::new();
        for e in self.entries.values() {
            if e.tombstoned_at.is_none()
                && query.matches_scope(e.scope)
                && let Some(target_id) = e.supersedes
            {
                superseded_by_scope.insert((e.scope, target_id));
            }
        }

        let mut results: Vec<&MemoryEntry> = self
            .entries
            .values()
            .filter(|entry| {
                entry.tombstoned_at.is_none()
                    && query.matches_scope(entry.scope)
                    && !superseded_by_scope.contains(&(entry.scope, entry.id))
            })
            .collect();

        results.sort_by(|a, b| compare_memory_priority(a, b));
        results
    }

    /// Returns an immutable reference to a stored entry (including tombstoned ones) for auditing.
    #[must_use]
    pub fn get_raw(&self, id: MemoryId) -> Option<&MemoryEntry> {
        self.entries.get(&id)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Strict total descending priority comparator (highest priority sorts first).
#[must_use]
pub fn compare_memory_priority(a: &MemoryEntry, b: &MemoryEntry) -> Ordering {
    let layer_a = ContextPriorityLayer::from_memory_scope(a.scope);
    let layer_b = ContextPriorityLayer::from_memory_scope(b.scope);
    layer_b
        .cmp(&layer_a)
        .then_with(|| b.pinned.cmp(&a.pinned))
        .then_with(|| b.provenance.verified.cmp(&a.provenance.verified))
        .then_with(|| b.created_at.cmp(&a.created_at))
        .then_with(|| b.revision.cmp(&a.revision))
        .then_with(|| b.id.cmp(&a.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::id::DeterministicIdGen;

    #[test]
    fn worktrees_share_git_common_dir_scope_and_non_git_roots_are_distinct() {
        let wt1 = WorkspaceScope::from_git_common_dir("/repos/alpha/.git", "alpha");
        let wt2 = WorkspaceScope::from_git_common_dir("/repos/alpha/.git/", "alpha-wt2");
        assert_eq!(wt1.scope_id(), wt2.scope_id());

        let dir_a = WorkspaceScope::from_directory("/root-a/app", "app");
        let dir_b = WorkspaceScope::from_directory("/root-b/app", "app");
        assert_ne!(dir_a.scope_id(), dir_b.scope_id());
    }

    #[test]
    fn v414_fix5_frame_starts_are_not_word_cuts() {
        let redactor = SecretRedactor::new();
        for marker in [
            "AKIAIOSFODNN7EXAMPLE",
            "ghp_fixture",
            "password=fixturecredential",
            "Bearer fixturecredential",
            "Basic dXNlcjpwYXNz",
            "eyJhbGci.eyJzdWIi.c2lnbmF0dXJl",
        ] {
            let expected = redactor.inspect(marker);
            assert!(expected.is_err(), "{marker}");
            for cut in 1..marker.len() {
                assert_eq!(
                    redactor.inspect_framed(&format!("x1{marker}"), &[0, 2, 2 + cut]),
                    expected
                );
            }
        }
        let name = "Hexagon-v2.0.1-darwin-arm64.tar.gz";
        assert!(
            redactor
                .inspect_framed(name, &(0..name.len()).collect::<Vec<_>>())
                .is_ok()
        );
    }

    #[test]
    fn redactor_hardening_catches_all_bypass_vectors_and_allows_benign_paths_and_urls() {
        let mut redactor = SecretRedactor::new();
        redactor.register_canary("HEX-CANARY-9942");

        // Benign positive controls
        assert!(
            redactor
                .inspect("normal engineering note about pnpm")
                .is_ok()
        );
        assert!(
            redactor
                .inspect("path /usr/local/lib/very_long_segment_1234567890_ABCDEF")
                .is_ok()
        );
        assert!(
            redactor
                .inspect("relative ./crates/hex-core/src/memory.rs")
                .is_ok()
        );
        assert!(
            redactor
                .inspect("docs at https://docs.example.com/v1/guide/reference")
                .is_ok()
        );

        // Known prefixes + new prefixes (P1-1)
        assert!(
            redactor
                .inspect("use sk-ant-api03-1234567890abcdef")
                .is_err()
        );
        assert!(redactor.inspect("github_pat_11ABCDEF1234567890").is_err());
        assert!(redactor.inspect("ghs_1234567890abcdef").is_err());
        assert!(redactor.inspect("xoxp-1234567890-abcdef").is_err());
        assert!(redactor.inspect("glpat-abcdefghij123456").is_err());
        assert!(redactor.inspect("ASIA1234567890ABCDEF").is_err());

        // Raw JWT (P1-1)
        assert!(
            redactor
                .inspect("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U")
                .is_err()
        );

        // Case-insensitive PEM (P1-1)
        assert!(
            redactor
                .inspect("-----begin rsa private key-----\nMIIE\n-----end rsa private key-----")
                .is_err()
        );

        // JSON / YAML / spaced assignments (P1-1)
        assert!(
            redactor
                .inspect(r#"{"api_key": "mysecretvalue123"}"#)
                .is_err()
        );
        assert!(redactor.inspect("password: my_secret_pass").is_err());
        assert!(redactor.inspect("token = abcd1234").is_err());

        // Base64 secret containing `/` (P1-1)
        assert!(
            redactor
                .inspect("aws secret wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY")
                .is_err()
        );

        // URL userinfo and sensitive query params (P1-1)
        assert!(
            redactor
                .inspect("https://admin:superpass@db.example.com/data")
                .is_err()
        );
        assert!(
            redactor
                .inspect("https://api.example.com/v1?api_key=abc12345")
                .is_err()
        );
        assert!(
            redactor
                .inspect("https://api.example.com/v1?foo=1&token=xyz98765")
                .is_err()
        );

        // Canary redaction
        assert!(redactor.inspect("leak HEX-CANARY-9942 here").is_err());
        assert!(
            !redactor
                .redact_for_diagnostic("err HEX-CANARY-9942")
                .contains("HEX-CANARY-9942")
        );
    }

    #[test]
    fn redactor_p1_2_closes_url_fragment_query_and_high_entropy_path_bypasses() {
        let redactor = SecretRedactor::new();

        // 1. OAuth implicit-flow & fragment credentials
        let fragment_vectors = [
            "https://app.example.com/cb#access_token=tok_live_9x8y7z6w5v4u&token_type=bearer",
            "https://app.example.com/cb#id_token=id_live_abcdef123456",
            "https://app.example.com/cb#jwt=part1_abcdef123456",
            "https://app.example.com/cb#sig=sig_live_9876543210",
            "https://app.example.com/cb?page=1#refresh_token=ref_9876543210ab",
            "https://app.example.com/#/callback?access_token=tok_hash_router_99",
        ];
        for vec in fragment_vectors {
            assert_eq!(
                redactor.inspect(vec),
                Err(SecretFinding::UrlCredential),
                "expected UrlCredential rejection for {vec}"
            );
        }

        // 2. AWS presigned query credentials & expanded query keys (case-insensitive)
        let query_vectors = [
            "https://bucket.s3.amazonaws.com/obj?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Signature=abcdef0123456789abcdef0123456789&X-Amz-Security-Token=IQoJb3JpZ2luX2Vj1234",
            "https://bucket.s3.amazonaws.com/obj?X-Amz-Credential=AKIAIOSFODNN7EXAMPLE/20260101/us-east-1/s3/aws4_request",
            "https://api.example.com/dl?SIG=9a8b7c6d5e4f",
            "https://api.example.com/dl?Signature=abcdef123456",
            "https://api.example.com/dl?Session=sess_9x8y7z6w",
            "https://api.example.com/dl?session_id=sid_9x8y7z6w",
            "https://api.example.com/dl?sessionid=sid_9x8y7z6w",
            "https://api.example.com/dl?JWT=tok_abcdef1234",
            "https://api.example.com/dl?Client_Secret=cs_live_123456",
            "https://api.example.com/dl?private_key=pk_live_123456",
            "https://api.example.com/dl?access_key=ak_live_123456",
            "https://api.example.com/dl?api-key=key_live_123456",
            "https://api.example.com/dl?bearer=tok_live_123456",
            // Authority userinfo still works when `@` appears in query/path
            "https://alice:hunter2@api.example.com/users/bob@example.com?page=1",
        ];
        for vec in query_vectors {
            assert!(
                redactor.inspect(vec).is_err(),
                "expected URL credential rejection for {vec}"
            );
        }

        // 3. High-entropy webhook / presigned URL path, query, and fragment segments
        let entropy_url_vectors = [
            "https://hooks.slack.com/services/T00000000/B00000000/X9kLm2PqR7vW4nZ8yT1cB6dF",
            "https://example.com/hook/aB9xK2mN7pQ4rS8tU1vW5yZ3",
            "https://cdn.example.com/dl?s=aB9xK2mN7pQ4rS8tU1vW5yZ3",
            "https://cdn.example.com/dl#X9kLm2PqR7vW4nZ8yT1cB6dF",
            "https://cdn.example.com/dl#p=aB9xK2mN7pQ4rS8tU1vW5yZ3",
        ];
        for vec in entropy_url_vectors {
            assert_eq!(
                redactor.inspect(vec),
                Err(SecretFinding::HighEntropyToken),
                "expected HighEntropyToken rejection for {vec}"
            );
        }
    }

    #[test]
    fn redactor_p1_2_closes_escaped_json_multiline_yaml_headers_auth_and_prefix_bypasses() {
        let redactor = SecretRedactor::new();

        // 4. Escaped JSON & double-escaped JSON-in-JSON assignments
        let escaped_json_vectors = [
            r#"{\"api_key\": \"live_9x8y7z6w5v4u3t2s\"}"#,
            r#"\"private_key\":\"priv_live_9876543210\""#,
            r#"\"access_key\": \"acc_live_9876543210\""#,
            r#"\\\"password\\\": \\\"nested_secret_99\\\""#,
            r#"{\'client_secret\': \'cs_single_quote_99\'}"#,
            r#"{"aws_secret_access_key": "raw_aws_val_9988"}"#,
        ];
        for vec in escaped_json_vectors {
            assert!(
                matches!(
                    redactor.inspect(vec),
                    Err(SecretFinding::CredentialAssignment(_))
                ),
                "expected CredentialAssignment rejection for {vec}"
            );
        }

        // 5. Multiline YAML / JSON assignments & YAML block scalars
        let multiline_vectors = [
            "api_key:\n  live_9x8y7z6w5v4u3t2s",
            "password:\r\n  SuperSecretPass99!",
            "api-key: |\n  secret_value_12345",
            "api-key: >\n  secret_value_12345",
            "api-key: |-\n  secret_value_12345",
            "\"client_secret\":\n  \"cs_live_9876543210ab\"",
            "refresh_token:\n  rt_live_9876543210",
        ];
        for vec in multiline_vectors {
            assert!(
                matches!(
                    redactor.inspect(vec),
                    Err(SecretFinding::CredentialAssignment(_))
                ),
                "expected CredentialAssignment rejection for {vec}"
            );
        }

        // 6. HTTP headers & Bearer/Basic auth schemes
        assert!(matches!(
            redactor.inspect("Cookie: session=abc123def456ghi789"),
            Err(SecretFinding::CredentialAssignment("cookie"))
        ));
        assert!(matches!(
            redactor.inspect("Set-Cookie: sid=xyz987uvw654rst321; HttpOnly"),
            Err(SecretFinding::CredentialAssignment("set-cookie"))
        ));
        assert_eq!(
            redactor.inspect("Authorization: Bearer   \t my_token_value_12345"),
            Err(SecretFinding::BearerToken)
        );
        assert_eq!(
            redactor.inspect("Bearer\nmy_token_value_12345"),
            Err(SecretFinding::BearerToken)
        );
        assert_eq!(
            redactor.inspect("Authorization: Basic dXNlcjpzZWNyZXRwYXNz"),
            Err(SecretFinding::BearerToken)
        );
        assert_eq!(
            redactor.inspect("Basic dXNlcjpzZWNyZXRwYXNz"),
            Err(SecretFinding::BearerToken)
        );
        assert_eq!(
            redactor.inspect("basic\t\ndXNlcjpzZWNyZXRwYXNz"),
            Err(SecretFinding::BearerToken)
        );
        assert_eq!(
            redactor.inspect("Authorization: Basic dG9rZW5vbmx5MTIzNA=="),
            Err(SecretFinding::BearerToken)
        );

        // 7. Newly added known key prefixes matching hex-daemon parity
        let prefix_vectors = [
            ("ghu_", "token ghu_1234567890abcdef"),
            ("ghr_", "token ghr_1234567890abcdef"),
            ("xoxa-", "slack xoxa-1234567890-abcdef"),
            ("xoxr-", "slack xoxr-1234567890-abcdef"),
            ("xoxs-", "slack xoxs-1234567890-abcdef"),
            ("xoxe-", "slack xoxe-1234567890-abcdef"),
            ("xoxc-", "slack xoxc-1234567890-abcdef"),
        ];
        for (expected_prefix, vec) in prefix_vectors {
            assert_eq!(
                redactor.inspect(vec),
                Err(SecretFinding::KnownKeyPrefix(expected_prefix)),
                "expected KnownKeyPrefix({expected_prefix}) for {vec}"
            );
        }
    }

    #[test]
    fn redactor_adversarial_p0_p1_p2_regressions_reject_all_counterexamples() {
        let redactor = SecretRedactor::new();

        // P0-1: No wildcard PascalCase / unchecked generic / loose `&` bypasses
        let p0_1_vectors = [
            "password: MySecretPassword",
            "secret: CorrectHorseBatteryStaple",
            "api_key: XkLmPqRvWnZyTcBdFgHjKmNpQrStVwXy",
            "api-key: MySecretApiKeyValue",
            "Authorization: MySecretToken",
            "Authorization: AuthState",
            "password: Super<Secret123!>",
            "password: &MySecretPass123",
            "password: Option<MySecretInner>",
        ];
        for vec in p0_1_vectors {
            assert!(
                redactor.inspect(vec).is_err(),
                "P0-1 regression: expected rejection for {vec}"
            );
        }

        // P0-2: redact_for_diagnostic must fail-closed on multiline YAML & cross-token secrets
        let p0_2_vectors = [
            ("api-key: |\n  secret_value_12345", "secret_value_12345"),
            ("api-key: >\n  secret_value_12345", "secret_value_12345"),
            ("api-key: |-\n  secret_value_12345", "secret_value_12345"),
            ("password:\n  MySecretPass", "MySecretPass"),
            (
                "sk-1234567890abcdef\napi-key: |\n  secret_value_12345",
                "secret_value_12345",
            ),
        ];
        for (input, secret) in p0_2_vectors {
            let redacted = redactor.redact_for_diagnostic(input);
            assert_eq!(
                redacted, "[REDACTED]",
                "P0-2 regression: expected full [REDACTED] for {input:?}"
            );
            assert!(!redacted.contains(secret));
        }

        // P1-1: Non-ASCII / CJK punctuation / U+FFFD adjacent secrets & URLs
        assert!(
            redactor
                .inspect(
                    "请勿泄露：https://hooks.slack.com/services/T00000000/B00000000/X9kLm2PqR7vW4nZ8yT1cB6dF"
                )
                .is_err()
        );
        assert!(
            redactor
                .inspect("密钥：wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY")
                .is_err()
        );
        assert!(
            redactor
                .inspect_bytes(b"\xffwJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY")
                .is_err()
        );
        assert!(
            redactor
                .inspect("https://example.com/文档/X9kLm2PqR7vW4nZ8yT1cB6dF")
                .is_err()
        );

        // P1-2: URL `,` and `;` preservation + `#fragment` `/` splitting
        let p1_2_vectors = [
            "https://bucket.s3.amazonaws.com/obj?X-Amz-SignedHeaders=host;x-amz-date&x-amz-signature=deadbeef0123456789abcdef01234567",
            "https://api.example.com/v1?fields=id,name&sig=9a8b7c6d5e4f",
            "https://user:pa,ss@db.example.com/data",
            "https://hooks.example.com/a,b/X9kLm2PqR7vW4nZ8yT1cB6dF",
            "https://app.example.com/#/reset/a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6",
            "https://app.example.com/login?next=https%3A%2F%2Fexample.com%2Fcb%3Ftoken%3Dsecret123",
        ];
        for vec in p1_2_vectors {
            assert!(
                redactor.inspect(vec).is_err(),
                "P1-2 regression: expected rejection for {vec}"
            );
        }

        // P1-3: CamelCase JSON keys & literal `\n` escapes in JSON-in-JSON
        let p1_3_vectors = [
            r#"{"accessToken": "live_9x8y7z6w5v4u"}"#,
            r#"{"clientSecret": "cs_live_123456"}"#,
            r#"\"api_key\":\n\"mysecret123\""#,
            r#"{"refreshToken": "rt_live_987654", "passphrase": "my_passphrase_val"}"#,
        ];
        for vec in p1_3_vectors {
            assert!(
                matches!(
                    redactor.inspect(vec),
                    Err(SecretFinding::CredentialAssignment(_))
                ),
                "P1-3 regression: expected CredentialAssignment for {vec}"
            );
        }

        // P2-2: Trailing `.` on Basic, inline `# comment` on YAML block scalar, `;` Cookie scan
        assert_eq!(
            redactor.inspect("Basic dXNlcjpwYXNz."),
            Err(SecretFinding::BearerToken)
        );
        assert!(matches!(
            redactor.inspect("api-key: | # comment\n  secret_value_12345"),
            Err(SecretFinding::CredentialAssignment("api-key"))
        ));
        assert!(matches!(
            redactor.inspect("Cookie: x=; session=abc123def456ghi789"),
            Err(SecretFinding::CredentialAssignment("cookie"))
        ));
    }

    #[test]
    fn redactor_zero_false_positives_on_benign_urls_prose_and_code() {
        let redactor = SecretRedactor::new();

        let benign_samples = [
            "https://docs.rs/proptest/latest/proptest/",
            "https://github.com/rust-lang/rust/blob/main/library/core/src/lib.rs",
            "https://developer.mozilla.org/en-US/docs/Web/JavaScript/Reference/Global_Objects/Promise",
            "https://developer.mozilla.org/en-US/docs/Web/API/WEBGL_compressed_texture_s3tc_srgb",
            "https://blog.rust-lang.org/2025/02/20/Rust-1.85-Async-Closures-Guide.html",
            "https://releases.example.com/Hexagon-v2.0.1-darwin-arm64.tar.gz",
            "https://app.example.com/login?next=https%3A%2F%2Fexample.com%2Fdashboard",
            "https://github.com/owner/repo/commit/3e8c3cad692c6d8fadb32d9307f783bfad98239e",
            "https://example.com/docs?page=2&lang=en#install-guide",
            "https://example.com/guide?tab=overview#section-install",
            "https://example.com/file.rs#L123",
            "Basic concepts of Rust ownership",
            "basic authentication guide",
            "Basic math and algebra notes",
            "fn foo(api_key: Option<String>, password: String, cookie: bool) -> Result<(), Error>",
            "let token: &str = \"\";",
            "let token: &'a str = \"\";",
            "fn bar(api_key: &mut String, secret: Result<String, Error>, token: &[u8])",
            "let token = None; let secret = \"\";",
            "authorization: AuthState",
            "use crate::auth::Authorization;",
            r#"{"api_key": "", "token": null, "cookie": false}"#,
            r#"{\"secret\": \"\"}"#,
        ];

        for sample in benign_samples {
            assert_eq!(
                redactor.inspect(sample),
                Ok(()),
                "unexpected false positive on benign sample: {sample}"
            );
        }
    }

    #[test]
    fn redactor_p2_2a_canary_byte_detection_debug_redaction_and_safe_zeroization() {
        let canary = "HEX-ZEROIZE-CANARY-7731";
        let mut redactor = SecretRedactor::new();
        redactor.register_canary(canary);
        // Duplicate registration is deduplicated cleanly
        redactor.register_canary(canary);

        // Debug MUST NEVER dump canary contents
        let debug_repr = format!("{redactor:?}");
        assert!(!debug_repr.contains(canary));
        assert_eq!(debug_repr, "SecretRedactor { canary_count: 1 }");

        // Raw byte detection works inside non-UTF-8 binary buffers
        let mut raw_buf = vec![0xFFu8, 0xFE, 0x00, 0x80];
        raw_buf.extend_from_slice(canary.as_bytes());
        raw_buf.extend_from_slice(&[0xC0, 0xAF, 0x01]);
        assert_eq!(
            redactor.inspect_bytes(&raw_buf),
            Err(SecretFinding::CanaryMarker)
        );

        // Safe-Rust zeroization helper wipes every byte in-place to zero
        let mut canary_bytes = canary.as_bytes().to_vec();
        assert!(canary_bytes.iter().any(|&b| b != 0));
        zeroize_bytes(canary_bytes.as_mut_slice());
        assert!(canary_bytes.iter().all(|&b| b == 0));

        // Dropping SecretRedactor runs Drop cleanly without panic
        drop(redactor);
    }

    #[test]
    fn inv_v414_sec2_uuid7() {
        let r = SecretRedactor::new();
        assert!(
            r.inspect_workspace_source("01960c1a-7b30-7a11-8f30-1a2b3c4d5e02")
                .is_ok()
        );
        assert!(
            r.inspect_workspace_source(
                "01960c1a-7b30-7a11-8f30-1a2b3c4d5e02 Bearer sk-123456789012345678901234"
            )
            .is_err()
        );
    }

    #[test]
    fn redactor_allows_canonical_rfc4122_uuid_on_session_id() {
        let redactor = SecretRedactor::new();

        // Direct helper boundaries
        assert!(is_canonical_rfc4122_uuid(
            "550e8400-e29b-41d4-a716-446655440000"
        ));
        assert!(is_canonical_rfc4122_uuid(
            "550E8400-e29b-41d4-A716-446655440000"
        ));
        assert!(!is_canonical_rfc4122_uuid(
            "550e8400e29b41d4a716446655440000"
        ));
        assert!(!is_canonical_rfc4122_uuid(
            "550e8400-e29b-41d4-a716-446655440000_extra"
        ));
        assert!(!is_canonical_rfc4122_uuid(
            "550e8400-e29b-41d4-a716-44665544000g"
        ));
        assert!(!is_canonical_rfc4122_uuid(
            " 550e8400-e29b-41d4-a716-446655440000"
        ));

        // Allowed: D20 JSON, escaped JSON, mixed-case / kebab / compact session_id variants,
        // and standalone canonical UUIDs (lowercase, uppercase, mixed-case).
        let allowed_vectors = [
            r#"{"ts_ms":1734190000000,"kind":"dispatch","session_id":"550e8400-e29b-41d4-a716-446655440000","msg":"timeout"}"#,
            r#"{\"session_id\":\"550e8400-e29b-41d4-a716-446655440000\",\"ok\":true}"#,
            r#"{"session_id": "550E8400-e29b-41d4-A716-446655440000"}"#,
            r#"{"session-id": "01950a3e-7f2c-7b1a-9d8e-3c4b5a6f7e8d"}"#,
            r#"{"sessionid": "550e8400-e29b-41d4-a716-446655440000"}"#,
            r#""session_id": "550E8400-e29b-41d4-A716-446655440000""#,
            r#""session-id": "01950a3e-7f2c-7b1a-9d8e-3c4b5a6f7e8d""#,
            r#""sessionid": "550e8400-e29b-41d4-a716-446655440000""#,
            "550e8400-e29b-41d4-a716-446655440000",
            "550E8400-e29b-41d4-A716-446655440000",
            "550E8400-E29B-41D4-A716-446655440000",
        ];
        for vec in allowed_vectors {
            assert_eq!(
                redactor.inspect(vec),
                Ok(()),
                "expected Ok(()) for canonical session_id UUID vector: {vec}"
            );
        }
    }

    #[test]
    fn redactor_rejects_session_id_security_regressions_and_uuid_canaries() {
        let redactor = SecretRedactor::new();

        // Strictly rejected: non-UUID tokens, invalid UUIDs, subsequent secrets on same line,
        // Cookie/Set-Cookie headers, URL query/fragment params, and non-session_id keys.
        let rejected_vectors = [
            // Opaque non-UUID session token
            r#"{"session_id":"opaque_session_secret_9a8b7c6d"}"#,
            // UUID with extra suffix & 32-char unhyphenated hex & non-hex char
            r#"{"session_id":"550e8400-e29b-41d4-a716-446655440000_extra"}"#,
            r#"{"session_id":"550e8400e29b41d4a716446655440000"}"#,
            r#"{"session_id":"550e8400-e29b-41d4-a716-44665544000g"}"#,
            r#"{"session_id":"550e8400-e29b-41d4-a716-446655440000"extra}"#,
            // Valid UUID session_id followed by a real secret in the SAME JSON object
            r#"{"session_id":"550e8400-e29b-41d4-a716-446655440000","api_key":"live_9x8y7z6w5v4u"}"#,
            r#"{"session_id":"550e8400-e29b-41d4-a716-446655440000","nested":{"session_id":"opaque_secret_9988"}}"#,
            // Cookie & Set-Cookie headers with UUID MUST remain rejected
            "Cookie: session_id=550e8400-e29b-41d4-a716-446655440000",
            "Cookie: a=1; session_id=550e8400-e29b-41d4-a716-446655440000",
            "Cookie: theme=dark; session_id=550e8400-e29b-41d4-a716-446655440000",
            "Set-Cookie: session_id=550e8400-e29b-41d4-a716-446655440000; HttpOnly",
            r#"{"Cookie":"session_id=550e8400-e29b-41d4-a716-446655440000"}"#,
            // URL query & fragment with UUID MUST remain rejected
            "https://example.com/?session_id=550e8400-e29b-41d4-a716-446655440000",
            "https://example.com/#session_id=550e8400-e29b-41d4-a716-446655440000",
            "/api/v1?session_id=550e8400-e29b-41d4-a716-446655440000",
            "/api/v1#session_id=550e8400-e29b-41d4-a716-446655440000",
            // Other keys with UUID values MUST remain rejected
            r#"{"api_key":"550e8400-e29b-41d4-a716-446655440000"}"#,
            r#"{"secret":"550e8400-e29b-41d4-a716-446655440000"}"#,
            r#"{"token":"550e8400-e29b-41d4-a716-446655440000"}"#,
            r#"{"session":"550e8400-e29b-41d4-a716-446655440000"}"#,
        ];
        for vec in rejected_vectors {
            assert!(
                redactor.inspect(vec).is_err(),
                "expected Err(...) rejection for vector: {vec}"
            );
        }

        // Registered UUID canary MUST still be rejected even on session_id
        let mut canary_redactor = SecretRedactor::new();
        canary_redactor.register_canary("550e8400-e29b-41d4-a716-446655440000");
        assert_eq!(
            canary_redactor.inspect(r#"{"session_id":"550e8400-e29b-41d4-a716-446655440000"}"#),
            Err(SecretFinding::CanaryMarker)
        );
    }

    #[test]
    fn ledger_rejects_duplicate_id_cross_scope_supersede_and_double_tombstone()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 3);
        let ws_a = WorkspaceScope::from_directory("/tmp/ws-a", "ws-a");
        let ws_b = WorkspaceScope::from_directory("/tmp/ws-b", "ws-b");
        let ws_a_id = ws_a.scope_id().ok_or("expected ws_a")?;
        let ws_b_id = ws_b.scope_id().ok_or("expected ws_b")?;

        let make = |id: MemoryId, scope: MemoryScope, supersedes: Option<MemoryId>| MemoryEntry {
            id,
            scope,
            kind: MemoryKind::Pitfall,
            source: MemorySource::Manual,
            content: "always run locked builds".to_owned(),
            provenance: MemoryProvenance {
                trust: ProvenanceTrust::UserExplicit,
                evidence_refs: vec!["turn-1".to_owned()],
                verified: true,
            },
            confidence_bps: BasisPoints::FULL,
            pinned: false,
            revision: Revision::initial(),
            supersedes,
            created_at: TimestampMs::new(100),
            tombstoned_at: None,
        };

        let mut ledger = MemoryLedger::new(SecretRedactor::new());
        let id_a = MemoryId::generate(&mut id_gen);
        ledger.add_entry(&ws_a, make(id_a, MemoryScope::Workspace(ws_a_id), None))?;

        // Duplicate active MemoryId rejected (P1-2)
        assert_eq!(
            ledger.add_entry(&ws_a, make(id_a, MemoryScope::Workspace(ws_a_id), None)),
            Err(MemoryError::DuplicateId(id_a))
        );

        // Cross-scope supersedes rejected on insert (P1-2)
        let id_b = MemoryId::generate(&mut id_gen);
        assert_eq!(
            ledger.add_entry(
                &ws_b,
                make(id_b, MemoryScope::Workspace(ws_b_id), Some(id_a))
            ),
            Err(MemoryError::CrossScopeSupersede {
                entry_scope: MemoryScope::Workspace(ws_b_id),
                target_scope: MemoryScope::Workspace(ws_a_id),
            })
        );

        // UserPreference superseding Workspace(A) also rejected
        let id_u = MemoryId::generate(&mut id_gen);
        assert!(matches!(
            ledger.add_entry(&ws_a, make(id_u, MemoryScope::UserPreference, Some(id_a))),
            Err(MemoryError::CrossScopeSupersede { .. })
        ));

        // Double tombstone rejected without resetting original tombstoned_at (P1-2)
        ledger.tombstone(id_a, LogicalTime::new(1_000))?;
        assert_eq!(
            ledger.tombstone(id_a, LogicalTime::new(5_500)),
            Err(MemoryError::AlreadyTombstoned(id_a))
        );
        // Undo at 6001 MUST still fail because tombstoned_at stayed at 1000
        assert!(matches!(
            ledger.undo_tombstone(id_a, LogicalTime::new(6_001)),
            Err(MemoryError::UndoWindowExpired {
                elapsed_ms: 5_001,
                window_ms: 5_000,
            })
        ));
        Ok(())
    }

    #[test]
    fn undo_window_closed_interval_4999_5000_5001() -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 4);
        let ws = WorkspaceScope::from_directory("/tmp/ws", "ws");
        let ws_id = ws.scope_id().ok_or("expected bound workspace")?;

        let make_entry = |id: MemoryId| MemoryEntry {
            id,
            scope: MemoryScope::Workspace(ws_id),
            kind: MemoryKind::Pitfall,
            source: MemorySource::Manual,
            content: "always run locked builds".to_owned(),
            provenance: MemoryProvenance {
                trust: ProvenanceTrust::UserExplicit,
                evidence_refs: vec!["turn-1".to_owned()],
                verified: true,
            },
            confidence_bps: BasisPoints::FULL,
            pinned: false,
            revision: Revision::initial(),
            supersedes: None,
            created_at: TimestampMs::new(100),
            tombstoned_at: None,
        };

        let mut ledger = MemoryLedger::new(SecretRedactor::new());
        let id_4999 = MemoryId::generate(&mut id_gen);
        let id_5000 = MemoryId::generate(&mut id_gen);
        let id_5001 = MemoryId::generate(&mut id_gen);
        ledger.add_entry(&ws, make_entry(id_4999))?;
        ledger.add_entry(&ws, make_entry(id_5000))?;
        ledger.add_entry(&ws, make_entry(id_5001))?;

        ledger.tombstone(id_4999, LogicalTime::new(1_000))?;
        ledger.tombstone(id_5000, LogicalTime::new(1_000))?;
        ledger.tombstone(id_5001, LogicalTime::new(1_000))?;

        let q = MemoryQuery {
            workspace: ws,
            group_id: None,
            bot_id: None,
            include_user_preferences: false,
        };
        assert_eq!(ledger.retrieve(&q).len(), 0);

        assert!(
            ledger
                .undo_tombstone(id_4999, LogicalTime::new(5_999))
                .is_ok()
        );
        assert!(
            ledger
                .undo_tombstone(id_5000, LogicalTime::new(6_000))
                .is_ok()
        );
        assert!(matches!(
            ledger.undo_tombstone(id_5001, LogicalTime::new(6_001)),
            Err(MemoryError::UndoWindowExpired {
                elapsed_ms: 5_001,
                window_ms: 5_000
            })
        ));
        assert_eq!(ledger.retrieve(&q).len(), 2);
        Ok(())
    }

    #[test]
    fn inspect_workspace_source_allows_benign_frontend_code_while_blocking_real_secrets() {
        let mut redactor = SecretRedactor::new();
        let canary = "HEX_SESSION_CANARY_9f8e7d6c5b4a3210";
        let hex_canary = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        redactor.register_canary(canary);
        redactor.register_canary(hex_canary);

        let benign_samples = [
            "fetch('/api/fail?token=secret123')",
            "const params = new URLSearchParams({ token: 'secret123' });",
            "const sha = 'a3f9c2e14b8d0756f1a2b3c4d5e6f7089a1b2c3d4e5f60718293a4b5c6d7e8f9';",
            "fetch('http://127.0.0.1:4100/api/fail?token=secret123')",
        ];
        for sample in benign_samples {
            assert_eq!(
                redactor.inspect_workspace_source(sample),
                Ok(()),
                "benign workspace source must be allowed: {sample}"
            );
        }

        // Strict SecretRedactor::inspect() MUST remain unchanged and still reject token=secret123!
        assert!(matches!(
            redactor.inspect("fetch('/api/fail?token=secret123')"),
            Err(SecretFinding::CredentialAssignment("token"))
        ));
        assert!(matches!(
            redactor.inspect("new URLSearchParams({ token: 'secret123' })"),
            Err(SecretFinding::CredentialAssignment("token"))
        ));

        // Real secrets & registered canaries MUST STILL be hard-rejected by inspect_workspace_source!
        assert_eq!(
            redactor.inspect_workspace_source("const k = 'sk-ant-api03-1234567890abcdef';"),
            Err(SecretFinding::KnownKeyPrefix("sk-ant-"))
        );
        assert_eq!(
            redactor.inspect_workspace_source("const g = 'ghp_1234567890abcdefghijklmnop';"),
            Err(SecretFinding::KnownKeyPrefix("ghp_"))
        );
        assert_eq!(
            redactor.inspect_workspace_source(
                "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAK\n-----END RSA PRIVATE KEY-----"
            ),
            Err(SecretFinding::PemPrivateKey)
        );
        assert_eq!(
            redactor.inspect_workspace_source(
                "const j = 'eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3OCJ9.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c';"
            ),
            Err(SecretFinding::JwtToken)
        );
        assert_eq!(
            redactor.inspect_workspace_source("Authorization: Bearer supersecretvalue1234"),
            Err(SecretFinding::BearerToken)
        );
        assert_eq!(
            redactor
                .inspect_workspace_source("const u = 'https://alice:hunter2@db.example.com/app';"),
            Err(SecretFinding::UrlCredential)
        );
        assert_eq!(
            redactor.inspect_workspace_source(
                "const aws = 'wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY';"
            ),
            Err(SecretFinding::HighEntropyToken)
        );
        assert_eq!(
            redactor.inspect_workspace_source(&format!("const leak = '{canary}';")),
            Err(SecretFinding::CanaryMarker)
        );
        assert_eq!(
            redactor.inspect_workspace_source(&format!("const leak = '{hex_canary}';")),
            Err(SecretFinding::CanaryMarker)
        );
    }

    #[test]
    fn v38_benign_slash_identifier_list_16_case_matrix() {
        let redactor = SecretRedactor::new();
        let positives = [
            "total/wip/doneCount/completionRate/p0Count",
            "todo/inProgress/review/doneCount",
            "p0Count/p1Count/p2Count/totalCount",
            "src/components/v2/TaskBoardCard.tsx",
            "crates/hex-daemon/src/transport/wire/mod.rs",
            "get/post/put/delete/patchHandlerV2",
            "readFile/writeFile/applyPatch/runShell",
            "status/priority/assignee/updatedAtMs",
        ];
        for sample in positives {
            assert!(
                is_benign_slash_identifier_list(sample),
                "expected benign slash identifier list: {sample}"
            );
            assert_eq!(
                redactor.inspect(sample),
                Ok(()),
                "SecretRedactor::inspect must allow benign slash list: {sample}"
            );
            assert_eq!(
                redactor.inspect_workspace_source(sample),
                Ok(()),
                "inspect_workspace_source must allow benign slash list: {sample}"
            );
        }

        let negatives = [
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "Ab3+Cd9/Ef2gH5iJ8kL1mN4oP7qR0sT3uV6wX9yZ=",
            "Ab3Cd9Ef2/gH5iJ8kL1/mN4oP7qR0/sT3uV6wX9",
            "xK9mP2qR7vW4nZ8/aB3cD6eF1gH5jL0mN",
            "aB9kLm2PqR7vW4nZ8yT1cB6dF/extra",
            "K7MDENG/X9PQ2R/Z4TV8W/M3NB6C",
            "sk-live-0123456789abcdef0123456789/foo",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
        ];
        for sample in negatives {
            assert!(
                !is_benign_slash_identifier_list(sample),
                "secret must NOT match benign slash identifier list: {sample}"
            );
            assert!(
                redactor.inspect(sample).is_err(),
                "SecretRedactor::inspect must block secret: {sample}"
            );
            assert!(
                redactor.inspect_workspace_source(sample).is_err(),
                "inspect_workspace_source must block secret: {sample}"
            );
        }
    }
}
