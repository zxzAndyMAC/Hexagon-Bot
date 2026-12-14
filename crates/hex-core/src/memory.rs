//! Primitive 3: `Bot`, `Soul`, `WorkspaceScope`, `MemoryEntry`, `SecretRedactor`, and `MemoryLedger`.
//!
//! Enforces Z0-SPEC, Z0-INV INV-05, Z0-QA P02/P03/P08, and Z0-AGENT M02–M05:
//! - Deterministic SHA-256 `WorkspaceScopeId` derivation (`GitRepo` common-dir shared across worktrees).
//! - Strict total priority order:
//!   `CurrentInstruction > BotSoul > WorkspaceMemory > GroupConvention > BotExperience > UserPreference`
//!   with deterministic intra-layer tiebreaking (`pinned > verified > recency > id`).
//! - Fail-closed `SecretRedactor` rejecting API keys, Bearer tokens, PEM private keys,
//!   secret/token/password assignments, high-entropy credentials, and synthetic canary markers
//!   so 0 secret bytes ever enter persistent memory or diagnostic outputs.
//! - `Unbound` sessions reject workspace reads/writes (never falling back to global memory).
//! - Instant tombstone invisibility, closed-interval 5000 ms undo window (`4999/5000` pass,
//!   `5001` fails), anti-resurrection on stale replay, `supersedes` hiding, and revision CAS.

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
        let next_rev = self
            .soul_rev
            .next()
            .ok_or(MemoryError::RevisionOverflow)?;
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

/// Reason a string was rejected by [`SecretRedactor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretFinding {
    CanaryMarker,
    KnownKeyPrefix(&'static str),
    BearerToken,
    PemPrivateKey,
    CredentialAssignment(&'static str),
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
/// Therefore any detected pattern or high-entropy token rejects persistence completely (0 bytes stored).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretRedactor {
    canaries: Vec<String>,
}

impl SecretRedactor {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            canaries: Vec::new(),
        }
    }

    pub fn register_canary(&mut self, marker: impl Into<String>) {
        let marker = marker.into();
        if !marker.is_empty() && !self.canaries.contains(&marker) {
            self.canaries.push(marker);
        }
    }

    /// Inspects `text` and returns `Err(SecretFinding)` if any secret pattern or canary is detected.
    pub fn inspect(&self, text: &str) -> Result<(), SecretFinding> {
        for canary in &self.canaries {
            if text.contains(canary.as_str()) {
                return Err(SecretFinding::CanaryMarker);
            }
        }

        if contains_pem_private_key(text) {
            return Err(SecretFinding::PemPrivateKey);
        }

        if let Some(prefix) = detect_known_key_prefix(text) {
            return Err(SecretFinding::KnownKeyPrefix(prefix));
        }

        if contains_bearer_token(text) {
            return Err(SecretFinding::BearerToken);
        }

        if let Some(field) = detect_credential_assignment(text) {
            return Err(SecretFinding::CredentialAssignment(field));
        }

        if contains_high_entropy_token(text) {
            return Err(SecretFinding::HighEntropyToken);
        }

        Ok(())
    }

    /// Sanitizes text for diagnostic/error surfaces so neither secrets nor canaries leak (`P03`).
    #[must_use]
    pub fn redact_for_diagnostic(&self, text: &str) -> String {
        let mut sanitized = text.to_owned();
        for canary in &self.canaries {
            if sanitized.contains(canary.as_str()) {
                sanitized = sanitized.replace(canary.as_str(), "[REDACTED]");
            }
        }
        if self.inspect(&sanitized).is_ok() {
            return sanitized;
        }
        // Fail-closed: if any structured secret remains after canary scrubbing,
        // scrub token-by-token and fall back to full redaction if still sensitive.
        let mut out = Vec::new();
        for token in sanitized.split_whitespace() {
            if self.inspect(token).is_err() {
                out.push("[REDACTED]");
            } else {
                out.push(token);
            }
        }
        let joined = out.join(" ");
        if self.inspect(&joined).is_err() {
            "[REDACTED]".to_owned()
        } else {
            joined
        }
    }
}

fn contains_pem_private_key(text: &str) -> bool {
    text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----")
}

fn detect_known_key_prefix(text: &str) -> Option<&'static str> {
    const PREFIXES: &[&str] = &[
        "sk-ant-",
        "sk-proj-",
        "sk-",
        "AIza",
        "ghp_",
        "gho_",
        "xoxb-",
        "AKIA",
    ];
    for &prefix in PREFIXES {
        let mut start = 0usize;
        while let Some(rel) = text[start..].find(prefix) {
            let pos = start + rel;
            let boundary_ok = pos == 0
                || !text.as_bytes()[pos - 1].is_ascii_alphanumeric();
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

fn contains_bearer_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut start = 0usize;
    while let Some(rel) = lower[start..].find("bearer ") {
        let pos = start + rel;
        let boundary_ok = pos == 0 || !lower.as_bytes()[pos - 1].is_ascii_alphanumeric();
        let after = text[pos + "bearer ".len()..].trim_start();
        let tok_len = after
            .bytes()
            .take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b',' | b';'))
            .count();
        if boundary_ok && tok_len >= 8 {
            return true;
        }
        start = pos + "bearer ".len();
    }
    false
}

fn detect_credential_assignment(text: &str) -> Option<&'static str> {
    const KEYS: &[&str] = &["secret=", "token=", "password=", "api_key=", "passwd="];
    let lower = text.to_ascii_lowercase();
    for &key in KEYS {
        let mut start = 0usize;
        while let Some(rel) = lower[start..].find(key) {
            let pos = start + rel;
            let boundary_ok = pos == 0 || !lower.as_bytes()[pos - 1].is_ascii_alphanumeric();
            let value = text[pos + key.len()..]
                .trim_start_matches(['"', '\'', ' '])
                .bytes()
                .take_while(|b| !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b',' | b';'))
                .count();
            if boundary_ok && value >= 3 {
                return Some(key);
            }
            start = pos + key.len();
        }
    }
    None
}

fn contains_high_entropy_token(text: &str) -> bool {
    for raw in text.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}')) {
        let token = raw.trim_matches(|c: char| matches!(c, '.' | ':' | '='));
        if token.len() < 28 || !token.is_ascii() {
            continue;
        }
        // Skip filesystem paths and URLs which often have long ASCII segments.
        if token.contains('/') || token.contains("://") {
            continue;
        }
        let has_upper = token.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = token.bytes().any(|b| b.is_ascii_lowercase());
        let has_digit = token.bytes().any(|b| b.is_ascii_digit());
        let all_hex = token.bytes().all(|b| b.is_ascii_hexdigit());
        let looks_like_secret_charset = (has_upper && has_lower && has_digit)
            || (all_hex && token.len() >= 32 && has_digit && (has_lower || has_upper));
        if !looks_like_secret_charset {
            continue;
        }
        if shannon_entropy_bits(token.as_bytes()) >= 3.8 {
            return true;
        }
    }
    false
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
    EntryNotFound(MemoryId),
    EntryAlreadyDeleted(MemoryId),
    EntryTombstoned(MemoryId),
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
            Self::SecretDetected(finding) => write!(f, "secret redactor rejected content: {finding:?}"),
            Self::UntrustedOrUnsupportedPromotion(trust) => {
                write!(f, "untrusted or unsupported provenance cannot be promoted: {trust:?}")
            }
            Self::EntryNotFound(id) => write!(f, "memory entry not found: {id}"),
            Self::EntryAlreadyDeleted(id) => write!(f, "memory entry permanently deleted: {id}"),
            Self::EntryTombstoned(id) => write!(f, "memory entry is tombstoned: {id}"),
            Self::RevisionConflict { expected, actual } => {
                write!(f, "memory revision conflict: expected {}, actual {}", expected.get(), actual.get())
            }
            Self::SoulRevisionConflict { expected, actual } => {
                write!(f, "soul revision conflict: expected {}, actual {}", expected.get(), actual.get())
            }
            Self::UndoWindowExpired { elapsed_ms, window_ms } => {
                write!(f, "undo window expired: elapsed {elapsed_ms}ms > {window_ms}ms")
            }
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

/// Dual-layer memory ledger enforcing scope isolation, secret redaction, CAS edits,
/// instant tombstone invisibility, closed-interval 5000 ms undo, and anti-resurrection.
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

    /// Inserts a validated memory entry (fail-closed on secret, scope, trust, or resurrection).
    pub fn add_entry(
        &mut self,
        active_workspace: &WorkspaceScope,
        entry: MemoryEntry,
    ) -> Result<(), MemoryError> {
        // Anti-resurrection guard (M03): never let a stale replay re-create a deleted entry.
        if self.permanently_deleted.contains(&entry.id) {
            return Err(MemoryError::EntryAlreadyDeleted(entry.id));
        }
        if let Some(existing) = self.entries.get(&entry.id)
            && existing.tombstoned_at.is_some()
        {
            return Err(MemoryError::EntryTombstoned(entry.id));
        }

        // Workspace scope isolation (P08, M04): Unbound never writes workspace memory or falls back.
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

        // Provenance trust gate (M02): untrusted web/tool text or unsupported claims cannot be promoted.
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

        // Fail-closed secret redactor (P03, M02): 0 secret bytes persisted.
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
    pub fn tombstone(&mut self, id: MemoryId, now: LogicalTime) -> Result<(), MemoryError> {
        if self.permanently_deleted.contains(&id) {
            return Err(MemoryError::EntryAlreadyDeleted(id));
        }
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or(MemoryError::EntryNotFound(id))?;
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
    ///
    /// - `4999 ms` -> succeeds
    /// - `5000 ms` -> succeeds
    /// - `5001 ms` -> fails with `UndoWindowExpired` and seals permanent deletion.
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
    #[must_use]
    pub fn retrieve(&self, query: &MemoryQuery) -> Vec<&MemoryEntry> {
        let superseded_ids: BTreeSet<MemoryId> = self
            .entries
            .values()
            .filter(|e| e.tombstoned_at.is_none())
            .filter_map(|e| e.supersedes)
            .collect();

        let mut results: Vec<&MemoryEntry> = self
            .entries
            .values()
            .filter(|entry| {
                if entry.tombstoned_at.is_some() || superseded_ids.contains(&entry.id) {
                    return false;
                }
                match entry.scope {
                    MemoryScope::Workspace(ws_id) => {
                        query.workspace.scope_id() == Some(ws_id)
                    }
                    MemoryScope::GroupConvention(gid) => query.group_id == Some(gid),
                    MemoryScope::BotExperience(bid) => query.bot_id == Some(bid),
                    MemoryScope::UserPreference => query.include_user_preferences,
                }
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

    /// Returns total count of currently stored active + tombstoned entries.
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
    fn redactor_blocks_keys_canaries_pem_bearer_and_assignments() {
        let mut redactor = SecretRedactor::new();
        redactor.register_canary("HEX-CANARY-9942");

        assert!(redactor.inspect("normal engineering note about pnpm").is_ok());
        assert!(redactor.inspect("use sk-ant-api03-1234567890abcdef").is_err());
        assert!(redactor.inspect("token=abcd1234").is_err());
        assert!(redactor.inspect("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9").is_err());
        assert!(redactor.inspect("-----BEGIN PRIVATE KEY-----\nMIIE\n-----END PRIVATE KEY-----").is_err());
        assert!(redactor.inspect("leak HEX-CANARY-9942 here").is_err());
        assert!(!redactor.redact_for_diagnostic("err HEX-CANARY-9942").contains("HEX-CANARY-9942"));
    }

    #[test]
    fn undo_window_closed_interval_4999_5000_5001() -> Result<(), Box<dyn std::error::Error>> {
        let mut id_gen = DeterministicIdGen::new(1_700_000_000_000, 3);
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

        // Instantly invisible at t = 1000
        let q = MemoryQuery {
            workspace: ws,
            group_id: None,
            bot_id: None,
            include_user_preferences: false,
        };
        assert_eq!(ledger.retrieve(&q).len(), 0);

        assert!(ledger.undo_tombstone(id_4999, LogicalTime::new(5_999)).is_ok());
        assert!(ledger.undo_tombstone(id_5000, LogicalTime::new(6_000)).is_ok());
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
}
